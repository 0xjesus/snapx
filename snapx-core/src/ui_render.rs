// SPDX-License-Identifier: MIT

use crate::types::{CaptureMeta, MonitorInfo};
use crate::ui_model::{
    monitor_rect, place_floating_toolbar, Annotation, AnnotationKind, CaptureMode, FRect,
    RgbaColor, Tool, PALETTE,
};
use crate::ui_text::TextEngine;
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, Pixmap, PixmapMut, Rect,
    Stroke, Transform,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiAction {
    Tool(Tool),
    Color(usize),
    StrokeDec,
    StrokeInc,
    Undo,
    Redo,
    DeleteSelected,
    Save,
    Copy,
    Cancel,
    ModeRegion,
    ModeWindow,
    ModeMonitor,
    ModeAll,
    ToggleLoupe,
}

#[derive(Debug, Clone, Copy)]
pub struct HitButton {
    pub rect: FRect,
    pub action: UiAction,
}

pub const TOOLBAR_W: f32 = 760.0;
pub const TOOLBAR_H: f32 = 46.0;
pub const LOUPE_W: f32 = 148.0;
pub const LOUPE_H: f32 = 172.0;

#[inline]
fn to_skia(c: RgbaColor) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, c.a)
}

#[inline]
fn halo_color(c: RgbaColor) -> RgbaColor {
    if c.luminance() > 0.35 {
        RgbaColor::rgba(0, 0, 0, 150)
    } else {
        RgbaColor::rgba(255, 255, 255, 160)
    }
}

/// Converts a `tiny_skia::Pixmap` (premultiplied RGBA) in-place into XRender `ARGB32`
/// little-endian byte order (`[B, G, R, A]`) ready for `put_image` + `render::composite`.
pub fn rgba_premul_to_bgra_inplace(bytes: &mut [u8]) {
    for px in bytes.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
}

/// Renders a single annotation into a minimal tight premultiplied-RGBA tile positioned at `(tx, ty)`.
/// `blur_patch` supplies raw BGRX bytes `(bytes, bx0, by0, bw, bh)` ONLY for `AnnotationKind::Blur`.
pub fn render_annotation_tile(
    ann: &Annotation,
    clip_sel: FRect,
    blur_patch: Option<(&[u8], i32, i32, u32, u32)>,
    text: &mut TextEngine,
    selected: bool,
) -> Option<(i32, i32, Pixmap)> {
    let mut b = ann.bounds();
    if selected {
        b = b.inflate(8.0);
    } else {
        b = b.inflate(4.0);
    }
    let inter = b.intersect(clip_sel)?;
    let tx = inter.left().floor() as i32;
    let ty = inter.top().floor() as i32;
    let tw = (inter.right().ceil() as i32 - tx).max(1) as u32;
    let th = (inter.bottom().ceil() as i32 - ty).max(1) as u32;

    let mut pm = Pixmap::new(tw, th)?;
    let mut pmut = pm.as_mut();
    let ox = tx as f32;
    let oy = ty as f32;

    match &ann.kind {
        AnnotationKind::Blur { rect } => {
            if let Some((patch, px0, py0, pw, ph)) = blur_patch {
                draw_pixelate_patch(
                    &mut pmut,
                    *rect,
                    Annotation::blur_block_size(ann.stroke),
                    ox,
                    oy,
                    patch,
                    px0,
                    py0,
                    pw,
                    ph,
                    None,
                );
            }
        }
        _ => {
            draw_annotation(
                &mut pmut,
                ann,
                ox,
                oy,
                &[],
                0,
                0,
                true,
                None,
                text,
                selected,
            );
        }
    }
    if selected && matches!(ann.kind, AnnotationKind::Blur { .. }) {
        let sb = ann.bounds().inflate(3.0);
        stroke_rounded_rect(
            &mut pmut,
            sb.x - ox,
            sb.y - oy,
            sb.w,
            sb.h,
            6.0,
            3.0,
            RgbaColor::rgba(0, 0, 0, 200),
            None,
        );
        stroke_rounded_rect(
            &mut pmut,
            sb.x - ox,
            sb.y - oy,
            sb.w,
            sb.h,
            6.0,
            1.6,
            RgbaColor::rgb(0x0A, 0x84, 0xFF),
            None,
        );
    }
    Some((tx, ty, pm))
}

/// Renders the compact top Mode Bar tile during Selecting (`<80 KB`).
pub fn render_mode_bar_tile(
    meta: &CaptureMeta,
    mon: &MonitorInfo,
    capture_mode: CaptureMode,
    show_loupe: bool,
    hovered: Option<UiAction>,
    text: &mut TextEngine,
) -> Option<(i32, i32, Pixmap, Vec<HitButton>)> {
    let m = monitor_rect(mon);
    let multi = meta.monitors.len() > 1;
    let chips: Vec<(&str, UiAction, bool)> = {
        let mut v = vec![
            (
                "Región",
                UiAction::ModeRegion,
                capture_mode == CaptureMode::Region,
            ),
            (
                "Ventana (W)",
                UiAction::ModeWindow,
                capture_mode == CaptureMode::Window,
            ),
            ("Monitor (F)", UiAction::ModeMonitor, false),
        ];
        if multi {
            v.push(("Todo (⇧F)", UiAction::ModeAll, false));
        }
        v.push((
            "Lupa (Z)",
            UiAction::ToggleLoupe,
            show_loupe && capture_mode == CaptureMode::Region,
        ));
        v
    };

    let mut chip_widths = Vec::with_capacity(chips.len());
    let mut total_w = 16.0;
    for (label, _, _) in &chips {
        let (tw, _) = text.measure(label, 12.5, false);
        let w = tw + 18.0;
        chip_widths.push(w);
        total_w += w + 4.0;
    }
    let esc_label = "Esc salir";
    let (esc_w, _) = text.measure(esc_label, 11.5, false);
    total_w += esc_w + 18.0;

    let bar_h: f32 = 38.0;
    let bar_x = (m.cx() - total_w * 0.5).round();
    let bar_y = (m.top() + 18.0).round();

    let pw = (total_w.ceil() as u32).max(1) + 4;
    let ph = (bar_h.ceil() as u32) + 8;
    let mut pm = Pixmap::new(pw, ph)?;
    let mut pmut = pm.as_mut();
    let mut buttons = Vec::with_capacity(chips.len());

    fill_rounded_rect(
        &mut pmut,
        0.0,
        4.0,
        total_w,
        bar_h,
        12.0,
        RgbaColor::rgba(0, 0, 0, 110),
        None,
    );
    fill_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        total_w,
        bar_h,
        12.0,
        RgbaColor::rgba(20, 21, 25, 238),
        None,
    );
    stroke_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        total_w,
        bar_h,
        12.0,
        1.0,
        RgbaColor::rgba(255, 255, 255, 42),
        None,
    );

    let mut lx = 8.0;
    for ((label, action, active), w) in chips.into_iter().zip(chip_widths) {
        let is_hov = hovered == Some(action);
        if active {
            fill_rounded_rect(
                &mut pmut,
                lx,
                5.0,
                w,
                28.0,
                8.0,
                RgbaColor::rgba(255, 59, 48, 56),
                None,
            );
            stroke_rounded_rect(
                &mut pmut,
                lx,
                5.0,
                w,
                28.0,
                8.0,
                1.0,
                RgbaColor::rgba(255, 59, 48, 175),
                None,
            );
        } else if is_hov {
            fill_rounded_rect(
                &mut pmut,
                lx,
                5.0,
                w,
                28.0,
                8.0,
                RgbaColor::rgba(255, 255, 255, 22),
                None,
            );
        }
        text.draw(
            &mut pmut,
            label,
            lx + 9.0,
            11.5,
            12.5,
            if active {
                RgbaColor::rgb(255, 255, 255)
            } else {
                RgbaColor::rgba(235, 235, 240, 225)
            },
            false,
        );
        buttons.push(HitButton {
            rect: FRect::new(bar_x + lx, bar_y + 5.0, w, 28.0),
            action,
        });
        lx += w + 4.0;
    }

    draw_line(
        &mut pmut,
        lx + 2.0,
        10.0,
        lx + 2.0,
        bar_h - 10.0,
        1.0,
        RgbaColor::rgba(255, 255, 255, 36),
    );
    text.draw(
        &mut pmut,
        esc_label,
        lx + 10.0,
        11.5,
        11.5,
        RgbaColor::rgba(255, 255, 255, 130),
        false,
    );

    Some((bar_x as i32, bar_y as i32, pm, buttons))
}

