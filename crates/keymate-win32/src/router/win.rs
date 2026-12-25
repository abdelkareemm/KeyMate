//! Thin Win32 wrappers used by the router (all called on the input thread unless noted).

use std::cell::Cell;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, FILETIME, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, GetThreadTimes, IsImmersiveProcess, OpenProcess,
    OpenThread, PROCESS_QUERY_LIMITED_INFORMATION, THREAD_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, MapVirtualKeyW, SendInput, ToUnicodeEx, INPUT, INPUT_0,
    INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetAncestor, GetForegroundWindow, GetGUIThreadInfo, GetWindow, IsIconic,
    IsWindow, PostMessageW, SendMessageCallbackW, SetCursorPos, SetForegroundWindow, ShowWindow,
    WindowFromPoint, GA_ROOT, GUITHREADINFO, GW_OWNER, SW_RESTORE, WM_NULL,
};

use crate::util::{hwnd, window_tid};
use crate::ROUTER_MARKER;

thread_local! {
    /// Router window of the current (input) thread, for the TargetIdle callback.
    static ROUTER_HWND: Cell<isize> = const { Cell::new(0) };
}

pub fn set_router_hwnd(h: isize) {
    ROUTER_HWND.with(|c| c.set(h));
}

/// CPU time (user + kernel) of a thread in ms; 0 if unavailable. Any thread.
pub fn thread_cpu_ms(tid: u32) -> f64 {
    if tid == 0 {
        return 0.0;
    }
    // SAFETY: limited query access; the handle is closed below; FILETIMEs are plain out values.
    unsafe {
        let h = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid);
        if h.is_null() {
            return 0.0;
        }
        let z = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        let ok = GetThreadTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
        CloseHandle(h);
        if !ok {
            return 0.0;
        }
        let ft = |f: FILETIME| {
            ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0
        };
        ft(k) + ft(u)
    }
}

/// CPU cycles (TSC-based, exact rather than tick-sampled) charged to thread `tid`; 0 if unavailable.
pub fn thread_cycles(tid: u32) -> u64 {
    // SAFETY: limited query access; the handle is closed below; the cycle count is a plain out value.
    unsafe {
        let h = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid);
        if h.is_null() {
            return 0;
        }
        let mut cycles = 0u64;
        let ok =
            windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime(h, &mut cycles)
                != 0;
        CloseHandle(h);
        if ok {
            cycles
        } else {
            0
        }
    }
}

pub fn current_thread_id() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetCurrentThreadId() }
}

fn send(input: &INPUT) -> bool {
    // SAFETY: one fully initialized INPUT with its exact size.
    unsafe { SendInput(1, input, std::mem::size_of::<INPUT>() as i32) == 1 }
}

/// Marked mouse injection (the LL hook and Raw Input ignore events carrying ROUTER_MARKER).
pub fn send_mouse(flags: u32, dx: i32, dy: i32, data: u32) -> bool {
    send(&INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: ROUTER_MARKER,
            },
        },
    })
}

/// Marked key injection. `flags`: KEYEVENTF_EXTENDEDKEY (1) / KEYEVENTF_KEYUP (2).
pub fn send_key(vk: u16, scan: u16, flags: u32) -> bool {
    send(&INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: ROUTER_MARKER,
            },
        },
    })
}

pub fn key_up_flag() -> u32 {
    KEYEVENTF_KEYUP
}

/// PostMessageW; Err(last error) on failure.
pub fn post(h: isize, msg: u32, w: usize, l: isize) -> Result<(), u32> {
    // SAFETY: PostMessageW validates the handle.
    if unsafe { PostMessageW(hwnd(h), msg, w as WPARAM, l as LPARAM) } != 0 {
        Ok(())
    } else {
        // SAFETY: plain query right after the failing call.
        Err(unsafe { GetLastError() })
    }
}

/// Raises the calling thread to THREAD_PRIORITY_HIGHEST (input-path helper threads).
pub fn raise_thread_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    };
    // SAFETY: pseudo handle of the calling thread.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
}

pub fn set_cursor_pos(x: i32, y: i32) -> bool {
    // SAFETY: plain call.
    unsafe { SetCursorPos(x, y) != 0 }
}

pub fn double_click_time() -> u32 {
    // SAFETY: plain query.
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() }
        .clamp(100, 5000)
}

/// Width and height of the rectangle a second click must land in (SM_CXDOUBLECLK / SM_CYDOUBLECLK).
pub fn double_click_box() -> (i32, i32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXDOUBLECLK, SM_CYDOUBLECLK,
    };
    // SAFETY: plain queries.
    unsafe {
        (
            GetSystemMetrics(SM_CXDOUBLECLK).max(1),
            GetSystemMetrics(SM_CYDOUBLECLK).max(1),
        )
    }
}

/// Whether the window's class asks for double-click messages (CS_DBLCLKS); others get a plain press,
/// as Windows itself would deliver.
pub fn wants_double_clicks(h: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassLongPtrW, CS_DBLCLKS, GCL_STYLE};
    // SAFETY: plain query; an invalid handle returns 0.
    let style = unsafe { GetClassLongPtrW(hwnd(h), GCL_STYLE) } as u32;
    h != 0 && style & CS_DBLCLKS != 0
}

