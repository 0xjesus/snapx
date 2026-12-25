// SPDX-License-Identifier: MIT

use crate::clipboard::copy_png_persistent;
use crate::export::{encode_png_rgba, save_png_to_dir};
use crate::types::{CaptureMeta, MonitorInfo, WindowInfo};
use crate::ui_model::{
    apply_selection_resize, hit_test_resize_handle, make_constrained_rect, monitor_at,
    monitor_for_rect, monitor_rect, snap_angle_45, window_at, window_rect, Annotation,
    AnnotationKind, CaptureMode, Document, FRect, Phase, ResizeHandle, RgbaColor, Tool, PALETTE,
};
use crate::ui_render::{
    export_crop_with_annotations_rgba, render_annotation_tile, render_dimensions_tile,
    render_handle_tile, render_inline_text_tile, render_loupe_tile, render_mode_bar_tile,
    render_toast_tile, render_toolbar_tile, rgba_premul_to_bgra_inplace, HitButton, UiAction,
};
use crate::ui_text::TextEngine;
use crate::x11_capture::query_desktop_meta;
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;
use x11rb::connection::Connection;
use x11rb::protocol::render::{
    self, Color as RenderColor, CreatePictureAux, PictOp, PictType, Pictformat, Picture,
};
use x11rb::protocol::xproto::{
    self, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt, CreateGCAux,
    CreateWindowAux, Cursor, EventMask, Font, GrabMode, ImageFormat, InputFocus, KeyButMask,
    Pixmap as XPixmap, Rectangle, StackMode, SubwindowMode, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::CURRENT_TIME;

// Standard X11 cursor font glyph indices (cursorfont.h)
const XC_CROSSHAIR: u16 = 34;
const XC_FLEUR: u16 = 52;
const XC_HAND2: u16 = 60;
const XC_LEFT_PTR: u16 = 68;
const XC_SB_H_DOUBLE_ARROW: u16 = 108;
const XC_SB_V_DOUBLE_ARROW: u16 = 116;
const XC_TOP_LEFT_CORNER: u16 = 134;
const XC_TOP_RIGHT_CORNER: u16 = 136;
const XC_BOTTOM_LEFT_CORNER: u16 = 12;
const XC_BOTTOM_RIGHT_CORNER: u16 = 14;
const XC_XTERM: u16 = 152;

// X11 KeySyms
const XK_BACKSPACE: u32 = 0xff08;
const XK_RETURN: u32 = 0xff0d;
const XK_KP_ENTER: u32 = 0xff8d;
const XK_ESCAPE: u32 = 0xff1b;
const XK_DELETE: u32 = 0xffff;
const XK_SPACE: u32 = 0x0020;

const XK_DEAD_GRAVE: u32 = 0xfe50;
const XK_DEAD_ACUTE: u32 = 0xfe51;
const XK_DEAD_CIRCUMFLEX: u32 = 0xfe52;
const XK_DEAD_TILDE: u32 = 0xfe53;
const XK_DEAD_DIAERESIS: u32 = 0xfe57;

struct CursorSet {
    crosshair: Cursor,
    arrow: Cursor,
    hand: Cursor,
    move_cur: Cursor,
    text: Cursor,
    h_resize: Cursor,
    v_resize: Cursor,
    tl_resize: Cursor,
    tr_resize: Cursor,
    bl_resize: Cursor,
    br_resize: Cursor,
    current: Cursor,
}

impl CursorSet {
    fn load(conn: &RustConnection) -> Self {
        let font: Font = conn.generate_id().unwrap_or(0);
        let ok = font != 0 && conn.open_font(font, b"cursor").is_ok();
        let make = |glyph: u16| -> Cursor {
            if !ok {
                return 0;
            }
            let cid = conn.generate_id().unwrap_or(0);
            if cid != 0
                && conn
                    .create_glyph_cursor(
                        cid,
                        font,
                        font,
                        glyph,
                        glyph + 1,
                        0,
                        0,
                        0,
                        65535,
                        65535,
                        65535,
                    )
                    .is_ok()
            {
                cid
            } else {
                0
            }
        };
        let cs = Self {
            crosshair: make(XC_CROSSHAIR),
            arrow: make(XC_LEFT_PTR),
            hand: make(XC_HAND2),
            move_cur: make(XC_FLEUR),
            text: make(XC_XTERM),
            h_resize: make(XC_SB_H_DOUBLE_ARROW),
            v_resize: make(XC_SB_V_DOUBLE_ARROW),
            tl_resize: make(XC_TOP_LEFT_CORNER),
            tr_resize: make(XC_TOP_RIGHT_CORNER),
            bl_resize: make(XC_BOTTOM_LEFT_CORNER),
            br_resize: make(XC_BOTTOM_RIGHT_CORNER),
            current: 0,
        };
        if ok {
            let _ = conn.close_font(font);
        }
        cs
    }

    fn apply(&mut self, conn: &RustConnection, win: Window, cur: Cursor) {
        if cur != 0 && cur != self.current {
            self.current = cur;
            let _ =
                conn.change_window_attributes(win, &ChangeWindowAttributesAux::new().cursor(cur));
        }
    }
}

struct Keymap {
    min_keycode: u8,
    keysyms_per_keycode: usize,
    keysyms: Vec<u32>,
    pending_dead: Option<u32>,
}

impl Keymap {
    fn load(conn: &RustConnection) -> Self {
        let min_kc = conn.setup().min_keycode;
        let max_kc = conn.setup().max_keycode;
        let count = max_kc.saturating_sub(min_kc).saturating_add(1);
        if let Ok(Ok(rep)) = conn.get_keyboard_mapping(min_kc, count).map(|c| c.reply()) {
            return Self {
                min_keycode: min_kc,
                keysyms_per_keycode: (rep.keysyms_per_keycode as usize).max(1),
                keysyms: rep.keysyms,
                pending_dead: None,
            };
        }
        Self {
            min_keycode: min_kc,
            keysyms_per_keycode: 1,
            keysyms: Vec::new(),
            pending_dead: None,
        }
    }

    fn lookup(&self, keycode: u8, state: KeyButMask) -> u32 {
        if keycode < self.min_keycode || self.keysyms.is_empty() {
            return 0;
        }
        let idx_base = (keycode - self.min_keycode) as usize * self.keysyms_per_keycode;
        if idx_base >= self.keysyms.len() {
            return 0;
        }
        let shift = state.contains(KeyButMask::SHIFT);
        let caps = state.contains(KeyButMask::LOCK);
        let altgr = state.contains(KeyButMask::MOD5);

        let group_off = if altgr && self.keysyms_per_keycode >= 5 {
            4
        } else if altgr && self.keysyms_per_keycode >= 3 {
            2
        } else {
            0
        };
        let col = group_off + usize::from(shift);
        let mut sym = self
            .keysyms
            .get(idx_base + col)
            .copied()
            .filter(|&s| s != 0)
            .or_else(|| {
                self.keysyms
                    .get(idx_base + group_off)
                    .copied()
                    .filter(|&s| s != 0)
            })
            .or_else(|| self.keysyms.get(idx_base).copied())
            .unwrap_or(0);

        if caps && !altgr {
            if let Some(ch) = keysym_to_char(sym) {
                if ch.is_alphabetic() {
                    let toggled = if shift {
                        ch.to_lowercase().next().unwrap_or(ch)
                    } else {
                        ch.to_uppercase().next().unwrap_or(ch)
                    };
                    let u = toggled as u32;
                    sym = if u <= 0xff { u } else { 0x0100_0000 | u };
                }
            }
        }
        sym
    }

    fn lookup_unshifted(&self, keycode: u8) -> u32 {
        if keycode < self.min_keycode || self.keysyms.is_empty() {
            return 0;
        }
        let idx = (keycode - self.min_keycode) as usize * self.keysyms_per_keycode;
        self.keysyms.get(idx).copied().unwrap_or(0)
    }

    fn compose_char(&mut self, keysym: u32) -> Option<char> {
        match keysym {
            XK_DEAD_ACUTE | XK_DEAD_GRAVE | XK_DEAD_TILDE | XK_DEAD_CIRCUMFLEX
            | XK_DEAD_DIAERESIS => {
                self.pending_dead = Some(keysym);
                return None;
            }
            _ => {}
        }
        let ch = keysym_to_char(keysym)?;
        if let Some(dead) = self.pending_dead.take() {
            return Some(combine_dead_key(dead, ch).unwrap_or(ch));
        }
        Some(ch)
    }
}

fn keysym_to_char(sym: u32) -> Option<char> {
    if (0x0020..=0x00ff).contains(&sym) {
        return char::from_u32(sym);
    }
    if (0x0100_0000..=0x0110_ffff).contains(&sym) {
        return char::from_u32(sym & 0x00ff_ffff);
    }
    None
}

fn combine_dead_key(dead: u32, ch: char) -> Option<char> {
    match (dead, ch) {
        (XK_DEAD_ACUTE, 'a') => Some('á'),
        (XK_DEAD_ACUTE, 'e') => Some('é'),
        (XK_DEAD_ACUTE, 'i') => Some('í'),
        (XK_DEAD_ACUTE, 'o') => Some('ó'),
        (XK_DEAD_ACUTE, 'u') => Some('ú'),
        (XK_DEAD_ACUTE, 'A') => Some('Á'),
        (XK_DEAD_ACUTE, 'E') => Some('É'),
        (XK_DEAD_ACUTE, 'I') => Some('Í'),
        (XK_DEAD_ACUTE, 'O') => Some('Ó'),
        (XK_DEAD_ACUTE, 'U') => Some('Ú'),
        (XK_DEAD_ACUTE, ' ') => Some('´'),
        (XK_DEAD_TILDE, 'n') => Some('ñ'),
        (XK_DEAD_TILDE, 'N') => Some('Ñ'),
        (XK_DEAD_TILDE, 'a') => Some('ã'),
        (XK_DEAD_TILDE, 'o') => Some('õ'),
        (XK_DEAD_TILDE, ' ') => Some('~'),
        (XK_DEAD_DIAERESIS, 'u') => Some('ü'),
        (XK_DEAD_DIAERESIS, 'U') => Some('Ü'),
        (XK_DEAD_DIAERESIS, 'e') => Some('ë'),
        (XK_DEAD_DIAERESIS, 'i') => Some('ï'),
        (XK_DEAD_GRAVE, 'a') => Some('à'),
        (XK_DEAD_GRAVE, 'e') => Some('è'),
        (XK_DEAD_GRAVE, 'i') => Some('ì'),
        (XK_DEAD_GRAVE, 'o') => Some('ò'),
        (XK_DEAD_GRAVE, 'u') => Some('ù'),
        (XK_DEAD_CIRCUMFLEX, 'a') => Some('â'),
        (XK_DEAD_CIRCUMFLEX, 'e') => Some('ê'),
        (XK_DEAD_CIRCUMFLEX, 'i') => Some('î'),
        (XK_DEAD_CIRCUMFLEX, 'o') => Some('ô'),
        (XK_DEAD_CIRCUMFLEX, 'u') => Some('û'),
        _ => None,
    }
}

/// Finds XRender Picture formats for the root visual and standard 32-bit premultiplied ARGB.
fn find_render_formats(
    conn: &RustConnection,
    screen_num: usize,
    root_visual: u32,
) -> Result<(Pictformat, Pictformat), String> {
    let reply = render::query_pict_formats(conn)
        .map_err(|e| format!("XRender query_pict_formats: {e}"))?
        .reply()
        .map_err(|e| format!("XRender query_pict_formats reply: {e}"))?;

    let mut root_fmt = None;
    if let Some(scr) = reply.screens.get(screen_num) {
        'outer: for d in &scr.depths {
            for v in &d.visuals {
                if v.visual == root_visual {
                    root_fmt = Some(v.format);
                    break 'outer;
                }
            }
        }
    }

    let argb32_fmt = reply
        .formats
        .iter()
        .find(|f| {
            f.type_ == PictType::DIRECT
                && f.depth == 32
                && f.direct.alpha_shift == 24
                && f.direct.alpha_mask == 0xff
                && f.direct.red_shift == 16
                && f.direct.red_mask == 0xff
                && f.direct.green_shift == 8
                && f.direct.green_mask == 0xff
                && f.direct.blue_shift == 0
                && f.direct.blue_mask == 0xff
        })
        .map(|f| f.id);

    match (root_fmt, argb32_fmt) {
        (Some(r), Some(a)) => Ok((r, a)),
        _ => Err("XRender ARGB32/root pictformat not found".into()),
    }
}