/// Renders the live 13x11 pixel zoom loupe tile (`148×172` = 101 KB) from a tiny 13×11 BGRX patch!
#[allow(clippy::too_many_arguments)]
pub fn render_loupe_tile(
    patch_bgrx: &[u8],
    patch_x0: i32,
    patch_y0: i32,
    patch_w: i32,
    patch_h: i32,
    cursor_x: f32,
    cursor_y: f32,
    mon: &MonitorInfo,
    text: &mut TextEngine,
) -> Option<(i32, i32, Pixmap)> {
    let m = monitor_rect(mon);
    let gap = 22.0;
    let margin = 12.0;
    let mut lx = cursor_x + gap;
    if lx + LOUPE_W + margin > m.right() {
        lx = cursor_x - gap - LOUPE_W;
    }
    let mut ly = cursor_y + gap;
    if ly + LOUPE_H + margin > m.bottom() {
        ly = cursor_y - gap - LOUPE_H;
    }
    lx = lx.clamp(
        m.left() + margin,
        (m.right() - LOUPE_W - margin).max(m.left() + margin),
    );
    ly = ly.clamp(
        m.top() + margin,
        (m.bottom() - LOUPE_H - margin).max(m.top() + margin),
    );

    let mut pm = Pixmap::new(LOUPE_W as u32 + 4, LOUPE_H as u32 + 8)?;
    let mut pmut = pm.as_mut();

    fill_rounded_rect(
        &mut pmut,
        0.0,
        5.0,
        LOUPE_W,
        LOUPE_H,
        12.0,
        RgbaColor::rgba(0, 0, 0, 120),
        None,
    );
    fill_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        LOUPE_W,
        LOUPE_H,
        12.0,
        RgbaColor::rgba(20, 21, 25, 238),
        None,
    );
    stroke_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        LOUPE_W,
        LOUPE_H,
        12.0,
        1.0,
        RgbaColor::rgba(255, 255, 255, 45),
        None,
    );

    const COLS: i32 = 13;
    const ROWS: i32 = 11;
    let cell = 10.0f32;
    let gx0 = 9.0;
    let gy0 = 8.0;
    let cx = cursor_x.floor() as i32;
    let cy = cursor_y.floor() as i32;

    let sample = |px: i32, py: i32| -> RgbaColor {
        let sx = px - patch_x0;
        let sy = py - patch_y0;
        if sx < 0 || sy < 0 || sx >= patch_w || sy >= patch_h {
            return RgbaColor::rgb(14, 15, 18);
        }
        let idx = ((sy as usize) * (patch_w as usize) + (sx as usize)) * 4;
        if idx + 2 >= patch_bgrx.len() {
            return RgbaColor::rgb(14, 15, 18);
        }
        RgbaColor::rgb(patch_bgrx[idx + 2], patch_bgrx[idx + 1], patch_bgrx[idx])
    };

    let mut paint = Paint {
        anti_alias: false,
        ..Paint::default()
    };
    for ry in 0..ROWS {
        for rx in 0..COLS {
            let c = sample(cx + rx - COLS / 2, cy + ry - ROWS / 2);
            paint.set_color(to_skia(c));
            if let Some(r) =
                Rect::from_xywh(gx0 + rx as f32 * cell, gy0 + ry as f32 * cell, cell, cell)
            {
                pmut.fill_rect(r, &paint, Transform::identity(), None);
            }
        }
    }

    let grid_w = COLS as f32 * cell;
    let grid_h = ROWS as f32 * cell;
    stroke_rect(
        &mut pmut,
        gx0,
        gy0,
        grid_w,
        grid_h,
        1.0,
        RgbaColor::rgba(255, 255, 255, 40),
    );
    let cpx = gx0 + (COLS / 2) as f32 * cell;
    let cpy = gy0 + (ROWS / 2) as f32 * cell;
    stroke_rect(
        &mut pmut,
        cpx,
        cpy,
        cell,
        cell,
        2.2,
        RgbaColor::rgb(0, 0, 0),
    );
    stroke_rect(
        &mut pmut,
        cpx,
        cpy,
        cell,
        cell,
        1.3,
        RgbaColor::rgb(0xFF, 0x3B, 0x30),
    );

    let center_c = sample(cx, cy);
    let info_y = gy0 + grid_h + 9.0;
    fill_rounded_rect(&mut pmut, gx0, info_y, 14.0, 14.0, 4.0, center_c, None);
    stroke_rounded_rect(
        &mut pmut,
        gx0,
        info_y,
        14.0,
        14.0,
        4.0,
        1.0,
        RgbaColor::rgba(255, 255, 255, 90),
        None,
    );
    let hex = format!("#{:02X}{:02X}{:02X}", center_c.r, center_c.g, center_c.b);
    text.draw(
        &mut pmut,
        &hex,
        gx0 + 20.0,
        info_y + 1.0,
        11.5,
        RgbaColor::rgb(255, 255, 255),
        true,
    );
    let coords = format!("X:{cx}  Y:{cy}");
    text.draw(
        &mut pmut,
        &coords,
        gx0,
        info_y + 20.0,
        10.5,
        RgbaColor::rgba(255, 255, 255, 175),
        true,
    );

    Some((lx.round() as i32, ly.round() as i32, pm))
}

