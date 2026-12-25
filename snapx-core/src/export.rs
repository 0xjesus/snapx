// SPDX-License-Identifier: MIT

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Encodes packed RGBA8888 pixels into a fast, crisp PNG byte vector.
pub fn encode_png_rgba(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err(format!("Invalid PNG dimensions: {width}x{height}"));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "PNG dimension overflow".to_string())?;
    if rgba.len() != expected {
        return Err(format!(
            "RGBA buffer length mismatch: got {}, expected {} ({}x{}x4)",
            rgba.len(),
            expected,
            width,
            height
        ));
    }

    let mut out = Vec::with_capacity((expected / 4).max(1024));
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::FilterType::Sub);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG header error: {e}"))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| format!("PNG encode error: {e}"))?;
    }
    Ok(out)
}

/// Safely crops an RGBA buffer, clamping coordinates into the source image bounds.
pub fn crop_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) -> Result<(Vec<u8>, u32, u32), String> {
    if src_w == 0 || src_h == 0 || w == 0 || h == 0 {
        return Err("Crop source or target dimensions cannot be zero".into());
    }
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or("Source buffer overflow")?;
    if src.len() != expected {
        return Err("Source RGBA buffer length mismatch".into());
    }

    let x0 = x.clamp(0, src_w as i32) as u32;
    let y0 = y.clamp(0, src_h as i32) as u32;
    let x1 = x.saturating_add(w as i32).clamp(0, src_w as i32) as u32;
    let y1 = y.saturating_add(h as i32).clamp(0, src_h as i32) as u32;

    if x1 <= x0 || y1 <= y0 {
        return Err("Crop rectangle is outside image bounds".into());
    }

    let cw = x1 - x0;
    let ch = y1 - y0;
    let mut dst = vec![0u8; (cw as usize) * (ch as usize) * 4];
    let src_stride = (src_w as usize) * 4;
    let dst_stride = (cw as usize) * 4;
    let x_off = (x0 as usize) * 4;

    for row in 0..(ch as usize) {
        let s_start = (y0 as usize + row) * src_stride + x_off;
        let d_start = row * dst_stride;
        dst[d_start..d_start + dst_stride].copy_from_slice(&src[s_start..s_start + dst_stride]);
    }
    Ok((dst, cw, ch))
}

/// Resolves the default screenshot directory respecting `XDG_PICTURES_DIR`
/// (env var or `~/.config/user-dirs.dirs`), falling back to `~/Pictures/Screenshots`.
pub fn default_screenshots_dir() -> Result<PathBuf, String> {
    let home =
        std::env::var("HOME").map_err(|_| "HOME environment variable is not set".to_string())?;
    let home_path = PathBuf::from(&home);

    if let Ok(xdg_pic) = std::env::var("XDG_PICTURES_DIR") {
        let trimmed = xdg_pic.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed).join("Screenshots"));
        }
    }

    let user_dirs = home_path.join(".config").join("user-dirs.dirs");
    if let Ok(content) = fs::read_to_string(&user_dirs) {
        for line in content.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("XDG_PICTURES_DIR=") {
                let val = rest.trim().trim_matches('"');
                if !val.is_empty() {
                    let expanded = val.replace("$HOME", &home);
                    return Ok(PathBuf::from(expanded).join("Screenshots"));
                }
            }
        }
    }

    Ok(home_path.join("Pictures").join("Screenshots"))
}

fn local_timestamp_string() -> String {
    // SAFETY: `libc::time` and `libc::localtime_r` operate on stack-allocated pods.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return format!("{now}");
        }
        format!(
            "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

/// Saves PNG bytes into `dir_override` or `~/Pictures/Screenshots` with a timestamped
/// filename (`snapx-YYYY-MM-DD_HH-MM-SS.png`), avoiding collisions in the same second.
pub fn save_png_to_dir(png_bytes: &[u8], dir_override: Option<&Path>) -> Result<PathBuf, String> {
    let dir = match dir_override {
        Some(d) => d.to_path_buf(),
        None => default_screenshots_dir()?,
    };

    fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not create directory {}: {e}", dir.display()))?;

    let stamp = local_timestamp_string();
    save_png_with_stamp(png_bytes, &dir, &stamp)
}

pub fn save_png_with_stamp(png_bytes: &[u8], dir: &Path, stamp: &str) -> Result<PathBuf, String> {
    for suffix in 0..1000u32 {
        let filename = if suffix == 0 {
            format!("snapx-{stamp}.png")
        } else {
            format!("snapx-{stamp}-{suffix}.png")
        };
        let path = dir.join(filename);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(png_bytes)
                    .map_err(|e| format!("Failed writing {}: {e}", path.display()))?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Failed creating {}: {e}", path.display())),
        }
    }
    Err(format!(
        "Too many screenshots saved in the same second in {}",
        dir.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn encodes_and_validates_png_signature() {
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let png_bytes = encode_png_rgba(&rgba, 2, 2).unwrap();
        assert_eq!(&png_bytes[..8], b"\x89PNG\r\n\x1a\n");

        let decoder = png::Decoder::new(&png_bytes[..]);
        let mut reader = decoder.read_info().unwrap();
        assert_eq!(reader.info().width, 2);
        assert_eq!(reader.info().height, 2);
        let mut out = vec![0; reader.output_buffer_size()];
        reader.next_frame(&mut out).unwrap();
        assert_eq!(out, rgba);
    }

    #[test]
    fn rejects_zero_or_mismatched_rgba() {
        assert!(encode_png_rgba(&[], 0, 10).is_err());
        assert!(encode_png_rgba(&[0; 8], 2, 2).is_err());
    }

    #[test]
    fn crop_clamps_partially_out_of_bounds() {
        // 4x4 red pixels
        let src = vec![200u8; 4 * 4 * 4];
        let (cropped, cw, ch) = crop_rgba(&src, 4, 4, -2, -1, 4, 3).unwrap();
        assert_eq!((cw, ch), (2, 2));
        assert_eq!(cropped.len(), 2 * 2 * 4);
    }

    #[test]
    fn save_creates_missing_dir_and_handles_same_second_collision() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("Pictures").join("Screenshots");
        let png = encode_png_rgba(&[255, 0, 0, 255], 1, 1).unwrap();

        fs::create_dir_all(&nested).unwrap();
        let p1 = save_png_with_stamp(&png, &nested, "2026-12-24_14-00-00").unwrap();
        let p2 = save_png_with_stamp(&png, &nested, "2026-12-24_14-00-00").unwrap();
        assert_ne!(p1, p2);
        assert!(p1.ends_with("snapx-2026-12-24_14-00-00.png"));
        assert!(p2.ends_with("snapx-2026-12-24_14-00-00-1.png"));
    }

    #[test]
    fn save_returns_clear_error_on_readonly_dir() {
        if unsafe { libc::geteuid() } == 0 {
            return; // root ignores chmod 0555
        }
        let tmp = tempfile::tempdir().unwrap();
        let ro = tmp.path().join("readonly");
        fs::create_dir(&ro).unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
        let png = encode_png_rgba(&[255, 0, 0, 255], 1, 1).unwrap();
        let res = save_png_to_dir(&png, Some(&ro));
        // Restore permissions so tempdir cleanup succeeds
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(res.is_err());
    }
}
