//! The process-wide low-level mouse hook (WH_MOUSE_LL), on a dedicated highest-priority thread with its own
//! message loop.
//!
//! * **Passive mode** (always on while a `RawInputService` runs): it only classifies events. It counts injected
//!   events that carry no KeyMate marker, so the Raw Input service can tell injected handle-less input
//!   (SendInput from any process) from a real handle-less pointer such as a precision touchpad. This fixes the
//!   C# regression where synthetic input was captured as the touchpad pseudo-device.
//! * **Blocking mode** (router mouse routing active): physical events, and tagged virtual test devices when
//!   enabled, are swallowed (return 1). Raw Input still reports them and the router re-attributes them.
//!   Router injections (`ROUTER_MARKER`), pen/touch-promoted mouse messages and foreign injected input pass.
//!
//! The hook runs on its own thread because the router thread calls SendInput. With the hook on the same
//! thread, every injected event would wait for the router (C#: 120 ms avg / 300 ms p99).

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, WH_MOUSE_LL, WM_QUIT,
};

use crate::util::{qpc, tick_ms};
use crate::{
    ROUTER_MARKER, TOUCH_MARKER, TOUCH_MARKER_MASK, VIRTUAL_DEVICE_MARKER, VIRTUAL_DEVICE_MASK,
};

static BLOCKING: AtomicBool = AtomicBool::new(false);
static VIRTUAL_TEST: AtomicBool = AtomicBool::new(false);
static BLOCKED: AtomicU64 = AtomicU64::new(0);
static BLOCKED_WINDOW: AtomicU64 = AtomicU64::new(0);
static LAST_BLOCK_MS: AtomicU64 = AtomicU64::new(0);
static EVENTS: AtomicU64 = AtomicU64::new(0);
static UNMARKED_INJECTED: AtomicU64 = AtomicU64::new(0);
static LAST_UNMARKED_INJECTED_QPC: AtomicI64 = AtomicI64::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static THREAD_ID: AtomicU32 = AtomicU32::new(0);

struct HookThread {
    join: JoinHandle<()>,
    tid: u32,
}

static STATE: Mutex<(usize, Option<HookThread>)> = Mutex::new((0, None));

#[inline]
fn is_marked(extra: usize) -> bool {
    let e = extra as u32 as usize;
    e == ROUTER_MARKER
        || (e & VIRTUAL_DEVICE_MASK) == VIRTUAL_DEVICE_MARKER
        || crate::seat_number(e).is_some()
}

#[inline]
fn is_touch(extra: usize) -> bool {
    (extra as u32 as usize & TOUCH_MARKER_MASK) == TOUCH_MARKER
}

/// Decides whether the hook swallows an event (pure, unit-tested).
#[inline]
pub(crate) fn should_block(
    blocking: bool,
    virtual_test: bool,
    injected: bool,
    extra: usize,
) -> bool {
    if !blocking {
        return false;
    }
    let e = extra as u32 as usize;
    let test_device = virtual_test && (e & VIRTUAL_DEVICE_MASK) == VIRTUAL_DEVICE_MARKER;
    // External seats (AI agents, remote participants) are routed like physical mice of their person.
    let seat = crate::seat_number(e).is_some();
    (!injected || test_device || seat) && !is_touch(e) && e != ROUTER_MARKER
}

unsafe extern "system" fn proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam != 0 {
        // SAFETY: for HC_ACTION, lParam points to an MSLLHOOKSTRUCT owned by the system for the duration of the call.
        let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        EVENTS.fetch_add(1, Relaxed);
        let injected = (info.flags & LLMHF_INJECTED) != 0;
        let extra = info.dwExtraInfo;
        if injected && !is_marked(extra) && !is_touch(extra) {
            UNMARKED_INJECTED.fetch_add(1, Relaxed);
            LAST_UNMARKED_INJECTED_QPC.store(qpc(), Relaxed);
        }
        if should_block(
            BLOCKING.load(Relaxed),
            VIRTUAL_TEST.load(Relaxed),
            injected,
            extra,
        ) {
            BLOCKED.fetch_add(1, Relaxed);
            BLOCKED_WINDOW.fetch_add(1, Relaxed);
            LAST_BLOCK_MS.store(tick_ms(), Relaxed);
            return 1;
        }
    }
    // SAFETY: forwarding the unmodified arguments is the hook contract.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