pub fn window_from_point(x: i32, y: i32) -> isize {
    // SAFETY: plain query.
    unsafe { WindowFromPoint(POINT { x, y }) as isize }
}

pub fn screen_to_client(h: isize, x: i32, y: i32) -> (i32, i32) {
    let mut p = POINT { x, y };
    // SAFETY: valid out pointer; invalid handles leave the point unchanged.
    unsafe { ScreenToClient(hwnd(h), &mut p) };
    (p.x, p.y)
}

pub fn foreground() -> isize {
    // SAFETY: plain query.
    unsafe { GetForegroundWindow() as isize }
}

pub fn root(h: isize) -> isize {
    if h == 0 {
        return 0;
    }
    // SAFETY: plain query.
    unsafe { GetAncestor(hwnd(h), GA_ROOT) as isize }
}

pub fn owner(h: isize) -> isize {
    if h == 0 {
        return 0;
    }
    // SAFETY: plain query.
    unsafe { GetWindow(hwnd(h), GW_OWNER) as isize }
}

pub fn is_window(h: isize) -> bool {
    // SAFETY: plain query.
    h != 0 && unsafe { IsWindow(hwnd(h)) } != 0
}

/// Focused window of a GUI thread (0 if none).
pub fn gui_focus(tid: u32) -> isize {
    // SAFETY: GUITHREADINFO is plain data with cbSize set.
    unsafe {
        let mut g: GUITHREADINFO = std::mem::zeroed();
        g.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(tid, &mut g) != 0 {
            g.hwndFocus as isize
        } else {
            0
        }
    }
}

pub fn async_key_down(vk: i32) -> bool {
    // SAFETY: plain query.
    (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
}

pub fn map_vk(code: u32, map_type: u32) -> u32 {
    // SAFETY: plain query.
    unsafe { MapVirtualKeyW(code, map_type) }
}

/// Keyboard layout of the thread owning `h`.
pub fn layout_of(h: isize) -> isize {
    // SAFETY: plain query.
    unsafe { GetKeyboardLayout(window_tid(h)) as isize }
}

/// ToUnicodeEx; returns (result, chars).
pub fn to_unicode(
    vk: u32,
    scan: u32,
    state: &[u8; 256],
    flags: u32,
    layout: isize,
) -> (i32, [u16; 8]) {
    let mut buf = [0u16; 8];
    // SAFETY: 256-byte key state, 8-wide output buffer and its length.
    let n = unsafe {
        ToUnicodeEx(
            vk,
            scan,
            state.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as i32,
            flags,
            layout as _,
        )
    };
    (n, buf)
}

/// Whether a process is a UWP/immersive app (keys must be delivered natively; it has no classic hook path).
pub fn is_immersive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: limited query handle closed below.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let r = IsImmersiveProcess(h) != 0;
        CloseHandle(h);
        r
    }
}

unsafe extern "system" fn idle_callback(_target: HWND, _msg: u32, data: usize, _result: LRESULT) {
    let router = ROUTER_HWND.with(|c| c.get());
    if router != 0 {
        // SAFETY: posting to our own router window.
        unsafe { PostMessageW(hwnd(router), super::WM_KM_IDLE, data, 0) };
    }
}

/// Asks `target`'s thread to process a WM_NULL; when it did (it is idle), WM_KM_IDLE(data) is posted to the router.
pub fn target_idle(target: isize, data: usize) -> bool {
    // SAFETY: the callback runs on this thread when it pumps messages; it only posts a message.
    unsafe { SendMessageCallbackW(hwnd(target), WM_NULL, 0, 0, Some(idle_callback), data) != 0 }
}

/// Brings `h` to the foreground. Windows only allows this under conditions; the classic workarounds (attach to the
/// foreground thread's input, an inert injected key that makes us "the last input" process) are tried in turn.
pub fn force_foreground(h: isize) -> bool {
    let target = hwnd(h);
    // SAFETY: plain window calls on a handle that may be invalid (they fail harmlessly).
    unsafe {
        if IsIconic(target) != 0 {
            ShowWindow(target, SW_RESTORE);
        }
        if SetForegroundWindow(target) != 0 && root(foreground()) == root(h) {
            return true;
        }
        let fg = foreground();
        let fg_tid = if fg != 0 { window_tid(fg) } else { 0 };
        let me = GetCurrentThreadId();
        let attached = fg_tid != 0 && fg_tid != me && AttachThreadInput(me, fg_tid, 1) != 0;
        BringWindowToTop(target);
        SetForegroundWindow(target);
        if attached {
            AttachThreadInput(me, fg_tid, 0);
        }
        if root(foreground()) == root(h) {
            return true;
        }
        // VK 0xE8 is unassigned: an injected press makes this process the last input source.
        send_key(0xE8, 0, 0);
        send_key(0xE8, 0, KEYEVENTF_KEYUP);
        SetForegroundWindow(target);
        root(foreground()) == root(h)
    }
}
