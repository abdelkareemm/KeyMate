//! `KeyMate.exe --selftest-routing <report.json>`: drives the real input host and router with tagged
//! virtual test devices (`virtual-1`, `virtual-2`) and writes a JSON report with the 12 legacy checks plus the find-my-pointer gesture.
//!
//! The injected packets carry `0x4B4D0000 | n` in `dwExtraInfo`; with `virtual_test_devices` the router
//! attributes them to `virtual-<n>` and consumes them, so the test never clicks into other programs.

use crate::config::{data_dir, RectD};
use crate::host::{Host, Pointer, RouteConfig};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};

const VIRTUAL_MARKER: usize = 0x4B4D_0000;

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Check {
    name: String,
    passed: bool,
    detail: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    suite: &'static str,
    generated_at: String,
    note: &'static str,
    passed: usize,
    failed: usize,
    checks: Vec<Check>,
}

struct Desk {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

fn desk() -> Desk {
    // SAFETY: plain metric queries.
    unsafe {
        Desk {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        }
    }
}

fn send(flags: u32, x: i32, y: i32, extra: usize) {
    let d = desk();
    let nx = (((x - d.x) as f64 * 65535.0) / (d.w - 1).max(1) as f64).round() as i32;
    let ny = (((y - d.y) as f64 * 65535.0) / (d.h - 1).max(1) as f64).round() as i32;
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: nx,
                dy: ny,
                mouseData: 0,
                dwFlags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: extra,
            },
        },
    };
    // SAFETY: one fully initialised INPUT.
    unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
    std::thread::sleep(Duration::from_millis(40));
}

/// One key event from a tagged virtual keyboard.
fn key(dev: u8, vk: u16, up: bool) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: VIRTUAL_MARKER | dev as usize,
            },
        },
    };
    // SAFETY: one fully initialised INPUT.
    unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
    std::thread::sleep(Duration::from_millis(30));
}

/// Taps left Ctrl `times` times on virtual keyboard `dev`, then waits past the double-tap window.
fn tap_ctrl(dev: u8, times: usize) {
    for _ in 0..times {
        key(dev, 0xA2, false);
        key(dev, 0xA2, true);
        std::thread::sleep(Duration::from_millis(60));
    }
    std::thread::sleep(Duration::from_millis(500));
}

fn move_to(dev: u8, x: i32, y: i32) {
    send(MOUSEEVENTF_MOVE, x, y, VIRTUAL_MARKER | dev as usize);
}

fn cursor() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: valid out pointer.
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

fn pointer(host: &Host, user: &str) -> Option<Pointer> {
    host.snapshot().into_iter().find(|p| p.user_id == user)
}

fn near(p: &Option<Pointer>, x: i32, y: i32, tol: f64) -> bool {
    p.as_ref()
        .is_some_and(|p| (p.x - x as f64).abs() <= tol && (p.y - y as f64).abs() <= tol)
}

fn fmt(p: &Option<Pointer>) -> String {
    p.as_ref()
        .map(|p| format!("({:.0}, {:.0}) buttons {}", p.x, p.y, p.buttons))
        .unwrap_or_else(|| "no pointer".into())
}