/// Renders the compact `W × H` (or window title) badge tile (`<30 KB`).
pub fn render_dimensions_tile(
    anchor: FRect,
    mon: &MonitorInfo,
    window_title: Option<&str>,
    text: &mut TextEngine,
) -> Option<(i32, i32, Pixmap)> {
    let w = anchor.w.round() as i32;
    let h = anchor.h.round() as i32;
    let label = match window_title {
        Some(t) if !t.is_empty() => {
            let mut title = t.to_string();
            if title.chars().count() > 36 {
                title = title.chars().take(35).collect::<String>() + "…";
            }
            format!("{title} · {w} × {h}")
        }
        _ => format!("{w} × {h}"),
    };

    let (tw, th) = text.measure(&label, 12.0, true);
    let pw = tw + 18.0;
    let ph = th + 10.0;
    let m = monitor_rect(mon);

    let mut top = anchor.top() - ph - 6.0;
    if top < m.top() + 8.0 {
        top = anchor.top() + 8.0;
    }
    let left = anchor
        .left()
        .clamp(m.left() + 8.0, (m.right() - pw - 8.0).max(m.left() + 8.0));

    let mut pm = Pixmap::new((pw.ceil() as u32).max(1) + 2, (ph.ceil() as u32).max(1) + 2)?;
    let mut pmut = pm.as_mut();
    fill_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        pw,
        ph,
        7.0,
        RgbaColor::rgba(20, 21, 25, 232),
        None,
    );
    stroke_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        pw,
        ph,
        7.0,
        1.0,
        RgbaColor::rgba(255, 255, 255, 42),
        None,
    );
    text.draw(
        &mut pmut,
        &label,
        9.0,
        4.5,
        12.0,
        RgbaColor::rgb(255, 255, 255),
        true,
    );

    Some((left.round() as i32, top.round() as i32, pm))
}

/// Renders the inline text editor tile (`<50 KB`).
pub fn render_inline_text_tile(
    tx: f32,
    ty: f32,
    buf: &str,
    color: RgbaColor,
    stroke: f32,
    caret_visible: bool,
    text: &mut TextEngine,
) -> Option<(i32, i32, Pixmap)> {
    let fs = Annotation::text_font_size(stroke);
    let placeholder = "Escribe… (Enter fija · Esc cancela)";
    let is_empty = buf.is_empty();
    let (tw, th) = if is_empty {
        text.measure(placeholder, 13.0, false)
    } else {
        text.measure(buf, fs, false)
    };
    let rw = (tw + 24.0).max(170.0);
    let rh = (th + 14.0).max(32.0);
    let rx = (tx - 8.0).round();
    let ry = (ty - 6.0).round();
    let dark_text = color.luminance() < 0.22;

    let mut pm = Pixmap::new((rw.ceil() as u32) + 4, (rh.ceil() as u32) + 6)?;
    let mut pmut = pm.as_mut();

    fill_rounded_rect(
        &mut pmut,
        0.0,
        3.0,
        rw,
        rh,
        8.0,
        RgbaColor::rgba(0, 0, 0, 110),
        None,
    );
    fill_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        rw,
        rh,
        8.0,
        if dark_text {
            RgbaColor::rgba(255, 255, 255, 244)
        } else {
            RgbaColor::rgba(20, 21, 25, 236)
        },
        None,
    );
    stroke_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        rw,
        rh,
        8.0,
        1.6,
        RgbaColor::rgb(0xFF, 0x3B, 0x30),
        None,
    );

    if is_empty {
        text.draw(
            &mut pmut,
            placeholder,
            8.0,
            8.0,
            13.0,
            RgbaColor::rgba(160, 165, 175, 190),
            false,
        );
    } else {
        text.draw(&mut pmut, buf, 8.0, 6.0, fs, color, false);
    }

    if caret_visible {
        let lines: Vec<&str> = buf.split('\n').collect();
        let last_line = lines.last().copied().unwrap_or("");
        let (lw, _) = text.measure(last_line, fs, false);
        let line_h = fs * 1.28;
        let cy = 6.0 + (lines.len().saturating_sub(1) as f32) * line_h;
        let cx = 8.0 + lw + 1.5;
        draw_line(
            &mut pmut,
            cx,
            cy,
            cx,
            cy + fs,
            2.0,
            RgbaColor::rgb(0xFF, 0x3B, 0x30),
        );
    }

    Some((rx as i32, ry as i32, pm))
}

