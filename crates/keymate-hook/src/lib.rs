//! KeyMate keyboard routing hook (`KeyMate.Hook64.dll` / `KeyMate.Hook32.dll`).
//!
//! Windows maps this DLL into every GUI process of the same bitness through a documented global
//! `WH_KEYBOARD` hook. For each key a thread is about to read, the hook asks the KeyMate router
//! (a message-only window on the router's input thread) whether to swallow the key, with
//! `SendMessageTimeoutW(router, WM_APP+0x4B, query, lParam)`.
//!
//! It fails open. If KeyMate does not answer within the timeout (35 ms by default), or is not running,
//! every key is delivered normally. Keys the router posted itself carry `KM_POSTED_BIT` in lParam and are never queried.
//!
//! Byte-for-byte behaviour of `native/keymate_hook.c`:
//! * the state is in the shared section `.kmshr` (`/SECTION:.kmshr,RWS`, see build.rs), which holds the router HWND,
//!   enabled flag, timeout, counters and timing,
//! * query = `vk | (GetTickCount() & 0x7FFFFF) << 8 | 0x8000_0000`, plus on x64 `pid << 32`. The pid is the receiving
//!   process, which the router uses to redirect keys when the foreground app forwards input to another process,
//! * the 32-bit DLL never queries from the installer thread (the host's own message loop),
//! * exports: `KmInstall`, `KmSetEnabled`, `KmUninstall`, `KmStats`, `KmTiming`, `KmResetStats` (stdcall).
//!
//! The hook procedure does not allocate, lock or panic: only atomics and plain Win32 calls.
#![cfg(windows)]
mod virtual_apis;

use core::sync::atomic::{AtomicI32, AtomicI64, AtomicIsize, AtomicU32, Ordering::Relaxed};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
#[cfg(target_pointer_width = "64")]
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
#[cfg(target_pointer_width = "32")]
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SendMessageTimeoutW, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, HHOOK,
    SMTO_ABORTIFHUNG, SMTO_BLOCK, WH_KEYBOARD, WM_APP,
};

/// Message the router window answers: wParam = query, lParam = the hook's lParam. Result 1 = swallow.
pub const WM_KM_KEY_QUERY: u32 = WM_APP + 0x4B;
/// lParam bit the router sets on keys it posts itself (bit 25 is reserved/unused by Windows for WM_KEY*).
pub const KM_POSTED_BIT: isize = 1 << 25;
/// Default and clamp range of the router answer timeout.
pub const DEFAULT_TIMEOUT_MS: i32 = 35;

// ---- state shared by every process that maps the DLL ----------------------------------------------------------
// Atomics have the same layout as the underlying integer, so they live in the RWS section like the C globals.
#[link_section = ".kmshr"]
static G_ROUTER: AtomicIsize = AtomicIsize::new(0);
#[link_section = ".kmshr"]
static G_ENABLED: AtomicI32 = AtomicI32::new(0);
#[link_section = ".kmshr"]
static G_TIMEOUT_MS: AtomicI32 = AtomicI32::new(DEFAULT_TIMEOUT_MS);
#[link_section = ".kmshr"]
static G_QUERIES: AtomicI32 = AtomicI32::new(0);
#[link_section = ".kmshr"]
static G_TIMEOUTS: AtomicI32 = AtomicI32::new(0);
#[link_section = ".kmshr"]
static G_ANSWERED: AtomicI32 = AtomicI32::new(0);
#[link_section = ".kmshr"]
static G_RTT_TOTAL: AtomicI64 = AtomicI64::new(0);
#[link_section = ".kmshr"]
static G_RTT_MAX: AtomicI64 = AtomicI64::new(0);
#[link_section = ".kmshr"]
#[cfg_attr(target_pointer_width = "64", allow(dead_code))]
static G_INSTALLER_THREAD: AtomicU32 = AtomicU32::new(0);

// ---- per-process state ------------------------------------------------------------------------------------------
static G_INSTANCE: AtomicIsize = AtomicIsize::new(0);
static G_HOOK: AtomicIsize = AtomicIsize::new(0);
static G_MESSAGE_HOOK: AtomicIsize = AtomicIsize::new(0);

fn qpc() -> i64 {
    let mut v = 0i64;
    // SAFETY: QueryPerformanceCounter writes one i64 to a valid pointer; it cannot fail on XP+.
    unsafe { QueryPerformanceCounter(&mut v) };
    v
}