fn wait_until(ms: u64, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        if f() {
            return true;
        }
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn maps(a: &str, b: &str) -> HashMap<String, String> {
    HashMap::from([
        ("virtual-1".to_string(), a.to_string()),
        ("virtual-2".to_string(), b.to_string()),
    ])
}

fn route(pointer_only: &[&str], hide: bool) -> RouteConfig {
    RouteConfig {
        hide_system_cursor: hide,
        virtual_test_devices: true,
        pointer_only_users: pointer_only.iter().map(|s| s.to_string()).collect(),
        ..RouteConfig::default()
    }
}

/// Runs the suite; returns the process exit code (0 = all passed).
pub fn run(report_path: &Path) -> i32 {
    let mut checks: Vec<Check> = Vec::new();
    let mut add = |name: &str, passed: bool, detail: String| {
        println!("{} {name}: {detail}", if passed { "PASS" } else { "FAIL" });
        checks.push(Check {
            name: name.into(),
            passed,
            detail,
        });
    };
    let original = cursor();
    let started = crate::host::Host::start(false);
    let host = started.host;
    let up = wait_until(3000, || host.input_running());
    add(
        "Input host started",
        up && host.hotkey_ready(),
        format!(
            "input {}, emergency hotkey {}{}",
            up,
            host.hotkey_ready(),
            if started.problems.is_empty() {
                String::new()
            } else {
                format!(" ({})", started.problems.join("; "))
            }
        ),
    );

    let d = desk();
    let primary = crate::platform::primary_bounds();
    let (cx, cy) = (
        (primary.x + primary.width / 2.0) as i32,
        (primary.y + primary.height / 2.0) as i32,
    );
    host.set_maps(maps("alice", "bob"), HashMap::new());
    let started_ok = host.start_routing(&route(&[], false));
    add(
        "Routing starts",
        started_ok.is_ok() && host.sharing(),
        match &started_ok {
            Ok(()) => {
                "router running with virtual test devices virtual-1 → alice, virtual-2 → bob".into()
            }
            Err(e) => e.clone(),
        },
    );
    if started_ok.is_err() {
        for name in [
            "Independent pointers",
            "Packets forwarded",
            "Find my pointer gesture",
            "Router stats",
            "Live reassignment",
            "Workspace confinement",
            "Presentation pointer-only",
            "Stop restores",
            "Normal input after stop",
            "Restart and hidden cursor restore",
        ] {
            add(name, false, "skipped: routing did not start".into());
        }
    } else {
        let before = host.counters()[0];
        move_to(1, cx - 248, cy);
        move_to(2, cx + 248, cy);
        let ok = wait_until(1000, || {
            near(&pointer(&host, "alice"), cx - 248, cy, 6.0)
                && near(&pointer(&host, "bob"), cx + 248, cy, 6.0)
        });
        add(
            "Independent pointers",
            ok,
            format!(
                "alice {}, bob {}; expected ({}, {}) and ({}, {})",
                fmt(&pointer(&host, "alice")),
                fmt(&pointer(&host, "bob")),
                cx - 248,
                cy,
                cx + 248,
                cy
            ),
        );
        let after = host.counters()[0];
        add(
            "Packets forwarded",
            after > before,
            format!(
                "{} packets reached the host during the moves",
                after - before
            ),
        );
        // Find my pointer: a double Ctrl tap on alice's keyboard pulses only alice's pointer; a single
        // tap on bob's keyboard does nothing, and the setting turns the gesture off.
        let names: HashMap<String, String> = [("alice", "Alice"), ("bob", "Bob")]
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        host.set_find_pointer(true, names.clone());
        let n0 = host.locate_count();
        tap_ctrl(1, 2);
        let n1 = host.locate_count();
        tap_ctrl(2, 1);
        let n2 = host.locate_count();
        host.set_find_pointer(false, names.clone());
        tap_ctrl(1, 2);
        let n3 = host.locate_count();
        host.set_find_pointer(true, names);
        add(
            "Find my pointer gesture",
            n1 == n0 + 1 && n2 == n1 && n3 == n2,
            format!(
                "double tap on alice's keyboard: {} pulse(s); single tap on bob's: {}; with the setting off: {}",
                n1 - n0,
                n2 - n1,
                n3 - n2
            ),
        );
        let st = host.stats();
        add(
            "Router stats",
            st.as_ref().is_some_and(|s| s.mouse_routing),
            st.as_ref()
                .map(|s| {
                    format!(
                        "mouse routing {}, keyboard routing {}, {} counters",
                        s.mouse_routing,
                        s.keyboard_routing,
                        s.rows.len()
                    )
                })
                .unwrap_or_else(|| "no stats".into()),
        );

        host.set_maps(maps("bob", "alice"), HashMap::new());
        std::thread::sleep(Duration::from_millis(60));
        move_to(1, cx - 120, cy + 60);
        let ok = wait_until(1000, || {
            near(&pointer(&host, "bob"), cx - 120, cy + 60, 6.0)
        });
        add(
            "Live reassignment",
            ok,
            format!(
                "after swapping, virtual-1 moved bob to {}",
                fmt(&pointer(&host, "bob"))
            ),
        );
        host.set_maps(maps("alice", "bob"), HashMap::new());
        std::thread::sleep(Duration::from_millis(60));

        let bounds = RectD::new((cx - 400) as f64, (cy - 150) as f64, 300.0, 300.0);
        host.set_user_bounds("alice", Some(bounds));
        move_to(1, (d.x + d.w - 5).min(cx + 600), cy + 400);
        std::thread::sleep(Duration::from_millis(80));
        let a = pointer(&host, "alice");
        let inside = a.as_ref().is_some_and(|p| {
            RectD::new(
                bounds.x - 1.0,
                bounds.y - 1.0,
                bounds.width + 3.0,
                bounds.height + 3.0,
            )
            .contains(p.x, p.y)
        });
        add(
            "Workspace confinement",
            inside,
            format!(
                "alice {} with bounds {}",
                fmt(&a),
                crate::logic::format_region(&bounds)
            ),
        );
        host.set_user_bounds("alice", None);

        host.configure(&route(&["alice"], false));
        std::thread::sleep(Duration::from_millis(60));
        move_to(1, cx - 200, cy - 40);
        let s0 = host.stats();
        send(MOUSEEVENTF_LEFTDOWN, cx - 200, cy - 40, VIRTUAL_MARKER | 1);
        let down = wait_until(500, || {
            pointer(&host, "alice").is_some_and(|p| p.buttons & 1 != 0)
        });
        send(MOUSEEVENTF_LEFTUP, cx - 200, cy - 40, VIRTUAL_MARKER | 1);
        let released = wait_until(500, || {
            pointer(&host, "alice").is_some_and(|p| p.buttons & 1 == 0)
        });
        let s1 = host.stats();
        let (bg0, inj0) = s0
            .as_ref()
            .map(|s| (s.background_clicks, s.injected_mouse))
            .unwrap_or_default();
        let (bg1, inj1) = s1
            .as_ref()
            .map(|s| (s.background_clicks, s.injected_mouse))
            .unwrap_or_default();
        let untouched = bg0 == bg1 && inj0 == inj1;
        add("Presentation pointer-only", down && released && untouched, format!("button seen down {down}, released {released}; background clicks {bg0}→{bg1}, injected mouse {inj0}→{inj1}"));
        host.configure(&route(&[], false));

        host.stop_routing();
        let stopped = !host.sharing() && host.snapshot().is_empty();
        add(
            "Stop restores",
            stopped,
            format!(
                "sharing {}, {} pointers left",
                host.sharing(),
                host.snapshot().len()
            ),
        );
        send(MOUSEEVENTF_MOVE, cx + 10, cy + 10, 0);
        let c = cursor();
        add(
            "Normal input after stop",
            (c.0 - (cx + 10)).abs() <= 2 && (c.1 - (cy + 10)).abs() <= 2,
            format!(
                "Windows pointer at ({}, {}), expected ({}, {})",
                c.0,
                c.1,
                cx + 10,
                cy + 10
            ),
        );

        let restarted = host.start_routing(&route(&[], true));
        std::thread::sleep(Duration::from_millis(150));
        host.stop_routing();
        std::thread::sleep(Duration::from_millis(100));
        let marker = data_dir().join("cursor-hidden.marker");
        add(
            "Restart and hidden cursor restore",
            restarted.is_ok() && !marker.exists(),
            format!(
                "restart {}, cursor marker {}",
                if restarted.is_ok() { "ok" } else { "failed" },
                if marker.exists() {
                    "still present"
                } else {
                    "absent"
                }
            ),
        );
    }

    let stuck: Vec<String> = (1..=254u32)
        .filter(|vk| !matches!(vk, 1 | 2 | 4))
        // SAFETY: plain key state query.
        .filter(|vk| unsafe { GetAsyncKeyState(*vk as i32) } as u16 & 0x8000 != 0)
        .map(|vk| format!("0x{vk:02X}"))
        .collect();
    add(
        "No stuck keys",
        stuck.is_empty(),
        if stuck.is_empty() {
            "no key is held down".into()
        } else {
            format!("held: {}", stuck.join(", "))
        },
    );

    host.shutdown();
    send(MOUSEEVENTF_MOVE, original.0, original.1, 0);
    let passed = checks.iter().filter(|c| c.passed).count();
    let failed = checks.len() - passed;
    let report = Report {
        suite: "KeyMate routing self-test (Rust)",
        generated_at: crate::platform::now_rfc3339(),
        note: "Uses tagged virtual test devices; the router consumes them, so nothing is clicked or typed into other programs.",
        passed,
        failed,
        checks,
    };
    let json = serde_json::to_vec_pretty(&report).unwrap_or_default();
    if let Some(dir) = report_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(report_path, json) {
        eprintln!("Could not write {}: {e}", report_path.display());
        return 2;
    }
    println!(
        "{passed} passed, {failed} failed. Report: {}",
        report_path.display()
    );
    i32::from(failed > 0)
}
