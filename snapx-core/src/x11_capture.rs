// SPDX-License-Identifier: MIT

use crate::lock::{cleanup_stale_captures, shm_dir, write_private_file};
use crate::types::{normalize_monitors, CaptureMeta, MonitorInfo, WindowInfo};
use std::path::PathBuf;
use std::time::Instant;
use x11rb::connection::Connection;
use x11rb::protocol::randr;
use x11rb::protocol::shm;
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ConnectionExt, ImageFormat, MapState, Visualtype, Window,
};
use x11rb::rust_connection::RustConnection;

pub struct CapturedScreen {
    pub rgba: Vec<u8>,
    pub meta: CaptureMeta,
}

/// Zero-swizzle native X11 32-bit BGRX framebuffer capture for ultra-fast display.
pub struct CapturedBgrx {
    pub bgrx: Vec<u8>,
    pub meta: CaptureMeta,
}

#[derive(Debug, Clone, Copy)]
pub struct PixelFormat {
    pub bpp: u8,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
}

impl PixelFormat {
    /// Converts raw X11 ZPixmap bytes (little-endian host) to RGBA8888.
    pub fn convert_to_rgba(&self, src: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
        let px_count = (width as usize)
            .checked_mul(height as usize)
            .ok_or("Pixel count overflow")?;
        let bytes_per_pixel = (self.bpp / 8) as usize;
        if bytes_per_pixel != 4 && bytes_per_pixel != 3 {
            return Err(format!("Unsupported X11 bits_per_pixel: {}", self.bpp));
        }
        let needed = px_count
            .checked_mul(bytes_per_pixel)
            .ok_or("Source buffer size overflow")?;
        if src.len() < needed {
            return Err(format!(
                "X11 image buffer too small: got {}, need {needed}",
                src.len()
            ));
        }

        let mut dst = vec![0u8; px_count * 4];

        // Fast path: standard X11 32-bit BGRX/BGRA (R=0x00FF0000, G=0x0000FF00, B=0x000000FF)
        if bytes_per_pixel == 4
            && self.red_mask == 0x00ff_0000
            && self.green_mask == 0x0000_ff00
            && self.blue_mask == 0x0000_00ff
        {
            for (s, d) in src[..needed]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                d[0] = s[2]; // R
                d[1] = s[1]; // G
                d[2] = s[0]; // B
                d[3] = 255; // Opaque screen capture
            }
            return Ok(dst);
        }

        // Fast path: RGBX 32-bit
        if bytes_per_pixel == 4
            && self.red_mask == 0x0000_00ff
            && self.green_mask == 0x0000_ff00
            && self.blue_mask == 0x00ff_0000
        {
            for (s, d) in src[..needed]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
            return Ok(dst);
        }

        // General mask path (handles 24bpp or arbitrary channel masks)
        let r_shift = self.red_mask.trailing_zeros();
        let g_shift = self.green_mask.trailing_zeros();
        let b_shift = self.blue_mask.trailing_zeros();
        let r_max = (self.red_mask >> r_shift).max(1);
        let g_max = (self.green_mask >> g_shift).max(1);
        let b_max = (self.blue_mask >> b_shift).max(1);

        for (s, d) in src[..needed]
            .chunks_exact(bytes_per_pixel)
            .zip(dst.as_chunks_mut::<4>().0.iter_mut())
        {
            let pixel = if bytes_per_pixel == 4 {
                u32::from_le_bytes([s[0], s[1], s[2], s[3]])
            } else {
                u32::from_le_bytes([s[0], s[1], s[2], 0])
            };
            let r = ((pixel & self.red_mask) >> r_shift) * 255 / r_max;
            let g = ((pixel & self.green_mask) >> g_shift) * 255 / g_max;
            let b = ((pixel & self.blue_mask) >> b_shift) * 255 / b_max;
            d[0] = r as u8;
            d[1] = g as u8;
            d[2] = b as u8;
            d[3] = 255;
        }
        Ok(dst)
    }
}

struct ShmGuard {
    shmid: i32,
    addr: *mut libc::c_void,
}

