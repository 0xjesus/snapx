// SPDX-License-Identifier: MIT

use crate::types::{CaptureMeta, MonitorInfo, WindowInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Selecting,
    Annotating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    Region,
    Window,
    Fullscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Select,
    Arrow,
    Rect,
    Oval,
    Step,
    Text,
    Highlighter,
    Pen,
    Blur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl RgbaColor {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn luminance(self) -> f32 {
        (0.2126 * self.r as f32 + 0.7152 * self.g as f32 + 0.0722 * self.b as f32) / 255.0
    }
}

pub const PALETTE: [(RgbaColor, &str, char); 6] = [
    (RgbaColor::rgb(0xFF, 0x3B, 0x30), "Rojo", '1'),
    (RgbaColor::rgb(0xFF, 0xD6, 0x0A), "Amarillo", '2'),
    (RgbaColor::rgb(0x30, 0xD1, 0x58), "Verde", '3'),
    (RgbaColor::rgb(0x0A, 0x84, 0xFF), "Azul", '4'),
    (RgbaColor::rgb(0xFF, 0xFF, 0xFF), "Blanco", '5'),
    (RgbaColor::rgb(0x11, 0x12, 0x16), "Negro", '6'),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl FRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_points(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        let l = x0.min(x1);
        let t = y0.min(y1);
        let r = x0.max(x1);
        let b = y0.max(y1);
        Self {
            x: l,
            y: t,
            w: (r - l).max(0.0),
            h: (b - t).max(0.0),
        }
    }

    pub fn left(self) -> f32 {
        self.x
    }
    pub fn top(self) -> f32 {
        self.y
    }
    pub fn right(self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(self) -> f32 {
        self.y + self.h
    }
    pub fn cx(self) -> f32 {
        self.x + self.w * 0.5
    }
    pub fn cy(self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    pub fn inflate(self, d: f32) -> Self {
        Self {
            x: self.x - d,
            y: self.y - d,
            w: (self.w + d * 2.0).max(0.0),
            h: (self.h + d * 2.0).max(0.0),
        }
    }

    pub fn shift(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: self.w,
            h: self.h,
        }
    }

    pub fn union(self, other: Self) -> Self {
        if self.w <= 0.0 || self.h <= 0.0 {
            return other;
        }
        if other.w <= 0.0 || other.h <= 0.0 {
            return self;
        }
        let l = self.left().min(other.left());
        let t = self.top().min(other.top());
        let r = self.right().max(other.right());
        let b = self.bottom().max(other.bottom());
        Self::new(l, t, r - l, b - t)
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let l = self.left().max(other.left());
        let t = self.top().max(other.top());
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        if r > l && b > t {
            Some(Self::new(l, t, r - l, b - t))
        } else {
            None
        }
    }

    pub fn clamp_to_bounds(self, max_w: f32, max_h: f32) -> Self {
        let l = self.left().clamp(0.0, max_w);
        let t = self.top().clamp(0.0, max_h);
        let r = self.right().clamp(0.0, max_w);
        let b = self.bottom().clamp(0.0, max_h);
        Self::new(l, t, (r - l).max(0.0), (b - t).max(0.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    None,
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
    MoveSelection,
}

#[derive(Debug, Clone)]
pub enum AnnotationKind {
    Arrow {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    },
    Rect {
        rect: FRect,
    },
    Oval {
        rect: FRect,
    },
    Step {
        x: f32,
        y: f32,
        target: Option<(f32, f32)>,
        number: u32,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
    },
    Highlighter {
        points: Vec<(f32, f32)>,
    },
    Pen {
        points: Vec<(f32, f32)>,
    },
    Blur {
        rect: FRect,
    },
}

#[derive(Debug, Clone)]
pub struct Annotation {
    pub id: u64,
    pub color: RgbaColor,
    pub stroke: f32,
    pub kind: AnnotationKind,
}

impl Annotation {
    pub fn step_radius(stroke: f32) -> f32 {
        (13.0 + stroke * 1.1).clamp(14.0, 26.0)
    }

    pub fn text_font_size(stroke: f32) -> f32 {
        (15.0 + stroke * 1.8).clamp(15.0, 42.0)
    }

    pub fn blur_block_size(stroke: f32) -> usize {
        (stroke * 2.2 + 6.0).round().clamp(8.0, 28.0) as usize
    }

    pub fn bounds(&self) -> FRect {
        match &self.kind {
            AnnotationKind::Arrow { x0, y0, x1, y1 } => {
                FRect::from_points(*x0, *y0, *x1, *y1).inflate(self.stroke * 3.0 + 12.0)
            }
            AnnotationKind::Rect { rect } | AnnotationKind::Oval { rect } => {
                rect.inflate(self.stroke + 6.0)
            }
            AnnotationKind::Step { x, y, target, .. } => {
                let r = Self::step_radius(self.stroke) + 5.0;
                let base = FRect::new(*x - r, *y - r, r * 2.0, r * 2.0);
                if let Some((tx, ty)) = *target {
                    base.union(FRect::from_points(*x, *y, tx, ty).inflate(14.0))
                } else {
                    base
                }
            }
            AnnotationKind::Text { x, y, text } => {
                let fs = Self::text_font_size(self.stroke);
                let lines: Vec<&str> = text.split('\n').collect();
                let max_chars = lines
                    .iter()
                    .map(|l| l.chars().count())
                    .max()
                    .unwrap_or(1)
                    .max(1);
                let w = (max_chars as f32 * fs * 0.62 + 22.0).max(40.0);
                let h = (lines.len() as f32 * fs * 1.32 + 14.0).max(28.0);
                FRect::new(*x - 8.0, *y - 6.0, w, h)
            }
            AnnotationKind::Highlighter { points } => {
                points_bounds(points).inflate(self.stroke * 2.4 + 10.0)
            }
            AnnotationKind::Pen { points } => points_bounds(points).inflate(self.stroke + 8.0),
            AnnotationKind::Blur { rect } => *rect,
        }
    }

    pub fn hit_test(&self, px: f32, py: f32) -> bool {
        let tol = 12.0f32;
        match &self.kind {
            AnnotationKind::Arrow { x0, y0, x1, y1 } => {
                dist_to_segment(px, py, *x0, *y0, *x1, *y1) <= tol.max(self.stroke * 2.2)
            }
            AnnotationKind::Rect { rect } => {
                let t = tol.max(self.stroke + 4.0);
                if !rect.inflate(t).contains(px, py) {
                    return false;
                }
                let inner = rect.inflate(-t);
                if inner.w <= 0.0 || inner.h <= 0.0 {
                    return true;
                }
                !inner.contains(px, py)
            }
            AnnotationKind::Oval { rect } => {
                let rx = (rect.w * 0.5).max(1.0);
                let ry = (rect.h * 0.5).max(1.0);
                let dx = (px - rect.cx()) / rx;
                let dy = (py - rect.cy()) / ry;
                let d = (dx * dx + dy * dy).sqrt();
                let band = (tol.max(self.stroke + 4.0) / rx.min(ry)).max(0.18);
                (d - 1.0).abs() <= band
            }
            AnnotationKind::Step { x, y, target, .. } => {
                let r = Self::step_radius(self.stroke);
                if ((px - *x).hypot(py - *y)) <= r + 6.0 {
                    return true;
                }
                if let Some((tx, ty)) = *target {
                    return dist_to_segment(px, py, *x, *y, tx, ty) <= tol;
                }
                false
            }
            AnnotationKind::Text { .. } => self.bounds().inflate(4.0).contains(px, py),
            AnnotationKind::Highlighter { points } => {
                hit_polyline(px, py, points, tol.max(self.stroke * 2.2 + 6.0))
            }
            AnnotationKind::Pen { points } => {
                hit_polyline(px, py, points, tol.max(self.stroke * 2.0))
            }
            AnnotationKind::Blur { rect } => rect.inflate(4.0).contains(px, py),
        }
    }

    pub fn translated(&self, dx: f32, dy: f32) -> Self {
        let kind = match &self.kind {
            AnnotationKind::Arrow { x0, y0, x1, y1 } => AnnotationKind::Arrow {
                x0: x0 + dx,
                y0: y0 + dy,
                x1: x1 + dx,
                y1: y1 + dy,
            },
            AnnotationKind::Rect { rect } => AnnotationKind::Rect {
                rect: rect.shift(dx, dy),
            },
            AnnotationKind::Oval { rect } => AnnotationKind::Oval {
                rect: rect.shift(dx, dy),
            },
            AnnotationKind::Step {
                x,
                y,
                target,
                number,
            } => AnnotationKind::Step {
                x: x + dx,
                y: y + dy,
                target: target.map(|(tx, ty)| (tx + dx, ty + dy)),
                number: *number,
            },
            AnnotationKind::Text { x, y, text } => AnnotationKind::Text {
                x: x + dx,
                y: y + dy,
                text: text.clone(),
            },
            AnnotationKind::Highlighter { points } => AnnotationKind::Highlighter {
                points: points.iter().map(|(x, y)| (x + dx, y + dy)).collect(),
            },
            AnnotationKind::Pen { points } => AnnotationKind::Pen {
                points: points.iter().map(|(x, y)| (x + dx, y + dy)).collect(),
            },
            AnnotationKind::Blur { rect } => AnnotationKind::Blur {
                rect: rect.shift(dx, dy),
            },
        };
        Self {
            id: self.id,
            color: self.color,
            stroke: self.stroke,
            kind,
        }
    }
}

pub struct Document {
    pub items: Vec<Annotation>,
    undo_stack: Vec<Vec<Annotation>>,
    redo_stack: Vec<Vec<Annotation>>,
    next_id: u64,
    pub selected_id: Option<u64>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id: 1,
            selected_id: None,
        }
    }
}

impl Document {
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn next_step_number(&self) -> u32 {
        let mut max_n = 0;
        for a in &self.items {
            if let AnnotationKind::Step { number, .. } = a.kind {
                max_n = max_n.max(number);
            }
        }
        max_n + 1
    }

    fn push_undo(&mut self) {
        self.undo_stack.push(self.items.clone());
        if self.undo_stack.len() > 100 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn push_snapshot(&mut self, snap: Vec<Annotation>) {
        self.undo_stack.push(snap);
        if self.undo_stack.len() > 100 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn add(&mut self, ann: Annotation) {
        self.push_undo();
        self.items.push(ann);
    }

    pub fn hit_test_topmost(&self, px: f32, py: f32) -> Option<u64> {
        for a in self.items.iter().rev() {
            if a.hit_test(px, py) {
                return Some(a.id);
            }
        }
        None
    }

    pub fn update_selected_style(&mut self, color: Option<RgbaColor>, stroke: Option<f32>) {
        let Some(sel_id) = self.selected_id else {
            return;
        };
        if !self.items.iter().any(|a| a.id == sel_id) {
            return;
        }
        self.push_undo();
        for a in &mut self.items {
            if a.id == sel_id {
                if let Some(c) = color {
                    a.color = c;
                }
                if let Some(s) = stroke {
                    a.stroke = s;
                }
            }
        }
    }

    pub fn translate_selected_live(&mut self, dx: f32, dy: f32) {
        let Some(sel_id) = self.selected_id else {
            return;
        };
        for a in &mut self.items {
            if a.id == sel_id {
                *a = a.translated(dx, dy);
                break;
            }
        }
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(sel_id) = self.selected_id else {
            return false;
        };
        let before = self.items.len();
        if !self.items.iter().any(|a| a.id == sel_id) {
            self.selected_id = None;
            return false;
        }
        self.push_undo();
        self.items.retain(|a| a.id != sel_id);
        self.selected_id = None;
        self.items.len() != before
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack
            .push(std::mem::replace(&mut self.items, prev));
        if let Some(sel) = self.selected_id {
            if !self.items.iter().any(|a| a.id == sel) {
                self.selected_id = None;
            }
        }
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack
            .push(std::mem::replace(&mut self.items, next));
        if let Some(sel) = self.selected_id {
            if !self.items.iter().any(|a| a.id == sel) {
                self.selected_id = None;
            }
        }
        true
    }
}

pub fn monitor_rect(m: &MonitorInfo) -> FRect {
    FRect::new(m.x as f32, m.y as f32, m.width as f32, m.height as f32)
}

pub fn window_rect(w: &WindowInfo) -> FRect {
    FRect::new(w.x as f32, w.y as f32, w.width as f32, w.height as f32)
}

pub fn monitor_at(meta: &CaptureMeta, px: f32, py: f32) -> &MonitorInfo {
    for m in &meta.monitors {
        if monitor_rect(m).contains(px, py) {
            return m;
        }
    }
    let mut best = &meta.monitors[0];
    let mut best_d = f32::INFINITY;
    for m in &meta.monitors {
        let r = monitor_rect(m);
        let cx = px.clamp(r.left(), r.right());
        let cy = py.clamp(r.top(), r.bottom());
        let d = (cx - px) * (cx - px) + (cy - py) * (cy - py);
        if d < best_d {
            best_d = d;
            best = m;
        }
    }
    best
}

pub fn monitor_for_rect(meta: &CaptureMeta, rect: FRect) -> &MonitorInfo {
    let mut best = monitor_at(meta, rect.cx(), rect.cy());
    let mut best_area = -1.0f32;
    for m in &meta.monitors {
        if let Some(inter) = rect.intersect(monitor_rect(m)) {
            let area = inter.w * inter.h;
            if area > best_area {
                best_area = area;
                best = m;
            }
        }
    }
    best
}

pub fn window_at(meta: &CaptureMeta, px: f32, py: f32) -> Option<&WindowInfo> {
    meta.windows
        .iter()
        .find(|w| window_rect(w).contains(px, py))
}

/// Places a floating toolbar strictly inside `mon`, preferring below `anchor`,
/// then above `anchor`, then docked inside bottom of `mon`.
pub fn place_floating_toolbar(
    anchor: FRect,
    box_w: f32,
    box_h: f32,
    mon: &MonitorInfo,
) -> (f32, f32) {
    let m = monitor_rect(mon);
    let margin = 12.0;
    let gap = 12.0;
    let min_x = m.left() + margin;
    let max_x = (m.right() - box_w - margin).max(min_x);
    let min_y = m.top() + margin;
    let max_y = (m.bottom() - box_h - margin).max(min_y);

    let x = (anchor.cx() - box_w * 0.5).clamp(min_x, max_x);

    let below_y = anchor.bottom() + gap;
    if below_y + box_h + margin <= m.bottom() {
        return (x, below_y.clamp(min_y, max_y));
    }
    let above_y = anchor.top() - gap - box_h;
    if above_y >= m.top() + margin {
        return (x, above_y.clamp(min_y, max_y));
    }
    (x, max_y)
}

pub fn hit_test_resize_handle(sel: FRect, px: f32, py: f32) -> ResizeHandle {
    const HIT: f32 = 11.0;
    let near = |ax: f32, ay: f32| (px - ax).hypot(py - ay) <= HIT;
    if near(sel.left(), sel.top()) {
        return ResizeHandle::TopLeft;
    }
    if near(sel.right(), sel.top()) {
        return ResizeHandle::TopRight;
    }
    if near(sel.left(), sel.bottom()) {
        return ResizeHandle::BottomLeft;
    }
    if near(sel.right(), sel.bottom()) {
        return ResizeHandle::BottomRight;
    }
    if (py - sel.top()).abs() <= HIT && px > sel.left() + HIT && px < sel.right() - HIT {
        return ResizeHandle::Top;
    }
    if (py - sel.bottom()).abs() <= HIT && px > sel.left() + HIT && px < sel.right() - HIT {
        return ResizeHandle::Bottom;
    }
    if (px - sel.left()).abs() <= HIT && py > sel.top() + HIT && py < sel.bottom() - HIT {
        return ResizeHandle::Left;
    }
    if (px - sel.right()).abs() <= HIT && py > sel.top() + HIT && py < sel.bottom() - HIT {
        return ResizeHandle::Right;
    }
    ResizeHandle::None
}

pub fn apply_selection_resize(
    orig: FRect,
    handle: ResizeHandle,
    dx: f32,
    dy: f32,
    max_w: f32,
    max_h: f32,
) -> FRect {
    const MIN_DIM: f32 = 16.0;
    if handle == ResizeHandle::MoveSelection {
        let nx = (orig.x + dx).clamp(0.0, (max_w - orig.w).max(0.0));
        let ny = (orig.y + dy).clamp(0.0, (max_h - orig.h).max(0.0));
        return FRect::new(nx, ny, orig.w, orig.h);
    }
    let mut l = orig.left();
    let mut t = orig.top();
    let mut r = orig.right();
    let mut b = orig.bottom();

    if matches!(
        handle,
        ResizeHandle::Left | ResizeHandle::TopLeft | ResizeHandle::BottomLeft
    ) {
        l = (orig.left() + dx).clamp(0.0, orig.right() - MIN_DIM);
    }
    if matches!(
        handle,
        ResizeHandle::Right | ResizeHandle::TopRight | ResizeHandle::BottomRight
    ) {
        r = (orig.right() + dx).clamp(orig.left() + MIN_DIM, max_w);
    }
    if matches!(
        handle,
        ResizeHandle::Top | ResizeHandle::TopLeft | ResizeHandle::TopRight
    ) {
        t = (orig.top() + dy).clamp(0.0, orig.bottom() - MIN_DIM);
    }
    if matches!(
        handle,
        ResizeHandle::Bottom | ResizeHandle::BottomLeft | ResizeHandle::BottomRight
    ) {
        b = (orig.bottom() + dy).clamp(orig.top() + MIN_DIM, max_h);
    }
    FRect::new(l, t, r - l, b - t)
}

pub fn snap_angle_45(x0: f32, y0: f32, x1: f32, y1: f32) -> (f32, f32) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return (x1, y1);
    }
    let angle = dy.atan2(dx);
    let step = std::f32::consts::FRAC_PI_4;
    let snapped = (angle / step).round() * step;
    (x0 + snapped.cos() * len, y0 + snapped.sin() * len)
}

pub fn make_constrained_rect(x0: f32, y0: f32, x1: f32, y1: f32, square: bool) -> FRect {
    if !square {
        return FRect::from_points(x0, y0, x1, y1);
    }
    let dx = x1 - x0;
    let dy = y1 - y0;
    let side = dx.abs().max(dy.abs());
    let ex = x0 + if dx < 0.0 { -side } else { side };
    let ey = y0 + if dy < 0.0 { -side } else { side };
    FRect::from_points(x0, y0, ex, ey)
}

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let len_sq = abx * abx + aby * aby;
    if len_sq < 1e-6 {
        return (px - ax).hypot(py - ay);
    }
    let t = (((px - ax) * abx + (py - ay) * aby) / len_sq).clamp(0.0, 1.0);
    let proj_x = ax + t * abx;
    let proj_y = ay + t * aby;
    (px - proj_x).hypot(py - proj_y)
}

fn points_bounds(pts: &[(f32, f32)]) -> FRect {
    if pts.is_empty() {
        return FRect::new(0.0, 0.0, 0.0, 0.0);
    }
    let mut min_x = pts[0].0;
    let mut max_x = pts[0].0;
    let mut min_y = pts[0].1;
    let mut max_y = pts[0].1;
    for &(x, y) in pts {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    FRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
}

fn hit_polyline(px: f32, py: f32, pts: &[(f32, f32)], tol: f32) -> bool {
    if pts.is_empty() {
        return false;
    }
    if pts.len() == 1 {
        return (px - pts[0].0).hypot(py - pts[0].1) <= tol;
    }
    for w in pts.windows(2) {
        if dist_to_segment(px, py, w[0].0, w[0].1, w[1].0, w[1].1) <= tol {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_step_numbering_consistent_with_undo_redo_delete() {
        let mut doc = Document::default();
        assert_eq!(doc.next_step_number(), 1);

        let id1 = doc.alloc_id();
        doc.add(Annotation {
            id: id1,
            color: PALETTE[0].0,
            stroke: 4.0,
            kind: AnnotationKind::Step {
                x: 50.0,
                y: 50.0,
                target: None,
                number: doc.next_step_number(),
            },
        });
        assert_eq!(doc.next_step_number(), 2);

        let id2 = doc.alloc_id();
        doc.add(Annotation {
            id: id2,
            color: PALETTE[0].0,
            stroke: 4.0,
            kind: AnnotationKind::Step {
                x: 90.0,
                y: 90.0,
                target: None,
                number: doc.next_step_number(),
            },
        });
        assert_eq!(doc.next_step_number(), 3);

        assert!(doc.undo());
        assert_eq!(doc.next_step_number(), 2);
        assert!(doc.redo());
        assert_eq!(doc.next_step_number(), 3);

        doc.selected_id = Some(id2);
        assert!(doc.delete_selected());
        assert_eq!(doc.next_step_number(), 2);
    }

    #[test]
    fn toolbar_clamps_strictly_inside_asymmetric_monitor() {
        let hdmi = MonitorInfo {
            name: "HDMI-1-0".into(),
            x: 2560,
            y: 0,
            width: 1920,
            height: 1080,
            is_primary: true,
        };
        let (tx, ty) =
            place_floating_toolbar(FRect::new(4100.0, 960.0, 350.0, 110.0), 760.0, 46.0, &hdmi);
        assert!(tx >= 2560.0);
        assert!(tx + 760.0 <= 4480.0);
        assert!(ty >= 0.0);
        assert!(ty + 46.0 <= 1080.0);
    }
}
