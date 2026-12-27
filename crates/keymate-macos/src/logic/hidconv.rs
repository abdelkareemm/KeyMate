//! IOHID input values → KeyMate's portable packet layout (Windows RAWMOUSE / RAWKEYBOARD on every OS).

use keymate_core::keycodes;
use keymate_platform::input::RawPayload;

pub const PAGE_GENERIC_DESKTOP: u32 = 0x01;
pub const PAGE_KEYBOARD: u32 = 0x07;
pub const PAGE_BUTTON: u32 = 0x09;
pub const PAGE_CONSUMER: u32 = 0x0C;
pub const USAGE_X: u32 = 0x30;
pub const USAGE_Y: u32 = 0x31;
pub const USAGE_WHEEL: u32 = 0x38;
pub const USAGE_AC_PAN: u32 = 0x238;

// RAWMOUSE.usButtonFlags.
pub const RI_MOUSE_LEFT_DOWN: u16 = 0x0001;
pub const RI_MOUSE_LEFT_UP: u16 = 0x0002;
pub const RI_MOUSE_RIGHT_DOWN: u16 = 0x0004;
pub const RI_MOUSE_RIGHT_UP: u16 = 0x0008;
pub const RI_MOUSE_MIDDLE_DOWN: u16 = 0x0010;
pub const RI_MOUSE_MIDDLE_UP: u16 = 0x0020;
pub const RI_MOUSE_BUTTON_4_DOWN: u16 = 0x0040;
pub const RI_MOUSE_BUTTON_4_UP: u16 = 0x0080;
pub const RI_MOUSE_BUTTON_5_DOWN: u16 = 0x0100;
pub const RI_MOUSE_BUTTON_5_UP: u16 = 0x0200;
pub const RI_MOUSE_WHEEL: u16 = 0x0400;
pub const RI_MOUSE_HWHEEL: u16 = 0x0800;
// RAWKEYBOARD.Flags.
pub const RI_KEY_BREAK: u16 = 1;
pub const RI_KEY_E0: u16 = 2;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
/// One wheel detent in Windows units.
pub const WHEEL_DELTA: i32 = 120;

/// What one IOHID value means for KeyMate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidEvent {
    Motion {
        dx: i32,
        dy: i32,
    },
    /// 0 left, 1 right, 2 middle, 3 back, 4 forward, …
    Button {
        index: u8,
        down: bool,
    },
    /// Wheel detents (positive = away from the user / right), already in Windows units (×120).
    Wheel {
        delta: i32,
        horizontal: bool,
    },
    /// HID keyboard usage.
    Key {
        usage: u16,
        down: bool,
    },
}

/// Classifies one IOHID value. `None` for elements KeyMate ignores (rollover / error usages, LEDs, vendor pages).
pub fn classify(page: u32, usage: u32, value: i64) -> Option<HidEvent> {
    let v = value.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    match (page, usage) {
        (PAGE_GENERIC_DESKTOP, USAGE_X) if v != 0 => Some(HidEvent::Motion { dx: v, dy: 0 }),
        (PAGE_GENERIC_DESKTOP, USAGE_Y) if v != 0 => Some(HidEvent::Motion { dx: 0, dy: v }),
        (PAGE_GENERIC_DESKTOP, USAGE_WHEEL) if v != 0 => Some(HidEvent::Wheel {
            delta: v.saturating_mul(WHEEL_DELTA),
            horizontal: false,
        }),
        (PAGE_CONSUMER, USAGE_AC_PAN) if v != 0 => Some(HidEvent::Wheel {
            delta: v.saturating_mul(WHEEL_DELTA),
            horizontal: true,
        }),
        (PAGE_BUTTON, 1..=32) => Some(HidEvent::Button {
            index: (usage - 1) as u8,
            down: v != 0,
        }),
        // 0x00 reserved, 0x01-0x03 rollover / POST fail / undefined error; 0xE8+ reserved.
        (PAGE_KEYBOARD, 0x04..=0xE7) => Some(HidEvent::Key {
            usage: usage as u16,
            down: v != 0,
        }),
        _ => None,
    }
}

/// RAWMOUSE button flags for a button transition (buttons above 5 have no Windows flag).
pub fn button_flags(index: u8, down: bool) -> u16 {
    let (d, u) = match index {
        0 => (RI_MOUSE_LEFT_DOWN, RI_MOUSE_LEFT_UP),
        1 => (RI_MOUSE_RIGHT_DOWN, RI_MOUSE_RIGHT_UP),
        2 => (RI_MOUSE_MIDDLE_DOWN, RI_MOUSE_MIDDLE_UP),
        3 => (RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_4_UP),
        4 => (RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_BUTTON_5_UP),
        _ => return 0,
    };
    if down {
        d
    } else {
        u
    }
}