/// Renders the floating contextual toolbar tile (`~150 KB`).
#[allow(clippy::too_many_arguments)]
pub fn render_toolbar_tile(
    sel: FRect,
    mon: &MonitorInfo,
    active_tool: Tool,
    active_color: RgbaColor,
    stroke_width: f32,
    can_undo: bool,
    can_redo: bool,
    has_selection: bool,
    hovered: Option<UiAction>,
    text: &mut TextEngine,
) -> Option<(i32, i32, Pixmap, Vec<HitButton>)> {
    let total_w = if has_selection {
        TOOLBAR_W + 34.0
    } else {
        TOOLBAR_W
    };
    let (bx, by) = place_floating_toolbar(sel, total_w, TOOLBAR_H, mon);
    let bx = bx.round();
    let by = by.round();

    let mut pm = Pixmap::new((total_w.ceil() as u32) + 4, (TOOLBAR_H.ceil() as u32) + 8)?;
    let mut pmut = pm.as_mut();
    let mut buttons = Vec::with_capacity(28);

    fill_rounded_rect(
        &mut pmut,
        0.0,
        6.0,
        total_w,
        TOOLBAR_H,
        13.0,
        RgbaColor::rgba(0, 0, 0, 130),
        None,
    );
    fill_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        total_w,
        TOOLBAR_H,
        13.0,
        RgbaColor::rgba(20, 21, 25, 240),
        None,
    );
    stroke_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        total_w,
        TOOLBAR_H,
        13.0,
        1.0,
        RgbaColor::rgba(255, 255, 255, 42),
        None,
    );

    let mut x = 8.0;
    let cy = TOOLBAR_H * 0.5;

    let tools = [
        (Tool::Select, "V"),
        (Tool::Arrow, "A"),
        (Tool::Rect, "R"),
        (Tool::Oval, "O"),
        (Tool::Step, "N"),
        (Tool::Text, "T"),
        (Tool::Highlighter, "H"),
        (Tool::Pen, "P"),
        (Tool::Blur, "B"),
    ];

    for (tool, key) in tools {
        let active = active_tool == tool;
        let is_hov = hovered == Some(UiAction::Tool(tool));
        if active {
            fill_rounded_rect(
                &mut pmut,
                x,
                6.0,
                34.0,
                34.0,
                8.0,
                RgbaColor::rgba(255, 59, 48, 56),
                None,
            );
            stroke_rounded_rect(
                &mut pmut,
                x,
                6.0,
                34.0,
                34.0,
                8.0,
                1.0,
                RgbaColor::rgba(255, 59, 48, 175),
                None,
            );
        } else if is_hov {
            fill_rounded_rect(
                &mut pmut,
                x,
                6.0,
                34.0,
                34.0,
                8.0,
                RgbaColor::rgba(255, 255, 255, 22),
                None,
            );
        }
        let fg = if active {
            RgbaColor::rgb(255, 105, 97)
        } else {
            RgbaColor::rgba(240, 240, 245, 230)
        };
        draw_tool_icon(&mut pmut, tool, x + 17.0, 22.0, fg, text);
        text.draw(
            &mut pmut,
            key,
            x + 25.5,
            29.5,
            8.5,
            if active {
                RgbaColor::rgb(255, 138, 128)
            } else {
                RgbaColor::rgba(255, 255, 255, 105)
            },
            true,
        );
        buttons.push(HitButton {
            rect: FRect::new(bx + x, by + 6.0, 34.0, 34.0),
            action: UiAction::Tool(tool),
        });
        x += 35.0;
    }

    draw_divider(&mut pmut, x + 4.0, cy);
    x += 12.0;

    for (idx, (c, _, _)) in PALETTE.iter().enumerate() {
        let selected = *c == active_color;
        let rad = if selected { 8.5 } else { 7.0 };
        fill_circle(&mut pmut, x + 11.0, cy, rad, *c);
        stroke_circle(
            &mut pmut,
            x + 11.0,
            cy,
            rad,
            if selected { 2.2 } else { 1.0 },
            if selected {
                RgbaColor::rgb(255, 255, 255)
            } else {
                RgbaColor::rgba(255, 255, 255, 95)
            },
        );
        buttons.push(HitButton {
            rect: FRect::new(bx + x, by + 8.0, 22.0, 30.0),
            action: UiAction::Color(idx),
        });
        x += 23.0;
    }

    draw_divider(&mut pmut, x + 5.0, cy);
    x += 13.0;

    fill_rounded_rect(
        &mut pmut,
        x,
        8.0,
        66.0,
        30.0,
        8.0,
        RgbaColor::rgba(255, 255, 255, 20),
        None,
    );
    text.draw(
        &mut pmut,
        "-",
        x + 7.0,
        15.0,
        14.0,
        RgbaColor::rgb(230, 230, 235),
        true,
    );
    let s_lbl = format!("{}", stroke_width.round() as i32);
    let (sw, _) = text.measure(&s_lbl, 12.0, true);
    text.draw(
        &mut pmut,
        &s_lbl,
        x + 33.0 - sw * 0.5,
        16.0,
        12.0,
        RgbaColor::rgb(255, 255, 255),
        true,
    );
    text.draw(
        &mut pmut,
        "+",
        x + 51.0,
        15.5,
        14.0,
        RgbaColor::rgb(230, 230, 235),
        true,
    );
    buttons.push(HitButton {
        rect: FRect::new(bx + x, by + 8.0, 21.0, 30.0),
        action: UiAction::StrokeDec,
    });
    buttons.push(HitButton {
        rect: FRect::new(bx + x + 45.0, by + 8.0, 21.0, 30.0),
        action: UiAction::StrokeInc,
    });
    x += 70.0;

    draw_divider(&mut pmut, x + 4.0, cy);
    x += 12.0;

    let undo_r = FRect::new(x, 7.0, 30.0, 32.0);
    draw_action_btn(
        &mut pmut,
        undo_r,
        hovered == Some(UiAction::Undo),
        can_undo,
        "↶",
        text,
    );
    buttons.push(HitButton {
        rect: undo_r.shift(bx, by),
        action: UiAction::Undo,
    });
    x += 31.0;

    let redo_r = FRect::new(x, 7.0, 30.0, 32.0);
    draw_action_btn(
        &mut pmut,
        redo_r,
        hovered == Some(UiAction::Redo),
        can_redo,
        "↷",
        text,
    );
    buttons.push(HitButton {
        rect: redo_r.shift(bx, by),
        action: UiAction::Redo,
    });
    x += 31.0;

    if has_selection {
        let del_r = FRect::new(x, 7.0, 30.0, 32.0);
        if hovered == Some(UiAction::DeleteSelected) {
            fill_rounded_rect(
                &mut pmut,
                del_r.x,
                del_r.y,
                del_r.w,
                del_r.h,
                8.0,
                RgbaColor::rgba(255, 59, 48, 45),
                None,
            );
        }
        text.draw(
            &mut pmut,
            "✕",
            del_r.x + 9.0,
            del_r.y + 8.0,
            14.0,
            RgbaColor::rgb(255, 105, 97),
            false,
        );
        buttons.push(HitButton {
            rect: del_r.shift(bx, by),
            action: UiAction::DeleteSelected,
        });
        x += 34.0;
    }

    draw_divider(&mut pmut, x + 4.0, cy);
    x += 12.0;

    let save_r = FRect::new(x, 7.0, 32.0, 32.0);
    if hovered == Some(UiAction::Save) {
        fill_rounded_rect(
            &mut pmut,
            save_r.x,
            save_r.y,
            save_r.w,
            save_r.h,
            8.0,
            RgbaColor::rgba(255, 255, 255, 22),
            None,
        );
    }
    draw_save_icon(
        &mut pmut,
        save_r.cx(),
        save_r.cy(),
        RgbaColor::rgb(235, 235, 240),
    );
    buttons.push(HitButton {
        rect: save_r.shift(bx, by),
        action: UiAction::Save,
    });
    x += 37.0;

    let copy_r = FRect::new(x, 7.0, 74.0, 32.0);
    fill_rounded_rect(
        &mut pmut,
        copy_r.x,
        copy_r.y,
        copy_r.w,
        copy_r.h,
        8.0,
        if hovered == Some(UiAction::Copy) {
            RgbaColor::rgb(0xFF, 0x52, 0x47)
        } else {
            RgbaColor::rgb(0xFF, 0x3B, 0x30)
        },
        None,
    );
    let (cw, _) = text.measure("Copiar", 12.5, false);
    text.draw(
        &mut pmut,
        "Copiar",
        copy_r.cx() - cw * 0.5,
        copy_r.y + 8.5,
        12.5,
        RgbaColor::rgb(255, 255, 255),
        false,
    );
    buttons.push(HitButton {
        rect: copy_r.shift(bx, by),
        action: UiAction::Copy,
    });
    x += 78.0;

    let close_r = FRect::new(x, 7.0, 28.0, 32.0);
    if hovered == Some(UiAction::Cancel) {
        fill_rounded_rect(
            &mut pmut,
            close_r.x,
            close_r.y,
            close_r.w,
            close_r.h,
            8.0,
            RgbaColor::rgba(255, 255, 255, 22),
            None,
        );
    }
    draw_line(
        &mut pmut,
        close_r.cx() - 5.0,
        close_r.cy() - 5.0,
        close_r.cx() + 5.0,
        close_r.cy() + 5.0,
        1.8,
        RgbaColor::rgba(225, 225, 230, 210),
    );
    draw_line(
        &mut pmut,
        close_r.cx() + 5.0,
        close_r.cy() - 5.0,
        close_r.cx() - 5.0,
        close_r.cy() + 5.0,
        1.8,
        RgbaColor::rgba(225, 225, 230, 210),
    );
    buttons.push(HitButton {
        rect: close_r.shift(bx, by),
        action: UiAction::Cancel,
    });

    Some((bx as i32, by as i32, pm, buttons))
}