impl ShmGuard {
    fn create(size: usize) -> Result<Self, String> {
        let shmid = unsafe { libc::shmget(libc::IPC_PRIVATE, size, libc::IPC_CREAT | 0o600) };
        if shmid < 0 {
            return Err(format!(
                "shmget({size}) failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let addr = unsafe { libc::shmat(shmid, std::ptr::null(), 0) };
        if addr == (-1isize) as *mut libc::c_void {
            unsafe { libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut()) };
            return Err(format!("shmat failed: {}", std::io::Error::last_os_error()));
        }
        // Mark for removal immediately so even on hard kill the kernel frees it once detached
        unsafe { libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut()) };
        Ok(Self { shmid, addr })
    }

    unsafe fn as_slice(&self, len: usize) -> &[u8] {
        std::slice::from_raw_parts(self.addr as *const u8, len)
    }
}

impl Drop for ShmGuard {
    fn drop(&mut self) {
        if !self.addr.is_null() && self.addr != (-1isize) as *mut libc::c_void {
            unsafe { libc::shmdt(self.addr) };
        }
    }
}

fn find_root_visual(conn: &RustConnection, screen_num: usize) -> Option<(Visualtype, u8)> {
    let screen = &conn.setup().roots[screen_num];
    let root_visual_id = screen.root_visual;
    let root_depth = screen.root_depth;
    let bpp = conn
        .setup()
        .pixmap_formats
        .iter()
        .find(|pf| pf.depth == root_depth)
        .map(|pf| pf.bits_per_pixel)
        .unwrap_or(32);

    for depth in &screen.allowed_depths {
        if depth.depth == root_depth {
            for vis in &depth.visuals {
                if vis.visual_id == root_visual_id {
                    return Some((*vis, bpp));
                }
            }
        }
    }
    None
}

fn query_monitors(
    conn: &RustConnection,
    root: Window,
    root_w: u32,
    root_h: u32,
) -> Vec<MonitorInfo> {
    if let Ok(cookie) = randr::get_monitors(conn, root, true) {
        if let Ok(reply) = cookie.reply() {
            let mut out = Vec::new();
            for m in reply.monitors {
                if m.width == 0 || m.height == 0 {
                    continue;
                }
                let name = conn
                    .get_atom_name(m.name)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|r| String::from_utf8_lossy(&r.name).to_string())
                    .unwrap_or_else(|| "Monitor".to_string());
                out.push(MonitorInfo {
                    name,
                    x: m.x as i32,
                    y: m.y as i32,
                    width: m.width as u32,
                    height: m.height as u32,
                    is_primary: m.primary,
                });
            }
            if !out.is_empty() {
                return out;
            }
        }
    }
    vec![MonitorInfo {
        name: "Screen".to_string(),
        x: 0,
        y: 0,
        width: root_w,
        height: root_h,
        is_primary: true,
    }]
}

fn intern_atom(conn: &RustConnection, name: &str) -> Option<Atom> {
    conn.intern_atom(false, name.as_bytes())
        .ok()?
        .reply()
        .ok()
        .map(|r| r.atom)
}

fn get_window_title(
    conn: &RustConnection,
    win: Window,
    net_wm_name: Atom,
    utf8_string: Atom,
) -> String {
    if let Ok(cookie) = conn.get_property(false, win, net_wm_name, utf8_string, 0, 128) {
        if let Ok(reply) = cookie.reply() {
            if !reply.value.is_empty() {
                return String::from_utf8_lossy(&reply.value).trim().to_string();
            }
        }
    }
    if let Ok(cookie) = conn.get_property(false, win, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 128) {
        if let Ok(reply) = cookie.reply() {
            if !reply.value.is_empty() {
                return String::from_utf8_lossy(&reply.value).trim().to_string();
            }
        }
    }
    String::new()
}

