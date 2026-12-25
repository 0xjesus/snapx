// SPDX-License-Identifier: MIT

use crate::ui_model::RgbaColor;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use std::fs::File;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::process::Command;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, PixmapMut, Transform};

/// Zero-heap read-only `MAP_SHARED` memory-mapped TTF file.
/// Consumes 0 bytes of private heap RAM; only touched glyph pages fault in (~40 KB).
struct MmapFont {
    ptr: *mut libc::c_void,
    len: usize,
}

impl MmapFont {
    fn try_open_path(path: &std::path::Path) -> Option<Self> {
        let file = File::open(path).ok()?;
        let len = file.metadata().ok()?.len() as usize;
        if len == 0 {
            return None;
        }
        // SAFETY: Read-only shared mapping of a valid open file with non-zero length.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return None;
        }
        // SAFETY: `ptr` is a valid read-only mapping of `len` bytes.
        let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
        if FontRef::new(slice).is_ok() {
            return Some(Self { ptr, len });
        }
        // SAFETY: Unmapping the mapping we just created.
        unsafe { libc::munmap(ptr, len) };
        None
    }

    fn open_system_font() -> Result<Self, String> {
        if let Ok(env_font) = std::env::var("SNAPX_FONT") {
            let p = PathBuf::from(env_font);
            if let Some(f) = Self::try_open_path(&p) {
                return Ok(f);
            }
        }

        // Fast zero-subprocess lookup covering Ubuntu, Debian, Arch, Fedora, openSUSE, Alpine
        const CANDIDATES: &[&str] = &[
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
            "/usr/share/fonts/liberation/LiberationSans-Bold.ttf",
            "/usr/share/fonts/liberation-sans/LiberationSans-Bold.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/google-noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
        ];

        for p in CANDIDATES {
            if let Some(f) = Self::try_open_path(std::path::Path::new(p)) {
                return Ok(f);
            }
        }

        // Distro-agnostic fallback via fontconfig (`fc-match`) for NixOS / custom setups
        if let Ok(out) = Command::new("fc-match")
            .args(["-f", "%{file}", "sans-serif:bold"])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    if let Some(f) = Self::try_open_path(std::path::Path::new(&s)) {
                        return Ok(f);
                    }
                }
            }
        }

        Err(
            "No system TrueType font found. Install DejaVu/Liberation/Noto fonts or set SNAPX_FONT=/path/to/font.ttf"
                .into(),
        )
    }

    #[inline]
    fn bytes(&self) -> &[u8] {
        // SAFETY: `self.ptr` remains mapped for the entire lifetime of `MmapFont`.
        unsafe { std::slice::from_raw_parts(self.ptr as *const u8, self.len) }
    }
}

impl Drop for MmapFont {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.ptr != libc::MAP_FAILED {
            // SAFETY: `self.ptr` was returned by `mmap` with length `self.len`.
            unsafe { libc::munmap(self.ptr, self.len) };
        }
    }
}

struct SkiaPen {
    pb: PathBuilder,
    tx: f32,
    ty: f32,
}

impl OutlinePen for SkiaPen {
    #[inline]
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(self.tx + x, self.ty - y);
    }
    #[inline]
    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(self.tx + x, self.ty - y);
    }
    #[inline]
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.pb
            .quad_to(self.tx + cx0, self.ty - cy0, self.tx + x, self.ty - y);
    }
    #[inline]
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.pb.cubic_to(
            self.tx + cx0,
            self.ty - cy0,
            self.tx + cx1,
            self.ty - cy1,
            self.tx + x,
            self.ty - y,
        );
    }
    #[inline]
    fn close(&mut self) {
        self.pb.close();
    }
}

/// Zero-cache, zero-heap-bloat vector text engine backed by read-only `mmap` + `skrifa`.
pub struct TextEngine {
    sans: MmapFont,
}

impl TextEngine {
    pub fn load() -> Result<Self, String> {
        let sans = MmapFont::open_system_font()?;
        Ok(Self { sans })
    }

    /// Measures single or multi-line UTF-8 text `(width, height)`.
    pub fn measure(&mut self, text: &str, px: f32, _mono: bool) -> (f32, f32) {
        let Ok(font) = FontRef::new(self.sans.bytes()) else {
            return (0.0, px);
        };
        let charmap = font.charmap();
        let glyph_metrics = font.glyph_metrics(Size::new(px), LocationRef::default());
        let line_h = px * 1.28;
        let mut max_w = 0.0f32;
        let mut lines = 0usize;

        for line in text.split('\n') {
            lines += 1;
            let mut w = 0.0f32;
            for ch in line.chars() {
                if let Some(gid) = charmap.map(ch) {
                    w += glyph_metrics.advance_width(gid).unwrap_or(px * 0.5);
                } else {
                    w += px * 0.5;
                }
            }
            if w > max_w {
                max_w = w;
            }
        }
        (max_w, (lines.max(1) as f32) * line_h)
    }

    /// Draws anti-aliased UTF-8 vector text directly into `pixmap` with 0 persistent heap cache.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        x: f32,
        y: f32,
        px: f32,
        color: RgbaColor,
        _mono: bool,
    ) {
        let Ok(font) = FontRef::new(self.sans.bytes()) else {
            return;
        };
        let size = Size::new(px);
        let loc = LocationRef::default();
        let charmap = font.charmap();
        let glyph_metrics = font.glyph_metrics(size, loc);
        let metrics = font.metrics(size, loc);
        let outlines = font.outline_glyphs();
        let line_h = px * 1.28;
        let ascent = metrics.ascent;

        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(Color::from_rgba8(color.r, color.g, color.b, color.a));

        for (li, line) in text.split('\n').enumerate() {
            let baseline_y = y + (li as f32) * line_h + ascent;
            let mut pen_x = x;

            for ch in line.chars() {
                let Some(gid) = charmap.map(ch) else {
                    pen_x += px * 0.5;
                    continue;
                };
                if let Some(glyph) = outlines.get(gid) {
                    let mut pen = SkiaPen {
                        pb: PathBuilder::new(),
                        tx: pen_x,
                        ty: baseline_y,
                    };
                    if glyph
                        .draw(DrawSettings::unhinted(size, loc), &mut pen)
                        .is_ok()
                    {
                        if let Some(path) = pen.pb.finish() {
                            pixmap.fill_path(
                                &path,
                                &paint,
                                FillRule::Winding,
                                Transform::identity(),
                                None,
                            );
                        }
                    }
                }
                pen_x += glyph_metrics.advance_width(gid).unwrap_or(px * 0.5);
            }
        }
    }
}