/// Renders a crisp 12x12 circular resize handle tile (cached once at startup = 576 bytes!).
pub fn render_handle_tile() -> Option<Pixmap> {
    let mut pm = Pixmap::new(12, 12)?;
    let mut pmut = pm.as_mut();
    fill_circle(&mut pmut, 6.0, 6.0, 4.5, RgbaColor::rgb(255, 255, 255));
    stroke_circle(
        &mut pmut,
        6.0,
        6.0,
        4.5,
        1.5,
        RgbaColor::rgba(20, 21, 25, 220),
    );
    Some(pm)
}

/// Renders the toast pill tile (`<50 KB`).
pub fn render_toast_tile(
    mon: &MonitorInfo,
    msg: &str,
    is_err: bool,
    text: &mut TextEngine,
) -> Option<(i32, i32, Pixmap)> {
    let m = monitor_rect(mon);
    let (tw, th) = text.measure(msg, 13.0, false);
    let pw = tw + 30.0;
    let ph = th + 16.0;
    let px = (m.cx() - pw * 0.5).round();
    let py = (m.top() + 18.0).round();

    let mut pm = Pixmap::new((pw.ceil() as u32) + 4, (ph.ceil() as u32) + 6)?;
    let mut pmut = pm.as_mut();
    fill_rounded_rect(
        &mut pmut,
        0.0,
        4.0,
        pw,
        ph,
        10.0,
        RgbaColor::rgba(0, 0, 0, 120),
        None,
    );
    fill_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        pw,
        ph,
        10.0,
        if is_err {
            RgbaColor::rgba(185, 28, 28, 240)
        } else {
            RgbaColor::rgba(20, 21, 25, 240)
        },
        None,
    );
    stroke_rounded_rect(
        &mut pmut,
        0.0,
        0.0,
        pw,
        ph,
        10.0,
        1.0,
        if is_err {
            RgbaColor::rgba(252, 165, 165, 120)
        } else {
            RgbaColor::rgba(48, 209, 88, 120)
        },
        None,
    );
    text.draw(
        &mut pmut,
        msg,
        15.0,
        7.5,
        13.0,
        RgbaColor::rgb(255, 255, 255),
        false,
    );
    Some((px as i32, py as i32, pm))
}

/// Renders the final cropped screenshot + all annotations into packed RGBA8888 bytes
/// using ONLY the cropped BGRX pixels (`crop_bgrx` of size `crop_w × crop_h`, NOT the full screen!).
pub fn export_crop_with_annotations_rgba(
    crop_bgrx: &[u8],
    crop_x0: i32,
    crop_y0: i32,
    crop_w: u32,
    crop_h: u32,
    annotations: &[Annotation],
    text: &mut TextEngine,
) -> Result<Vec<u8>, String> {
    if crop_w == 0 || crop_h == 0 {
        return Err("Empty crop dimensions".into());
    }
    let expected = (crop_w as usize) * (crop_h as usize) * 4;
    if crop_bgrx.len() < expected {
        return Err("Crop BGRX buffer too small".into());
    }

    let mut pm = Pixmap::new(crop_w, crop_h)
        .ok_or_else(|| format!("Invalid export size {crop_w}x{crop_h}"))?;
    let dst = pm.data_mut();
    for (s, d) in crop_bgrx[..expected]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = 255;
    }

    let mut pmut = pm.as_mut();
    let ox = crop_x0 as f32;
    let oy = crop_y0 as f32;
    for ann in annotations {
        match &ann.kind {
            AnnotationKind::Blur { rect } => {
                draw_pixelate_patch(
                    &mut pmut,
                    *rect,
                    Annotation::blur_block_size(ann.stroke),
                    ox,
                    oy,
                    crop_bgrx,
                    crop_x0,
                    crop_y0,
                    crop_w,
                    crop_h,
                    None,
                );
            }
            _ => {
                draw_annotation(&mut pmut, ann, ox, oy, &[], 0, 0, true, None, text, false);
            }
        }
    }

    Ok(pm.take())
}

