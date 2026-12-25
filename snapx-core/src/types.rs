// SPDX-License-Identifier: MIT

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u32,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureMeta {
    pub width: u32,
    pub height: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub monitors: Vec<MonitorInfo>,
    pub windows: Vec<WindowInfo>,
    pub raw_path: String,
    pub capture_ms: u64,
    pub method: String,
    pub initial_mode: String,
}

/// Normalizes a list of monitors (which may have negative or positive offsets)
/// into a bounding box `(origin_x, origin_y, total_width, total_height)` and
/// monitor coordinates shifted so the top-left of the bounding box is `(0, 0)`.
pub fn normalize_monitors(
    raw_monitors: &[MonitorInfo],
    fallback_w: u32,
    fallback_h: u32,
) -> (i32, i32, u32, u32, Vec<MonitorInfo>) {
    if raw_monitors.is_empty() {
        let single = MonitorInfo {
            name: "Screen".to_string(),
            x: 0,
            y: 0,
            width: fallback_w,
            height: fallback_h,
            is_primary: true,
        };
        return (0, 0, fallback_w, fallback_h, vec![single]);
    }

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    for m in raw_monitors {
        if m.width == 0 || m.height == 0 {
            continue;
        }
        min_x = min_x.min(m.x);
        min_y = min_y.min(m.y);
        max_x = max_x.max(m.x.saturating_add(m.width as i32));
        max_y = max_y.max(m.y.saturating_add(m.height as i32));
    }

    if min_x == i32::MAX || max_x <= min_x || max_y <= min_y {
        let single = MonitorInfo {
            name: "Screen".to_string(),
            x: 0,
            y: 0,
            width: fallback_w,
            height: fallback_h,
            is_primary: true,
        };
        return (0, 0, fallback_w, fallback_h, vec![single]);
    }

    let total_w = (max_x - min_x) as u32;
    let total_h = (max_y - min_y) as u32;

    let normalized = raw_monitors
        .iter()
        .filter(|m| m.width > 0 && m.height > 0)
        .map(|m| MonitorInfo {
            name: m.name.clone(),
            x: m.x - min_x,
            y: m.y - min_y,
            width: m.width,
            height: m.height,
            is_primary: m.is_primary,
        })
        .collect();

    (min_x, min_y, total_w, total_h, normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_negative_monitor_offsets() {
        let raw = vec![
            MonitorInfo {
                name: "DP-Left".into(),
                x: -1920,
                y: -200,
                width: 1920,
                height: 1080,
                is_primary: false,
            },
            MonitorInfo {
                name: "HDMI-Main".into(),
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
                is_primary: true,
            },
        ];
        let (ox, oy, tw, th, norm) = normalize_monitors(&raw, 4480, 1640);
        assert_eq!((ox, oy), (-1920, -200));
        assert_eq!((tw, th), (4480, 1640));
        assert_eq!(norm[0].x, 0);
        assert_eq!(norm[0].y, 0);
        assert_eq!(norm[1].x, 1920);
        assert_eq!(norm[1].y, 200);
    }

    #[test]
    fn normalizes_asymmetric_dual_monitor() {
        let raw = vec![
            MonitorInfo {
                name: "HDMI-1-0".into(),
                x: 2560,
                y: 0,
                width: 1920,
                height: 1080,
                is_primary: true,
            },
            MonitorInfo {
                name: "eDP-1".into(),
                x: 0,
                y: 0,
                width: 2560,
                height: 1600,
                is_primary: false,
            },
        ];
        let (ox, oy, tw, th, norm) = normalize_monitors(&raw, 4480, 1600);
        assert_eq!((ox, oy, tw, th), (0, 0, 4480, 1600));
        assert_eq!(norm.len(), 2);
        assert_eq!(norm[0].x, 2560);
        assert_eq!(norm[1].x, 0);
    }

    #[test]
    fn empty_monitors_falls_back() {
        let (ox, oy, tw, th, norm) = normalize_monitors(&[], 1920, 1080);
        assert_eq!((ox, oy, tw, th), (0, 0, 1920, 1080));
        assert_eq!(norm.len(), 1);
        assert!(norm[0].is_primary);
    }
}