/// Portable payload for a HID event (`extra` is 0: physical input).
pub fn payload(ev: HidEvent) -> Option<RawPayload> {
    Some(match ev {
        HidEvent::Motion { dx, dy } => RawPayload::Mouse {
            flags: 0,
            button_flags: 0,
            button_data: 0,
            dx,
            dy,
            extra: 0,
        },
        HidEvent::Button { index, down } => {
            let f = button_flags(index, down);
            if f == 0 {
                return None;
            }
            RawPayload::Mouse {
                flags: 0,
                button_flags: f,
                button_data: 0,
                dx: 0,
                dy: 0,
                extra: 0,
            }
        }
        HidEvent::Wheel { delta, horizontal } => RawPayload::Mouse {
            flags: 0,
            button_flags: if horizontal {
                RI_MOUSE_HWHEEL
            } else {
                RI_MOUSE_WHEEL
            },
            button_data: delta.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            dx: 0,
            dy: 0,
            extra: 0,
        },
        HidEvent::Key { usage, down } => {
            let vk = keycodes::hid_to_vk(usage)?;
            let (scan, e0) = keycodes::hid_to_scan(usage).unwrap_or((0, false));
            let alt = matches!(vk, 0x12 | 0xA4 | 0xA5);
            RawPayload::Keyboard {
                make_code: scan,
                flags: (if down { 0 } else { RI_KEY_BREAK }) | (if e0 { RI_KEY_E0 } else { 0 }),
                vkey: vk as u16,
                message: match (down, alt) {
                    (true, false) => WM_KEYDOWN,
                    (false, false) => WM_KEYUP,
                    (true, true) => WM_SYSKEYDOWN,
                    (false, true) => WM_SYSKEYUP,
                },
                extra: 0,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_values() {
        assert_eq!(
            classify(1, USAGE_X, 5),
            Some(HidEvent::Motion { dx: 5, dy: 0 })
        );
        assert_eq!(
            classify(1, USAGE_Y, -3),
            Some(HidEvent::Motion { dx: 0, dy: -3 })
        );
        assert_eq!(classify(1, USAGE_X, 0), None);
        assert_eq!(
            classify(9, 1, 1),
            Some(HidEvent::Button {
                index: 0,
                down: true
            })
        );
        assert_eq!(
            classify(1, USAGE_WHEEL, -1),
            Some(HidEvent::Wheel {
                delta: -120,
                horizontal: false
            })
        );
        assert_eq!(
            classify(PAGE_CONSUMER, USAGE_AC_PAN, 2),
            Some(HidEvent::Wheel {
                delta: 240,
                horizontal: true
            })
        );
        let p = payload(HidEvent::Button {
            index: 1,
            down: false,
        })
        .unwrap();
        assert!(matches!(
            p,
            RawPayload::Mouse {
                button_flags: RI_MOUSE_RIGHT_UP,
                ..
            }
        ));
        assert_eq!(
            payload(HidEvent::Button {
                index: 9,
                down: true
            }),
            None
        );
    }

    #[test]
    fn keyboard_values() {
        assert_eq!(classify(7, 0x01, 1), None); // ErrorRollOver
        assert_eq!(
            classify(7, 0x04, 1),
            Some(HidEvent::Key {
                usage: 4,
                down: true
            })
        );
        let p = payload(HidEvent::Key {
            usage: 0x04,
            down: true,
        })
        .unwrap();
        assert_eq!(
            p,
            RawPayload::Keyboard {
                make_code: 0x1E,
                flags: 0,
                vkey: 0x41,
                message: WM_KEYDOWN,
                extra: 0
            }
        );
        // Up arrow release: E0 + BREAK.
        let p = payload(HidEvent::Key {
            usage: 0x52,
            down: false,
        })
        .unwrap();
        assert_eq!(
            p,
            RawPayload::Keyboard {
                make_code: 0x48,
                flags: 3,
                vkey: 0x26,
                message: WM_KEYUP,
                extra: 0
            }
        );
        // Option is Alt: system key messages like Windows.
        let p = payload(HidEvent::Key {
            usage: 0xE2,
            down: true,
        })
        .unwrap();
        assert!(matches!(
            p,
            RawPayload::Keyboard {
                vkey: 0xA4,
                message: WM_SYSKEYDOWN,
                ..
            }
        ));
    }
}