#[allow(clippy::too_many_arguments)]
fn draw_annotation(
    pm: &mut PixmapMut<'_>,
    ann: &Annotation,
    ox: f32,
    oy: f32,
    _raw_src: &[u8],
    _img_w: u32,
    _img_h: u32,
    _src_is_bgrx: bool,
    clip: Option<&Mask>,
    text: &mut TextEngine,
    selected: bool,
) {
    match &ann.kind {
        AnnotationKind::Blur { .. } => {}
        AnnotationKind::Highlighter { points } => {
            if !points.is_empty() {
                if let Some(path) = build_smooth_path(points, ox, oy) {
                    let mut c = ann.color;
                    c.a = 95;
                    stroke_path(
                        pm,
                        &path,
                        ann.stroke * 4.2 + 8.0,
                        c,
                        LineCap::Round,
                        LineJoin::Round,
                        clip,
                    );
                }
            }
        }
        AnnotationKind::Pen { points } => {
            if !points.is_empty() {
                if let Some(path) = build_smooth_path(points, ox, oy) {
                    stroke_path(
                        pm,
                        &path,
                        ann.stroke + 2.2,
                        halo_color(ann.color),
                        LineCap::Round,
                        LineJoin::Round,
                        clip,
                    );
                    stroke_path(
                        pm,
                        &path,
                        ann.stroke,
                        ann.color,
                        LineCap::Round,
                        LineJoin::Round,
                        clip,
                    );
                }
            }
        }
        AnnotationKind::Rect { rect } => {
            if let Some(path) = rounded_rect_path(rect.x - ox, rect.y - oy, rect.w, rect.h, 4.0) {
                stroke_path(
                    pm,
                    &path,
                    ann.stroke + 2.4,
                    halo_color(ann.color),
                    LineCap::Round,
                    LineJoin::Round,
                    clip,
                );
                stroke_path(
                    pm,
                    &path,
                    ann.stroke,
                    ann.color,
                    LineCap::Round,
                    LineJoin::Round,
                    clip,
                );
            }
        }
        AnnotationKind::Oval { rect } => {
            if let Some(r) = Rect::from_xywh(rect.x - ox, rect.y - oy, rect.w, rect.h) {
                if let Some(path) = PathBuilder::from_oval(r) {
                    stroke_path(
                        pm,
                        &path,
                        ann.stroke + 2.4,
                        halo_color(ann.color),
                        LineCap::Round,
                        LineJoin::Round,
                        clip,
                    );
                    stroke_path(
                        pm,
                        &path,
                        ann.stroke,
                        ann.color,
                        LineCap::Round,
                        LineJoin::Round,
                        clip,
                    );
                }
            }
        }
        AnnotationKind::Arrow { x0, y0, x1, y1 } => {
            draw_arrow(
                pm,
                *x0 - ox,
                *y0 - oy,
                *x1 - ox,
                *y1 - oy,
                ann.color,
                ann.stroke,
                clip,
            );
        }
        AnnotationKind::Step {
            x,
            y,
            target,
            number,
        } => {
            let r = Annotation::step_radius(ann.stroke);
            if let Some((tx, ty)) = *target {
                let dist = (tx - *x).hypot(ty - *y);
                if dist > r + 8.0 {
                    let ux = (tx - *x) / dist;
                    let uy = (ty - *y) / dist;
                    draw_arrow(
                        pm,
                        *x + ux * (r - 2.0) - ox,
                        *y + uy * (r - 2.0) - oy,
                        tx - ox,
                        ty - oy,
                        ann.color,
                        (ann.stroke * 0.85).max(2.8),
                        clip,
                    );
                }
            }
            let cx = *x - ox;
            let cy = *y - oy;
            fill_circle_clip(
                pm,
                cx,
                cy + 2.0,
                r + 1.5,
                RgbaColor::rgba(0, 0, 0, 100),
                clip,
            );
            fill_circle_clip(pm, cx, cy, r, ann.color, clip);
            let is_light = ann.color.luminance() > 0.65;
            stroke_circle_clip(
                pm,
                cx,
                cy,
                r,
                2.0,
                if is_light {
                    RgbaColor::rgba(17, 18, 22, 210)
                } else {
                    RgbaColor::rgba(255, 255, 255, 240)
                },
                clip,
            );
            let label = number.to_string();
            let fs = r * 1.18;
            let (tw, th) = text.measure(&label, fs, false);
            text.draw(
                pm,
                &label,
                cx - tw * 0.5,
                cy - th * 0.46,
                fs,
                if is_light {
                    RgbaColor::rgb(17, 18, 22)
                } else {
                    RgbaColor::rgb(255, 255, 255)
                },
                false,
            );
        }
        AnnotationKind::Text { x, y, text: s } => {
            if s.trim().is_empty() {
                return;
            }
            let fs = Annotation::text_font_size(ann.stroke);
            let (tw, th) = text.measure(s, fs, false);
            let rx = *x - ox - 8.0;
            let ry = *y - oy - 5.0;
            let rw = tw + 16.0;
            let rh = th + 10.0;
            let dark_text = ann.color.luminance() < 0.22;
            fill_rounded_rect(
                pm,
                rx,
                ry + 2.0,
                rw,
                rh,
                7.0,
                RgbaColor::rgba(0, 0, 0, 85),
                clip,
            );
            fill_rounded_rect(
                pm,
                rx,
                ry,
                rw,
                rh,
                7.0,
                if dark_text {
                    RgbaColor::rgba(255, 255, 255, 236)
                } else {
                    RgbaColor::rgba(20, 21, 25, 220)
                },
                clip,
            );
            stroke_rounded_rect(
                pm,
                rx,
                ry,
                rw,
                rh,
                7.0,
                1.0,
                if dark_text {
                    RgbaColor::rgba(0, 0, 0, 55)
                } else {
                    RgbaColor::rgba(255, 255, 255, 55)
                },
                clip,
            );
            text.draw(pm, s, *x - ox, *y - oy, fs, ann.color, false);
        }
    }

    if selected {
        let b = ann.bounds().inflate(3.0);
        stroke_rounded_rect(
            pm,
            b.x - ox,
            b.y - oy,
            b.w,
            b.h,
            6.0,
            3.0,
            RgbaColor::rgba(0, 0, 0, 200),
            clip,
        );
        stroke_rounded_rect(
            pm,
            b.x - ox,
            b.y - oy,
            b.w,
            b.h,
            6.0,
            1.6,
            RgbaColor::rgb(0x0A, 0x84, 0xFF),
            clip,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_pixelate_patch(
    pm: &mut PixmapMut<'_>,
    rect: FRect,
    block_size: usize,
    ox: f32,
    oy: f32,
    patch_bgrx: &[u8],
    patch_x0: i32,
    patch_y0: i32,
    patch_w: u32,
    patch_h: u32,
    clip: Option<&Mask>,
) {
    let pw = patch_w as i32;
    let ph = patch_h as i32;
    if pw <= 0 || ph <= 0 || patch_bgrx.len() < (patch_w as usize) * (patch_h as usize) * 4 {
        return;
    }
    let x0 = (rect.left().floor() as i32).clamp(patch_x0, patch_x0 + pw);
    let y0 = (rect.top().floor() as i32).clamp(patch_y0, patch_y0 + ph);
    let x1 = (rect.right().ceil() as i32).clamp(patch_x0, patch_x0 + pw);
    let y1 = (rect.bottom().ceil() as i32).clamp(patch_y0, patch_y0 + ph);
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let bs = (block_size as i32).clamp(6, 32);
    let mut paint = Paint {
        anti_alias: false,
        ..Paint::default()
    };

    let mut by = y0;
    while by < y1 {
        let bh = bs.min(y1 - by);
        let mut bx = x0;
        while bx < x1 {
            let bw = bs.min(x1 - bx);
            let mut r_sum = 0u32;
            let mut g_sum = 0u32;
            let mut b_sum = 0u32;
            let mut cnt = 0u32;
            let sx_step = (bw / 3).max(1);
            let sy_step = (bh / 3).max(1);
            let mut sy = by;
            while sy < by + bh {
                let row_base = ((sy - patch_y0) as usize) * (patch_w as usize) * 4;
                let mut sx = bx;
                while sx < bx + bw {
                    let idx = row_base + ((sx - patch_x0) as usize) * 4;
                    b_sum += patch_bgrx[idx] as u32;
                    g_sum += patch_bgrx[idx + 1] as u32;
                    r_sum += patch_bgrx[idx + 2] as u32;
                    cnt += 1;
                    sx += sx_step;
                }
                sy += sy_step;
            }
            if let Some(r_avg) = r_sum.checked_div(cnt) {
                paint.set_color(Color::from_rgba8(
                    r_avg as u8,
                    (g_sum / cnt) as u8,
                    (b_sum / cnt) as u8,
                    255,
                ));
                if let Some(r) = Rect::from_xywh(
                    bx as f32 - ox,
                    by as f32 - oy,
                    bw as f32 + 0.5,
                    bh as f32 + 0.5,
                ) {
                    pm.fill_rect(r, &paint, Transform::identity(), clip);
                }
            }
            bx += bs;
        }
        by += bs;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_arrow(
    pm: &mut PixmapMut<'_>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: RgbaColor,
    stroke: f32,
    clip: Option<&Mask>,
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let dist = dx.hypot(dy);
    if dist < 2.0 {
        return;
    }
    let ux = dx / dist;
    let uy = dy / dist;
    let px = -uy;
    let py = ux;

    let head_len = (dist * 0.55).min((stroke * 4.2).max(14.0));
    let head_w = head_len * 0.52;
    let base_x = x1 - ux * head_len;
    let base_y = y1 - uy * head_len;
    let shaft_x = x1 - ux * (head_len * 0.78);
    let shaft_y = y1 - uy * (head_len * 0.78);

    let start_h = (stroke * 0.36).max(1.2);
    let end_h = (stroke * 0.62).max(2.0);

    let mut pb = PathBuilder::new();
    pb.move_to(x0 + px * start_h, y0 + py * start_h);
    pb.line_to(shaft_x + px * end_h, shaft_y + py * end_h);
    pb.line_to(base_x + px * head_w, base_y + py * head_w);
    pb.line_to(x1, y1);
    pb.line_to(base_x - px * head_w, base_y - py * head_w);
    pb.line_to(shaft_x - px * end_h, shaft_y - py * end_h);
    pb.line_to(x0 - px * start_h, y0 - py * start_h);
    pb.close();

    if let Some(path) = pb.finish() {
        stroke_path(
            pm,
            &path,
            2.6,
            halo_color(color),
            LineCap::Round,
            LineJoin::Round,
            clip,
        );
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(to_skia(color));
        pm.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            clip,
        );
    }
}

fn draw_tool_icon(
    pm: &mut PixmapMut<'_>,
    tool: Tool,
    cx: f32,
    cy: f32,
    c: RgbaColor,
    text: &mut TextEngine,
) {
    match tool {
        Tool::Select => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.0, cy - 7.0);
            pb.line_to(cx - 5.0, cy + 6.0);
            pb.line_to(cx - 1.0, cy + 2.5);
            pb.line_to(cx + 3.0, cy + 7.0);
            pb.line_to(cx + 5.0, cy + 5.5);
            pb.line_to(cx + 1.0, cy + 1.0);
            pb.line_to(cx + 6.0, cy + 1.0);
            pb.close();
            if let Some(p) = pb.finish() {
                stroke_path(pm, &p, 1.4, c, LineCap::Round, LineJoin::Round, None);
            }
        }
        Tool::Arrow => {
            draw_line(pm, cx - 6.0, cy + 6.0, cx + 6.0, cy - 6.0, 2.0, c);
            draw_line(pm, cx + 6.0, cy - 6.0, cx - 1.0, cy - 6.0, 2.0, c);
            draw_line(pm, cx + 6.0, cy - 6.0, cx + 6.0, cy + 1.0, 2.0, c);
        }
        Tool::Rect => {
            stroke_rounded_rect(pm, cx - 7.0, cy - 5.5, 14.0, 11.0, 2.0, 1.8, c, None);
        }
        Tool::Oval => {
            stroke_circle(pm, cx, cy, 6.5, 1.8, c);
        }
        Tool::Step => {
            stroke_circle(pm, cx, cy, 7.2, 1.6, c);
            text.draw(pm, "1", cx - 3.2, cy - 6.0, 10.5, c, false);
        }
        Tool::Text => {
            text.draw(pm, "T", cx - 5.0, cy - 8.5, 15.0, c, false);
        }
        Tool::Highlighter => {
            let mut hc = c;
            hc.a = 150;
            draw_line(pm, cx - 6.0, cy + 4.0, cx + 6.0, cy - 4.0, 5.5, hc);
            draw_line(pm, cx - 7.0, cy + 6.0, cx + 5.0, cy + 6.0, 1.5, c);
        }
        Tool::Pen => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 7.0, cy + 5.0);
            pb.quad_to(cx - 2.0, cy - 7.0, cx + 1.0, cy);
            pb.quad_to(cx + 4.0, cy + 6.0, cx + 7.0, cy - 5.0);
            if let Some(p) = pb.finish() {
                stroke_path(pm, &p, 1.9, c, LineCap::Round, LineJoin::Round, None);
            }
        }
        Tool::Blur => {
            for ry in -1..=1 {
                for rx in -1..=1 {
                    let mut gc = c;
                    if (rx + ry) % 2 != 0 {
                        gc.a = 115;
                    }
                    let mut paint = Paint::default();
                    paint.set_color(to_skia(gc));
                    if let Some(r) = Rect::from_xywh(
                        cx + rx as f32 * 4.5 - 1.8,
                        cy + ry as f32 * 4.5 - 1.8,
                        3.6,
                        3.6,
                    ) {
                        pm.fill_rect(r, &paint, Transform::identity(), None);
                    }
                }
            }
        }
    }
}

