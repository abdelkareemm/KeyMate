//! Owned CGEvents; private modifier state never reads combined session flags.
use super::ffi::{self, Cf};
pub fn key(pid: u32, vk: u8, down: bool, flags: u64) -> bool {
    let Some(code) = keymate_core::keycodes::vk_to_mac(vk) else {
        return false;
    };
    unsafe {
        let Some(e) = Cf::new(ffi::CGEventCreateKeyboardEvent(
            std::ptr::null_mut(),
            code,
            down,
        )) else {
            return false;
        };
        ffi::CGEventSetFlags(e.ptr() as _, flags);
        ffi::CGEventPostToPid(pid as i32, e.ptr() as _);
        true
    }
}
/// A real key press/release that also carries the character it types (so Shift results never depend on how the
/// app re-derives characters from the key code and flags).
pub fn key_with_text(pid: u32, vk: u8, down: bool, flags: u64, text: &str) -> bool {
    let Some(code) = keymate_core::keycodes::vk_to_mac(vk) else {
        return false;
    };
    let chars: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let Some(e) = Cf::new(ffi::CGEventCreateKeyboardEvent(
            std::ptr::null_mut(),
            code,
            down,
        )) else {
            return false;
        };
        ffi::CGEventSetFlags(e.ptr() as _, flags);
        ffi::CGEventKeyboardSetUnicodeString(e.ptr() as _, chars.len(), chars.as_ptr());
        ffi::CGEventPostToPid(pid as i32, e.ptr() as _);
        true
    }
}
pub fn text(pid: u32, text: &str) -> bool {
    if pid == 0 {
        return false;
    }
    let chars: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let Some(e) = Cf::new(ffi::CGEventCreateKeyboardEvent(
            std::ptr::null_mut(),
            0,
            true,
        )) else {
            return false;
        };
        ffi::CGEventKeyboardSetUnicodeString(e.ptr() as _, chars.len(), chars.as_ptr());
        ffi::CGEventSetFlags(e.ptr() as _, 0);
        ffi::CGEventPostToPid(pid as i32, e.ptr() as _);
        ffi::CGEventSetType(e.ptr() as _, ffi::kCGEventKeyUp);
        ffi::CGEventPostToPid(pid as i32, e.ptr() as _);
        true
    }
}
/// Names the window under the pointer on a posted mouse or wheel event (`kCGMouseEventWindowUnderMousePointer`
/// and `…ThatCanHandleThisEvent`). An event posted to a process has no window otherwise, and AppKit then drops
/// scrolls and hovers meant for a window that is not the key window (KeyMate's own window among them).
fn set_window(e: &Cf, window: isize) {
    if window > 0 {
        unsafe {
            ffi::CGEventSetIntegerValueField(e.ptr() as _, 91, window as i64);
            ffi::CGEventSetIntegerValueField(e.ptr() as _, 92, window as i64);
        }
    }
}
pub fn mouse(
    pid: u32,
    window: isize,
    x: f64,
    y: f64,
    button: Option<(u8, bool)>,
    flags: u64,
) -> bool {
    mouse_clicks(pid, window, x, y, button, flags, 1)
}

