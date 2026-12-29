//! Per-user locations shared with KeyMate.exe (same as the C# 0.2.0 layout so upgrades keep working).

use std::path::{Component, Path, PathBuf};

/// Router/app executable (Rust 0.3.0+).
pub const APP_EXE: &str = "KeyMate.exe";
/// Legacy C# app executable (0.2.0). Still stopped by `--recover` so an upgrade never leaves one running.
pub const LEGACY_APP_EXE: &str = "KeyMate.App.exe";
pub const HOOK32_HOST_EXE: &str = "KeyMate.Hook32Host.exe";
/// Separate recovery tool of older releases; recovery now runs as `KeyMate.exe --recovery`.
pub const LEGACY_RECOVERY_EXE: &str = "KeyMate.Recovery.exe";

/// `%LOCALAPPDATA%\KeyMate`.
pub fn data_root() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Local"))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("KeyMate")
}

/// Written by the router while system cursors are hidden; contains the owning process id.
pub fn cursor_marker() -> PathBuf {
    data_root().join("cursor-hidden.marker")
}

/// `%LOCALAPPDATA%\KeyMate\logs`.
pub fn logs_dir() -> PathBuf {
    data_root().join("logs")
}

pub fn recovery_log() -> PathBuf {
    logs_dir().join("recovery.log")
}

pub fn config_path() -> PathBuf {
    data_root().join("config.json")
}

pub fn heartbeat_path(pid: u32) -> PathBuf {
    data_root().join(format!("heartbeat-{pid}.txt"))
}

/// Lexically normalises `.` and `..` without touching the file system (the file may not exist yet).
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn eq_ignore_case(a: &Path, b: &Path) -> bool {
    a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase()
}

/// True only for exactly `%LOCALAPPDATA%\KeyMate\heartbeat-<pid>.txt` (no traversal, no other pid).
pub fn is_heartbeat_path(path: &Path, pid: u32) -> bool {
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    eq_ignore_case(&normalize(&full), &normalize(&heartbeat_path(pid)))
}

/// Case-insensitive path equality after normalisation (Windows file names are case-insensitive).
pub fn same_path(a: &Path, b: &Path) -> bool {
    eq_ignore_case(&normalize(a), &normalize(b))
}

/// Directory that contains the running executable (where KeyMate.exe and friends are installed).
pub fn install_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_confinement() {
        let root = data_root();
        assert!(is_heartbeat_path(&root.join("heartbeat-123.txt"), 123));
        assert!(is_heartbeat_path(&root.join("HEARTBEAT-123.TXT"), 123));
        assert!(!is_heartbeat_path(
            &root.join("..").join("heartbeat-123.txt"),
            123
        ));
        assert!(!is_heartbeat_path(&root.join("heartbeat-456.txt"), 123));
        assert!(!is_heartbeat_path(
            &root.join("sub").join("heartbeat-123.txt"),
            123
        ));
        assert!(is_heartbeat_path(
            &root.join("x").join("..").join("heartbeat-123.txt"),
            123
        ));
    }

    #[test]
    fn normalize_handles_dots() {
        assert_eq!(
            normalize(Path::new(r"C:\a\b\..\c\.\d")),
            PathBuf::from(r"C:\a\c\d")
        );
    }

    #[test]
    fn marker_and_logs_live_under_data_root() {
        assert!(cursor_marker().starts_with(data_root()));
        assert!(recovery_log().starts_with(logs_dir()));
        assert!(logs_dir().starts_with(data_root()));
    }
}
