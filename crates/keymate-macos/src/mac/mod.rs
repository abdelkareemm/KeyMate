//! macOS implementation. Same public module tree as `keymate-win32` / `keymate-platform::stub`.

#![allow(clippy::missing_safety_doc)]

/// Diagnostic line for the app's `-dev` console (no-op until the app installs a logger).
macro_rules! mlog {
    ($cat:expr, $($t:tt)*) => {
        if let Some(f) = $crate::mac::logger() {
            f($cat, &format!($($t)*));
        }
    };
}

static LOGGER: std::sync::OnceLock<fn(&str, &str)> = std::sync::OnceLock::new();

/// Routes the backend's diagnostic lines (`-dev`) to the app's log; call once at startup.
pub fn set_logger(f: fn(&str, &str)) {
    let _ = LOGGER.set(f);
}

pub(crate) fn logger() -> Option<fn(&str, &str)> {
    LOGGER.get().copied()
}

pub(crate) mod ffi;

mod ax;
pub mod backend;
pub mod capture;
pub mod clipboard;
pub mod cursors;
pub mod desktop;
mod hid;
pub(crate) mod inject;
pub mod overlay;
pub mod own_input;
pub mod permissions;
pub mod power;
pub mod router;
pub mod sys;
pub mod tray;
pub mod ui;
pub mod util;

pub use hid::RawInputService;
pub use keymate_platform::device::{device_id, DeviceKind, InputDevice, UNATTRIBUTED_POINTER_ID};
pub use keymate_platform::input::{RawPacket, RawPayload, ServiceEvent};
pub use keymate_platform::markers::*;

/// Error type of the macOS backend.
#[derive(Debug)]
pub enum Error {
    /// Not available on macOS (or not yet implemented here).
    Unsupported(&'static str),
    /// A macOS privacy permission is missing (Accessibility, Input Monitoring, Screen Recording).
    Permission(&'static str),
    /// A system call failed (`what`, status code).
    Os(&'static str, i32),
    /// A worker thread could not be started or did not initialise.
    Thread(String),
    /// A window, app or device was not found.
    Missing(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unsupported(what) => write!(f, "{what} is not supported on macOS"),
            Error::Permission(what) => {
                write!(f, "KeyMate needs the {what} permission (System Settings > Privacy & Security > {what})")
            }
            Error::Os(what, code) => write!(f, "{what} failed ({code})"),
            Error::Thread(e) => write!(f, "worker thread failed: {e}"),
            Error::Missing(what) => write!(f, "{what} not found"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
