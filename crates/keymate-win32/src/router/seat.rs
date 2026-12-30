//! Input of external seats (AI agents, remote participants).
//!
//! A seat's input is injected with `SEAT_MARKER | seat` in dwExtraInfo. The low-level mouse hook swallows it like
//! physical input and Raw Input attributes it to device `seat-<n>`, so the router handles it exactly like a physical
//! mouse and keyboard of the seat's person: own logical pointer, hover/drag leases, posted or coordinated keys. Seat
//! input must only be sent while the router routes; otherwise it would move the real pointer or type natively.
use std::mem::size_of;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics;

use crate::SEAT_MARKER;

const MOUSEEVENTF_MOVE: u32 = 0x0001;
const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
const MOUSEEVENTF_WHEEL: u32 = 0x0800;
const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
const KEYEVENTF_KEYUP: u32 = 0x0002;

pub use keymate_platform::SeatMouseButton;

fn extra(seat: u8) -> usize {
    SEAT_MARKER | seat.max(1) as usize
}

fn send(inputs: &[INPUT]) -> bool {
    if inputs.is_empty() {
        return true;
    }
    // SAFETY: `inputs` is a valid slice of initialized INPUT structures whose active union member matches `type`.
    let n = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    n as usize == inputs.len()
}

fn mouse(seat: u8, dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: extra(seat),
            },
        },
    }
}

fn key(seat: u8, vk: u16, up: bool) -> INPUT {
    // SAFETY: plain query.
    let scan = unsafe { MapVirtualKeyW(u32::from(vk), 0) } as u16;
    let mut flags = if up { KEYEVENTF_KEYUP } else { 0 };
    if is_extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: extra(seat),
            },
        },
    }
}

/// Keys that need KEYEVENTF_EXTENDEDKEY (navigation block, right Ctrl/Alt, Windows keys, Apps, Divide, NumLock).
pub fn is_extended(vk: u16) -> bool {
    matches!(vk, 0x21..=0x2E | 0x5B..=0x5D | 0x6F | 0x90 | 0xA3 | 0xA5)
}

/// Normalized absolute coordinates (0..=65535 over the virtual screen) for a physical pixel.
pub fn normalize(x: i32, y: i32, vx: i32, vy: i32, vw: i32, vh: i32) -> (i32, i32) {
    let nx = ((x - vx) as f64 * 65535.0 / (vw - 1).max(1) as f64).round();
    let ny = ((y - vy) as f64 * 65535.0 / (vh - 1).max(1) as f64).round();
    (nx.clamp(0.0, 65535.0) as i32, ny.clamp(0.0, 65535.0) as i32)
}

/// The virtual screen: left, top, width, height.
pub fn virtual_screen() -> (i32, i32, i32, i32) {
    // SAFETY: plain queries (SM_XVIRTUALSCREEN .. SM_CYVIRTUALSCREEN).
    unsafe {
        (
            GetSystemMetrics(76),
            GetSystemMetrics(77),
            GetSystemMetrics(78),
            GetSystemMetrics(79),
        )
    }
}

/// Moves the seat's pointer to a physical virtual-screen pixel.
pub fn move_to(seat: u8, x: i32, y: i32) -> bool {
    let (vx, vy, vw, vh) = virtual_screen();
    let (nx, ny) = normalize(x, y, vx, vy, vw, vh);
    send(&[mouse(
        seat,
        nx,
        ny,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )])
}

