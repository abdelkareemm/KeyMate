//! KeyMate platform layer: the portable types every OS backend shares, and the contract backends implement.
//!
//! The app never talks to an OS directly. It imports one backend crate — `keymate-win32` on Windows,
//! `keymate-macos` on macOS (or [`stub`] until that exists) — and every backend exposes the same module paths
//! with the same signatures. The types here are the shared vocabulary: input packets use the Windows
//! RAWMOUSE / RAWKEYBOARD layout and Windows virtual-key codes on every OS, so the router engine, saved
//! profiles, shortcuts, the SDK and the remote protocol behave identically across machines.
//!
//! See docs/rust/PLATFORM.md.

pub mod clipboard;
pub mod device;
pub mod geom;
pub mod input;
pub mod markers;
pub mod paths;
pub mod power;
pub mod router;
#[cfg(not(windows))]
pub mod stub;
pub mod traits;
pub use keymate_core::backend;
pub mod tray;

pub use device::{device_id, DeviceKind, InputDevice, UNATTRIBUTED_POINTER_ID};
pub use geom::{DesktopWindow, Monitor, RectI};
pub use input::{RawPacket, RawPayload, ServiceEvent};
pub use markers::*;
pub use traits::{InputServiceApi, RouterApi};

/// Name of the OS this build targets, for diagnostics and the remote handshake.
pub const OS_NAME: &str = if cfg!(windows) {
    "Windows"
} else if cfg!(target_os = "macos") {
    "macOS"
} else {
    "Unknown"
};
