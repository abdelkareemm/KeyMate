//! Input device description shared by every backend.

use sha2::{Digest, Sha256};
use std::sync::Arc;

/// Stable id of the pseudo-device for pointer input that Windows reports without a device handle
/// (typically a precision touchpad on some drivers). All such input is treated as one assignable device.
pub const UNATTRIBUTED_POINTER_ID: &str = "BUILTIN-HANDLELESS-POINTER";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    Mouse,
    Keyboard,
    Touchpad,
    Touchscreen,
    Stylus,
    Digitizer,
    Consumer,
    Hid,
}

impl DeviceKind {
    /// Display name, identical to the C# kind strings.
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceKind::Mouse => "Mouse",
            DeviceKind::Keyboard => "Keyboard",
            DeviceKind::Touchpad => "Touchpad",
            DeviceKind::Touchscreen => "Touchscreen",
            DeviceKind::Stylus => "Stylus",
            DeviceKind::Digitizer => "Digitizer",
            DeviceKind::Consumer => "Consumer / media HID",
            DeviceKind::Hid => "HID",
        }
    }
    /// Devices that Raw Input attributes per packet (mouse and keyboard).
    pub fn attributable(self) -> bool {
        matches!(self, DeviceKind::Mouse | DeviceKind::Keyboard)
    }
}

#[derive(Clone, Debug)]
pub struct InputDevice {
    pub id: Arc<str>,
    pub name: String,
    pub kind: DeviceKind,
    pub connection: String,
    pub manufacturer: String,
    pub hardware_id: String,
    pub device_path: String,
    pub connected: bool,
    /// GetTickCount64 of the last packet from this device (0 = none yet).
    pub last_activity_ms: u64,
    pub capabilities: String,
}

/// Uppercase hex SHA-256 of UTF-8(uppercase(path)); `ToUpperInvariant` and `to_uppercase` agree on device paths (ASCII).
pub fn device_id(path: &str) -> String {
    let digest = Sha256::digest(path.to_uppercase().as_bytes());
    let mut s = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(s, "{b:02X}");
    }
    s
}