/// Uploads a small `tiny_skia::Pixmap` (premultiplied RGBA) to X11 GPU and composites it
/// onto `back_pic` at `(dst_x, dst_y)` with hardware alpha blending (`PictOp::OVER`).
/// Uses chunked `put_image` rows so even large tiles never exceed X11 max request length,
/// and frees the temporary X11 Pixmap immediately (ZERO retained RAM!).
fn blit_tile_over(
    conn: &RustConnection,
    root: Window,
    back_pic: Picture,
    argb32_fmt: Pictformat,
    dst_x: i32,
    dst_y: i32,
    mut pm: Pixmap,
) {
    let tw = pm.width();
    let th = pm.height();
    if tw == 0 || th == 0 {
        return;
    }
    rgba_premul_to_bgra_inplace(pm.data_mut());

    let Ok(xpm) = conn.generate_id() else { return };
    let Ok(gc) = conn.generate_id() else { return };
    let Ok(pic) = conn.generate_id() else { return };

    if conn
        .create_pixmap(32, xpm, root, tw as u16, th as u16)
        .is_err()
    {
        return;
    }
    if conn.create_gc(gc, xpm, &CreateGCAux::new()).is_err() {
        let _ = conn.free_pixmap(xpm);
        return;
    }

    // Upload in safe strips (<= 128 KiB per request) so we never hit X11 max-request-size
    let row_bytes = (tw as usize) * 4;
    let max_rows = (131_072 / row_bytes.max(4)).max(1) as u32;
    let data = pm.data();
    let mut y = 0u32;
    while y < th {
        let h = max_rows.min(th - y);
        let start = (y as usize) * row_bytes;
        let end = ((y + h) as usize) * row_bytes;
        let _ = xproto::put_image(
            conn,
            ImageFormat::Z_PIXMAP,
            xpm,
            gc,
            tw as u16,
            h as u16,
            0,
            y as i16,
            0,
            32,
            &data[start..end],
        );
        y += h;
    }

    if render::create_picture(conn, pic, xpm, argb32_fmt, &CreatePictureAux::new()).is_ok() {
        let _ = render::composite(
            conn,
            PictOp::OVER,
            pic,
            x11rb::NONE,
            back_pic,
            0,
            0,
            0,
            0,
            dst_x as i16,
            dst_y as i16,
            tw as u16,
            th as u16,
        );
        let _ = render::free_picture(conn, pic);
    }
    let _ = conn.free_gc(gc);
    let _ = conn.free_pixmap(xpm);
}

/// Fetches a small sub-rectangle `(x0, y0, w, h)` in BGRX bytes from the GPU-resident `frozen_pixmap`.
#[allow(clippy::too_many_arguments)]
fn fetch_subrect_bgrx(
    conn: &RustConnection,
    frozen_pixmap: XPixmap,
    screen_w: u32,
    screen_h: u32,
    x0: i32,
    y0: i32,
    w: u32,
    h: u32,
) -> Option<(Vec<u8>, i32, i32, u32, u32)> {
    let cx0 = x0.clamp(0, screen_w as i32 - 1);
    let cy0 = y0.clamp(0, screen_h as i32 - 1);
    let cx1 = (x0 + w as i32).clamp(cx0 + 1, screen_w as i32);
    let cy1 = (y0 + h as i32).clamp(cy0 + 1, screen_h as i32);
    let rw = (cx1 - cx0) as u32;
    let rh = (cy1 - cy0) as u32;
    if rw == 0 || rh == 0 {
        return None;
    }

    let mut out = Vec::with_capacity((rw as usize) * (rh as usize) * 4);
    let strip_h: u32 = 256;
    let mut y = 0u32;
    while y < rh {
        let sh = strip_h.min(rh - y);
        let reply = xproto::get_image(
            conn,
            ImageFormat::Z_PIXMAP,
            frozen_pixmap,
            cx0 as i16,
            (cy0 + y as i32) as i16,
            rw as u16,
            sh as u16,
            !0u32,
        )
        .ok()?
        .reply()
        .ok()?;
        out.extend_from_slice(&reply.data);
        y += sh;
    }
    Some((out, cx0, cy0, rw, rh))
}

