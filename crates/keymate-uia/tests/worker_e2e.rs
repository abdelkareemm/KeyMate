//! End-to-end: the real KeyMate.AutomationHost worker against native Win32 controls in a topmost test window.
//! Touches no keyboard/mouse input and never moves focus; the controls only change through UIA patterns.
#![cfg(windows)]

use keymate_uia::client::run_with;
use keymate_uia::protocol::{Action, WorkerRequest};
use keymate_uia::worker;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

struct Controls {
    top: HWND,
    check: HWND,
    edit: HWND,
    password: HWND,
    label: HWND,
}

fn create(
    parent: HWND,
    class: &str,
    style: u32,
    ex: u32,
    (x, y, w, h): (i32, i32, i32, i32),
    text: &str,
) -> HWND {
    let c = wide(class);
    let t = wide(text);
    // SAFETY: valid NUL-terminated strings; parent is null or a live window of this thread.
    unsafe {
        CreateWindowExW(
            ex,
            c.as_ptr(),
            t.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            parent,
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    }
}

fn window_text(h: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: buffer length passed.
    let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn pump_until<T>(rx: &mpsc::Receiver<T>) -> T {
    loop {
        if let Ok(v) = rx.try_recv() {
            return v;
        }
        pump_once();
    }
}

fn pump_once() {
    // SAFETY: standard message pump on this thread's windows.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    std::thread::sleep(Duration::from_millis(5));
}

/// True when a visible, hit-testable top-level window above `top` in z-order contains the point.
/// (WindowFromPoint can't be used: the STATIC popup answers HTTRANSPARENT to hit tests.)
fn covered(top: HWND, x: i32, y: i32) -> bool {
    // SAFETY: read-only z-order walk and window queries.
    unsafe {
        let mut w = GetWindow(top, GW_HWNDPREV);
        while !w.is_null() {
            let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
            let mut r: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
            if IsWindowVisible(w) != 0
                && ex & WS_EX_TRANSPARENT == 0
                && GetWindowRect(w, &mut r) != 0
                && x >= r.left
                && x < r.right
                && y >= r.top
                && y < r.bottom
            {
                return true;
            }
            w = GetWindow(w, GW_HWNDPREV);
        }
    }
    false
}

fn place_unoccluded(c: &Controls, start: (i32, i32)) -> (i32, i32) {
    // SAFETY: plain metric query.
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let mut candidates = vec![start];
    for y in (40..sh - 200).step_by(120) {
        for x in (40..sw - 260).step_by(160) {
            candidates.push((x, y));
        }
    }
    for (x, y) in candidates {
        // SAFETY: repositioning our own window without activating it.
        unsafe {
            SetWindowPos(
                c.top,
                HWND_TOPMOST,
                x,
                y,
                220,
                160,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        };
        pump_once();
        let hits = [
            (x + 100, y + 15, c.check),
            (x + 100, y + 55, c.edit),
            (x + 100, y + 95, c.password),
            (x + 100, y + 135, c.label),
        ];
        if hits.iter().all(|&(px, py, _)| !covered(c.top, px, py)) {
            return (x, y);
        }
    }
    panic!("no unoccluded spot for the test window on the primary monitor");
}

fn checked(h: HWND) -> bool {
    // SAFETY: plain message to our own control (BM_GETCHECK).
    unsafe { SendMessageW(h, 0x00F0, 0, 0) == 1 }
}

#[test]
fn worker_drives_native_controls_without_focus() {
    let exe = Path::new(env!("CARGO_BIN_EXE_keymate-automation-host"));
    // Physical pixels, like the worker: otherwise DPI virtualization skews the probe points.
    // SAFETY: process-wide setting made before this test creates any window.
    unsafe {
        windows_sys::Win32::UI::HiDpi::SetThreadDpiAwarenessContext(
            windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        )
    };
    let (x0, y0) = (40, 120);
    let tool = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let null = std::ptr::null_mut();
    let top = create(
        null,
        "STATIC",
        WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
        tool,
        (x0, y0, 220, 160),
        "",
    );
    let child = WS_CHILD | WS_VISIBLE;
    let c = Controls {
        top,
        check: create(
            top,
            "BUTTON",
            child | BS_AUTOCHECKBOX as u32,
            0,
            (0, 0, 200, 30),
            "KM check",
        ),
        edit: create(top, "EDIT", child | WS_BORDER, 0, (0, 40, 200, 30), ""),
        password: create(
            top,
            "EDIT",
            child | WS_BORDER | ES_PASSWORD as u32,
            0,
            (0, 80, 200, 30),
            "",
        ),
        label: create(top, "STATIC", child, 0, (0, 120, 200, 30), "plain"),
    };
    assert!(!c.check.is_null() && !c.edit.is_null() && !c.password.is_null());
    // Other topmost windows (docks, overlays) may cover a fixed spot: move the test window until
    // every probe point hits our own controls.
    let (x0, y0) = place_unoccluded(&c, (x0, y0));
    // SAFETY: plain query.
    let focus_before = unsafe { GetForegroundWindow() };

    let call = |x: i32, y: i32, action: Action, value: Option<&str>, expect: Option<String>| {
        let (tx, rx) = mpsc::channel();
        let req = WorkerRequest {
            x,
            y,
            action,
            value: value.map(String::from),
            expected_target_id: expect,
        };
        let exe = exe.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(run_with(&req, &exe, Duration::from_secs(10), None));
        });
        pump_until(&rx)
    };

    // Inspect the checkbox: toggleable, id stable, no name leaks.
    let r = call(x0 + 100, y0 + 15, Action::Inspect, None, None);
    assert!(r.success, "{r:?}");
    let t = r.target.clone().unwrap();
    assert!(t.can_toggle && t.name.is_empty(), "{t:?}");
    assert_eq!(t.process_id as u32, std::process::id());
    assert_eq!(t.control_type, "ControlType.CheckBox");

    // Toggle with the inspected id.
    let r = call(x0 + 100, y0 + 15, Action::Toggle, None, Some(t.id.clone()));
    assert!(r.success, "{r:?}");
    // The checkbox proxy may post BM_CLICK; let it arrive.
    let t0 = std::time::Instant::now();
    while !checked(c.check) && t0.elapsed() < Duration::from_secs(3) {
        pump_once();
    }
    if !checked(c.check) {
        // SAFETY: diagnostic BM_CLICK to our own control.
        unsafe { SendMessageW(c.check, 0x00F5, 0, 0) };
        panic!(
            "toggle had no effect; own BM_CLICK toggles: {}",
            checked(c.check)
        );
    }

    // A different expected id is refused.
    let r = call(x0 + 100, y0 + 15, Action::Toggle, None, Some("0:0".into()));
    assert_eq!(r.message, worker::MSG_CHANGED);

    // SetValue on the edit.
    let r = call(
        x0 + 100,
        y0 + 55,
        Action::SetValue,
        Some("hello from KeyMate"),
        None,
    );
    assert!(r.success, "{r:?}");
    assert_eq!(window_text(c.edit), "hello from KeyMate");

    // Password fields are excluded.
    let r = call(x0 + 100, y0 + 95, Action::SetValue, Some("secret"), None);
    assert_eq!(r.message, worker::MSG_PASSWORD, "{r:?}");
    assert_eq!(window_text(c.password), "");

    // Unsupported pattern on a plain label.
    let r = call(x0 + 100, y0 + 135, Action::Invoke, None, None);
    assert!(!r.success, "{r:?}");

    // Off-monitor point.
    let r = call(-30000, -30000, Action::Inspect, None, None);
    assert_eq!(r.message, worker::MSG_NO_MONITOR);

    // The worker never focused or activated the target window. (Other desktop activity may
    // legitimately change the foreground meanwhile, so only our window is checked.)
    // SAFETY: plain query.
    let fg = unsafe { GetForegroundWindow() };
    assert!(
        fg != c.top || focus_before == c.top,
        "test window was activated"
    );

    for h in [c.top, c.check, c.edit, c.password, c.label] {
        // SAFETY: our own windows.
        unsafe { DestroyWindow(h) };
    }
}

#[test]
fn worker_rejects_garbage_stdin() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_keymate-automation-host"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{not json}\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let r = keymate_uia::client::parse_response(&String::from_utf8_lossy(&out.stdout));
    assert_eq!(r.message, worker::MSG_INVALID_REQUEST);
}
