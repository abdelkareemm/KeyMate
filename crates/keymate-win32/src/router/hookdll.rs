//! The keyboard hook DLL (`KeyMate.Hook64.dll`, crates/keymate-hook) and the 32-bit host process
//! (`KeyMate.Hook32Host.exe`).
//!
//! The global WH_KEYBOARD hook is installed from a dedicated thread that only pumps messages: Windows marshals hook
//! calls for processes of the other bitness to the installing thread, so it must never be the router thread
//! (otherwise every 32-bit app's keys wait for the router during stalls). The 64-bit hook is installed after the
//! 32-bit host's hook (the newest hook runs first), so 64-bit apps run it in-process.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HANDLE, HMODULE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateProcessW, GetCurrentThread, GetCurrentThreadId, SetThreadPriority,
    TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
    THREAD_PRIORITY_ABOVE_NORMAL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP, WM_QUIT,
};

use crate::util::{tick_ms, wide, OwnedHandle};
use crate::Error;

const WM_REINSTALL: u32 = WM_APP + 0x4C;

type InstallFn = unsafe extern "system" fn(HWND, i32) -> i32;
type VoidFn = unsafe extern "system" fn();
type SetEnabledFn = unsafe extern "system" fn(i32);
type StatsFn = unsafe extern "system" fn(*mut i32, *mut i32);
type TimingFn = unsafe extern "system" fn(*mut i32, *mut i64, *mut i64, *mut i64);

/// Directory with the hook binaries: `KEYMATE_HOOK_DIR`, else the executable's directory.
pub fn hook_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("KEYMATE_HOOK_DIR") {
        return PathBuf::from(d);
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_default()
}

/// Function pointers of a loaded KeyMate.Hook64.dll. The module stays loaded for the life of the process
/// (unloading a hook DLL while other processes may still call into it is unsafe).
#[derive(Clone, Copy)]
pub(crate) struct HookDll {
    install: InstallFn,
    uninstall: VoidFn,
    set_enabled: SetEnabledFn,
    stats: StatsFn,
    timing: TimingFn,
    reset: VoidFn,
}

// SAFETY: plain function pointers into a module that is never unloaded.
unsafe impl Send for HookDll {}
// SAFETY: as above.
unsafe impl Sync for HookDll {}

impl HookDll {
    pub fn load() -> Result<Self, Error> {
        let path = hook_dir().join("KeyMate.Hook64.dll");
        let w = wide(&path.to_string_lossy());
        // SAFETY: NUL-terminated absolute path.
        let module: HMODULE = unsafe { LoadLibraryW(w.as_ptr()) };
        if module.is_null() {
            return Err(Error::Missing(format!(
                "{} (KeyMate.Hook64.dll)",
                path.display()
            )));
        }
        let get = |name: &[u8]| {
            // SAFETY: loaded module, NUL-terminated ASCII export name.
            unsafe { GetProcAddress(module, name.as_ptr()) }
                .ok_or_else(|| Error::Missing("KeyMate.Hook64.dll export".into()))
        };
        // SAFETY: the exports have these exact signatures (crates/keymate-hook/src/lib.rs).
        unsafe {
            Ok(Self {
                install: std::mem::transmute::<unsafe extern "system" fn() -> isize, InstallFn>(
                    get(b"KmInstall\0")?,
                ),
                uninstall: std::mem::transmute::<unsafe extern "system" fn() -> isize, VoidFn>(
                    get(b"KmUninstall\0")?,
                ),
                set_enabled: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    SetEnabledFn,
                >(get(b"KmSetEnabled\0")?),
                stats: std::mem::transmute::<unsafe extern "system" fn() -> isize, StatsFn>(get(
                    b"KmStats\0",
                )?),
                timing: std::mem::transmute::<unsafe extern "system" fn() -> isize, TimingFn>(get(
                    b"KmTiming\0",
                )?),
                reset: std::mem::transmute::<unsafe extern "system" fn() -> isize, VoidFn>(get(
                    b"KmResetStats\0",
                )?),
            })
        }
    }

    /// (queries, timeouts) counted by all hook instances (shared section).
    pub fn stats(&self) -> (i32, i32) {
        let (mut q, mut t) = (0, 0);
        // SAFETY: two valid out pointers.
        unsafe { (self.stats)(&mut q, &mut t) };
        (q, t)
    }

    /// (answered, total QPC ticks, max QPC ticks, QPC frequency).
    pub fn timing(&self) -> (i32, i64, i64, i64) {
        let (mut a, mut t, mut m, mut f) = (0, 0, 0, 1);
        // SAFETY: four valid out pointers.
        unsafe { (self.timing)(&mut a, &mut t, &mut m, &mut f) };
        (a, t, m, f)
    }

    pub fn reset_stats(&self) {
        // SAFETY: no arguments.
        unsafe { (self.reset)() };
    }

    pub fn set_enabled(&self, on: bool) {
        // SAFETY: plain flag.
        unsafe { (self.set_enabled)(on as i32) };
    }
}

/// The thread owning the 64-bit WH_KEYBOARD hook.
pub(crate) struct KeyboardHookThread {
    join: Option<JoinHandle<()>>,
    tid: Arc<AtomicU32>,
    dll: HookDll,
}

