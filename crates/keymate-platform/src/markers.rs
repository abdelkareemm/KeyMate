//! Tags carried by injected input (`dwExtraInfo` on Windows, `kCGEventSourceUserData` on macOS).

/// Every input the router injects ("KMTE").
pub const ROUTER_MARKER: usize = 0x4B4D_5445;
/// Virtual test devices: `0x4B4D00nn`, nn = device number.
pub const VIRTUAL_DEVICE_MARKER: usize = 0x4B4D_0000;
pub const VIRTUAL_DEVICE_MASK: usize = 0xFFFF_FF00;
/// Input of external seats (AI agents, remote participants) carries `SEAT_MARKER | seat` (seat 1..=255).
pub const SEAT_MARKER: usize = 0x4B53_0000;
/// Mouse messages promoted from pen / touch carry this signature (MI_WP_SIGNATURE).
pub const TOUCH_MARKER: usize = 0xFF51_5700;
pub const TOUCH_MARKER_MASK: usize = 0xFFFF_FF00;

/// Whether `extra` is a KeyMate virtual test device tag; returns the device number.
#[inline]
pub fn virtual_device_number(extra: usize) -> Option<u32> {
    let e = extra as u32 as usize;
    ((e & VIRTUAL_DEVICE_MASK) == VIRTUAL_DEVICE_MARKER).then_some((e & 0xFF) as u32)
}

/// External seat number carried in an extra-info value (`SEAT_MARKER | n`, n != 0).
pub fn seat_number(extra: usize) -> Option<u8> {
    let e = extra as u32 as usize;
    ((e & VIRTUAL_DEVICE_MASK) == SEAT_MARKER && e & 0xFF != 0).then_some((e & 0xFF) as u8)
}

/// Device id the router uses for seat `n`.
pub fn seat_device_id(n: u8) -> String {
    format!("seat-{n}")
}

/// Mouse button of a seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatMouseButton {
    Left,
    Right,
    Middle,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn markers_round_trip() {
        assert_eq!(virtual_device_number(VIRTUAL_DEVICE_MARKER | 3), Some(3));
        assert_eq!(virtual_device_number(ROUTER_MARKER), None);
        assert_eq!(seat_number(SEAT_MARKER | 7), Some(7));
        assert_eq!(seat_number(SEAT_MARKER), None);
        assert_eq!(seat_device_id(2), "seat-2");
    }
}
