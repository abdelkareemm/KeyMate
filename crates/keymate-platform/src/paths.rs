//! Per-user data locations.

use std::path::PathBuf;

/// KeyMate's per-user data folder: `%LOCALAPPDATA%\KeyMate` on Windows, `~/Library/Application Support/KeyMate`
/// on macOS. `LOCALAPPDATA` is honoured on every OS so tests and screenshots can redirect it.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(d).join("KeyMate");
    }
    if cfg!(target_os = "macos") {
        if let Some(h) = std::env::var_os("HOME") {
            return PathBuf::from(h).join("Library/Application Support/KeyMate");
        }
    }
    std::env::temp_dir().join("KeyMate")
}
