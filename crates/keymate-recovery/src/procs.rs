//! Minimal process helpers over Toolhelp/Threading APIs (no external crates).

use std::ffi::c_void;
use std::path::PathBuf;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetExitCodeProcess, GetProcessTimes, OpenProcess,
    QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, GW_OWNER,
    WM_CLOSE,
};

/// Offset between FILETIME (1601) and .NET `DateTime` ticks (0001), in 100 ns units.
pub const FILETIME_TO_DOTNET_TICKS: i64 = 504_911_232_000_000_000;

#[derive(Debug, Clone)]
pub struct ProcEntry {
    pub pid: u32,
    pub exe: String,
}

pub fn current_pid() -> u32 {
    // SAFETY: no preconditions.
    unsafe { GetCurrentProcessId() }
}

pub fn session_of(pid: u32) -> Option<u32> {
    let mut s = 0u32;
    // SAFETY: `s` is a valid out pointer for the duration of the call.
    let ok = unsafe { ProcessIdToSessionId(pid, &mut s) };
    (ok != 0).then_some(s)
}

pub fn current_session() -> u32 {
    session_of(current_pid()).unwrap_or(u32::MAX)
}

/// Every process whose executable file name equals `exe_name` (case-insensitive).
pub fn by_name(exe_name: &str) -> Vec<ProcEntry> {
    all()
        .into_iter()
        .filter(|p| p.exe.eq_ignore_ascii_case(exe_name))
        .collect()
}

/// Same as [`by_name`] restricted to the caller's session.
pub fn by_name_in_session(exe_name: &str) -> Vec<ProcEntry> {
    let session = current_session();
    by_name(exe_name)
        .into_iter()
        .filter(|p| session_of(p.pid) == Some(session))
        .collect()
}

pub fn all() -> Vec<ProcEntry> {
    let mut out = Vec::new();
    // SAFETY: plain snapshot call; the handle is closed below.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return out;
    }
    // SAFETY: PROCESSENTRY32W is plain data; all-zero is a valid bit pattern.
    let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `snap` is a live snapshot handle and `e.dwSize` is initialised as the API requires.
    let mut ok = unsafe { Process32FirstW(snap, &mut e) };
    while ok != 0 {
        let len = e
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(e.szExeFile.len());
        out.push(ProcEntry {
            pid: e.th32ProcessID,
            exe: String::from_utf16_lossy(&e.szExeFile[..len]),
        });
        // SAFETY: as above.
        ok = unsafe { Process32NextW(snap, &mut e) };
    }
    // SAFETY: `snap` was returned by CreateToolhelp32Snapshot and is closed exactly once.
    unsafe { CloseHandle(snap) };
    out
}

/// Owned process handle; closed on drop.
pub struct Proc {
    pub pid: u32,
    handle: HANDLE,
}

// SAFETY: a process handle is a kernel object reference usable from any thread.
unsafe impl Send for Proc {}

