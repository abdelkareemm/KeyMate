//! Virtual-device input injection and window helpers shared by the functional, perf and compat modes.
//!
//! Virtual test devices: every injected event carries dwExtraInfo 0x4B4D00nn (n = device number); the Raw Input
//! service attributes it to "virtual-n" when the router runs with `virtual_test_devices`.

use std::mem::size_of;
use std::thread::sleep;
use std::time::{Duration, Instant};

use keymate_win32::util::{from_wide, wide};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD,
    INPUT_MOUSE, KEYBDINPUT, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetAncestor, GetCursorPos, GetForegroundWindow, GetSystemMetrics,
    GetWindowRect, SendMessageTimeoutW, SMTO_ABORTIFHUNG,
};

pub const VIRTUAL_MARK: usize = 0x4B4D_0000;

pub fn h(x: isize) -> HWND {
    x as HWND
}

pub fn send(dev: u32, mut input: INPUT) {
    // SAFETY: the union member written matches `input.r#type`.
    unsafe {
        if input.r#type == INPUT_MOUSE {
            input.Anonymous.mi.dwExtraInfo = VIRTUAL_MARK | dev as usize;
        } else {
            input.Anonymous.ki.dwExtraInfo = VIRTUAL_MARK | dev as usize;
        }
        SendInput(1, &input, size_of::<INPUT>() as i32);
    }
}

pub fn mouse(dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

pub fn key_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn metric(i: i32) -> i32 {
    // SAFETY: plain query.
    unsafe { GetSystemMetrics(i) }
}

/// Absolute virtual-desktop move (deterministic, no ballistics).
pub fn move_to(dev: u32, x: f64, y: f64) {
    move_to_nowait(dev, x, y);
    sleep(Duration::from_millis(40));
}

pub fn move_to_nowait(dev: u32, x: f64, y: f64) {
    let (vx, vy, vw, vh) = (metric(76), metric(77), metric(78), metric(79));
    let dx = ((x - vx as f64) * 65535.0 / (vw - 1) as f64).round() as i32;
    let dy = ((y - vy as f64) * 65535.0 / (vh - 1) as f64).round() as i32;
    send(dev, mouse(dx, dy, 0, 0x8001 | 0x4000));
}

pub fn rel(dev: u32, dx: i32, dy: i32) {
    send(dev, mouse(dx, dy, 0, 1));
}

pub fn down(dev: u32) {
    send(dev, mouse(0, 0, 0, 2));
    sleep(Duration::from_millis(30));
}

pub fn up(dev: u32) {
    send(dev, mouse(0, 0, 0, 4));
    sleep(Duration::from_millis(30));
}

pub fn click(dev: u32) {
    down(dev);
    up(dev);
    sleep(Duration::from_millis(60));
}

pub fn wheel(dev: u32, delta: i32) {
    send(dev, mouse(0, 0, delta as u32, 0x0800));
    sleep(Duration::from_millis(40));
}

pub fn key(dev: u32, vk: u16, is_up: bool) {
    key_nowait(dev, vk, is_up);
    sleep(Duration::from_millis(15));
}

pub fn key_nowait(dev: u32, vk: u16, is_up: bool) {
    let ext = (0x21..=0x2E).contains(&vk) || vk == 0xA3 || vk == 0xA5;
    // SAFETY: plain query.
    let scan = unsafe { MapVirtualKeyW(vk as u32, 0) } as u16;
    send(
        dev,
        key_input(vk, scan, (if is_up { 2 } else { 0 }) | ext as u32),
    );
}

pub fn tap(dev: u32, vk: u16) {
    key(dev, vk, false);
    key(dev, vk, true);
}

pub fn chord(dev: u32, modifier: u16, vk: u16) {
    key(dev, modifier, false);
    tap(dev, vk);
    key(dev, modifier, true);
    sleep(Duration::from_millis(30));
}

/// (vk, needs shift) for a character on the current layout.
pub fn vk_of(c: char) -> (u16, bool) {
    // SAFETY: plain query.
    let v = unsafe { VkKeyScanW(c as u16) } as u16;
    (v & 0xFF, v & 0x100 != 0)
}

pub fn type_char(dev: u32, c: char, shift: bool) {
    let (vk, s) = vk_of(c);
    let shift = shift || s;
    if shift {
        key(dev, 0xA0, false);
    }
    key(dev, vk, false);
    key(dev, vk, true);
    if shift {
        key(dev, 0xA0, true);
    }
}

pub fn type_str(dev: u32, s: &str) {
    for c in s.chars() {
        type_char(dev, c, false);
    }
}

pub fn async_down(vk: i32) -> bool {
    // SAFETY: plain query.
    unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 != 0 }
}

pub fn foreground() -> isize {
    // SAFETY: plain query.
    unsafe { GetForegroundWindow() as isize }
}

pub fn root(w: isize) -> isize {
    // SAFETY: plain query; invalid handles return null.
    unsafe { GetAncestor(h(w), 2) as isize }
}

