//! Desktop helpers for the app: virtual screen, monitors, top-level windows, DPI awareness.

use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetSystemMetrics, GetWindowRect, IsIconic, IsWindowVisible, SetWindowPos,
    WindowFromPoint, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SWP_NOACTIVATE, SWP_NOZORDER,
};

use crate::util::{window_pid, window_title};

pub use keymate_platform::geom::{DesktopWindow, Monitor, RectI};

/// RECT → RectI.
pub fn rect(r: RECT) -> RectI {
    RectI::new(r.left, r.top, r.right, r.bottom)
}

/// Makes the process Per-Monitor-V2 DPI aware (call before creating windows). Returns success.
pub fn set_per_monitor_v2() -> bool {
    // SAFETY: process-wide setting with a predefined context value.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0 }
}

/// The virtual screen (all monitors).
pub fn virtual_screen() -> RectI {
    // SAFETY: plain metric queries.
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        RectI::new(
            x,
            y,
            x + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            y + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// All monitors, in enumeration order.
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(mon: HMONITOR, _: HDC, _: *mut RECT, param: LPARAM) -> i32 {
        // SAFETY: `param` is the &mut Vec passed below, alive for the whole enumeration.
        let list = unsafe { &mut *(param as *mut Vec<Monitor>) };
        // SAFETY: MONITORINFO is plain data; cbSize is set.
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        // SAFETY: valid monitor handle from the enumeration and an initialized MONITORINFO.
        if unsafe { GetMonitorInfoW(mon, &mut info) } != 0 {
            list.push(Monitor {
                bounds: rect(info.rcMonitor),
                work: rect(info.rcWork),
                primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        1
    }
    let mut list: Vec<Monitor> = Vec::new();
    // SAFETY: the callback only uses the Vec for the duration of the call.
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(cb),
            &mut list as *mut _ as LPARAM,
        )
    };
    list
}

/// Visible, non-minimized top-level windows with a title.
pub fn enumerate_windows() -> Vec<DesktopWindow> {
    unsafe extern "system" fn cb(hwnd: HWND, param: LPARAM) -> i32 {
        // SAFETY: `param` is the &mut Vec passed below.
        let list = unsafe { &mut *(param as *mut Vec<DesktopWindow>) };
        // SAFETY: plain queries on a window handle from the enumeration.
        unsafe {
            if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                return 1;
            }
            let title = window_title(hwnd as isize);
            if title.is_empty() {
                return 1;
            }
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut r);
            list.push(DesktopWindow {
                handle: hwnd as isize,
                pid: window_pid(hwnd as isize),
                title,
                bounds: rect(r),
            });
        }
        1
    }
    let mut list = Vec::new();
    // SAFETY: the callback only uses the Vec for the duration of the call.
    unsafe { EnumWindows(Some(cb), &mut list as *mut _ as LPARAM) };
    list
}

/// Moves / resizes a top-level window without activating it.
pub fn move_window(handle: isize, bounds: RectI) -> crate::Result<()> {
    // SAFETY: SetWindowPos accepts any handle and fails for invalid ones.
    let ok = unsafe {
        SetWindowPos(
            handle as HWND,
            std::ptr::null_mut(),
            bounds.left,
            bounds.top,
            bounds.width(),
            bounds.height(),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    if ok == 0 {
        Err(crate::last_error("SetWindowPos"))
    } else {
        Ok(())
    }
}

/// Deepest window at a screen point (WindowFromPoint).
pub fn window_at(x: i32, y: i32) -> isize {
    // SAFETY: plain query.
    unsafe { WindowFromPoint(windows_sys::Win32::Foundation::POINT { x, y }) as isize }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn has_a_primary_monitor() {
        let m = monitors();
        assert!(!m.is_empty());
        assert!(m.iter().any(|m| m.primary));
        assert!(!virtual_screen().is_empty());
    }
}
