//! Helper-process marker.
//!
//! The watchdog, the MCP server, the automation worker and the relay are all modes of `KeyMate.exe`, so a process
//! named KeyMate.exe is not necessarily the app. A helper creates a named event `Local\KeyMateHelper-<pid>` at
//! startup and keeps it open until it exits; recovery uses it to tell helpers from apps (a live watchdog must not
//! count as "another KeyMate is running", and `--recover` stops helpers only after giving them time to exit).

use crate::paths;
use crate::procs::{self, ProcEntry};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE,
};

fn name(pid: u32) -> Vec<u16> {
    format!("Local\\KeyMateHelper-{pid}")
        .encode_utf16()
        .chain(Some(0))
        .collect()
}

/// Marks the current process as a KeyMate helper for its whole lifetime. Call before doing anything else.
pub fn mark_current_process() {
    let n = name(std::process::id());
    // SAFETY: `n` is a NUL-terminated UTF-16 string; the handle is intentionally kept open until process exit.
    let _ = unsafe { CreateEventW(std::ptr::null(), 1, 0, n.as_ptr()) };
}

/// True when `pid` marked itself with [`mark_current_process`].
pub fn is_helper(pid: u32) -> bool {
    let n = name(pid);
    // SAFETY: `n` is a NUL-terminated UTF-16 string; a returned handle is closed right away.
    unsafe {
        let h = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, n.as_ptr());
        if h.is_null() {
            return false;
        }
        CloseHandle(h);
    }
    true
}

/// KeyMate app processes (Rust `KeyMate.exe` or legacy `KeyMate.App.exe`) in this session, helpers excluded.
pub fn app_processes() -> Vec<ProcEntry> {
    [paths::APP_EXE, paths::LEGACY_APP_EXE]
        .iter()
        .flat_map(|n| procs::by_name_in_session(n))
        .filter(|e| !is_helper(e.pid))
        .collect()
}

/// KeyMate helper processes in this session other than ourselves: `KeyMate.exe` helper modes (watchdog, MCP,
/// automation worker, relay) and the separate `KeyMate.Recovery.exe` of older releases.
pub fn helper_processes() -> Vec<ProcEntry> {
    let me = procs::current_pid();
    let mut out: Vec<ProcEntry> = procs::by_name_in_session(paths::APP_EXE)
        .into_iter()
        .filter(|e| e.pid != me && is_helper(e.pid))
        .collect();
    out.extend(
        procs::by_name_in_session(paths::LEGACY_RECOVERY_EXE)
            .into_iter()
            .filter(|e| e.pid != me),
    );
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn marker_round_trip() {
        let me = std::process::id();
        assert!(!super::is_helper(u32::MAX - 7));
        super::mark_current_process();
        assert!(super::is_helper(me));
    }
}