fn draw_save_icon(pm: &mut PixmapMut<'_>, cx: f32, cy: f32, c: RgbaColor) {
    draw_line(pm, cx, cy - 6.5, cx, cy + 2.5, 1.8, c);
    draw_line(pm, cx - 4.0, cy - 1.0, cx, cy + 3.0, 1.8, c);
    draw_line(pm, cx + 4.0, cy - 1.0, cx, cy + 3.0, 1.8, c);
    draw_line(pm, cx - 6.0, cy + 6.0, cx + 6.0, cy + 6.0, 1.8, c);
}

fn draw_action_btn(
    pm: &mut PixmapMut<'_>,
    r: FRect,
    hovered: bool,
    enabled: bool,
    glyph: &str,
    text: &mut TextEngine,
) {
    if hovered && enabled {
        fill_rounded_rect(
            pm,
            r.x,
            r.y,
            r.w,
            r.h,
            8.0,
            RgbaColor::rgba(255, 255, 255, 22),
            None,
        );
    }
    let c = if enabled {
        RgbaColor::rgba(235, 235, 240, 230)
    } else {
        RgbaColor::rgba(255, 255, 255, 65)
    };
    text.draw(pm, glyph, r.x + 8.0, r.y + 6.0, 16.0, c, false);
}

fn draw_divider(pm: &mut PixmapMut<'_>, x: f32, cy: f32) {
    draw_line(
        pm,
        x,
        cy - 11.0,
        x,
        cy + 11.0,
        1.0,
        RgbaColor::rgba(255, 255, 255, 36),
    );
}