fn spawn() -> Option<HookThread> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<(u32, bool)>(1);
    let join = std::thread::Builder::new()
        .name("KeyMate Mouse Hook".into())
        .spawn(move || {
            // SAFETY: plain thread APIs on the current thread; PeekMessage creates the message queue before anyone
            // posts WM_QUIT; the hook proc is a static function in this module.
            unsafe {
                SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
                let tid = GetCurrentThreadId();
                let mut msg: MSG = std::mem::zeroed();
                PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
                let hook = SetWindowsHookExW(
                    WH_MOUSE_LL,
                    Some(proc),
                    GetModuleHandleW(std::ptr::null()),
                    0,
                );
                let _ = tx.send((tid, !hook.is_null()));
                if hook.is_null() {
                    return;
                }
                INSTALLED.store(true, Relaxed);
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
                UnhookWindowsHookEx(hook);
                INSTALLED.store(false, Relaxed);
            }
        })
        .ok()?;
    match rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok((tid, true)) => {
            THREAD_ID.store(tid, Relaxed);
            LAST_BLOCK_MS.store(tick_ms(), Relaxed);
            Some(HookThread { join, tid })
        }
        _ => {
            let _ = join.join();
            None
        }
    }
}

fn stop_thread(t: HookThread) {
    // SAFETY: posting WM_QUIT to a thread id we own.
    unsafe { PostThreadMessageW(t.tid, WM_QUIT, 0, 0) };
    let _ = t.join.join();
    THREAD_ID.store(0, Relaxed);
}

/// Adds a user of the hook (the Raw Input service). Returns whether the hook is installed.
pub(crate) fn acquire() -> bool {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.0 += 1;
    if st.1.is_none() {
        st.1 = spawn();
    }
    st.1.is_some()
}

/// Removes a user; the last one unhooks.
pub(crate) fn release() {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.0 = st.0.saturating_sub(1);
    if st.0 == 0 {
        BLOCKING.store(false, Relaxed);
        if let Some(t) = st.1.take() {
            stop_thread(t);
        }
    }
}

/// Reinstalls the hook (Windows silently removes hooks that exceed LowLevelHooksTimeout). Returns success.
pub(crate) fn reinstall() -> bool {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = st.1.take() {
        stop_thread(t);
    }
    if st.0 > 0 {
        st.1 = spawn();
    }
    st.1.is_some()
}

pub(crate) fn installed() -> bool {
    INSTALLED.load(Relaxed)
}

pub(crate) fn set_blocking(on: bool, virtual_test_devices: bool) {
    VIRTUAL_TEST.store(virtual_test_devices, Relaxed);
    BLOCKED_WINDOW.store(0, Relaxed);
    LAST_BLOCK_MS.store(tick_ms(), Relaxed);
    BLOCKING.store(on && installed(), Relaxed);
}

pub(crate) fn blocking() -> bool {
    BLOCKING.load(Relaxed)
}

pub(crate) fn blocked_total() -> u64 {
    BLOCKED.load(Relaxed)
}

/// Blocked events since the last call (watchdog window).
pub(crate) fn take_blocked_window() -> u64 {
    BLOCKED_WINDOW.swap(0, Relaxed)
}

pub(crate) fn last_block_ms() -> u64 {
    LAST_BLOCK_MS.load(Relaxed)
}

/// Total events seen and the unmarked-injected counter with its last QPC time.
pub(crate) fn unmarked_injected() -> (u64, i64) {
    (
        UNMARKED_INJECTED.load(Relaxed),
        LAST_UNMARKED_INJECTED_QPC.load(Relaxed),
    )
}

#[allow(dead_code)]
pub(crate) fn events_seen() -> u64 {
    EVENTS.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_rules_match_csharp() {
        // physical input is blocked only while routing
        assert!(should_block(true, false, false, 0));
        assert!(!should_block(false, false, false, 0));
        // router's own injections pass
        assert!(!should_block(true, false, true, ROUTER_MARKER));
        assert!(!should_block(true, false, false, ROUTER_MARKER));
        // foreign injected input passes
        assert!(!should_block(true, false, true, 0));
        // virtual test devices are blocked only in test mode
        assert!(should_block(true, true, true, 0x4B4D_0001));
        assert!(!should_block(true, false, true, 0x4B4D_0001));
        // pen / touch promoted input stays native
        assert!(!should_block(true, false, false, 0xFF51_5701));
        // external seats are blocked (and routed) whenever routing, never otherwise
        assert!(should_block(true, false, true, 0x4B53_0001));
        assert!(!should_block(false, false, true, 0x4B53_0001));
        assert!(is_marked(0x4B53_0007));
        assert!(!is_marked(0x4B53_0000));
    }
}
