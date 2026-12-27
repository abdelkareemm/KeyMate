//! Input packets. The wire shape is the Windows RAWMOUSE / RAWKEYBOARD layout on every OS, so the router
//! engine, profiles, shortcuts and the remote protocol are identical everywhere.

use std::sync::Arc;

use crate::device::DeviceKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawPayload {
    /// `flags` = RAWMOUSE.usFlags (MOUSE_MOVE_ABSOLUTE = 1, MOUSE_VIRTUAL_DESKTOP = 2), `button_flags` =
    /// usButtonFlags (RI_MOUSE_*), `button_data` = wheel delta.
    Mouse {
        flags: u16,
        button_flags: u16,
        button_data: i16,
        dx: i32,
        dy: i32,
        extra: u32,
    },
    /// RAWKEYBOARD fields; `flags` RI_KEY_BREAK = 1, RI_KEY_E0 = 2, RI_KEY_E1 = 4.
    Keyboard {
        make_code: u16,
        flags: u16,
        vkey: u16,
        message: u32,
        extra: u32,
    },
    Hid {
        size: u32,
        count: u32,
    },
}

#[derive(Clone, Debug)]
pub struct RawPacket {
    /// Stable device id; `virtual-<n>` for tagged virtual test devices; `UNATTRIBUTED_POINTER_ID` for handle-less pointers.
    pub device_id: Arc<str>,
    pub kind: DeviceKind,
    pub payload: RawPayload,
    pub tick_ms: u64,
    /// Virtual test device number (extra = 0x4B4D00nn) when the packet is tagged, else None.
    pub virtual_device: Option<u8>,
    /// QPC time the packet was read (latency accounting).
    pub qpc: i64,
}

#[derive(Debug)]
pub enum ServiceEvent {
    Packets(Vec<RawPacket>),
    DevicesChanged,
    /// Ctrl+Alt+F11. The router has already failed open by the time this is received.
    EmergencyStop,
    Status(String),
}