fn query_visible_windows(
    conn: &RustConnection,
    root: Window,
    origin_x: i32,
    origin_y: i32,
    total_w: u32,
    total_h: u32,
) -> Vec<WindowInfo> {
    let Some(client_list_atom) = intern_atom(conn, "_NET_CLIENT_LIST_STACKING") else {
        return Vec::new();
    };
    let net_wm_state = intern_atom(conn, "_NET_WM_STATE").unwrap_or(0);
    let state_hidden = intern_atom(conn, "_NET_WM_STATE_HIDDEN").unwrap_or(0);
    let net_wm_window_type = intern_atom(conn, "_NET_WM_WINDOW_TYPE").unwrap_or(0);
    let type_desktop = intern_atom(conn, "_NET_WM_WINDOW_TYPE_DESKTOP").unwrap_or(0);
    let type_dock = intern_atom(conn, "_NET_WM_WINDOW_TYPE_DOCK").unwrap_or(0);
    let gtk_frame_extents = intern_atom(conn, "_GTK_FRAME_EXTENTS").unwrap_or(0);
    let net_frame_extents = intern_atom(conn, "_NET_FRAME_EXTENTS").unwrap_or(0);
    let net_wm_name = intern_atom(conn, "_NET_WM_NAME").unwrap_or(0);
    let utf8_string = intern_atom(conn, "UTF8_STRING").unwrap_or(0);

    let Ok(cookie) = conn.get_property(false, root, client_list_atom, AtomEnum::WINDOW, 0, 1024)
    else {
        return Vec::new();
    };
    let Ok(reply) = cookie.reply() else {
        return Vec::new();
    };
    let Some(windows_iter) = reply.value32() else {
        return Vec::new();
    };
    // Stacking order is bottom-to-top; reverse so index 0 is topmost window!
    let mut stacking: Vec<u32> = windows_iter.collect();
    stacking.reverse();

    let mut result = Vec::new();
    for win in stacking {
        let Ok(Ok(attrs)) = conn.get_window_attributes(win).map(|c| c.reply()) else {
            continue;
        };
        if attrs.map_state != MapState::VIEWABLE {
            continue;
        }

        // Skip minimized/hidden windows
        if net_wm_state != 0 && state_hidden != 0 {
            if let Ok(Ok(r)) = conn
                .get_property(false, win, net_wm_state, AtomEnum::ATOM, 0, 32)
                .map(|c| c.reply())
            {
                if let Some(mut states) = r.value32() {
                    if states.any(|s| s == state_hidden) {
                        continue;
                    }
                }
            }
        }

        // Skip desktop & dock windows
        if net_wm_window_type != 0 {
            if let Ok(Ok(r)) = conn
                .get_property(false, win, net_wm_window_type, AtomEnum::ATOM, 0, 16)
                .map(|c| c.reply())
            {
                if let Some(mut types) = r.value32() {
                    if types.any(|t| t == type_desktop || t == type_dock) {
                        continue;
                    }
                }
            }
        }

        let Ok(Ok(geom)) = conn.get_geometry(win).map(|c| c.reply()) else {
            continue;
        };
        let Ok(Ok(coords)) = conn
            .translate_coordinates(win, root, 0, 0)
            .map(|c| c.reply())
        else {
            continue;
        };

        let mut x = coords.dst_x as i32;
        let mut y = coords.dst_y as i32;
        let mut w = geom.width as i32;
        let mut h = geom.height as i32;

        // Trim invisible GTK client-side drop shadows (_GTK_FRAME_EXTENTS: left, right, top, bottom)
        let mut trimmed_gtk = false;
        if gtk_frame_extents != 0 {
            if let Ok(Ok(r)) = conn
                .get_property(false, win, gtk_frame_extents, AtomEnum::CARDINAL, 0, 4)
                .map(|c| c.reply())
            {
                if let Some(vals) = r.value32() {
                    let v: Vec<u32> = vals.collect();
                    if v.len() == 4 {
                        x += v[0] as i32;
                        y += v[2] as i32;
                        w -= (v[0] + v[1]) as i32;
                        h -= (v[2] + v[3]) as i32;
                        trimmed_gtk = true;
                    }
                }
            }
        }

        // Include server-side WM decorations if present (_NET_FRAME_EXTENTS)
        if !trimmed_gtk && net_frame_extents != 0 {
            if let Ok(Ok(r)) = conn
                .get_property(false, win, net_frame_extents, AtomEnum::CARDINAL, 0, 4)
                .map(|c| c.reply())
            {
                if let Some(vals) = r.value32() {
                    let v: Vec<u32> = vals.collect();
                    if v.len() == 4 {
                        x -= v[0] as i32;
                        y -= v[2] as i32;
                        w += (v[0] + v[1]) as i32;
                        h += (v[2] + v[3]) as i32;
                    }
                }
            }
        }

        // Convert to capture-local coordinates and clamp to virtual desktop
        let lx = (x - origin_x).clamp(0, total_w as i32);
        let ly = (y - origin_y).clamp(0, total_h as i32);
        let rx = (x - origin_x + w).clamp(0, total_w as i32);
        let ry = (y - origin_y + h).clamp(0, total_h as i32);
        let cw = (rx - lx).max(0) as u32;
        let ch = (ry - ly).max(0) as u32;

        if cw < 24 || ch < 24 {
            continue;
        }

        let title = get_window_title(conn, win, net_wm_name, utf8_string);
        if title == "snapx_ui" || title == "SnapX" {
            continue;
        }

        result.push(WindowInfo {
            id: win,
            title,
            x: lx,
            y: ly,
            width: cw,
            height: ch,
        });
    }
    result
}