#[cfg(target_pointer_width = "64")]
fn process_bits() -> usize {
    // SAFETY: GetCurrentProcessId has no preconditions.
    (unsafe { GetCurrentProcessId() } as usize) << 32
}

#[cfg(target_pointer_width = "32")]
fn process_bits() -> usize {
    0
}

#[cfg(target_pointer_width = "32")]
fn is_installer_thread() -> bool {
    // SAFETY: GetCurrentThreadId has no preconditions.
    (unsafe { GetCurrentThreadId() }) == G_INSTALLER_THREAD.load(Relaxed)
}

#[cfg(target_pointer_width = "64")]
fn is_installer_thread() -> bool {
    false
}

/// Builds the router query for a key (exposed for tests and for the router's decoder).
pub fn make_query(vk: usize, tick: u32, process_bits: usize) -> usize {
    (vk & 0xFF) | (((tick & 0x7F_FFFF) as usize) << 8) | 0x8000_0000 | process_bits
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        virtual_apis::prepare();
    }
    let router = G_ROUTER.load(Relaxed);
    if code == HC_ACTION as i32
        && G_ENABLED.load(Relaxed) != 0
        && router != 0
        && (lparam & KM_POSTED_BIT) == 0
        && !is_installer_thread()
    {
        // SAFETY: GetTickCount has no preconditions.
        let query = make_query(wparam, unsafe { GetTickCount() }, process_bits());
        G_QUERIES.fetch_add(1, Relaxed);
        let mut result: usize = 0;
        let start = qpc();
        // SAFETY: `router` is a window handle published by KmInstall. A stale or destroyed handle makes
        // SendMessageTimeoutW fail (return 0) rather than crash, and `result` is a valid out pointer.
        let ok = unsafe {
            SendMessageTimeoutW(
                router as HWND,
                WM_KM_KEY_QUERY,
                query,
                lparam,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                G_TIMEOUT_MS.load(Relaxed) as u32,
                &mut result,
            )
        };
        if ok != 0 {
            let rtt = qpc() - start;
            G_RTT_TOTAL.fetch_add(rtt, Relaxed);
            G_ANSWERED.fetch_add(1, Relaxed);
            G_RTT_MAX.fetch_max(rtt, Relaxed);
            if result == 1 {
                return 1;
            }
        } else {
            G_TIMEOUTS.fetch_add(1, Relaxed);
        }
    }
    // SAFETY: forwarding the unmodified hook arguments to the next hook is the documented contract.
    unsafe { CallNextHookEx(core::ptr::null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn message_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        virtual_apis::prepare();
    }
    unsafe { CallNextHookEx(core::ptr::null_mut(), code, wp, lp) }
}

/// Installs the global hook for this bitness and publishes the router window. Returns 1 on success.
/// `timeout_ms` outside 6..=199 selects the 35 ms default.
#[no_mangle]
pub extern "system" fn KmInstall(router: HWND, timeout_ms: i32) -> i32 {
    if G_HOOK.load(Relaxed) != 0 {
        G_ROUTER.store(router as isize, Relaxed);
        return 1;
    }
    let timeout = if (6..=199).contains(&timeout_ms) {
        timeout_ms
    } else {
        DEFAULT_TIMEOUT_MS
    };
    G_TIMEOUT_MS.store(timeout, Relaxed);
    #[cfg(target_pointer_width = "32")]
    // SAFETY: GetCurrentThreadId has no preconditions.
    G_INSTALLER_THREAD.store(unsafe { GetCurrentThreadId() }, Relaxed);
    G_ROUTER.store(router as isize, Relaxed);
    G_ENABLED.store(1, Relaxed);
    // SAFETY: keyboard_proc lives in this DLL, whose module handle (set in DllMain) is passed as hmod, as a global hook requires.
    let hook = unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD,
            Some(keyboard_proc),
            G_INSTANCE.load(Relaxed) as HINSTANCE,
            0,
        )
    };
    if hook.is_null() {
        G_ENABLED.store(0, Relaxed);
        G_ROUTER.store(0, Relaxed);
        return 0;
    }
    G_HOOK.store(hook as isize, Relaxed);
    let message_hook = unsafe {
        SetWindowsHookExW(
            windows_sys::Win32::UI::WindowsAndMessaging::WH_GETMESSAGE,
            Some(message_proc),
            G_INSTANCE.load(Relaxed) as HINSTANCE,
            0,
        )
    };
    G_MESSAGE_HOOK.store(message_hook as isize, Relaxed);
    1
}

