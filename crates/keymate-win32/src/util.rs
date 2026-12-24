//! Small Win32 helpers shared by the modules. No allocation on the hot paths except where noted.

use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetWindowThreadProcessId, InternalGetWindowText, GA_ROOT,
};

/// NUL-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// UTF-16 (optionally NUL-terminated) to String.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Milliseconds since boot (GetTickCount64).
#[inline]
pub fn tick_ms() -> u64 {
    // SAFETY: no preconditions.
    unsafe { GetTickCount64() }
}

/// QueryPerformanceCounter ticks.
#[inline]
pub fn qpc() -> i64 {
    let mut v = 0i64;
    // SAFETY: writes one i64 to a valid pointer.
    unsafe { QueryPerformanceCounter(&mut v) };
    v
}

/// QueryPerformanceFrequency (ticks per second), cached.
pub fn qpc_freq() -> i64 {
    static F: OnceLock<i64> = OnceLock::new();
    *F.get_or_init(|| {
        let mut v = 0i64;
        // SAFETY: writes one i64 to a valid pointer.
        unsafe { QueryPerformanceFrequency(&mut v) };
        v.max(1)
    })
}

/// QPC ticks to microseconds.
#[inline]
pub fn qpc_to_us(ticks: i64) -> f64 {
    ticks as f64 * 1e6 / qpc_freq() as f64
}

#[inline]
pub fn hwnd(h: isize) -> HWND {
    h as HWND
}

/// Top-level ancestor (GA_ROOT) of a window, 0 for 0.
#[inline]
pub fn root(h: isize) -> isize {
    if h == 0 {
        return 0;
    }
    // SAFETY: GetAncestor accepts any handle value and returns null for invalid ones.
    unsafe { GetAncestor(hwnd(h), GA_ROOT) as isize }
}

/// Process id owning a window (0 if invalid).
#[inline]
pub fn window_pid(h: isize) -> u32 {
    let mut pid = 0u32;
    // SAFETY: valid out pointer; any handle value is accepted.
    unsafe { GetWindowThreadProcessId(hwnd(h), &mut pid) };
    pid
}

/// Thread id owning a window (0 if invalid).
#[inline]
pub fn window_tid(h: isize) -> u32 {
    // SAFETY: a null out pointer is allowed.
    unsafe { GetWindowThreadProcessId(hwnd(h), std::ptr::null_mut()) }
}

/// Window class name (allocates).
pub fn class_name(h: isize) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: buffer and its length match.
    let n = unsafe { GetClassNameW(hwnd(h), buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Window title without sending messages to the window (InternalGetWindowText never blocks on a hung app).
pub fn window_title(h: isize) -> String {
    if h == 0 {
        return String::new();
    }
    let mut buf = [0u16; 256];
    // SAFETY: buffer and its length match.
    let n = unsafe { InternalGetWindowText(hwnd(h), buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Executable file name without extension (e.g. "notepad") of a process; empty if not accessible.
pub fn process_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    // SAFETY: limited query access; the handle is closed below.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: buffer and its length match; h is a valid process handle.
    let ok =
        unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) };
    // SAFETY: closing the handle opened above exactly once.
    unsafe { CloseHandle(h) };
    if ok == 0 {
        return String::new();
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let file = path.rsplit(['\\', '/']).next().unwrap_or("");
    match file.rfind('.') {
        Some(i) => file[..i].to_string(),
        None => file.to_string(),
    }
}

/// Owned kernel handle closed on drop.
pub struct OwnedHandle(pub windows_sys::Win32::Foundation::HANDLE);
// SAFETY: kernel handles may be used and closed from any thread.
unsafe impl Send for OwnedHandle {}
// SAFETY: see above; the wrapper exposes no interior mutability.
unsafe impl Sync for OwnedHandle {}
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle is owned by this wrapper and closed exactly once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wide_roundtrip() {
        let w = wide("héllo");
        assert_eq!(*w.last().unwrap(), 0);
        assert_eq!(from_wide(&w), "héllo");
    }
    #[test]
    fn own_process_name() {
        let n = process_name(std::process::id());
        assert!(!n.is_empty());
        assert!(!n.contains('.'));
    }
}