fn capture_pixels_shm(
    conn: &RustConnection,
    root: Window,
    width: u16,
    height: u16,
    bpp: u8,
) -> Result<Vec<u8>, String> {
    // Verify MIT-SHM extension is present
    let _ver = shm::query_version(conn)
        .map_err(|e| format!("SHM query_version send error: {e}"))?
        .reply()
        .map_err(|e| format!("SHM not available: {e}"))?;

    let bytes_per_pixel = (bpp / 8) as usize;
    let total_bytes = (width as usize) * (height as usize) * bytes_per_pixel;
    let guard = ShmGuard::create(total_bytes)?;

    let seg = conn
        .generate_id()
        .map_err(|e| format!("generate_id failed: {e}"))?;
    shm::attach(conn, seg, guard.shmid as u32, false)
        .map_err(|e| format!("shm::attach failed: {e}"))?;

    let res = shm::get_image(
        conn,
        root,
        0,
        0,
        width,
        height,
        !0u32,
        ImageFormat::Z_PIXMAP.into(),
        seg,
        0,
    )
    .map_err(|e| format!("shm::get_image send error: {e}"))
    .and_then(|cookie| {
        cookie
            .reply()
            .map_err(|e| format!("shm::get_image reply error: {e}"))
    });

    // Always detach from X server
    let _ = shm::detach(conn, seg);
    let _ = conn.flush();

    let _reply = res?;
    let raw = unsafe { guard.as_slice(total_bytes) }.to_vec();
    Ok(raw)
}

fn capture_pixels_xgetimage(
    conn: &RustConnection,
    root: Window,
    width: u16,
    height: u16,
    bpp: u8,
) -> Result<Vec<u8>, String> {
    // Capture in horizontal bands of up to 512 rows so huge multi-monitor
    // screens never exceed X11 max reply length.
    let bytes_per_pixel = (bpp / 8) as usize;
    let mut out = Vec::with_capacity((width as usize) * (height as usize) * bytes_per_pixel);
    let strip_h: u16 = 512;
    let mut y: u16 = 0;
    while y < height {
        let h = strip_h.min(height - y);
        let reply = xproto::get_image(
            conn,
            ImageFormat::Z_PIXMAP,
            root,
            0,
            y as i16,
            width,
            h,
            !0u32,
        )
        .map_err(|e| format!("xproto::get_image send error: {e}"))?
        .reply()
        .map_err(|e| format!("xproto::get_image reply error: {e}"))?;
        out.extend_from_slice(&reply.data);
        y += h;
    }
    Ok(out)
}

