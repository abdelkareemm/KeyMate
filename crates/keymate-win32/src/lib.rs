//! KeyMate Windows input layer.
//!
//! * [`rawinput`]: the Raw Input service (own thread, message-only window, INPUTSINK + DEVNOTIFY, batched reads,
//!   SetupAPI metadata, stable device ids compatible with the C# implementation, hot-plug, handle-less pointer).
//! * [`router`]: the shared-desktop multi-user router (independent pointers, keyboard routing).
//! * [`cursors`]: hiding / restoring the system cursor, with a crash-recovery marker file.
//! * [`desktop`]: monitors, windows and small desktop helpers used by the app.
//!
//! API documentation for consumers: docs/rust/ROUTER.md.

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

/// `dwExtraInfo` of every input the router injects ("KMTE").
pub const ROUTER_MARKER: usize = 0x4B4D_5445;
/// `dwExtraInfo` of virtual test devices: `0x4B4D00nn`, nn = device number.
pub const VIRTUAL_DEVICE_MARKER: usize = 0x4B4D_0000;
pub const VIRTUAL_DEVICE_MASK: usize = 0xFFFF_FF00;
/// Input of external seats (AI agents, remote participants) carries `SEAT_MARKER | seat` (seat 1..=255).
pub const SEAT_MARKER: usize = 0x4B53_0000;
/// Mouse messages promoted from pen / touch carry this signature (MI_WP_SIGNATURE).
pub const TOUCH_MARKER: usize = 0xFF51_5700;
pub const TOUCH_MARKER_MASK: usize = 0xFFFF_FF00;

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

/// Whether `extra` is a KeyMate virtual test device tag; returns the device number.
#[inline]
pub fn virtual_device_number(extra: usize) -> Option<u32> {
    let e = extra as u32 as usize;
    ((e & VIRTUAL_DEVICE_MASK) == VIRTUAL_DEVICE_MARKER).then_some((e & 0xFF) as u32)
}

/// External seat number carried in a dwExtraInfo value (`SEAT_MARKER | n`, n != 0).
pub fn seat_number(extra: usize) -> Option<u8> {
    let e = extra as u32 as usize;
    ((e & VIRTUAL_DEVICE_MASK) == SEAT_MARKER && e & 0xFF != 0).then_some((e & 0xFF) as u8)
}

/// Device id the router uses for seat `n`.
pub fn seat_device_id(n: u8) -> String {
    format!("seat-{n}")
}