/// [`mouse`] with the click count AppKit reads for double and triple clicks (`kCGMouseEventClickState`).
pub fn mouse_clicks(
    pid: u32,
    window: isize,
    x: f64,
    y: f64,
    button: Option<(u8, bool)>,
    flags: u64,
    clicks: u8,
) -> bool {
    if pid == 0 {
        return false;
    }
    let kind = match button {
        None => 5,
        Some((0, true)) => 1,
        Some((0, false)) => 2,
        Some((1, true)) => 3,
        Some((1, false)) => 4,
        Some((_, true)) => 25,
        Some((_, false)) => 26,
    };
    unsafe {
        let Some(e) = Cf::new(ffi::CGEventCreateMouseEvent(
            std::ptr::null_mut(),
            kind,
            ffi::CGPoint { x, y },
            button.map(|b| b.0 as u32).unwrap_or(0),
        )) else {
            return false;
        };
        ffi::CGEventSetFlags(e.ptr() as _, flags);
        if button.is_some() {
            ffi::CGEventSetIntegerValueField(e.ptr() as _, 1, clicks.max(1) as i64);
        }
        set_window(&e, window);
        ffi::CGEventPostToPid(pid as i32, e.ptr() as _);
        true
    }
}
/// A pixel scroll event at (x, y). `delta` uses Windows wheel units and signs (+ = up / right); macOS's
/// horizontal axis is the other way round (+ = left).
fn wheel_event(x: f64, y: f64, delta: i16, horizontal: bool) -> Option<Cf> {
    // SAFETY: plain CoreGraphics constructor; the result is owned by Cf.
    let e = Cf::new(unsafe {
        ffi::CGEventCreateScrollWheelEvent2(
            std::ptr::null_mut(),
            0,
            2,
            if horizontal { 0 } else { delta as i32 },
            if horizontal { -(delta as i32) } else { 0 },
            0,
        )
    })?;
    // SAFETY: e is a live event.
    unsafe { ffi::CGEventSetLocation(e.ptr() as _, ffi::CGPoint { x, y }) };
    Some(e)
}

/// Scroll posted to one process. AppKit drops these (no window scrolls), so it is only a fallback; see
/// [`wheel_at`].
pub fn wheel(pid: u32, window: isize, x: f64, y: f64, delta: i16, horizontal: bool) -> bool {
    if pid == 0 {
        return false;
    }
    let Some(e) = wheel_event(x, y, delta, horizontal) else {
        return false;
    };
    set_window(&e, window);
    // SAFETY: e is a live event.
    unsafe { ffi::CGEventPostToPid(pid as i32, e.ptr() as _) };
    true
}

/// Scroll the window under (x, y) the way a real wheel does: the window server routes a scroll event by the
/// system cursor, so it is posted to the session with the cursor briefly at (x, y) and the cursor is put straight
/// back. Refused (false) while the system pointer's own button is held, so a person's drag is never disturbed.
pub fn wheel_at(x: f64, y: f64, delta: i16, horizontal: bool) -> bool {
    // SAFETY: plain state queries; 1 = kCGEventSourceStateHIDSystemState.
    if (0..3).any(|b| unsafe { ffi::CGEventSourceButtonState(1, b) }) {
        return false;
    }
    let Some(e) = wheel_event(x, y, delta, horizontal) else {
        return false;
    };
    // SAFETY: CGEventCreate(NULL) makes an event carrying the current cursor location; e is a live event.
    unsafe {
        let Some(now) = Cf::new(ffi::CGEventCreate(std::ptr::null_mut())) else {
            return false;
        };
        let back = ffi::CGEventGetLocation(now.ptr() as _);
        ffi::CGEventPost(1, e.ptr() as _); // kCGSessionEventTap
        if (back.x - x).abs() > 0.5 || (back.y - y).abs() > 0.5 {
            ffi::CGWarpMouseCursorPosition(back);
            // A warp briefly freezes the cursor against the mouse; reconnect at once.
            ffi::CGAssociateMouseAndMouseCursorPosition(true);
        }
    }
    true
}

pub fn motion(pid: u32, window: isize, x: f64, y: f64, buttons: u32, flags: u64) -> bool {
    if buttons == 0 {
        return mouse(pid, window, x, y, None, flags);
    }
    if pid == 0 {
        return false;
    }
    let button = buttons.trailing_zeros();
    let kind = match button {
        0 => 6,
        1 => 7,
        _ => 27,
    };
    unsafe {
        let Some(e) = Cf::new(ffi::CGEventCreateMouseEvent(
            std::ptr::null_mut(),
            kind,
            ffi::CGPoint { x, y },
            button,
        )) else {
            return false;
        };
        ffi::CGEventSetFlags(e.ptr() as _, flags);
        set_window(&e, window);
        ffi::CGEventPostToPid(pid as i32, e.ptr() as _);
        true
    }
}