/// Lightweight metadata-only query (monitors, visible windows, cursor) with ZERO pixel download!
pub fn query_desktop_meta(
    conn: &RustConnection,
    screen_num: usize,
    initial_mode: &str,
) -> CaptureMeta {
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let root_w = screen.width_in_pixels as u32;
    let root_h = screen.height_in_pixels as u32;

    let (cursor_x, cursor_y) = conn
        .query_pointer(root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| (r.root_x as i32, r.root_y as i32))
        .unwrap_or((0, 0));

    let raw_monitors = query_monitors(conn, root, root_w, root_h);
    let (origin_x, origin_y, _norm_w, _norm_h, monitors) =
        normalize_monitors(&raw_monitors, root_w, root_h);

    let windows = query_visible_windows(conn, root, origin_x, origin_y, root_w, root_h);

    CaptureMeta {
        width: root_w,
        height: root_h,
        origin_x,
        origin_y,
        cursor_x: (cursor_x - origin_x).clamp(0, root_w as i32),
        cursor_y: (cursor_y - origin_y).clamp(0, root_h as i32),
        monitors,
        windows,
        raw_path: String::new(),
        capture_ms: 0,
        method: "x11-gpu-pixmap".to_string(),
        initial_mode: initial_mode.to_string(),
    }
}

/// Ultra-fast native capture returning 32-bit BGRX directly (zero byte-swizzle on
/// standard X11 visuals) for sub-25ms screen freeze.
pub fn capture_screen_bgrx(initial_mode: &str) -> Result<CapturedBgrx, String> {
    let t0 = Instant::now();
    let (conn, screen_num) = x11rb::connect(None).map_err(|e| {
        format!(
            "No se pudo conectar al servidor X11 (verifica que DISPLAY esté activo y sea sesión X11): {e}"
        )
    })?;

    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let root_w = screen.width_in_pixels;
    let root_h = screen.height_in_pixels;

    let (vis, bpp) = find_root_visual(&conn, screen_num)
        .ok_or_else(|| "Could not determine X11 root visual format".to_string())?;
    let pf = PixelFormat {
        bpp,
        red_mask: vis.red_mask,
        green_mask: vis.green_mask,
        blue_mask: vis.blue_mask,
    };

    let (raw_pixels, method) = match capture_pixels_shm(&conn, root, root_w, root_h, bpp) {
        Ok(buf) => (buf, "x11-shm".to_string()),
        Err(_) => {
            let buf = capture_pixels_xgetimage(&conn, root, root_w, root_h, bpp)?;
            (buf, "x11-getimage".to_string())
        }
    };

    let (cursor_x, cursor_y) = conn
        .query_pointer(root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| (r.root_x as i32, r.root_y as i32))
        .unwrap_or((0, 0));

    let raw_monitors = query_monitors(&conn, root, root_w as u32, root_h as u32);
    let (origin_x, origin_y, _norm_w, _norm_h, monitors) =
        normalize_monitors(&raw_monitors, root_w as u32, root_h as u32);

    let windows = query_visible_windows(
        &conn,
        root,
        origin_x,
        origin_y,
        root_w as u32,
        root_h as u32,
    );

    // Zero-copy fast path on standard 32bpp X11 BGRX visuals!
    let bgrx = if bpp == 32
        && pf.red_mask == 0x00ff_0000
        && pf.green_mask == 0x0000_ff00
        && pf.blue_mask == 0x0000_00ff
    {
        raw_pixels
    } else {
        let mut rgba = pf.convert_to_rgba(&raw_pixels, root_w as u32, root_h as u32)?;
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        rgba
    };

    let capture_ms = t0.elapsed().as_millis() as u64;
    let meta = CaptureMeta {
        width: root_w as u32,
        height: root_h as u32,
        origin_x,
        origin_y,
        cursor_x: (cursor_x - origin_x).clamp(0, root_w as i32),
        cursor_y: (cursor_y - origin_y).clamp(0, root_h as i32),
        monitors,
        windows,
        raw_path: String::new(),
        capture_ms,
        method,
        initial_mode: initial_mode.to_string(),
    };
    Ok(CapturedBgrx { bgrx, meta })
}