pub fn cursor() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: valid out pointer.
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct R {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

impl R {
    pub fn cx(&self) -> f64 {
        ((self.l + self.r) / 2) as f64
    }
    pub fn cy(&self) -> f64 {
        ((self.t + self.b) / 2) as f64
    }
}

pub fn rect(w: isize) -> R {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: valid out pointer; invalid handles leave it zeroed.
    unsafe { GetWindowRect(h(w), &mut r) };
    R {
        l: r.left,
        t: r.top,
        r: r.right,
        b: r.bottom,
    }
}

pub fn find(title: &str) -> isize {
    let t = wide(title);
    // SAFETY: NUL-terminated string.
    unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) as isize }
}

pub fn first_child(w: isize, class: Option<&str>) -> isize {
    let c = class.map(wide);
    // SAFETY: optional NUL-terminated class name.
    unsafe {
        FindWindowExW(
            h(w),
            std::ptr::null_mut(),
            c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            std::ptr::null(),
        ) as isize
    }
}

pub fn wait_window(title: &str) -> isize {
    for _ in 0..100 {
        let w = find(title);
        if w != 0 {
            sleep(Duration::from_millis(200));
            return w;
        }
        sleep(Duration::from_millis(100));
    }
    0
}

pub fn send_msg(w: isize, msg: u32, wp: usize, lp: isize) -> isize {
    let mut out: usize = 0;
    // SAFETY: SendMessageTimeout with a 2 s cap so a hung target cannot hang the test.
    unsafe { SendMessageTimeoutW(h(w), msg, wp, lp, SMTO_ABORTIFHUNG, 2000, &mut out) };
    out as isize
}

pub fn text(w: isize) -> String {
    let mut buf = vec![0u16; 65536];
    let n = send_msg(w, 0x0D, buf.len(), buf.as_mut_ptr() as isize).max(0) as usize;
    from_wide(&buf[..n.min(buf.len())])
}

pub fn set_text(w: isize, s: &str) {
    let t = wide(s);
    send_msg(w, 0x0C, 0, t.as_ptr() as isize);
}

/// Screen position of the middle of character `i` in an Edit control (EM_POSFROMCHAR + ClientToScreen).
pub fn char_pos(w: isize, i: usize) -> (f64, f64) {
    let r = send_msg(w, 0xD6, i, 0) as u32;
    let mut p = POINT {
        x: (r & 0xFFFF) as i16 as i32 + 3,
        y: (r >> 16) as i16 as i32 + 6,
    };
    // SAFETY: valid out pointer; an invalid handle leaves the point unchanged.
    unsafe { windows_sys::Win32::Graphics::Gdi::ClientToScreen(h(w), &mut p) };
    (p.x as f64, p.y as f64)
}

pub fn get_sel(w: isize) -> (u32, u32) {
    // EM_GETSEL also returns start | end << 16 (no pointers needed across processes).
    let r = send_msg(w, 0xB0, 0, 0) as u32;
    (r & 0xFFFF, r >> 16)
}

pub fn wait_until(ms: u64, mut f: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        if f() {
            return true;
        }
        sleep(Duration::from_millis(20));
    }
    f()
}

pub fn esc(s: &str) -> String {
    s.replace('\r', "\\r").replace('\n', "\\n")
}

pub fn ms(n: u64) {
    sleep(Duration::from_millis(n));
}

// ------------------------------------------------------------------ clipboard

pub mod clipboard {
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };

    const CF_UNICODETEXT: u32 = 13;

    fn open() -> bool {
        for _ in 0..20 {
            // SAFETY: no owner window.
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        false
    }

    pub fn get() -> Option<String> {
        if !open() {
            return None;
        }
        // SAFETY: clipboard is open; the handle is locked only while reading and the data is NUL-terminated UTF-16.
        let r = unsafe {
            if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
                None
            } else {
                let hd = GetClipboardData(CF_UNICODETEXT);
                let p = GlobalLock(hd as _) as *const u16;
                if p.is_null() {
                    None
                } else {
                    let mut n = 0;
                    while *p.add(n) != 0 {
                        n += 1;
                    }
                    let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                    GlobalUnlock(hd as _);
                    Some(s)
                }
            }
        };
        // SAFETY: opened above.
        unsafe { CloseClipboard() };
        r
    }

    pub fn set(s: &str) {
        if !open() {
            return;
        }
        let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: clipboard is open; the global block is sized for `w`; ownership passes to the clipboard on success.
        unsafe {
            EmptyClipboard();
            let g = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
            if !g.is_null() {
                let p = GlobalLock(g) as *mut u16;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                    GlobalUnlock(g);
                    if SetClipboardData(CF_UNICODETEXT, g as HANDLE).is_null() {
                        GlobalFree(g);
                    }
                }
            }
            CloseClipboard();
        }
    }
}
