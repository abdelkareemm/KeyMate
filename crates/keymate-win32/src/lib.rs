//! KeyMate Windows input layer.
//!
//! * [`rawinput`]: the Raw Input service (own thread, message-only window, INPUTSINK + DEVNOTIFY, batched reads,
//!   SetupAPI metadata, stable device ids compatible with the C# implementation, hot-plug, handle-less pointer).
//! * [`router`]: the shared-desktop multi-user router (independent pointers, keyboard routing).
//! * [`cursors`]: hiding / restoring the system cursor, with a crash-recovery marker file.
//! * [`desktop`]: monitors, windows and small desktop helpers used by the app.
//!
//! API documentation for consumers: docs/rust/ROUTER.md.

pub mod backend;
pub mod clipboard;
pub mod cursors;
pub mod desktop;
pub mod device;
mod llmouse;
pub mod rawinput;
pub mod router;
pub mod util;

pub use device::{device_id, DeviceKind, InputDevice, UNATTRIBUTED_POINTER_ID};
pub use rawinput::{RawInputService, RawPacket, RawPayload, ServiceEvent};

pub use keymate_platform::markers::{
    seat_device_id, seat_number, virtual_device_number, ROUTER_MARKER, SEAT_MARKER, TOUCH_MARKER,
    TOUCH_MARKER_MASK, VIRTUAL_DEVICE_MARKER, VIRTUAL_DEVICE_MASK,
};

/// Error type of this crate (hand-written, no panics on input paths).
#[derive(Debug)]
pub enum Error {
    /// A Win32 call failed: the API name and GetLastError.
    Win32(&'static str, u32),
    /// The input thread did not start or answer in time.
    Thread(&'static str),
    /// Required binary missing (e.g. KeyMate.Hook64.dll).
    Missing(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Win32(api, code) => write!(f, "{api} failed (Win32 error {code})"),
            Error::Thread(what) => write!(f, "input thread: {what}"),
            Error::Missing(what) => write!(f, "missing: {what}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn last_error(api: &'static str) -> Error {
    // SAFETY: no preconditions.
    Error::Win32(api, unsafe {
        windows_sys::Win32::Foundation::GetLastError()
    })
}
