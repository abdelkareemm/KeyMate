//! `KeyMate.Hook32Host.exe`: installs the 32-bit KeyMate keyboard hook, so 32-bit applications are routed too.
//! It exits and unhooks when the parent KeyMate process exits or the router window goes away.
//!
//! Usage: `KeyMate.Hook32Host.exe <routerHwnd> <parentPid> [readyEventName] [timeoutMs]`
//! Exit codes (same as `native/keymate_hook32host.c`): 2 bad args, 3 parent not found, 4 DLL not loadable,
//! 5 exports missing or install failed, 0 normal exit.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod host {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HWND, WAIT_OBJECT_0};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::System::Threading::{
        OpenEventW, OpenProcess, SetEvent, EVENT_MODIFY_STATE, INFINITE, PROCESS_SYNCHRONIZE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, IsWindow, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, MSG,
        PM_REMOVE, QS_ALLINPUT, WM_QUIT,
    };

    type InstallFn = unsafe extern "system" fn(HWND, i32) -> i32;
    type UninstallFn = unsafe extern "system" fn();

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    pub fn run() -> i32 {
        let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
        if args.len() < 3 {
            return 2;
        }
        let parse = |i: usize| {
            args.get(i)
                .and_then(|a| a.to_str())
                .and_then(|s| s.trim().parse::<u64>().ok())
        };
        let (Some(router), Some(parent_pid)) = (parse(1), parse(2)) else {
            return 2;
        };
        let timeout = parse(4).map(|t| t as i32).unwrap_or(35);
        let router = router as usize as HWND;

        // SAFETY: OpenProcess with SYNCHRONIZE only; a null result is handled.
        let parent = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, FALSE, parent_pid as u32) };
        if parent.is_null() {
            return 3;
        }
        // Load the DLL from our own directory, never from the current directory or PATH.
        let dll_path = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("KeyMate.Hook32.dll")))
            .unwrap_or_else(|| "KeyMate.Hook32.dll".into());
        let dll_w = wide(dll_path.as_os_str());
        // SAFETY: NUL-terminated wide path.
        let dll = unsafe { LoadLibraryW(dll_w.as_ptr()) };
        if dll.is_null() {
            return 4;
        }
        // stdcall exports are decorated on x86 (`_KmInstall@8`); accept the plain name as well.
        let find = |names: &[&[u8]]| {
            names.iter().find_map(|n| {
                // SAFETY: `dll` is a loaded module and `n` is a NUL-terminated ASCII name.
                unsafe { GetProcAddress(dll, n.as_ptr()) }
            })
        };
        let (Some(install), Some(uninstall)) = (
            find(&[b"_KmInstall@8\0", b"KmInstall\0"]),
            find(&[b"_KmUninstall@0\0", b"KmUninstall\0"]),
        ) else {
            return 5;
        };
        // SAFETY: the exports have exactly these stdcall signatures (crates/keymate-hook/src/lib.rs).
        let (install, uninstall): (InstallFn, UninstallFn) = unsafe {
            (
                std::mem::transmute::<unsafe extern "system" fn() -> isize, InstallFn>(install),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, UninstallFn>(uninstall),
            )
        };
        // SAFETY: calling the DLL's install export with the router window and timeout.
        if unsafe { install(router, timeout) } == 0 {
            return 5;
        }
        if let Some(name) = args.get(3) {
            // Tell KeyMate the 32-bit hook is in place, so it can install its 64-bit hook after (= ahead of) it.
            let name_w = wide(name);
            // SAFETY: NUL-terminated event name; the handle is closed right away.
            unsafe {
                let ready = OpenEventW(EVENT_MODIFY_STATE, FALSE, name_w.as_ptr());
                if !ready.is_null() {
                    SetEvent(ready);
                    CloseHandle(ready);
                }
            }
        }
        'outer: loop {
            // SAFETY: waits on our own valid process handle; MSG is plain data.
            let r = unsafe { MsgWaitForMultipleObjects(1, &parent, FALSE, INFINITE, QS_ALLINPUT) };
            if r == WAIT_OBJECT_0 {
                break;
            }
            // SAFETY: standard message pump on this thread.
            unsafe {
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if m.message == WM_QUIT {
                        break 'outer;
                    }
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
            // SAFETY: IsWindow accepts any handle value.
            if unsafe { IsWindow(router) } == 0 {
                break;
            }
        }
        // SAFETY: uninstall export; the parent handle is closed once.
        unsafe {
            uninstall();
            CloseHandle(parent);
        }
        0
    }
}

#[cfg(windows)]
fn main() {
    std::process::exit(host::run());
}

#[cfg(not(windows))]
fn main() {}
