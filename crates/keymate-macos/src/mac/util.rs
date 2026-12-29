//! Clocks and window/process lookups. Window handles are `CGWindowID`s.

use std::sync::OnceLock;

use super::desktop;
use super::ffi;

fn timebase() -> (u64, u64) {
    static TB: OnceLock<(u64, u64)> = OnceLock::new();
    *TB.get_or_init(|| {
        let mut tb = ffi::MachTimebase::default();
        // SAFETY: tb is a valid out-pointer.
        unsafe { ffi::mach_timebase_info(&mut tb) };
        if tb.denom == 0 {
            (1, 1)
        } else {
            (tb.numer as u64, tb.denom as u64)
        }
    })
}

/// Monotonic nanoseconds since boot.
fn now_ns() -> u64 {
    let (n, d) = timebase();
    // SAFETY: plain clock read.
    let t = unsafe { ffi::mach_absolute_time() };
    ((t as u128 * n as u128) / d as u128) as u64
}

/// Milliseconds since boot (the macOS analogue of GetTickCount64).
/// Current position of the system pointer, in global points.
pub fn cursor_pos() -> (f64, f64) {
    // SAFETY: a null-source event only carries the current pointer location; released by Cf.
    unsafe {
        match super::ffi::Cf::new(super::ffi::CGEventCreate(std::ptr::null_mut()) as _) {
            Some(e) => {
                let p = super::ffi::CGEventGetLocation(e.ptr() as _);
                (p.x, p.y)
            }
            None => (0., 0.),
        }
    }
}
pub fn tick_ms() -> u64 {
    now_ns() / 1_000_000
}

/// High-resolution timestamp in nanoseconds.
pub fn qpc() -> i64 {
    now_ns() as i64
}

pub fn qpc_freq() -> i64 {
    1_000_000_000
}

pub fn qpc_to_us(ticks: i64) -> f64 {
    ticks as f64 / 1000.0
}

/// Windows are top-level already on macOS.
pub fn root(h: isize) -> isize {
    h
}

pub fn window_pid(h: isize) -> u32 {
    desktop::window_info(h).map(|w| w.pid).unwrap_or(0)
}

/// Window title (needs Screen Recording permission for other apps' titles since macOS 10.15; falls back to the
/// app name).
pub fn window_title(h: isize) -> String {
    desktop::window_info(h).map(|w| w.title).unwrap_or_default()
}

/// The owning app's name (macOS has no window classes; per-app rules use this).
pub fn class_name(h: isize) -> String {
    desktop::window_info(h).map(|w| w.owner).unwrap_or_default()
}

/// Executable name of a process (`Safari`, `Code Helper`...).
pub fn process_name(pid: u32) -> String {
    let mut buf = [0u8; 256];
    // SAFETY: buffer and size match.
    let n = unsafe { ffi::proc_name(pid as i32, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf8_lossy(&buf[..n as usize]).into_owned()
}

/// Full executable path of a process.
pub fn process_path(pid: u32) -> String {
    let mut buf = vec![0u8; 4096];
    // SAFETY: buffer and size match.
    let n = unsafe { ffi::proc_pidpath(pid as i32, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf8_lossy(&buf[..n as usize]).into_owned()
}

pub fn current_pid() -> u32 {
    // SAFETY: plain call.
    unsafe { ffi::getpid() as u32 }
}
