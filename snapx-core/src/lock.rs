// SPDX-License-Identifier: MIT

use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

/// Returns a private per-user runtime directory (`$XDG_RUNTIME_DIR/snapx` with `0700`
/// permissions when available, falling back to `/dev/shm` or the OS temp dir).
pub fn runtime_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        let base = PathBuf::from(xdg);
        if base.is_dir() {
            let dir = base.join("snapx");
            if dir.is_dir()
                || fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&dir)
                    .is_ok()
            {
                return dir;
            }
        }
    }
    shm_dir()
}

/// Exclusive non-blocking process lock backed by `flock` so double-pressing
/// the screenshot shortcut never spawns overlapping capture overlays.
pub struct InstanceLock {
    _file: File,
    pub path: PathBuf,
}

impl InstanceLock {
    pub fn try_acquire() -> Result<Option<Self>, String> {
        let dir = runtime_dir();
        // SAFETY: `getuid` has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        let path = dir.join(format!("snapx-{uid}.lock"));
        Self::try_acquire_at(&path)
    }

    pub fn try_acquire_at(path: &Path) -> Result<Option<Self>, String> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("Failed to open lock file {}: {e}", path.display()))?;

        // SAFETY: `file.as_raw_fd()` is a valid open file descriptor owned by `file`.
        let ret = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if ret != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
                return Ok(None);
            }
            return Err(format!("flock failed on {}: {err}", path.display()));
        }

        Ok(Some(Self {
            _file: file,
            path: path.to_path_buf(),
        }))
    }
}

/// Returns the preferred fast RAM-backed directory (`/dev/shm` if writable,
/// otherwise the OS temp dir).
pub fn shm_dir() -> PathBuf {
    let dev_shm = Path::new("/dev/shm");
    if dev_shm.is_dir() {
        dev_shm.to_path_buf()
    } else {
        std::env::temp_dir()
    }
}

/// Cleans up stale `snapx-<pid>.rgba` / `snapx-<pid>.json` files left behind
/// by dead processes (e.g., SIGKILL).
pub fn cleanup_stale_captures() {
    let dir = runtime_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let my_pid = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        let Some(rest) = s.strip_prefix("snapx-") else {
            continue;
        };
        let Some((pid_str, ext)) = rest.split_once('.') else {
            continue;
        };
        if ext != "rgba" && ext != "json" {
            continue;
        }
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == my_pid {
            continue;
        }
        if !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Writes bytes to `path` with strict `0600` permissions (owner read/write only).
pub fn write_private_file(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("Failed to create private file {}: {e}", path.display()))?;
    f.write_all(data)
        .map_err(|e| format!("Failed to write private file {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn instance_lock_blocks_second_acquire_until_drop() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join("test.lock");

        let lock1 = InstanceLock::try_acquire_at(&lock_path)
            .unwrap()
            .expect("first lock should succeed");
        let lock2 = InstanceLock::try_acquire_at(&lock_path).unwrap();
        assert!(lock2.is_none(), "second concurrent lock should return None");

        drop(lock1);

        let lock3 = InstanceLock::try_acquire_at(&lock_path).unwrap();
        assert!(lock3.is_some(), "lock should succeed after release");
    }

    #[test]
    fn write_private_file_enforces_0600() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret.rgba");
        write_private_file(&path, b"hello").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
