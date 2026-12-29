//! Hiding the system cursor while KeyMate draws its own pointers, and restoring it.
//!
//! Hiding replaces every standard system cursor with a blank one and writes
//! `%LOCALAPPDATA%\KeyMate\cursor-hidden.marker` (our process id). If KeyMate dies without restoring, the next start
//! (or the recovery watchdog, `KeyMate.exe --watch`) sees the marker and calls [`restore_system_cursor`].

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateCursor, SetSystemCursor, SystemParametersInfoW, SPI_SETCURSORS, SYSTEM_CURSOR_ID,
};

const IDS: [SYSTEM_CURSOR_ID; 14] = [
    32512, 32513, 32514, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649, 32650,
    32651,
];

static HIDDEN: AtomicBool = AtomicBool::new(false);

/// `%LOCALAPPDATA%\KeyMate\cursor-hidden.marker`.
pub fn marker_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("KeyMate").join("cursor-hidden.marker")
}

/// Whether this process hid the cursor and has not restored it.
pub fn is_hidden() -> bool {
    HIDDEN.load(Relaxed)
}

/// Replaces all standard system cursors with a blank cursor. Writes the marker first, so a crash right after
/// still leads to a restore.
pub fn hide_system_cursor() -> bool {
    let path = marker_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, std::process::id().to_string());
    let and = [0xFFu8; 32 * 4];
    let xor = [0u8; 32 * 4];
    let mut ok = true;
    for id in IDS {
        // SAFETY: 32x32 monochrome masks of exactly 128 bytes each; SetSystemCursor takes ownership of the cursor.
        unsafe {
            let c = CreateCursor(
                std::ptr::null_mut(),
                0,
                0,
                32,
                32,
                and.as_ptr().cast(),
                xor.as_ptr().cast(),
            );
            if c.is_null() || SetSystemCursor(c, id) == 0 {
                ok = false;
            }
        }
    }
    HIDDEN.store(true, Relaxed);
    ok
}

/// Reloads the user's cursor scheme (SPI_SETCURSORS) and deletes the marker.
pub fn restore_system_cursor() -> bool {
    // SAFETY: SPI_SETCURSORS takes no buffer.
    let ok = unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, std::ptr::null_mut(), 0) } != 0;
    HIDDEN.store(false, Relaxed);
    let _ = std::fs::remove_file(marker_path());
    ok
}

/// Crash recovery: if a marker from an earlier (dead) process exists, restore the cursors. Returns whether it did.
pub fn restore_if_marker_present() -> bool {
    let path = marker_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    let pid: u32 = text.trim().parse().unwrap_or(0);
    if pid == std::process::id() && HIDDEN.load(Relaxed) {
        return false; // ours and intentionally hidden
    }
    restore_system_cursor()
}
