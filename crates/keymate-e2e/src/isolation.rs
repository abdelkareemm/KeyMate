//! Separate-process detour probe plus a real competing-topmost-window regression check.
use keymate_ipc::virtual_input::*;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::*, Threading::*},
    UI::{
        Input::KeyboardAndMouse::{GetActiveWindow, GetAsyncKeyState, GetFocus, GetKeyState},
        WindowsAndMessaging::*,
    },
};

pub fn target() -> i32 {
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE,
            "STATIC\0".encode_utf16().collect::<Vec<_>>().as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        println!(
            "{} {} {}",
            GetCurrentProcessId(),
            GetCurrentThreadId(),
            hwnd as usize
        );
        let _ = std::io::stdout().flush();
        let mut input = String::new();
        let _ = std::io::stdin().read_line(&mut input);
        let dll = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join("keymate_hook.dll");
        let path: Vec<u16> = dll
            .to_string_lossy()
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let module = LoadLibraryW(path.as_ptr());
        if module.is_null() {
            eprintln!("missing {}", dll.display());
            return 2;
        }
        let Some(proc) = GetProcAddress(module, c"KmEnableVirtualApis".as_ptr().cast()) else {
            return 3;
        };
        let enable: unsafe extern "system" fn() -> i32 = std::mem::transmute(proc);
        if enable() != 1 {
            eprintln!("virtual API setup failed");
            return 4;
        }
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        let foreground = GetForegroundWindow();
        let focus = GetFocus();
        let active = GetActiveWindow();
        let modifiers = GetAsyncKeyState(0x11) < 0 && GetKeyState(0x11) < 0;
        println!(
            "{} {} {} {} {} {}",
            p.x, p.y, foreground as usize, focus as usize, active as usize, modifiers
        );
        let _ = std::io::stdout().flush();
        input.clear();
        let _ = std::io::stdin().read_line(&mut input);
        println!("{}", GetForegroundWindow() != hwnd);
        DestroyWindow(hwnd);
        0
    }
}

pub fn run() -> i32 {
    let mut checks = crate::Checks::default();
    unsafe {
        let mut real = POINT { x: 0, y: 0 };
        GetCursorPos(&mut real);
        let foreground = GetForegroundWindow();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--virtual-api-target")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn target");
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let values: Vec<u64> = line
            .split_whitespace()
            .filter_map(|s| s.parse().ok())
            .collect();
        if values.len() != 3 {
            let _ = child.kill();
            let _ = child.wait();
            return 2;
        }
        let mut writer = VirtualInputWriter::create(values[0] as u32).expect("mapping");
        let mut state = VirtualInput {
            thread: values[1] as u32,
            window: values[2],
            top: values[2],
            x: -1234,
            y: 567,
            flags: CURSOR | FOCUS | MODIFIERS,
            ..Default::default()
        };
        state.keys[0] |= 1 << 0x11;
        writer.publish(state);
        // Keep the lease fresh during MinHook initialization (which suspends target threads).
        let refresh = std::thread::spawn(move || {
            for _ in 0..100 {
                writer.publish(state);
                std::thread::sleep(Duration::from_millis(10));
            }
            writer
        });
        writeln!(input, "prepare").unwrap();
        line.clear();
        output.read_line(&mut line).unwrap();
        if line.is_empty() {
            let status = child.wait();
            eprintln!("virtual target exited before reporting APIs: {status:?}");
            let _ = refresh.join();
            return 2;
        }
        checks.check(
            "virtual cursor and focus APIs in separate process",
            line.trim() == format!("-1234 567 {0} {0} {0} true", values[2]),
            line.trim(),
        );
        let mut writer = refresh.join().unwrap();
        // Stop publishing; the DLL must pass through even while the mapping remains open.
        std::thread::sleep(Duration::from_millis(120));
        writeln!(input, "expired").unwrap();
        line.clear();
        output.read_line(&mut line).unwrap();
        checks.check(
            "stale virtual state fails open",
            line.trim() == "true",
            line.trim(),
        );
        let _ = child.wait();
        writer.clear();
        let mut after = POINT { x: 0, y: 0 };
        GetCursorPos(&mut after);
        checks.check(
            "virtual APIs never move real OS cursor",
            (real.x, real.y) == (after.x, after.y),
            format!("before {},{} after {},{}", real.x, real.y, after.x, after.y),
        );
        checks.check(
            "virtual APIs preserve foreground",
            GetForegroundWindow() == foreground,
            "host foreground unchanged",
        );
        match keymate_overlay::verify_topmost_recovery() {
            Ok(()) => checks.check(
                "overlay reclaims topmost without focus change",
                true,
                "competing HWND_TOPMOST window",
            ),
            Err(e) => checks.check("overlay reclaims topmost without focus change", false, e),
        }
    }
    i32::from(checks.results.iter().any(|c| !c.ok))
}