impl Proc {
    /// Opens with query + synchronize, and terminate when permitted.
    pub fn open(pid: u32) -> Option<Proc> {
        let full = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
        // SAFETY: OpenProcess has no memory preconditions; null means failure.
        let mut h = unsafe { OpenProcess(full, 0, pid) };
        if h.is_null() {
            // SAFETY: as above.
            h = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    0,
                    pid,
                )
            };
        }
        (!h.is_null()).then_some(Proc { pid, handle: h })
    }

    pub fn image_path(&self) -> Option<PathBuf> {
        let mut buf = vec![0u16; 32_768];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` holds `len` u16s and `len` is updated with the written count.
        let ok = unsafe {
            QueryFullProcessImageNameW(self.handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
        };
        (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }

    /// Creation time as .NET UTC `DateTime.Ticks` (what `Process.StartTime.ToUniversalTime().Ticks` returns).
    pub fn start_ticks(&self) -> Option<i64> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut c, mut e, mut k, mut u) = (zero, zero, zero, zero);
        // SAFETY: four valid FILETIME out pointers.
        let ok = unsafe { GetProcessTimes(self.handle, &mut c, &mut e, &mut k, &mut u) };
        if ok == 0 {
            return None;
        }
        let ft = ((c.dwHighDateTime as i64) << 32) | c.dwLowDateTime as i64;
        Some(ft + FILETIME_TO_DOTNET_TICKS)
    }

    /// True once the process has exited (waits up to `timeout`).
    pub fn wait(&self, timeout: Duration) -> bool {
        let ms = timeout.as_millis().min(u32::MAX as u128 - 1) as u32;
        // SAFETY: valid handle opened with SYNCHRONIZE.
        unsafe { WaitForSingleObject(self.handle, ms) == WAIT_OBJECT_0 }
    }

    pub fn has_exited(&self) -> bool {
        self.wait(Duration::ZERO)
    }

    /// Exit code once exited (`STILL_ACTIVE` = 259 otherwise). Signed like .NET `Process.ExitCode`.
    pub fn exit_code(&self) -> Option<i32> {
        let mut code = 0u32;
        // SAFETY: valid handle and out pointer.
        let ok = unsafe { GetExitCodeProcess(self.handle, &mut code) };
        (ok != 0).then_some(code as i32)
    }

    pub fn terminate(&self, code: u32) -> bool {
        // SAFETY: valid handle; fails harmlessly without PROCESS_TERMINATE.
        unsafe { TerminateProcess(self.handle, code) != 0 }
    }

    /// Graceful stop: WM_CLOSE to its top-level windows, wait `grace`, then terminate and wait up to 5 s.
    pub fn stop(&self, grace: Duration) {
        if self.has_exited() {
            return;
        }
        close_top_level_windows(self.pid);
        if !self.wait(grace) {
            self.terminate(1);
            self.wait(Duration::from_secs(5));
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // SAFETY: handle came from OpenProcess and is closed exactly once.
        unsafe { CloseHandle(self.handle) };
    }
}

struct EnumState {
    pid: u32,
    posted: u32,
}

// SAFETY: EnumWindows callback; only invoked by `close_top_level_windows` with a valid EnumState pointer.
unsafe extern "system" fn post_close(hwnd: HWND, lparam: LPARAM) -> i32 {
    // SAFETY: lparam is the &mut EnumState passed to EnumWindows below, alive for the whole enumeration.
    let st = unsafe { &mut *(lparam as *mut EnumState) };
    let mut owner_pid = 0u32;
    // SAFETY: valid out pointer; hwnd comes from the enumeration.
    unsafe { GetWindowThreadProcessId(hwnd, &mut owner_pid) };
    // SAFETY: plain queries on a window handle supplied by EnumWindows.
    if owner_pid == st.pid
        && unsafe { IsWindowVisible(hwnd) } != 0
        && unsafe { GetWindow(hwnd, GW_OWNER) }.is_null()
    {
        // SAFETY: posting WM_CLOSE carries no pointers.
        if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } != 0 {
            st.posted += 1;
        }
    }
    1
}

/// Posts WM_CLOSE to each visible unowned top-level window of `pid` (≈ .NET `CloseMainWindow`). Returns windows posted.
pub fn close_top_level_windows(pid: u32) -> u32 {
    let mut st = EnumState { pid, posted: 0 };
    // SAFETY: callback only dereferences `st`, which outlives the synchronous EnumWindows call.
    unsafe {
        EnumWindows(
            Some(post_close),
            &mut st as *mut EnumState as *mut c_void as LPARAM,
        )
    };
    st.posted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_process_is_enumerated_and_openable() {
        let me = current_pid();
        assert!(all().iter().any(|p| p.pid == me));
        let p = Proc::open(me).expect("open self");
        assert!(!p.has_exited());
        let path = p.image_path().expect("image path");
        assert_eq!(path, std::env::current_exe().unwrap());
        let ticks = p.start_ticks().expect("start ticks");
        // .NET ticks for 2020-01-01 = 637134336000000000
        assert!(ticks > 637_134_336_000_000_000);
        assert_eq!(session_of(me), Some(current_session()));
    }

    #[test]
    fn child_exit_code_and_terminate() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/c", "exit", "7"])
            .spawn()
            .unwrap();
        let p = Proc::open(child.id()).unwrap();
        assert!(p.wait(Duration::from_secs(10)));
        assert_eq!(p.exit_code(), Some(7));
        let _ = child.wait();

        let mut child = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let p = Proc::open(child.id()).unwrap();
        assert!(!p.has_exited());
        p.stop(Duration::from_millis(200));
        assert!(p.has_exited());
        let _ = child.wait();
    }
}