/// Captures the entire X11 virtual desktop (all monitors) as fast as possible
/// using MIT-SHM with automatic fallback to `XGetImage`.
pub fn capture_screen(initial_mode: &str) -> Result<CapturedScreen, String> {
    let t0 = Instant::now();
    let (conn, screen_num) = x11rb::connect(None).map_err(|e| {
        format!(
            "No se pudo conectar al servidor X11 (verifica que DISPLAY esté activo y sea sesión X11): {e}"
        )
    })?;

    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let root_w = screen.width_in_pixels;
    let root_h = screen.height_in_pixels;

    let (vis, bpp) = find_root_visual(&conn, screen_num)
        .ok_or_else(|| "Could not determine X11 root visual format".to_string())?;
    let pf = PixelFormat {
        bpp,
        red_mask: vis.red_mask,
        green_mask: vis.green_mask,
        blue_mask: vis.blue_mask,
    };

    // 1. Capture pixels FIRST so menus/tooltips/hover states freeze immediately!
    let (raw_pixels, method) = match capture_pixels_shm(&conn, root, root_w, root_h, bpp) {
        Ok(buf) => (buf, "x11-shm".to_string()),
        Err(_) => {
            let buf = capture_pixels_xgetimage(&conn, root, root_w, root_h, bpp)?;
            (buf, "x11-getimage".to_string())
        }
    };

    // 2. Query pointer, monitors, and visible windows right after pixels freeze
    let (cursor_x, cursor_y) = conn
        .query_pointer(root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| (r.root_x as i32, r.root_y as i32))
        .unwrap_or((0, 0));

    let raw_monitors = query_monitors(&conn, root, root_w as u32, root_h as u32);
    let (origin_x, origin_y, _norm_w, _norm_h, monitors) =
        normalize_monitors(&raw_monitors, root_w as u32, root_h as u32);

    let windows = query_visible_windows(
        &conn,
        root,
        origin_x,
        origin_y,
        root_w as u32,
        root_h as u32,
    );

    let rgba = pf.convert_to_rgba(&raw_pixels, root_w as u32, root_h as u32)?;
    let capture_ms = t0.elapsed().as_millis() as u64;

    let meta = CaptureMeta {
        width: root_w as u32,
        height: root_h as u32,
        origin_x,
        origin_y,
        cursor_x: (cursor_x - origin_x).clamp(0, root_w as i32),
        cursor_y: (cursor_y - origin_y).clamp(0, root_h as i32),
        monitors,
        windows,
        raw_path: String::new(),
        capture_ms,
        method,
        initial_mode: initial_mode.to_string(),
    };

    Ok(CapturedScreen { rgba, meta })
}

/// Captures the X11 screen and writes private (`0600`) `.rgba` + `.json` files
/// into `/dev/shm` for zero-copy/fast loading by the Flutter overlay.
pub fn capture_screen_to_shm(
    initial_mode: &str,
) -> Result<(PathBuf, PathBuf, CaptureMeta), String> {
    cleanup_stale_captures();
    let mut cap = capture_screen(initial_mode)?;
    let dir = shm_dir();
    let pid = std::process::id();
    let raw_path = dir.join(format!("snapx-{pid}.rgba"));
    let meta_path = dir.join(format!("snapx-{pid}.json"));

    write_private_file(&raw_path, &cap.rgba)?;
    cap.meta.raw_path = raw_path.to_string_lossy().to_string();

    let json = serde_json::to_vec(&cap.meta)
        .map_err(|e| format!("Failed serializing capture metadata: {e}"))?;
    write_private_file(&meta_path, &json)?;

    Ok((meta_path, raw_path, cap.meta))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_bgrx_32bpp_to_rgba() {
        let pf = PixelFormat {
            bpp: 32,
            red_mask: 0x00ff_0000,
            green_mask: 0x0000_ff00,
            blue_mask: 0x0000_00ff,
        };
        // B=0x11, G=0x22, R=0x33, X=0x00
        let src = [0x11, 0x22, 0x33, 0x00];
        let rgba = pf.convert_to_rgba(&src, 1, 1).unwrap();
        assert_eq!(rgba, vec![0x33, 0x22, 0x11, 0xff]);
    }

    #[test]
    fn converts_custom_24bpp_mask_to_rgba() {
        let pf = PixelFormat {
            bpp: 24,
            red_mask: 0x00ff_0000,
            green_mask: 0x0000_ff00,
            blue_mask: 0x0000_00ff,
        };
        let src = [0x10, 0x20, 0x30];
        let rgba = pf.convert_to_rgba(&src, 1, 1).unwrap();
        assert_eq!(rgba, vec![0x30, 0x20, 0x10, 0xff]);
    }
}