impl KeyboardHookThread {
    /// Installs the hook on a new thread, after waiting (≤ 2 s) for the 32-bit host's ready event if any.
    pub fn start(
        dll: HookDll,
        router: isize,
        timeout_ms: i32,
        hook32_ready: Option<Arc<OwnedHandle>>,
    ) -> Option<Self> {
        let tid = Arc::new(AtomicU32::new(0));
        let (tx, rx) = std::sync::mpsc::sync_channel::<bool>(1);
        let t2 = tid.clone();
        let ready = std::sync::Mutex::new(hook32_ready);
        let join = std::thread::Builder::new()
            .name("KeyMate Keyboard Hook".into())
            .spawn(move || {
                // SAFETY: thread setup; PeekMessage creates the queue so WM_REINSTALL / WM_QUIT can be posted.
                unsafe {
                    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                    t2.store(GetCurrentThreadId(), Relaxed);
                    let mut msg: MSG = std::mem::zeroed();
                    PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
                    let wait_ready = |r: &Option<Arc<OwnedHandle>>| {
                        if let Some(h) = r {
                            WaitForSingleObject(h.0, 2000);
                        }
                    };
                    wait_ready(&ready.lock().map(|g| g.clone()).unwrap_or(None));
                    let ok = (dll.install)(router as HWND, timeout_ms) != 0;
                    let _ = tx.send(ok);
                    if !ok {
                        return;
                    }
                    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                        if msg.message == WM_REINSTALL {
                            // The 32-bit host restarted: reinstall so the 64-bit hook is first in the chain again.
                            // The new ready event handle is passed through lParam as a leaked Arc.
                            if msg.lParam != 0 {
                                let h = Arc::from_raw(msg.lParam as *const OwnedHandle);
                                WaitForSingleObject(h.0, 2000);
                            }
                            (dll.uninstall)();
                            (dll.install)(router as HWND, timeout_ms);
                        }
                    }
                    (dll.uninstall)();
                }
            })
            .ok()?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(true) => Some(Self {
                join: Some(join),
                tid,
                dll,
            }),
            _ => {
                let _ = join.join();
                None
            }
        }
    }

    /// Reinstall after the 32-bit host restarted (waits for its ready event first).
    pub fn reinstall(&self, ready: Option<Arc<OwnedHandle>>) {
        let l = ready.map(|r| Arc::into_raw(r) as isize).unwrap_or(0);
        // SAFETY: posting to our own hook thread; if posting fails the leaked Arc is reclaimed.
        let ok = unsafe { PostThreadMessageW(self.tid.load(Relaxed), WM_REINSTALL, 0, l) } != 0;
        if !ok && l != 0 {
            // SAFETY: reclaiming the Arc leaked just above.
            drop(unsafe { Arc::from_raw(l as *const OwnedHandle) });
        }
    }

    pub fn dll(&self) -> HookDll {
        self.dll
    }
}

impl Drop for KeyboardHookThread {
    fn drop(&mut self) {
        // SAFETY: WM_QUIT to our own thread.
        unsafe { PostThreadMessageW(self.tid.load(Relaxed), WM_QUIT, 0, 0) };
        if let Some(j) = self.join.take() {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !j.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if j.is_finished() {
                let _ = j.join();
            } else {
                // SAFETY: last resort; unhooking from another thread is allowed for global hooks.
                unsafe { (self.dll.uninstall)() };
            }
        }
    }
}

/// The 32-bit hook host process.
pub(crate) struct Hook32Host {
    process: OwnedHandle,
    pub ready: Arc<OwnedHandle>,
    pub started_ms: u64,
}

impl Hook32Host {
    pub fn exe() -> PathBuf {
        hook_dir().join("KeyMate.Hook32Host.exe")
    }

    /// Starts `KeyMate.Hook32Host.exe <router> <pid> <readyEvent> <timeout>`. None if the exe is missing.
    pub fn start(router: isize, timeout_ms: i32) -> Option<Self> {
        let exe = Self::exe();
        if !exe.is_file() {
            return None;
        }
        let pid = std::process::id();
        let name = format!("Local\\KeyMate.Hook32Ready.{pid}.{}", tick_ms());
        let wname = wide(&name);
        // SAFETY: manual-reset, initially unsignaled named event; owned by OwnedHandle.
        let ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, wname.as_ptr()) };
        if ev.is_null() {
            return None;
        }
        let ready = Arc::new(OwnedHandle(ev));
        let exe_s = exe.to_string_lossy().to_string();
        let mut cmd = wide(&format!(
            "\"{exe_s}\" {} {pid} {name} {timeout_ms}",
            router as usize
        ));
        let dir = wide(&hook_dir().to_string_lossy());
        // SAFETY: STARTUPINFOW/PROCESS_INFORMATION are plain data; cmd is a mutable NUL-terminated buffer.
        unsafe {
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let app = wide(&exe_s);
            if CreateProcessW(
                app.as_ptr(),
                cmd.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_NO_WINDOW,
                std::ptr::null(),
                dir.as_ptr(),
                &si,
                &mut pi,
            ) == 0
            {
                return None;
            }
            windows_sys::Win32::Foundation::CloseHandle(pi.hThread);
            Some(Self {
                process: OwnedHandle(pi.hProcess),
                ready,
                started_ms: tick_ms(),
            })
        }
    }

    pub fn running(&self) -> bool {
        // SAFETY: our own process handle.
        unsafe { WaitForSingleObject(self.process.0, 0) == WAIT_TIMEOUT }
    }

    /// Whether the ready event was signaled within `ms`.
    #[allow(dead_code)]
    pub fn wait_ready(&self, ms: u32) -> bool {
        // SAFETY: our own event handle.
        unsafe { WaitForSingleObject(self.ready.0, ms) == WAIT_OBJECT_0 }
    }

    #[allow(dead_code)]
    pub fn handle(&self) -> HANDLE {
        self.process.0
    }
}

impl Drop for Hook32Host {
    fn drop(&mut self) {
        if self.running() {
            // SAFETY: terminating the child process we started; its hook is removed by Windows on exit.
            unsafe { TerminateProcess(self.process.0, 0) };
        }
    }
}
