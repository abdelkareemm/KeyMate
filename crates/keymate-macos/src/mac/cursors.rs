//! Hiding the system pointer. On macOS cursor visibility belongs to the process that hid it: when KeyMate exits or
//! crashes the window server shows the pointer again automatically, so recovery never has to repair it. The marker
//! file only mirrors the Windows contract so diagnostics and the recovery tool behave the same.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use super::ffi;

static HIDDEN: AtomicBool = AtomicBool::new(false);

pub fn marker_path() -> PathBuf {
    keymate_platform::paths::data_dir().join("cursor-hidden.marker")
}

pub fn is_hidden() -> bool {
    HIDDEN.load(Ordering::SeqCst)
}

fn all_displays(show: bool) {
    for id in super::desktop::display_ids() {
        // SAFETY: plain calls; hide/show calls are balanced by the HIDDEN flag.
        unsafe {
            if show {
                ffi::CGDisplayShowCursor(id);
            } else {
                ffi::CGDisplayHideCursor(id);
            }
        }
    }
}

pub fn hide_system_cursor() -> bool {
    if HIDDEN.swap(true, Ordering::SeqCst) {
        return true;
    }
    let _ = std::fs::create_dir_all(keymate_platform::paths::data_dir());
    let _ = std::fs::write(marker_path(), b"hidden");
    all_displays(false);
    true
}

/// Shows the pointer again if this process hid it. The shared marker is dropped only then: another KeyMate
/// process (the running app, while a self-test or the emergency stop runs here) may own it.
pub fn restore_system_cursor() -> bool {
    if HIDDEN.swap(false, Ordering::SeqCst) {
        all_displays(true);
        let _ = std::fs::remove_file(marker_path());
    }
    true
}

/// Startup / recovery: the pointer of a crashed KeyMate is already visible again; just drop a stale marker.
pub fn restore_if_marker_present() -> bool {
    let had = marker_path().exists();
    if had {
        let _ = std::fs::remove_file(marker_path());
    }
    had
}