/// Turns querying on (non-zero) or off without unhooking.
#[no_mangle]
pub extern "system" fn KmSetEnabled(enabled: i32) {
    G_ENABLED.store(i32::from(enabled != 0), Relaxed);
}

/// Removes the hook installed by this process and clears the router window.
#[no_mangle]
pub extern "system" fn KmUninstall() {
    G_ENABLED.store(0, Relaxed);
    G_ROUTER.store(0, Relaxed);
    let hook = G_HOOK.swap(0, Relaxed);
    let message_hook = G_MESSAGE_HOOK.swap(0, Relaxed);
    if message_hook != 0 {
        unsafe {
            UnhookWindowsHookEx(message_hook as HHOOK);
        }
    }
    if hook != 0 {
        // SAFETY: `hook` came from SetWindowsHookExW in this process and is unhooked exactly once (swap).
        unsafe { UnhookWindowsHookEx(hook as HHOOK) };
    }
}

/// Query and timeout counters across all processes. Either pointer may be null.
///
/// # Safety
/// Non-null pointers must point to writable `i32`s.
#[no_mangle]
pub unsafe extern "system" fn KmStats(queries: *mut i32, timeouts: *mut i32) {
    // SAFETY: caller contract — null or valid writable pointers.
    unsafe {
        if !queries.is_null() {
            *queries = G_QUERIES.load(Relaxed);
        }
        if !timeouts.is_null() {
            *timeouts = G_TIMEOUTS.load(Relaxed);
        }
    }
}

/// Router round-trip timing (QPC ticks) across all processes. Any pointer may be null.
///
/// # Safety
/// Non-null pointers must point to writable values of the declared types.
#[no_mangle]
pub unsafe extern "system" fn KmTiming(
    answered: *mut i32,
    total: *mut i64,
    max: *mut i64,
    freq: *mut i64,
) {
    // SAFETY: caller contract — null or valid writable pointers.
    unsafe {
        if !answered.is_null() {
            *answered = G_ANSWERED.load(Relaxed);
        }
        if !total.is_null() {
            *total = G_RTT_TOTAL.load(Relaxed);
        }
        if !max.is_null() {
            *max = G_RTT_MAX.load(Relaxed);
        }
        if !freq.is_null() {
            let mut f = 0i64;
            QueryPerformanceFrequency(&mut f);
            *freq = f;
        }
    }
}

/// Resets the shared counters and timing.
#[no_mangle]
pub extern "system" fn KmResetStats() {
    for c in [&G_QUERIES, &G_TIMEOUTS, &G_ANSWERED] {
        c.store(0, Relaxed);
    }
    G_RTT_TOTAL.store(0, Relaxed);
    G_RTT_MAX.store(0, Relaxed);
}

/// DLL entry point: remembers the module handle needed by `SetWindowsHookExW`.
///
/// # Safety
/// Called only by the Windows loader with this module's handle.
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    instance: HINSTANCE,
    reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        G_INSTANCE.store(instance as isize, Relaxed);
        // SAFETY: `instance` is this module's handle, which the loader passed in.
        unsafe { DisableThreadLibraryCalls(instance) };
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_layout_matches_c_hook() {
        let q = make_query(0x41, 0x1234_5678, 0);
        assert_eq!(q & 0xFF, 0x41);
        assert_eq!((q >> 8) & 0x7F_FFFF, 0x1234_5678 & 0x7F_FFFF);
        assert_ne!(q & 0x8000_0000, 0);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(make_query(0x41, 0, 77 << 32) >> 32, 77);
    }

    #[test]
    fn stats_reset_and_null_pointers() {
        KmResetStats();
        // SAFETY: null pointers are allowed by the contract.
        unsafe { KmStats(core::ptr::null_mut(), core::ptr::null_mut()) };
        let (mut q, mut t) = (5, 5);
        // SAFETY: valid pointers to locals.
        unsafe { KmStats(&mut q, &mut t) };
        assert_eq!((q, t), (0, 0));
    }
}
