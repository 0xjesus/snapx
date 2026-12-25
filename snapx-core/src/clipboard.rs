// SPDX-License-Identifier: MIT

use crate::lock::{runtime_dir, write_private_file};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::io::FromRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt, CreateWindowAux, EventMask,
    PropMode, Property, SelectionNotifyEvent, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as WrapperConnectionExt;
use x11rb::CURRENT_TIME;

const INCR_CHUNK_SIZE: usize = 256 * 1024; // 256 KiB per ICCCM INCR chunk
static CLIP_SEQ: AtomicU64 = AtomicU64::new(1);

struct IncrTransfer {
    offset: usize,
    target_atom: Atom,
    started_at: Instant,
}

fn intern(conn: &impl Connection, name: &str) -> Result<Atom, String> {
    conn.intern_atom(false, name.as_bytes())
        .map_err(|e| format!("intern_atom({name}) send failed: {e}"))?
        .reply()
        .map_err(|e| format!("intern_atom({name}) reply failed: {e}"))
        .map(|r| r.atom)
}

fn signal_ready(ready_fd: Option<i32>) {
    if let Some(fd) = ready_fd {
        if fd >= 0 {
            let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
            let _ = f.write_all(b"1");
            let _ = f.flush();
        }
    }
}

/// Runs a blocking, 0%-CPU X11 `CLIPBOARD` selection owner serving `image/png`
/// (with full ICCCM `TARGETS`, `TIMESTAMP`, `MULTIPLE`, and `INCR` support for
/// large multi-megabyte screenshots). Automatically exits when another
/// application claims `CLIPBOARD` (`SelectionClear`).
pub fn serve_clipboard_png(png_bytes: Vec<u8>, ready_fd: Option<i32>) -> Result<(), String> {
    let (conn, screen_num) =
        x11rb::connect(None).map_err(|e| format!("X11 clipboard connect failed: {e}"))?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    let win: Window = conn
        .generate_id()
        .map_err(|e| format!("generate_id failed: {e}"))?;
    conn.create_window(
        0,
        win,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .map_err(|e| format!("create_window failed: {e}"))?;

    let atom_clipboard = intern(&conn, "CLIPBOARD")?;
    let atom_targets = intern(&conn, "TARGETS")?;
    let atom_timestamp = intern(&conn, "TIMESTAMP")?;
    let atom_multiple = intern(&conn, "MULTIPLE")?;
    let atom_image_png = intern(&conn, "image/png")?;
    let atom_incr = intern(&conn, "INCR")?;
    let atom_atom_pair = intern(&conn, "ATOM_PAIR")?;
    let atom_save_targets = intern(&conn, "SAVE_TARGETS")?;
    let atom_clip_mgr = intern(&conn, "CLIPBOARD_MANAGER")?;
    let atom_snapx_prop = intern(&conn, "SNAPX_CLIP_TARGETS")?;

    // Obtain an authoritative X server timestamp via a zero-length PropertyChange
    conn.change_property8(
        PropMode::APPEND,
        win,
        atom_snapx_prop,
        AtomEnum::STRING,
        &[],
    )
    .map_err(|e| format!("timestamp probe failed: {e}"))?;
    conn.flush().map_err(|e| format!("flush failed: {e}"))?;

    let mut owner_timestamp = CURRENT_TIME;
    let probe_deadline = Instant::now() + Duration::from_millis(200);
    while Instant::now() < probe_deadline {
        if let Ok(Some(ev)) = conn.poll_for_event() {
            if let Event::PropertyNotify(pn) = ev {
                if pn.window == win {
                    owner_timestamp = pn.time;
                    break;
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    conn.set_selection_owner(win, atom_clipboard, owner_timestamp)
        .map_err(|e| format!("set_selection_owner failed: {e}"))?;
    conn.flush().map_err(|e| format!("flush failed: {e}"))?;

    let owner = conn
        .get_selection_owner(atom_clipboard)
        .map_err(|e| format!("get_selection_owner failed: {e}"))?
        .reply()
        .map_err(|e| format!("get_selection_owner reply failed: {e}"))?;
    if owner.owner != win {
        return Err("Failed to acquire X11 CLIPBOARD ownership".into());
    }

    // Notify clipboard manager (if one exists) about SAVE_TARGETS
    if let Ok(Ok(mgr)) = conn.get_selection_owner(atom_clip_mgr).map(|c| c.reply()) {
        if mgr.owner != x11rb::NONE {
            let targets = [atom_image_png];
            let _ = conn.change_property32(
                PropMode::REPLACE,
                win,
                atom_snapx_prop,
                AtomEnum::ATOM,
                &targets,
            );
            let _ = conn.convert_selection(
                win,
                atom_clip_mgr,
                atom_save_targets,
                atom_snapx_prop,
                owner_timestamp,
            );
            let _ = conn.flush();
        }
    }

    // Signal parent process that CLIPBOARD ownership is active!
    signal_ready(ready_fd);

    let supported_targets: [u32; 4] = [atom_targets, atom_timestamp, atom_image_png, atom_multiple];
    let mut active_incr: HashMap<(Window, Atom), IncrTransfer> = HashMap::new();

    while let Ok(event) = conn.wait_for_event() {
        // Prune stale incomplete INCR transfers (>30s)
        if !active_incr.is_empty() {
            let now = Instant::now();
            active_incr.retain(|_, t| now.duration_since(t.started_at) < Duration::from_secs(30));
        }

        match event {
            Event::SelectionClear(ev) => {
                if ev.selection == atom_clipboard {
                    break;
                }
            }
            Event::SelectionRequest(req) => {
                if req.selection != atom_clipboard {
                    continue;
                }
                let prop = if req.property == x11rb::NONE {
                    req.target
                } else {
                    req.property
                };

                let handled = handle_target(
                    &conn,
                    req.requestor,
                    req.target,
                    prop,
                    owner_timestamp,
                    &supported_targets,
                    &png_bytes,
                    atom_targets,
                    atom_timestamp,
                    atom_multiple,
                    atom_image_png,
                    atom_incr,
                    atom_atom_pair,
                    &mut active_incr,
                );

                let notify = SelectionNotifyEvent {
                    response_type: xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: if handled { prop } else { x11rb::NONE },
                };
                let _ = conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify);
                let _ = conn.flush();
            }
            Event::PropertyNotify(pn) => {
                if pn.state != Property::DELETE {
                    continue;
                }
                let key = (pn.window, pn.atom);
                if let Some(transfer) = active_incr.get_mut(&key) {
                    if transfer.offset < png_bytes.len() {
                        let end = (transfer.offset + INCR_CHUNK_SIZE).min(png_bytes.len());
                        let chunk = &png_bytes[transfer.offset..end];
                        let ok = conn
                            .change_property8(
                                PropMode::REPLACE,
                                pn.window,
                                pn.atom,
                                transfer.target_atom,
                                chunk,
                            )
                            .is_ok();
                        transfer.offset = end;
                        let _ = conn.flush();
                        if !ok {
                            active_incr.remove(&key);
                        }
                    } else {
                        // Signal end of INCR stream with empty property
                        let _ = conn.change_property8(
                            PropMode::REPLACE,
                            pn.window,
                            pn.atom,
                            transfer.target_atom,
                            &[],
                        );
                        let _ = conn.flush();
                        active_incr.remove(&key);
                    }
                }
            }
            _ => {}
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn handle_target(
    conn: &impl Connection,
    requestor: Window,
    target: Atom,
    prop: Atom,
    owner_timestamp: u32,
    supported_targets: &[u32],
    png_bytes: &[u8],
    atom_targets: Atom,
    atom_timestamp: Atom,
    atom_multiple: Atom,
    atom_image_png: Atom,
    atom_incr: Atom,
    atom_atom_pair: Atom,
    active_incr: &mut HashMap<(Window, Atom), IncrTransfer>,
) -> bool {
    if target == atom_targets {
        return conn
            .change_property32(
                PropMode::REPLACE,
                requestor,
                prop,
                AtomEnum::ATOM,
                supported_targets,
            )
            .is_ok();
    }

    if target == atom_timestamp {
        return conn
            .change_property32(
                PropMode::REPLACE,
                requestor,
                prop,
                AtomEnum::INTEGER,
                &[owner_timestamp],
            )
            .is_ok();
    }

    if target == atom_image_png {
        if png_bytes.len() <= INCR_CHUNK_SIZE {
            return conn
                .change_property8(
                    PropMode::REPLACE,
                    requestor,
                    prop,
                    atom_image_png,
                    png_bytes,
                )
                .is_ok();
        } else {
            // ICCCM INCR protocol for large images
            let _ = conn.change_window_attributes(
                requestor,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            );
            let total_len = png_bytes.len().min(u32::MAX as usize) as u32;
            if conn
                .change_property32(PropMode::REPLACE, requestor, prop, atom_incr, &[total_len])
                .is_ok()
            {
                active_incr.insert(
                    (requestor, prop),
                    IncrTransfer {
                        offset: 0,
                        target_atom: atom_image_png,
                        started_at: Instant::now(),
                    },
                );
                return true;
            }
            return false;
        }
    }

    if target == atom_multiple && prop != x11rb::NONE {
        if let Ok(Ok(reply)) = conn
            .get_property(false, requestor, prop, atom_atom_pair, 0, 1024)
            .map(|c| c.reply())
        {
            if let Some(vals) = reply.value32() {
                let mut pairs: Vec<u32> = vals.collect();
                for chunk in pairs.as_chunks_mut::<2>().0 {
                    let sub_target = chunk[0];
                    let sub_prop = chunk[1];
                    if sub_prop == x11rb::NONE {
                        continue;
                    }
                    let ok = handle_target(
                        conn,
                        requestor,
                        sub_target,
                        sub_prop,
                        owner_timestamp,
                        supported_targets,
                        png_bytes,
                        atom_targets,
                        atom_timestamp,
                        atom_multiple,
                        atom_image_png,
                        atom_incr,
                        atom_atom_pair,
                        active_incr,
                    );
                    if !ok {
                        chunk[1] = x11rb::NONE;
                    }
                }
                let _ = conn.change_property32(
                    PropMode::REPLACE,
                    requestor,
                    prop,
                    atom_atom_pair,
                    &pairs,
                );
                return true;
            }
        }
    }

    false
}

/// Resolves the `snapx` binary path used to spawn the detached clipboard holder.
pub fn resolve_snapx_binary(override_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = override_path {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    if let Ok(env_p) = std::env::var("SNAPX_BIN") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if exe.file_name().and_then(|n| n.to_str()) == Some("snapx") {
            return Some(exe);
        }
        if let Some(parent) = exe.parent() {
            let sibling = parent.join("snapx");
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let local_bin = PathBuf::from(home).join(".local/bin/snapx");
        if local_bin.is_file() {
            return Some(local_bin);
        }
    }
    None
}

/// Copies PNG bytes to the X11 clipboard by spawning a detached `snapx --clipboard-daemon`
/// process and waiting until X11 `CLIPBOARD` ownership is confirmed active.
pub fn copy_png_persistent(png_bytes: &[u8], snapx_bin: Option<&Path>) -> Result<(), String> {
    let bin = resolve_snapx_binary(snapx_bin).ok_or_else(|| {
        "No se encontró el binario 'snapx' para mantener el portapapeles X11 activo".to_string()
    })?;

    let seq = CLIP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let payload_path = runtime_dir().join(format!("snapx-clip-{pid}-{seq}.png"));
    write_private_file(&payload_path, png_bytes)?;

    // Create a pipe so the daemon notifies us the exact millisecond CLIPBOARD is owned
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        let _ = std::fs::remove_file(&payload_path);
        return Err(format!(
            "pipe() failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let read_fd = fds[0];
    let write_fd = fds[1];
    // Close read end in child; keep write end open across exec
    unsafe {
        libc::fcntl(read_fd, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(write_fd, libc::F_SETFD, 0);
    }

    let mut cmd = Command::new(&bin);
    cmd.arg("--clipboard-daemon")
        .arg(&payload_path)
        .arg("--ready-fd")
        .arg(write_fd.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // Detach session so closing the parent app never sends SIGHUP to the clipboard daemon
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }

    let spawn_res = cmd.spawn();
    // Parent closes write end immediately so EOF is observed if child dies early
    unsafe { libc::close(write_fd) };

    let mut child = match spawn_res {
        Ok(c) => c,
        Err(e) => {
            unsafe { libc::close(read_fd) };
            let _ = std::fs::remove_file(&payload_path);
            return Err(format!(
                "Failed spawning clipboard daemon {}: {e}",
                bin.display()
            ));
        }
    };

    // Wait up to 2 seconds for readiness byte using poll()
    let mut pfd = libc::pollfd {
        fd: read_fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let ready = unsafe { libc::poll(&mut pfd, 1, 2000) };
    let mut reader = unsafe { std::fs::File::from_raw_fd(read_fd) };
    let mut buf = [0u8; 1];
    if ready > 0 && reader.read_exact(&mut buf).is_ok() && buf[0] == b'1' {
        // Reap only if it somehow exited; normally it stays detached in background.
        let _ = child.try_wait();
        Ok(())
    } else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&payload_path);
        Err("Clipboard daemon failed to acquire X11 CLIPBOARD within timeout".into())
    }
}