fn draw_line(pm: &mut PixmapMut<'_>, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, c: RgbaColor) {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    if let Some(p) = pb.finish() {
        stroke_path(pm, &p, w, c, LineCap::Round, LineJoin::Round, None);
    }
}

fn stroke_rect(pm: &mut PixmapMut<'_>, x: f32, y: f32, w: f32, h: f32, sw: f32, c: RgbaColor) {
    if let Some(r) = Rect::from_xywh(x, y, w, h) {
        let p = PathBuilder::from_rect(r);
        stroke_path(pm, &p, sw, c, LineCap::Butt, LineJoin::Miter, None);
    }
}

fn fill_circle(pm: &mut PixmapMut<'_>, cx: f32, cy: f32, r: f32, c: RgbaColor) {
    fill_circle_clip(pm, cx, cy, r, c, None);
}

fn fill_circle_clip(
    pm: &mut PixmapMut<'_>,
    cx: f32,
    cy: f32,
    r: f32,
    c: RgbaColor,
    clip: Option<&Mask>,
) {
    if let Some(p) = PathBuilder::from_circle(cx, cy, r) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(to_skia(c));
        pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), clip);
    }
}

fn stroke_circle(pm: &mut PixmapMut<'_>, cx: f32, cy: f32, r: f32, sw: f32, c: RgbaColor) {
    stroke_circle_clip(pm, cx, cy, r, sw, c, None);
}

fn stroke_circle_clip(
    pm: &mut PixmapMut<'_>,
    cx: f32,
    cy: f32,
    r: f32,
    sw: f32,
    c: RgbaColor,
    clip: Option<&Mask>,
) {
    if let Some(p) = PathBuilder::from_circle(cx, cy, r) {
        stroke_path(pm, &p, sw, c, LineCap::Round, LineJoin::Round, clip);
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rounded_rect(
    pm: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    c: RgbaColor,
    clip: Option<&Mask>,
) {
    if let Some(p) = rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(to_skia(c));
        pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), clip);
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_rounded_rect(
    pm: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    sw: f32,
    c: RgbaColor,
    clip: Option<&Mask>,
) {
    if let Some(p) = rounded_rect_path(x, y, w, h, r) {
        stroke_path(pm, &p, sw, c, LineCap::Round, LineJoin::Round, clip);
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn stroke_path(
    pm: &mut PixmapMut<'_>,
    path: &Path,
    width: f32,
    color: RgbaColor,
    cap: LineCap,
    join: LineJoin,
    clip: Option<&Mask>,
) {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(to_skia(color));
    let stroke = Stroke {
        width,
        line_cap: cap,
        line_join: join,
        ..Stroke::default()
    };
    pm.stroke_path(path, &paint, &stroke, Transform::identity(), clip);
}

fn build_smooth_path(pts: &[(f32, f32)], ox: f32, oy: f32) -> Option<Path> {
    if pts.is_empty() {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0 - ox, pts[0].1 - oy);
    if pts.len() == 1 {
        pb.line_to(pts[0].0 - ox + 0.1, pts[0].1 - oy + 0.1);
        return pb.finish();
    }
    for i in 1..pts.len() - 1 {
        let mx = (pts[i].0 + pts[i + 1].0) * 0.5 - ox;
        let my = (pts[i].1 + pts[i + 1].1) * 0.5 - oy;
        pb.quad_to(pts[i].0 - ox, pts[i].1 - oy, mx, my);
    }
    let last = pts[pts.len() - 1];
    pb.line_to(last.0 - ox, last.1 - oy);
    pb.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_crop_with_out_of_bounds_blur_and_annotations_succeeds() {
        let w = 50u32;
        let h = 40u32;
        let crop_bgrx = vec![120u8; (w * h * 4) as usize];
        let mut text = TextEngine::load().unwrap();
        let anns = vec![
            Annotation {
                id: 1,
                color: PALETTE[0].0,
                stroke: 4.0,
                kind: AnnotationKind::Blur {
                    rect: FRect::new(-10.0, -10.0, 120.0, 90.0),
                },
            },
            Annotation {
                id: 2,
                color: PALETTE[0].0,
                stroke: 4.0,
                kind: AnnotationKind::Arrow {
                    x0: 15.0,
                    y0: 15.0,
                    x1: 55.0,
                    y1: 45.0,
                },
            },
            Annotation {
                id: 3,
                color: PALETTE[1].0,
                stroke: 4.0,
                kind: AnnotationKind::Step {
                    x: 30.0,
                    y: 30.0,
                    target: None,
                    number: 1,
                },
            },
            Annotation {
                id: 4,
                color: PALETTE[4].0,
                stroke: 4.0,
                kind: AnnotationKind::Text {
                    x: 20.0,
                    y: 40.0,
                    text: "Señalización ñáé".into(),
                },
            },
        ];
        let rgba =
            export_crop_with_annotations_rgba(&crop_bgrx, 10, 10, w, h, &anns, &mut text).unwrap();
        assert_eq!(rgba.len(), (w * h * 4) as usize);
    }
}