/// Presses or releases a button at the seat's pointer.
pub fn button(seat: u8, b: SeatMouseButton, down: bool) -> bool {
    let flags = match (b, down) {
        (SeatMouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (SeatMouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (SeatMouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (SeatMouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        (SeatMouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (SeatMouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    };
    send(&[mouse(seat, 0, 0, 0, flags)])
}

/// Wheel at the seat's pointer (`delta` in WHEEL_DELTA units, positive = up / right).
pub fn wheel(seat: u8, delta: i32, horizontal: bool) -> bool {
    let flags = if horizontal {
        MOUSEEVENTF_HWHEEL
    } else {
        MOUSEEVENTF_WHEEL
    };
    send(&[mouse(seat, 0, 0, delta as u32, flags)])
}

/// Presses or releases a virtual key on the seat's keyboard.
pub fn key_event(seat: u8, vk: u16, up: bool) -> bool {
    send(&[key(seat, vk, up)])
}

/// Key strokes typing `c` on the current layout: (vk, shift, ctrl, alt), or None when the layout cannot type it.
pub fn strokes_for(c: char) -> Option<(u16, bool, bool, bool)> {
    let mut buf = [0u16; 2];
    let units = c.encode_utf16(&mut buf);
    if units.len() != 1 {
        return None;
    }
    // SAFETY: plain query.
    let v = unsafe { VkKeyScanW(units[0]) };
    if v == -1 {
        return None;
    }
    let v = v as u16;
    let (vk, mods) = (v & 0xFF, (v >> 8) & 0xFF);
    if mods & 0x38 != 0 {
        return None; // Hankaku / reserved modifier states
    }
    Some((vk, mods & 1 != 0, mods & 2 != 0, mods & 4 != 0))
}

/// Brings a top-level window to the foreground (restoring it if minimized). True when it is foreground afterwards.
pub fn raise_window(h: isize) -> bool {
    let ok = super::win::force_foreground(h);
    // Already the foreground window can still sit below another window (covered without taking the focus).
    // SAFETY: plain window call on a handle that may be invalid (it fails harmlessly).
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::BringWindowToTop(h as _);
    }
    ok
}

/// The foreground window's top-level window (0 if none).
pub fn foreground_top() -> isize {
    super::win::root(super::win::foreground())
}

/// Types one character with the seat's keyboard (modifiers pressed around it). False when the layout cannot type
/// it; the caller then delivers the character another way.
pub fn type_char(seat: u8, c: char) -> bool {
    let c = if c == '\n' { '\r' } else { c };
    let Some((vk, shift, ctrl, alt)) = strokes_for(c) else {
        return false;
    };
    let mut v = Vec::with_capacity(8);
    for (on, m) in [(shift, 0x10u16), (ctrl, 0x11), (alt, 0x12)] {
        if on {
            v.push(key(seat, m, false));
        }
    }
    v.push(key(seat, vk, false));
    v.push(key(seat, vk, true));
    for (on, m) in [(alt, 0x12u16), (ctrl, 0x11), (shift, 0x10)] {
        if on {
            v.push(key(seat, m, true));
        }
    }
    send(&v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_covers_the_virtual_screen() {
        assert_eq!(normalize(0, 0, 0, 0, 1920, 1080), (0, 0));
        assert_eq!(normalize(1919, 1079, 0, 0, 1920, 1080), (65535, 65535));
        assert_eq!(normalize(-1920, 0, -1920, 0, 3840, 1080), (0, 0));
        assert_eq!(normalize(5000, -50, 0, 0, 1920, 1080), (65535, 0));
        // round trip through the router's conversion stays within a pixel
        for x in [0, 1, 333, 960, 1918, 1919] {
            let (nx, _) = normalize(x, 0, 0, 0, 1920, 1080);
            let back = nx as f64 * 1919.0 / 65535.0;
            assert!((back - x as f64).abs() < 0.6, "{x} -> {back}");
        }
    }

    #[test]
    fn extended_keys() {
        assert!(is_extended(0x25)); // left arrow
        assert!(is_extended(0x2E)); // delete
        assert!(!is_extended(0x41));
        assert!(!is_extended(0x0D));
    }

    #[test]
    fn seat_marker_round_trips() {
        assert_eq!(crate::seat_number(extra(7)), Some(7));
        assert_eq!(crate::seat_number(extra(0)), Some(1));
        assert_eq!(crate::seat_number(0x4B4D_0007), None);
        assert_eq!(crate::seat_device_id(3), "seat-3");
    }
}