fn fill_rect_over(
    conn: &RustConnection,
    pic: Picture,
    color: RenderColor,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let _ = render::fill_rectangles(
        conn,
        PictOp::OVER,
        pic,
        color,
        &[Rectangle {
            x: x as i16,
            y: y as i16,
            width: w as u16,
            height: h as u16,
        }],
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_frame_gpu(
    conn: &RustConnection,
    root: Window,
    win: Window,
    gc: u32,
    frozen_pixmap: XPixmap,
    back_pixmap: XPixmap,
    back_pic: Picture,
    argb32_fmt: Pictformat,
    handle_pic: Option<Picture>,
    dirty: (i32, i32, i32, i32),
    meta: &CaptureMeta,
    phase: Phase,
    capture_mode: CaptureMode,
    cursor_x: f32,
    cursor_y: f32,
    active_mon: &MonitorInfo,
    selection: Option<FRect>,
    hovered_win: Option<&WindowInfo>,
    show_loupe: bool,
    active_tool: Tool,
    active_color: RgbaColor,
    stroke_width: f32,
    doc: &Document,
    draft: Option<&Annotation>,
    editing_text: Option<(f32, f32, &str)>,
    caret_visible: bool,
    toast: Option<(&str, bool)>,
    hovered_action: Option<UiAction>,
    text_engine: &mut TextEngine,
) -> Vec<HitButton> {
    let dx0 = dirty.0.clamp(0, meta.width as i32);
    let dy0 = dirty.1.clamp(0, meta.height as i32);
    let dx1 = (dirty.0 + dirty.2).clamp(0, meta.width as i32);
    let dy1 = (dirty.1 + dirty.3).clamp(0, meta.height as i32);
    let dw = (dx1 - dx0).max(0);
    let dh = (dy1 - dy0).max(0);
    if dw == 0 || dh == 0 {
        return Vec::new();
    }

    // 1. GPU copy original frozen pixels into back_pixmap (~0.1 ms, 0 bytes RAM!)
    let _ = conn.copy_area(
        frozen_pixmap,
        back_pixmap,
        gc,
        dx0 as i16,
        dy0 as i16,
        dx0 as i16,
        dy0 as i16,
        dw as u16,
        dh as u16,
    );

    let cutout = selection.or_else(|| {
        if phase == Phase::Selecting && capture_mode == CaptureMode::Window {
            hovered_win.map(window_rect)
        } else {
            None
        }
    });

    // 2. GPU dim everything outside cutout using at most 4 XRender rectangles (0 bytes RAM!)
    let dim_color = RenderColor {
        red: 0,
        green: 0,
        blue: 0,
        alpha: if phase == Phase::Selecting {
            0x4A00
        } else {
            0x7600
        },
    };
    if let Some(c) = cutout.filter(|c| c.w >= 2.0 && c.h >= 2.0) {
        let cx0 = (c.left().round() as i32).clamp(dx0, dx1);
        let cy0 = (c.top().round() as i32).clamp(dy0, dy1);
        let cx1 = (c.right().round() as i32).clamp(dx0, dx1);
        let cy1 = (c.bottom().round() as i32).clamp(dy0, dy1);
        let mut rects = Vec::with_capacity(4);
        if cy0 > dy0 {
            rects.push(Rectangle {
                x: dx0 as i16,
                y: dy0 as i16,
                width: dw as u16,
                height: (cy0 - dy0) as u16,
            });
        }
        if dy1 > cy1 {
            rects.push(Rectangle {
                x: dx0 as i16,
                y: cy1 as i16,
                width: dw as u16,
                height: (dy1 - cy1) as u16,
            });
        }
        if cy1 > cy0 {
            if cx0 > dx0 {
                rects.push(Rectangle {
                    x: dx0 as i16,
                    y: cy0 as i16,
                    width: (cx0 - dx0) as u16,
                    height: (cy1 - cy0) as u16,
                });
            }
            if dx1 > cx1 {
                rects.push(Rectangle {
                    x: cx1 as i16,
                    y: cy0 as i16,
                    width: (dx1 - cx1) as u16,
                    height: (cy1 - cy0) as u16,
                });
            }
        }
        if !rects.is_empty() {
            let _ = render::fill_rectangles(conn, PictOp::OVER, back_pic, dim_color, &rects);
        }
    } else {
        fill_rect_over(conn, back_pic, dim_color, dx0, dy0, dw, dh);
    }

    // 3. Draw committed + draft annotations as minimal tight GPU tiles (only their bounding boxes!)
    if let Some(sel) = selection.filter(|s| s.w >= 2.0 && s.h >= 2.0) {
        let mut draw_one = |ann: &Annotation, is_sel: bool| {
            let blur_patch = if let AnnotationKind::Blur { rect } = ann.kind {
                rect.intersect(sel).and_then(|r| {
                    fetch_subrect_bgrx(
                        conn,
                        frozen_pixmap,
                        meta.width,
                        meta.height,
                        r.left().floor() as i32,
                        r.top().floor() as i32,
                        (r.w.ceil() as u32).max(1),
                        (r.h.ceil() as u32).max(1),
                    )
                })
            } else {
                None
            };
            let patch_ref = blur_patch
                .as_ref()
                .map(|(b, x, y, w, h)| (b.as_slice(), *x, *y, *w, *h));
            if let Some((tx, ty, pm)) =
                render_annotation_tile(ann, sel, patch_ref, text_engine, is_sel)
            {
                blit_tile_over(conn, root, back_pic, argb32_fmt, tx, ty, pm);
            }
        };

        for ann in &doc.items {
            draw_one(ann, doc.selected_id == Some(ann.id));
        }
        if let Some(d) = draft {
            draw_one(d, false);
        }
    }

    // 4. Precision crosshair directly on GPU (0 bytes RAM!)
    if phase == Phase::Selecting && capture_mode == CaptureMode::Region && selection.is_none() {
        let m = monitor_rect(active_mon);
        let cx = cursor_x.round().clamp(m.left(), m.right() - 1.0) as i32;
        let cy = cursor_y.round().clamp(m.top(), m.bottom() - 1.0) as i32;
        let shadow = RenderColor {
            red: 0,
            green: 0,
            blue: 0,
            alpha: 0x6600,
        };
        let white = RenderColor {
            red: 0xD800,
            green: 0xD800,
            blue: 0xD800,
            alpha: 0xD800,
        };
        fill_rect_over(
            conn,
            back_pic,
            shadow,
            active_mon.x,
            cy - 1,
            active_mon.width as i32,
            3,
        );
        fill_rect_over(
            conn,
            back_pic,
            shadow,
            cx - 1,
            active_mon.y,
            3,
            active_mon.height as i32,
        );
        fill_rect_over(
            conn,
            back_pic,
            white,
            active_mon.x,
            cy,
            active_mon.width as i32,
            1,
        );
        fill_rect_over(
            conn,
            back_pic,
            white,
            cx,
            active_mon.y,
            1,
            active_mon.height as i32,
        );
    }

    // 5. Cutout frame + 8 cached resize handles directly on GPU
    if let Some(c) = cutout.filter(|c| c.w >= 2.0 && c.h >= 2.0) {
        let is_win = phase == Phase::Selecting && capture_mode == CaptureMode::Window;
        let x = c.left().round() as i32;
        let y = c.top().round() as i32;
        let cw = c.w.round() as i32;
        let ch = c.h.round() as i32;
        let outer = RenderColor {
            red: 0,
            green: 0,
            blue: 0,
            alpha: 0x9000,
        };
        let inner = if is_win {
            RenderColor {
                red: 0xFF00,
                green: 0x3B00,
                blue: 0x3000,
                alpha: 0xFFFF,
            }
        } else {
            RenderColor {
                red: 0xF400,
                green: 0xF400,
                blue: 0xF400,
                alpha: 0xF400,
            }
        };
        let t = if is_win { 2 } else { 1 };
        // Dark outer outline
        fill_rect_over(conn, back_pic, outer, x - 1, y - 1, cw + 2, t + 2);
        fill_rect_over(conn, back_pic, outer, x - 1, y + ch - t - 1, cw + 2, t + 2);
        fill_rect_over(conn, back_pic, outer, x - 1, y - 1, t + 2, ch + 2);
        fill_rect_over(conn, back_pic, outer, x + cw - t - 1, y - 1, t + 2, ch + 2);
        // Bright inner line
        fill_rect_over(conn, back_pic, inner, x, y, cw, t);
        fill_rect_over(conn, back_pic, inner, x, y + ch - t, cw, t);
        fill_rect_over(conn, back_pic, inner, x, y, t, ch);
        fill_rect_over(conn, back_pic, inner, x + cw - t, y, t, ch);

        if phase == Phase::Annotating && selection.is_some() {
            if let Some(hpic) = handle_pic {
                let pts = [
                    (c.left(), c.top()),
                    (c.cx(), c.top()),
                    (c.right(), c.top()),
                    (c.right(), c.cy()),
                    (c.right(), c.bottom()),
                    (c.cx(), c.bottom()),
                    (c.left(), c.bottom()),
                    (c.left(), c.cy()),
                ];
                for (hx, hy) in pts {
                    let _ = render::composite(
                        conn,
                        PictOp::OVER,
                        hpic,
                        x11rb::NONE,
                        back_pic,
                        0,
                        0,
                        0,
                        0,
                        (hx.round() as i32 - 6) as i16,
                        (hy.round() as i32 - 6) as i16,
                        12,
                        12,
                    );
                }
            }
        }
    }

    // 6. Dimensions pill
    if let Some(c) = cutout.filter(|c| c.w >= 4.0 && c.h >= 4.0) {
        let win_title = if phase == Phase::Selecting && capture_mode == CaptureMode::Window {
            hovered_win.map(|w| w.title.as_str())
        } else {
            None
        };
        if let Some((px, py, pm)) = render_dimensions_tile(c, active_mon, win_title, text_engine) {
            blit_tile_over(conn, root, back_pic, argb32_fmt, px, py, pm);
        }
    }

    // 7. Inline text editor
    if let Some((tx, ty, buf)) = editing_text {
        if let Some((px, py, pm)) = render_inline_text_tile(
            tx,
            ty,
            buf,
            active_color,
            stroke_width,
            caret_visible,
            text_engine,
        ) {
            blit_tile_over(conn, root, back_pic, argb32_fmt, px, py, pm);
        }
    }

    // 8. Mode bar + Loupe OR Floating Toolbar
    let mut buttons = Vec::new();
    if phase == Phase::Selecting {
        if let Some((px, py, pm, btns)) = render_mode_bar_tile(
            meta,
            active_mon,
            capture_mode,
            show_loupe,
            hovered_action,
            text_engine,
        ) {
            blit_tile_over(conn, root, back_pic, argb32_fmt, px, py, pm);
            buttons = btns;
        }
        if show_loupe && capture_mode == CaptureMode::Region {
            let cx = cursor_x.floor() as i32;
            let cy = cursor_y.floor() as i32;
            if let Some((patch, px0, py0, pw, ph)) = fetch_subrect_bgrx(
                conn,
                frozen_pixmap,
                meta.width,
                meta.height,
                cx - 6,
                cy - 5,
                13,
                11,
            ) {
                if let Some((lx, ly, pm)) = render_loupe_tile(
                    &patch,
                    px0,
                    py0,
                    pw as i32,
                    ph as i32,
                    cursor_x,
                    cursor_y,
                    active_mon,
                    text_engine,
                ) {
                    blit_tile_over(conn, root, back_pic, argb32_fmt, lx, ly, pm);
                }
            }
        }
    } else if let Some(sel) = selection {
        if let Some((px, py, pm, btns)) = render_toolbar_tile(
            sel,
            active_mon,
            active_tool,
            active_color,
            stroke_width,
            doc.can_undo(),
            doc.can_redo(),
            doc.selected_id.is_some(),
            hovered_action,
            text_engine,
        ) {
            blit_tile_over(conn, root, back_pic, argb32_fmt, px, py, pm);
            buttons = btns;
        }
    }

    // 9. Toast pill
    if let Some((msg, is_err)) = toast {
        if let Some((px, py, pm)) = render_toast_tile(active_mon, msg, is_err, text_engine) {
            blit_tile_over(conn, root, back_pic, argb32_fmt, px, py, pm);
        }
    }

    // 10. Single atomic server-side GPU blit back_pixmap -> win (ZERO FLICKER!)
    let _ = conn.copy_area(
        back_pixmap,
        win,
        gc,
        dx0 as i16,
        dy0 as i16,
        dx0 as i16,
        dy0 as i16,
        dw as u16,
        dh as u16,
    );
    let _ = conn.flush();

    buttons
}

/// Launches the ultra-low-RAM GPU-resident X11 + XRender fullscreen overlay (~4–6 MB RSS total!).
pub fn run_native_overlay(initial_mode: &str) -> Result<(), String> {
    let (conn, screen_num) = x11rb::connect(None).map_err(|e| {
        format!(
            "No se pudo conectar al servidor X11 (verifica que DISPLAY esté activo y sea sesión X11): {e}"
        )
    })?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let depth = screen.root_depth;
    let w = screen.width_in_pixels as u32;
    let h = screen.height_in_pixels as u32;

    let (root_fmt, argb32_fmt) = find_render_formats(&conn, screen_num, screen.root_visual)?;

    // 1. FREEZE ENTIRE VIRTUAL DESKTOP IN GPU VRAM (~1 ms, ZERO BYTES IN PROCESS RAM!)
    let frozen_pixmap: XPixmap = conn
        .generate_id()
        .map_err(|e| format!("generate_id: {e}"))?;
    let back_pixmap: XPixmap = conn
        .generate_id()
        .map_err(|e| format!("generate_id: {e}"))?;
    let gc_root = conn
        .generate_id()
        .map_err(|e| format!("generate_id: {e}"))?;
    let gc = conn
        .generate_id()
        .map_err(|e| format!("generate_id: {e}"))?;

    conn.create_pixmap(depth, frozen_pixmap, root, w as u16, h as u16)
        .map_err(|e| format!("create frozen_pixmap: {e}"))?;
    conn.create_gc(
        gc_root,
        root,
        &CreateGCAux::new().subwindow_mode(SubwindowMode::INCLUDE_INFERIORS),
    )
    .map_err(|e| format!("create gc_root: {e}"))?;
    conn.copy_area(root, frozen_pixmap, gc_root, 0, 0, 0, 0, w as u16, h as u16)
        .map_err(|e| format!("freeze copy_area: {e}"))?;
    let _ = conn.free_gc(gc_root);

    // Query monitors, windows, and pointer right after freeze
    let meta = query_desktop_meta(&conn, screen_num, initial_mode);

    // 2. Create override_redirect fullscreen overlay + offscreen GPU back buffer
    let win: Window = conn
        .generate_id()
        .map_err(|e| format!("generate_id: {e}"))?;
    let event_mask = EventMask::EXPOSURE
        | EventMask::KEY_PRESS
        | EventMask::KEY_RELEASE
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::POINTER_MOTION;

    conn.create_window(
        depth,
        win,
        root,
        meta.origin_x as i16,
        meta.origin_y as i16,
        w as u16,
        h as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixmap(x11rb::NONE)
            .override_redirect(1)
            .save_under(1)
            .event_mask(event_mask),
    )
    .map_err(|e| format!("create_window: {e}"))?;

    conn.create_pixmap(depth, back_pixmap, win, w as u16, h as u16)
        .map_err(|e| format!("create back_pixmap: {e}"))?;
    conn.create_gc(gc, win, &CreateGCAux::new())
        .map_err(|e| format!("create_gc: {e}"))?;

    let back_pic: Picture = conn
        .generate_id()
        .map_err(|e| format!("generate_id: {e}"))?;
    render::create_picture(
        &conn,
        back_pic,
        back_pixmap,
        root_fmt,
        &CreatePictureAux::new(),
    )
    .map_err(|e| format!("create back_pic: {e}"))?;

    // Upload tiny 12x12 cached resize handle picture once (576 bytes in GPU!)
    let mut handle_xpm: Option<XPixmap> = None;
    let mut handle_pic: Option<Picture> = None;
    if let Some(mut hpm) = render_handle_tile() {
        rgba_premul_to_bgra_inplace(hpm.data_mut());
        if let (Ok(xpm), Ok(hgc), Ok(pic)) =
            (conn.generate_id(), conn.generate_id(), conn.generate_id())
        {
            if conn.create_pixmap(32, xpm, root, 12, 12).is_ok()
                && conn.create_gc(hgc, xpm, &CreateGCAux::new()).is_ok()
            {
                let _ = xproto::put_image(
                    &conn,
                    ImageFormat::Z_PIXMAP,
                    xpm,
                    hgc,
                    12,
                    12,
                    0,
                    0,
                    0,
                    32,
                    hpm.data(),
                );
                let _ = conn.free_gc(hgc);
                if render::create_picture(&conn, pic, xpm, argb32_fmt, &CreatePictureAux::new())
                    .is_ok()
                {
                    handle_xpm = Some(xpm);
                    handle_pic = Some(pic);
                } else {
                    let _ = conn.free_pixmap(xpm);
                }
            }
        }
    }

    let mut cursors = CursorSet::load(&conn);
    let mut keymap = Keymap::load(&conn);
    let mut text_engine = TextEngine::load()?;

    // 3. Initial interaction state
    let mut cursor_x = meta.cursor_x as f32;
    let mut cursor_y = meta.cursor_y as f32;
    let mut capture_mode = match initial_mode {
        "window" => CaptureMode::Window,
        "fullscreen" => CaptureMode::Fullscreen,
        _ => CaptureMode::Region,
    };
    let mut phase = if capture_mode == CaptureMode::Fullscreen {
        Phase::Annotating
    } else {
        Phase::Selecting
    };
    let mut selection: Option<FRect> = if capture_mode == CaptureMode::Fullscreen {
        Some(monitor_rect(monitor_at(&meta, cursor_x, cursor_y)))
    } else {
        None
    };
    let mut selection_drag_origin: Option<(f32, f32)> = None;
    let mut show_loupe = true;
    let mut active_tool = Tool::Arrow;
    let mut active_color: RgbaColor = PALETTE[0].0;
    let mut stroke_width: f32 = 4.0;
    let mut doc = Document::default();
    let mut draft: Option<Annotation> = None;
    let mut draw_start: Option<(f32, f32)> = None;

    let mut active_handle = ResizeHandle::None;
    let mut resize_orig_rect: Option<FRect> = None;
    let mut resize_orig_ptr: Option<(f32, f32)> = None;
    let mut dragging_ann: Option<(u64, Vec<Annotation>, f32, f32)> = None;

    let mut editing_text: Option<(f32, f32, String)> = None;
    let mut space_down = false;
    let mut toast: Option<(String, bool, Instant)> = None;
    let mut hovered_action: Option<UiAction> = None;

    // 4. Map window & render frame 1 straight on GPU!
    conn.map_window(win)
        .map_err(|e| format!("map_window: {e}"))?;
    conn.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))
        .map_err(|e| format!("configure_window: {e}"))?;
    cursors.apply(&conn, win, cursors.crosshair);

    let init_mon = selection
        .map(|s| monitor_for_rect(&meta, s))
        .unwrap_or_else(|| monitor_at(&meta, cursor_x, cursor_y));
    let init_win = if phase == Phase::Selecting && capture_mode == CaptureMode::Window {
        window_at(&meta, cursor_x, cursor_y)
    } else {
        None
    };
    let mut buttons = draw_frame_gpu(
        &conn,
        root,
        win,
        gc,
        frozen_pixmap,
        back_pixmap,
        back_pic,
        argb32_fmt,
        handle_pic,
        (0, 0, w as i32, h as i32),
        &meta,
        phase,
        capture_mode,
        cursor_x,
        cursor_y,
        init_mon,
        selection,
        init_win,
        show_loupe,
        active_tool,
        active_color,
        stroke_width,
        &doc,
        None,
        None,
        true,
        None,
        None,
        &mut text_engine,
    );

    // Acquire keyboard grab cleanly
    for _ in 0..10 {
        let _ = conn.set_input_focus(InputFocus::POINTER_ROOT, win, CURRENT_TIME);
        if let Ok(Ok(rep)) = conn
            .grab_keyboard(true, win, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
            .map(|c| c.reply())
        {
            if rep.status == x11rb::protocol::xproto::GrabStatus::SUCCESS {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(6));
    }
    let _ = conn.flush();

    let mut dirty = false;
    let mut full_redraw = false;
    let mut last_present = Instant::now();
    let mut last_mon_idx: usize = meta
        .monitors
        .iter()
        .position(|m| monitor_rect(m).contains(cursor_x, cursor_y))
        .unwrap_or(0);
    let mut last_caret_flip = Instant::now();
    let mut caret_visible = true;
    let mut should_exit = false;

    while !should_exit {
        if let Some((_, _, exp)) = &toast {
            if Instant::now() >= *exp {
                toast = None;
                dirty = true;
            }
        }
        if editing_text.is_some() && last_caret_flip.elapsed() >= Duration::from_millis(500) {
            caret_visible = !caret_visible;
            last_caret_flip = Instant::now();
            dirty = true;
        }

        let wait_pace = dirty && last_present.elapsed() < Duration::from_millis(12);
        let first_event = if editing_text.is_some() || toast.is_some() || wait_pace {
            match conn
                .poll_for_event()
                .map_err(|e| format!("X11 event: {e}"))?
            {
                Some(ev) => Some(ev),
                None => {
                    if !dirty || wait_pace {
                        std::thread::sleep(Duration::from_millis(4));
                    }
                    None
                }
            }
        } else if !dirty {
            Some(
                conn.wait_for_event()
                    .map_err(|e| format!("X11 wait_for_event: {e}"))?,
            )
        } else {
            conn.poll_for_event()
                .map_err(|e| format!("X11 event: {e}"))?
        };

        let mut events = Vec::new();
        if let Some(ev) = first_event {
            events.push(ev);
        }
        while let Ok(Some(ev)) = conn.poll_for_event() {
            if matches!(ev, Event::MotionNotify(_))
                && matches!(events.last(), Some(Event::MotionNotify(_)))
            {
                *events.last_mut().unwrap() = ev;
            } else {
                events.push(ev);
            }
        }

        for ev in events {
            match ev {
                Event::Expose(e) => {
                    let _ = conn.copy_area(
                        back_pixmap,
                        win,
                        gc,
                        e.x as i16,
                        e.y as i16,
                        e.x as i16,
                        e.y as i16,
                        e.width,
                        e.height,
                    );
                    let _ = conn.flush();
                }
                Event::KeyRelease(kr) => {
                    if keymap.lookup_unshifted(kr.detail) == XK_SPACE {
                        space_down = false;
                    }
                }
                Event::KeyPress(kp) => {
                    let ctrl = kp.state.contains(KeyButMask::CONTROL);
                    let shift = kp.state.contains(KeyButMask::SHIFT);
                    let sym = keymap.lookup(kp.detail, kp.state);
                    let raw_sym = keymap.lookup_unshifted(kp.detail);

                    if raw_sym == XK_SPACE {
                        space_down = true;
                    }

                    if let Some((tx, ty, mut buf)) = editing_text.take() {
                        match sym {
                            XK_ESCAPE => {
                                keymap.pending_dead = None;
                                dirty = true;
                                continue;
                            }
                            XK_RETURN | XK_KP_ENTER if !shift || ctrl => {
                                keymap.pending_dead = None;
                                let trimmed = buf.trim_end();
                                if !trimmed.trim().is_empty() {
                                    let id = doc.alloc_id();
                                    doc.add(Annotation {
                                        id,
                                        color: active_color,
                                        stroke: stroke_width,
                                        kind: AnnotationKind::Text {
                                            x: tx,
                                            y: ty,
                                            text: trimmed.to_string(),
                                        },
                                    });
                                }
                                dirty = true;
                                continue;
                            }
                            XK_RETURN | XK_KP_ENTER => buf.push('\n'),
                            XK_BACKSPACE => {
                                keymap.pending_dead = None;
                                buf.pop();
                            }
                            _ if !ctrl => {
                                if let Some(ch) = keymap.compose_char(sym) {
                                    buf.push(ch);
                                }
                            }
                            _ => {}
                        }
                        caret_visible = true;
                        last_caret_flip = Instant::now();
                        editing_text = Some((tx, ty, buf));
                        dirty = true;
                        continue;
                    }

                    if sym == XK_ESCAPE {
                        if draft.is_some() {
                            draft = None;
                            draw_start = None;
                            dirty = true;
                            continue;
                        }
                        should_exit = true;
                        break;
                    }

                    if sym == XK_RETURN
                        || sym == XK_KP_ENTER
                        || (ctrl && (raw_sym == b'c' as u32 || raw_sym == b'C' as u32))
                    {
                        let crop = selection
                            .unwrap_or_else(|| monitor_rect(monitor_at(&meta, cursor_x, cursor_y)));
                        match do_copy_clipboard(
                            &conn,
                            frozen_pixmap,
                            w,
                            h,
                            crop,
                            &doc.items,
                            &mut text_engine,
                        ) {
                            Ok(()) => {
                                should_exit = true;
                                break;
                            }
                            Err(e) => {
                                toast = Some((
                                    format!("Error al copiar: {e}"),
                                    true,
                                    Instant::now() + Duration::from_secs(4),
                                ));
                                dirty = true;
                            }
                        }
                        continue;
                    }

                    if ctrl && (raw_sym == b's' as u32 || raw_sym == b'S' as u32) {
                        let crop = selection
                            .unwrap_or_else(|| monitor_rect(monitor_at(&meta, cursor_x, cursor_y)));
                        match do_save_png(
                            &conn,
                            frozen_pixmap,
                            w,
                            h,
                            crop,
                            &doc.items,
                            &mut text_engine,
                        ) {
                            Ok(fname) => {
                                toast = Some((
                                    format!("Guardado en ~/Pictures/Screenshots/{fname}"),
                                    false,
                                    Instant::now() + Duration::from_millis(2600),
                                ));
                            }
                            Err(e) => {
                                toast = Some((
                                    format!("Error al guardar: {e}"),
                                    true,
                                    Instant::now() + Duration::from_secs(4),
                                ));
                            }
                        }
                        dirty = true;
                        continue;
                    }

                    if ctrl && (raw_sym == b'z' as u32 || raw_sym == b'Z' as u32) {
                        if shift {
                            doc.redo();
                        } else {
                            doc.undo();
                        }
                        dirty = true;
                        continue;
                    }
                    if ctrl && (raw_sym == b'y' as u32 || raw_sym == b'Y' as u32) {
                        doc.redo();
                        dirty = true;
                        continue;
                    }

                    if !ctrl {
                        if phase == Phase::Selecting {
                            match raw_sym {
                                0x77 | 0x57 => {
                                    capture_mode = if capture_mode == CaptureMode::Window {
                                        CaptureMode::Region
                                    } else {
                                        CaptureMode::Window
                                    };
                                    full_redraw = true;
                                    dirty = true;
                                }
                                0x66 | 0x46 => {
                                    let rect = if shift {
                                        FRect::new(0.0, 0.0, w as f32, h as f32)
                                    } else {
                                        monitor_rect(monitor_at(&meta, cursor_x, cursor_y))
                                    };
                                    selection = Some(rect);
                                    phase = Phase::Annotating;
                                    active_tool = Tool::Arrow;
                                    full_redraw = true;
                                    dirty = true;
                                }
                                0x7a | 0x5a => {
                                    show_loupe = !show_loupe;
                                    dirty = true;
                                }
                                _ => {}
                            }
                        } else {
                            match raw_sym {
                                0x76 | 0x56 => active_tool = Tool::Select,
                                0x61 | 0x41 => active_tool = Tool::Arrow,
                                0x72 | 0x52 => active_tool = Tool::Rect,
                                0x6f | 0x4f => active_tool = Tool::Oval,
                                0x6e | 0x4e => active_tool = Tool::Step,
                                0x74 | 0x54 => active_tool = Tool::Text,
                                0x68 | 0x48 => active_tool = Tool::Highlighter,
                                0x70 | 0x50 => active_tool = Tool::Pen,
                                0x62 | 0x42 => active_tool = Tool::Blur,
                                0x5b => {
                                    stroke_width = (stroke_width - 1.0).clamp(2.0, 16.0);
                                    doc.update_selected_style(None, Some(stroke_width));
                                }
                                0x5d => {
                                    stroke_width = (stroke_width + 1.0).clamp(2.0, 16.0);
                                    doc.update_selected_style(None, Some(stroke_width));
                                }
                                XK_DELETE | XK_BACKSPACE => {
                                    doc.delete_selected();
                                }
                                0x31..=0x36 => {
                                    let idx = (raw_sym - 0x31) as usize;
                                    active_color = PALETTE[idx].0;
                                    doc.update_selected_style(Some(active_color), None);
                                }
                                _ => {}
                            }
                            dirty = true;
                        }
                    }
                }
                Event::MotionNotify(mn) => {
                    cursor_x = (mn.event_x as f32).clamp(0.0, w as f32);
                    cursor_y = (mn.event_y as f32).clamp(0.0, h as f32);
                    let shift = mn.state.contains(KeyButMask::SHIFT);

                    let new_hover = buttons
                        .iter()
                        .find(|b| b.rect.contains(cursor_x, cursor_y))
                        .map(|b| b.action);
                    let hover_changed = new_hover != hovered_action;
                    if hover_changed {
                        hovered_action = new_hover;
                    }

                    if phase == Phase::Selecting {
                        if let Some((ox, oy)) = selection_drag_origin {
                            selection = Some(
                                FRect::from_points(ox, oy, cursor_x, cursor_y)
                                    .clamp_to_bounds(w as f32, h as f32),
                            );
                        }
                        dirty = true;
                    } else if active_handle != ResizeHandle::None {
                        if let (Some(orig), Some((px0, py0))) = (resize_orig_rect, resize_orig_ptr)
                        {
                            selection = Some(apply_selection_resize(
                                orig,
                                active_handle,
                                cursor_x - px0,
                                cursor_y - py0,
                                w as f32,
                                h as f32,
                            ));
                            full_redraw = true;
                            dirty = true;
                        }
                    } else if let Some((_, _, ref mut lx, ref mut ly)) = dragging_ann {
                        let dx = cursor_x - *lx;
                        let dy = cursor_y - *ly;
                        *lx = cursor_x;
                        *ly = cursor_y;
                        doc.translate_selected_live(dx, dy);
                        dirty = true;
                    } else if let (Some(d), Some((sx, sy))) = (draft.as_mut(), draw_start) {
                        match &mut d.kind {
                            AnnotationKind::Arrow { x1, y1, .. } => {
                                let (ex, ey) = if shift {
                                    snap_angle_45(sx, sy, cursor_x, cursor_y)
                                } else {
                                    (cursor_x, cursor_y)
                                };
                                *x1 = ex;
                                *y1 = ey;
                            }
                            AnnotationKind::Rect { rect } | AnnotationKind::Oval { rect } => {
                                *rect = make_constrained_rect(sx, sy, cursor_x, cursor_y, shift);
                            }
                            AnnotationKind::Blur { rect } => {
                                *rect = FRect::from_points(sx, sy, cursor_x, cursor_y)
                                    .clamp_to_bounds(w as f32, h as f32);
                            }
                            AnnotationKind::Step { target, .. } => {
                                *target = if (cursor_x - sx).hypot(cursor_y - sy) >= 18.0 {
                                    Some((cursor_x, cursor_y))
                                } else {
                                    None
                                };
                            }
                            AnnotationKind::Highlighter { points }
                            | AnnotationKind::Pen { points } => {
                                if let Some(&(lx, ly)) = points.last() {
                                    if (cursor_x - lx).hypot(cursor_y - ly) >= 2.0 {
                                        points.push((cursor_x, cursor_y));
                                    }
                                }
                            }
                            AnnotationKind::Text { .. } => {}
                        }
                        dirty = true;
                    } else {
                        let desired = choose_cursor(
                            &cursors,
                            phase,
                            capture_mode,
                            active_tool,
                            hovered_action.is_some(),
                            selection,
                            &doc,
                            cursor_x,
                            cursor_y,
                        );
                        cursors.apply(&conn, win, desired);
                        if hover_changed {
                            dirty = true;
                        }
                    }

                    let cur_mon_idx = meta
                        .monitors
                        .iter()
                        .position(|m| monitor_rect(m).contains(cursor_x, cursor_y))
                        .unwrap_or(last_mon_idx);
                    if cur_mon_idx != last_mon_idx {
                        last_mon_idx = cur_mon_idx;
                        full_redraw = true;
                        dirty = true;
                    }
                }
                Event::ButtonPress(bp) => {
                    cursor_x = (bp.event_x as f32).clamp(0.0, w as f32);
                    cursor_y = (bp.event_y as f32).clamp(0.0, h as f32);

                    if bp.detail == 4 && phase == Phase::Annotating {
                        stroke_width = (stroke_width + 1.0).clamp(2.0, 16.0);
                        doc.update_selected_style(None, Some(stroke_width));
                        dirty = true;
                        continue;
                    }
                    if bp.detail == 5 && phase == Phase::Annotating {
                        stroke_width = (stroke_width - 1.0).clamp(2.0, 16.0);
                        doc.update_selected_style(None, Some(stroke_width));
                        dirty = true;
                        continue;
                    }
                    if bp.detail != 1 {
                        continue;
                    }

                    if let Some(hit) = buttons.iter().find(|b| b.rect.contains(cursor_x, cursor_y))
                    {
                        let act = hit.action;
                        commit_text_if_open(
                            &mut editing_text,
                            &mut doc,
                            active_color,
                            stroke_width,
                        );
                        match act {
                            UiAction::Tool(t) => active_tool = t,
                            UiAction::Color(i) => {
                                active_color = PALETTE[i].0;
                                doc.update_selected_style(Some(active_color), None);
                            }
                            UiAction::StrokeDec => {
                                stroke_width = (stroke_width - 1.0).clamp(2.0, 16.0);
                                doc.update_selected_style(None, Some(stroke_width));
                            }
                            UiAction::StrokeInc => {
                                stroke_width = (stroke_width + 1.0).clamp(2.0, 16.0);
                                doc.update_selected_style(None, Some(stroke_width));
                            }
                            UiAction::Undo => {
                                doc.undo();
                            }
                            UiAction::Redo => {
                                doc.redo();
                            }
                            UiAction::DeleteSelected => {
                                doc.delete_selected();
                            }
                            UiAction::Save => {
                                let crop = selection.unwrap_or_else(|| {
                                    monitor_rect(monitor_at(&meta, cursor_x, cursor_y))
                                });
                                match do_save_png(
                                    &conn,
                                    frozen_pixmap,
                                    w,
                                    h,
                                    crop,
                                    &doc.items,
                                    &mut text_engine,
                                ) {
                                    Ok(fname) => {
                                        toast = Some((
                                            format!("Guardado en ~/Pictures/Screenshots/{fname}"),
                                            false,
                                            Instant::now() + Duration::from_millis(2600),
                                        ));
                                    }
                                    Err(e) => {
                                        toast = Some((
                                            format!("Error al guardar: {e}"),
                                            true,
                                            Instant::now() + Duration::from_secs(4),
                                        ));
                                    }
                                }
                            }
                            UiAction::Copy => {
                                let crop = selection.unwrap_or_else(|| {
                                    monitor_rect(monitor_at(&meta, cursor_x, cursor_y))
                                });
                                match do_copy_clipboard(
                                    &conn,
                                    frozen_pixmap,
                                    w,
                                    h,
                                    crop,
                                    &doc.items,
                                    &mut text_engine,
                                ) {
                                    Ok(()) => {
                                        should_exit = true;
                                        break;
                                    }
                                    Err(e) => {
                                        toast = Some((
                                            format!("Error al copiar: {e}"),
                                            true,
                                            Instant::now() + Duration::from_secs(4),
                                        ));
                                    }
                                }
                            }
                            UiAction::Cancel => {
                                should_exit = true;
                                break;
                            }
                            UiAction::ModeRegion => {
                                capture_mode = CaptureMode::Region;
                                full_redraw = true;
                            }
                            UiAction::ModeWindow => {
                                capture_mode = CaptureMode::Window;
                                full_redraw = true;
                            }
                            UiAction::ModeMonitor => {
                                selection =
                                    Some(monitor_rect(monitor_at(&meta, cursor_x, cursor_y)));
                                phase = Phase::Annotating;
                                active_tool = Tool::Arrow;
                                full_redraw = true;
                            }
                            UiAction::ModeAll => {
                                selection = Some(FRect::new(0.0, 0.0, w as f32, h as f32));
                                phase = Phase::Annotating;
                                active_tool = Tool::Arrow;
                                full_redraw = true;
                            }
                            UiAction::ToggleLoupe => show_loupe = !show_loupe,
                        }
                        dirty = true;
                        continue;
                    }

                    if editing_text.is_some() {
                        commit_text_if_open(
                            &mut editing_text,
                            &mut doc,
                            active_color,
                            stroke_width,
                        );
                        dirty = true;
                        continue;
                    }

                    if phase == Phase::Selecting {
                        if capture_mode == CaptureMode::Window {
                            if let Some(win_info) = window_at(&meta, cursor_x, cursor_y) {
                                selection = Some(window_rect(win_info));
                                phase = Phase::Annotating;
                                active_tool = Tool::Arrow;
                                full_redraw = true;
                                dirty = true;
                                continue;
                            }
                        }
                        selection_drag_origin = Some((cursor_x, cursor_y));
                        selection = Some(FRect::new(cursor_x, cursor_y, 0.0, 0.0));
                        dirty = true;
                        continue;
                    }

                    if let Some(sel) = selection {
                        let handle = hit_test_resize_handle(sel, cursor_x, cursor_y);
                        if handle != ResizeHandle::None {
                            active_handle = handle;
                            resize_orig_rect = Some(sel);
                            resize_orig_ptr = Some((cursor_x, cursor_y));
                            continue;
                        }
                        if space_down && sel.contains(cursor_x, cursor_y) {
                            active_handle = ResizeHandle::MoveSelection;
                            resize_orig_rect = Some(sel);
                            resize_orig_ptr = Some((cursor_x, cursor_y));
                            continue;
                        }
                    }

                    if active_tool == Tool::Select {
                        if let Some(hit_id) = doc.hit_test_topmost(cursor_x, cursor_y) {
                            doc.selected_id = Some(hit_id);
                            dragging_ann = Some((hit_id, doc.items.clone(), cursor_x, cursor_y));
                        } else if let Some(sel) = selection {
                            doc.selected_id = None;
                            if sel.contains(cursor_x, cursor_y) {
                                active_handle = ResizeHandle::MoveSelection;
                                resize_orig_rect = Some(sel);
                                resize_orig_ptr = Some((cursor_x, cursor_y));
                            }
                        } else {
                            doc.selected_id = None;
                        }
                        dirty = true;
                        continue;
                    }

                    if active_tool == Tool::Text {
                        doc.selected_id = None;
                        editing_text = Some((cursor_x, cursor_y, String::new()));
                        caret_visible = true;
                        last_caret_flip = Instant::now();
                        dirty = true;
                        continue;
                    }

                    let id = doc.alloc_id();
                    doc.selected_id = None;
                    draw_start = Some((cursor_x, cursor_y));
                    let kind = match active_tool {
                        Tool::Arrow => AnnotationKind::Arrow {
                            x0: cursor_x,
                            y0: cursor_y,
                            x1: cursor_x,
                            y1: cursor_y,
                        },
                        Tool::Rect => AnnotationKind::Rect {
                            rect: FRect::new(cursor_x, cursor_y, 0.0, 0.0),
                        },
                        Tool::Oval => AnnotationKind::Oval {
                            rect: FRect::new(cursor_x, cursor_y, 0.0, 0.0),
                        },
                        Tool::Step => AnnotationKind::Step {
                            x: cursor_x,
                            y: cursor_y,
                            target: None,
                            number: doc.next_step_number(),
                        },
                        Tool::Highlighter => AnnotationKind::Highlighter {
                            points: vec![(cursor_x, cursor_y)],
                        },
                        Tool::Pen => AnnotationKind::Pen {
                            points: vec![(cursor_x, cursor_y)],
                        },
                        Tool::Blur => AnnotationKind::Blur {
                            rect: FRect::new(cursor_x, cursor_y, 0.0, 0.0),
                        },
                        Tool::Select | Tool::Text => unreachable!(),
                    };
                    draft = Some(Annotation {
                        id,
                        color: active_color,
                        stroke: stroke_width,
                        kind,
                    });
                    dirty = true;
                }
                Event::ButtonRelease(br) => {
                    if br.detail != 1 {
                        continue;
                    }
                    if phase == Phase::Selecting && selection_drag_origin.is_some() {
                        selection_drag_origin = None;
                        if let Some(sel) = selection {
                            if sel.w >= 6.0 && sel.h >= 6.0 {
                                phase = Phase::Annotating;
                                active_tool = Tool::Arrow;
                                full_redraw = true;
                            } else {
                                selection = None;
                            }
                        }
                        dirty = true;
                        continue;
                    }
                    if active_handle != ResizeHandle::None {
                        active_handle = ResizeHandle::None;
                        resize_orig_rect = None;
                        resize_orig_ptr = None;
                        dirty = true;
                        continue;
                    }
                    if let Some((_, snap, _, _)) = dragging_ann.take() {
                        doc.push_snapshot(snap);
                        dirty = true;
                        continue;
                    }
                    if let Some(d) = draft.take() {
                        draw_start = None;
                        let keep = match &d.kind {
                            AnnotationKind::Arrow { x0, y0, x1, y1 } => {
                                (x1 - x0).hypot(y1 - y0) >= 6.0
                            }
                            AnnotationKind::Rect { rect }
                            | AnnotationKind::Oval { rect }
                            | AnnotationKind::Blur { rect } => rect.w >= 4.0 && rect.h >= 4.0,
                            AnnotationKind::Step { .. }
                            | AnnotationKind::Highlighter { .. }
                            | AnnotationKind::Pen { .. } => true,
                            AnnotationKind::Text { text, .. } => !text.trim().is_empty(),
                        };
                        if keep {
                            doc.add(d);
                        }
                        dirty = true;
                    }
                }
                _ => {}
            }
        }

        if should_exit {
            break;
        }

        if dirty && last_present.elapsed() >= Duration::from_millis(12) {
            let active_mon = selection
                .map(|s| monitor_for_rect(&meta, s))
                .unwrap_or_else(|| monitor_at(&meta, cursor_x, cursor_y));
            let hovered_win = if phase == Phase::Selecting && capture_mode == CaptureMode::Window {
                window_at(&meta, cursor_x, cursor_y)
            } else {
                None
            };

            let dirty_box = if full_redraw
                || selection
                    .map(|s| {
                        let m = monitor_rect(active_mon);
                        s.left() < m.left()
                            || s.right() > m.right()
                            || s.top() < m.top()
                            || s.bottom() > m.bottom()
                    })
                    .unwrap_or(false)
            {
                (0, 0, w as i32, h as i32)
            } else {
                (
                    active_mon.x,
                    active_mon.y,
                    active_mon.width as i32,
                    active_mon.height as i32,
                )
            };

            buttons = draw_frame_gpu(
                &conn,
                root,
                win,
                gc,
                frozen_pixmap,
                back_pixmap,
                back_pic,
                argb32_fmt,
                handle_pic,
                dirty_box,
                &meta,
                phase,
                capture_mode,
                cursor_x,
                cursor_y,
                active_mon,
                selection,
                hovered_win,
                show_loupe,
                active_tool,
                active_color,
                stroke_width,
                &doc,
                draft.as_ref(),
                editing_text.as_ref().map(|(x, y, s)| (*x, *y, s.as_str())),
                caret_visible,
                toast.as_ref().map(|(m, e, _)| (m.as_str(), *e)),
                hovered_action,
                &mut text_engine,
            );

            let desired = choose_cursor(
                &cursors,
                phase,
                capture_mode,
                active_tool,
                hovered_action.is_some(),
                selection,
                &doc,
                cursor_x,
                cursor_y,
            );
            cursors.apply(&conn, win, desired);
            let _ = conn.flush();

            last_present = Instant::now();
            dirty = false;
            full_redraw = false;
        }
    }

    let _ = conn.ungrab_keyboard(CURRENT_TIME);
    if let Some(p) = handle_pic {
        let _ = render::free_picture(&conn, p);
    }
    if let Some(xpm) = handle_xpm {
        let _ = conn.free_pixmap(xpm);
    }
    let _ = render::free_picture(&conn, back_pic);
    let _ = conn.free_pixmap(back_pixmap);
    let _ = conn.free_pixmap(frozen_pixmap);
    let _ = conn.free_gc(gc);
    let _ = conn.destroy_window(win);
    let _ = conn.flush();
    Ok(())
}

fn commit_text_if_open(
    editing_text: &mut Option<(f32, f32, String)>,
    doc: &mut Document,
    color: RgbaColor,
    stroke: f32,
) {
    if let Some((tx, ty, buf)) = editing_text.take() {
        let trimmed = buf.trim_end();
        if !trimmed.trim().is_empty() {
            let id = doc.alloc_id();
            doc.add(Annotation {
                id,
                color,
                stroke,
                kind: AnnotationKind::Text {
                    x: tx,
                    y: ty,
                    text: trimmed.to_string(),
                },
            });
        }
    }
}

fn do_copy_clipboard(
    conn: &RustConnection,
    frozen_pixmap: XPixmap,
    w: u32,
    h: u32,
    crop: FRect,
    anns: &[Annotation],
    text: &mut TextEngine,
) -> Result<(), String> {
    let (crop_bgrx, cx0, cy0, cw, ch) = fetch_subrect_bgrx(
        conn,
        frozen_pixmap,
        w,
        h,
        crop.left().round() as i32,
        crop.top().round() as i32,
        (crop.w.round() as u32).max(1),
        (crop.h.round() as u32).max(1),
    )
    .ok_or("No se pudo extraer el recorte desde X11")?;
    let rgba = export_crop_with_annotations_rgba(&crop_bgrx, cx0, cy0, cw, ch, anns, text)?;
    let png = encode_png_rgba(&rgba, cw, ch)?;
    copy_png_persistent(&png, None)
}

fn do_save_png(
    conn: &RustConnection,
    frozen_pixmap: XPixmap,
    w: u32,
    h: u32,
    crop: FRect,
    anns: &[Annotation],
    text: &mut TextEngine,
) -> Result<String, String> {
    let (crop_bgrx, cx0, cy0, cw, ch) = fetch_subrect_bgrx(
        conn,
        frozen_pixmap,
        w,
        h,
        crop.left().round() as i32,
        crop.top().round() as i32,
        (crop.w.round() as u32).max(1),
        (crop.h.round() as u32).max(1),
    )
    .ok_or("No se pudo extraer el recorte desde X11")?;
    let rgba = export_crop_with_annotations_rgba(&crop_bgrx, cx0, cy0, cw, ch, anns, text)?;
    let png = encode_png_rgba(&rgba, cw, ch)?;
    let path = save_png_to_dir(&png, None)?;
    Ok(path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string()))
}

#[allow(clippy::too_many_arguments)]
fn choose_cursor(
    cs: &CursorSet,
    phase: Phase,
    mode: CaptureMode,
    tool: Tool,
    over_button: bool,
    selection: Option<FRect>,
    doc: &Document,
    x: f32,
    y: f32,
) -> Cursor {
    if over_button {
        return cs.hand;
    }
    if phase == Phase::Selecting {
        return if mode == CaptureMode::Window {
            cs.hand
        } else {
            cs.crosshair
        };
    }
    if let Some(sel) = selection {
        match hit_test_resize_handle(sel, x, y) {
            ResizeHandle::TopLeft => return cs.tl_resize,
            ResizeHandle::TopRight => return cs.tr_resize,
            ResizeHandle::BottomLeft => return cs.bl_resize,
            ResizeHandle::BottomRight => return cs.br_resize,
            ResizeHandle::Top | ResizeHandle::Bottom => return cs.v_resize,
            ResizeHandle::Left | ResizeHandle::Right => return cs.h_resize,
            ResizeHandle::MoveSelection => return cs.move_cur,
            ResizeHandle::None => {}
        }
    }
    match tool {
        Tool::Select => {
            if doc.hit_test_topmost(x, y).is_some() {
                cs.move_cur
            } else {
                cs.arrow
            }
        }
        Tool::Text => cs.text,
        _ => cs.crosshair,
    }
}
