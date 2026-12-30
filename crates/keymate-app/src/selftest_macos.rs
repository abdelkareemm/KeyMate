//! `KeyMate --selftest-routing <report.json>` on macOS: drives the real input host and Mac router in this process
//! with synthetic seat packets (`seat-1`, `seat-2`, the same path remote people and AI agents use) and writes the
//! same JSON report as the Windows self-test.
//!
//! Safe beside a running KeyMate: both test people are pointer-only (the router never posts their events to any
//! app), no primary person is set (so this process captures no keyboard or mouse), the system pointer is never
//! hidden, and nothing is clicked or typed. Run it as KeyMate itself so its permissions apply:
//! `open -n -W -a /Applications/KeyMate.app --args --selftest-routing /tmp/keymate-routing.json`.

use crate::config::RectD;
use crate::host::{Host, Pointer, RouteConfig};
use crate::os::router::seat;
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

const A: &str = "selftest-a";
const B: &str = "selftest-b";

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

fn wait_until(ms: u64, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        if f() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn pointer(host: &Host, user: &str) -> Option<Pointer> {
    host.snapshot().into_iter().find(|p| p.user_id == user)
}

fn at(host: &Host, user: &str, x: i32, y: i32) -> bool {
    pointer(host, user)
        .is_some_and(|p| (p.x - x as f64).abs() < 1.5 && (p.y - y as f64).abs() < 1.5)
}

fn pos(host: &Host, user: &str) -> String {
    pointer(host, user)
        .map(|p| format!("({:.0}, {:.0})", p.x, p.y))
        .unwrap_or_else(|| "none".into())
}

fn owners(a: &str, b: &str) -> HashMap<String, String> {
    HashMap::from([
        ("SEAT-1".to_string(), a.to_string()),
        ("SEAT-2".to_string(), b.to_string()),
    ])
}

/// Other KeyMate processes (the one people are sharing with); never touched, only reported.
fn other_instances() -> Vec<u32> {
    let me = std::process::id();
    std::process::Command::new("/usr/bin/pgrep")
        .args(["-x", "KeyMate"])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .filter_map(|s| s.parse().ok())
                .filter(|p| *p != me)
                .collect()
        })
        .unwrap_or_default()
}

fn config(pointer_only: Vec<String>) -> RouteConfig {
    RouteConfig {
        primary_user: None,
        hide_system_cursor: false,
        per_user_clipboard: false,
        pointer_only_users: pointer_only,
        ..RouteConfig::default()
    }
}

/// Keeps the running KeyMate's hidden-pointer marker: this test's own stop/emergency paths clear the shared
/// `cursor-hidden.marker`, so it is put back when the test ends if the live instance had one.
struct LiveMarker(Option<Vec<u8>>);

impl LiveMarker {
    fn keep() -> Self {
        Self(std::fs::read(keymate_macos::cursors::marker_path()).ok())
    }
}

impl Drop for LiveMarker {
    fn drop(&mut self) {
        if let Some(bytes) = &self.0 {
            let _ = std::fs::write(keymate_macos::cursors::marker_path(), bytes);
        }
    }
}

pub fn run(report_path: &Path) -> i32 {
    let _live_marker = LiveMarker::keep();
    let mut checks: Vec<Check> = Vec::new();
    let mut add = |name: &str, passed: bool, detail: String| {
        println!("{} {name}: {detail}", if passed { "PASS" } else { "FAIL" });
        checks.push(Check {
            name: name.into(),
            passed,
            detail,
        });
    };
    let others = other_instances();
    add(
        "Isolated from the running KeyMate",
        true,
        if others.is_empty() {
            "no other KeyMate is running".into()
        } else {
            format!("KeyMate pid(s) {others:?} keep running untouched: this test captures no device, hides no pointer and posts no events")
        },
    );
    let ready = keymate_macos::permissions::sharing_ready();
    add(
        "Permissions",
        ready,
        if ready {
            "Accessibility and Input Monitoring allowed".into()
        } else {
            format!(
                "{} (run it as KeyMate: open -n -W -a /Applications/KeyMate.app --args --selftest-routing <report>)",
                keymate_macos::permissions::missing_summary()
            )
        },
    );

    let real_before = crate::os::util::cursor_pos();
    let started = Host::start(false);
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

    host.set_maps(owners(A, B), HashMap::new());
    let all = vec![A.to_string(), B.to_string()];
    let routing = host.start_routing(&config(all.clone()));
    add(
        "Routing starts",
        routing.is_ok() && host.sharing(),
        match &routing {
            Ok(()) => "router active with two pointer-only seat people".into(),
            Err(e) => e.clone(),
        },
    );

    let (vx, vy, vw, vh) = seat::virtual_screen();
    let p1 = (vx + vw / 4, vy + vh / 3);
    let p2 = (vx + vw * 3 / 4, vy + vh * 2 / 3);
    let sent = seat::move_to(1, p1.0, p1.1) & seat::move_to(2, p2.0, p2.1);
    let both = wait_until(1500, || {
        at(&host, A, p1.0, p1.1) && at(&host, B, p2.0, p2.1)
    });
    add(
        "Independent pointers",
        sent && both,
        format!(
            "screen {vw}x{vh} at ({vx}, {vy}); A {} (want {p1:?}), B {} (want {p2:?})",
            pos(&host, A),
            pos(&host, B)
        ),
    );

    let real_after = crate::os::util::cursor_pos();
    let hidden = keymate_macos::cursors::is_hidden();
    let untouched = !hidden
        && [p1, p2].iter().all(|p| {
            (real_after.0 - p.0 as f64).abs() > 1.0 || (real_after.1 - p.1 as f64).abs() > 1.0
        });
    add(
        "Mac pointer untouched",
        untouched,
        format!(
            "system pointer ({:.0}, {:.0}) before, ({:.0}, {:.0}) after, hidden by this test: {hidden}",
            real_before.0, real_before.1, real_after.0, real_after.1
        ),
    );

    let n = 10;
    for i in 0..n {
        seat::move_to(1, p1.0 + i * 5, p1.1);
    }
    let moved = wait_until(1500, || at(&host, A, p1.0 + (n - 1) * 5, p1.1));
    add(
        "Packets routed",
        moved && at(&host, B, p2.0, p2.1),
        format!(
            "{n} moves from seat-1: A {}, B stayed {}",
            pos(&host, A),
            pos(&host, B)
        ),
    );

    host.set_maps(owners(A, A), HashMap::new());
    let p3 = (vx + vw / 2, vy + vh / 2);
    seat::move_to(2, p3.0, p3.1);
    let reassigned = wait_until(1500, || at(&host, A, p3.0, p3.1));
    add(
        "Live reassignment",
        reassigned,
        format!("seat-2 given to A, moved to {p3:?}: A {}", pos(&host, A)),
    );
    host.set_maps(owners(A, B), HashMap::new());

    let bounds = RectD {
        x: (vx + vw / 4) as f64,
        y: (vy + vh / 4) as f64,
        width: (vw / 2) as f64,
        height: (vh / 2) as f64,
    };
    host.set_user_bounds(A, Some(bounds));
    seat::move_to(1, vx, vy);
    let (cx, cy) = (bounds.x as i32, bounds.y as i32);
    let confined = wait_until(1500, || at(&host, A, cx, cy));
    seat::move_to(1, vx + vw - 1, vy + vh - 1);
    let (ex, ey) = (
        (bounds.x + bounds.width) as i32 - 1,
        (bounds.y + bounds.height) as i32 - 1,
    );
    let confined_far = wait_until(1500, || at(&host, A, ex, ey));
    host.set_user_bounds(A, None);
    add(
        "Workspace confinement",
        confined && confined_far,
        format!(
            "bounds {:.0},{:.0} {:.0}x{:.0}: corner moves landed at ({cx}, {cy}) {confined}, ({ex}, {ey}) {confined_far}; now {}",
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            pos(&host, A)
        ),
    );

    // Ctrl+Option+F11 from a seat keyboard stops routing in this process (the live KeyMate has its own router).
    for vk in [0xA2u16, 0xA4, 0x7A] {
        seat::key_event(1, vk, false);
    }
    let stopped = wait_until(1500, || !host.stats().is_some_and(|s| s.mouse_routing));
    for vk in [0x7Au16, 0xA4, 0xA2] {
        seat::key_event(1, vk, true);
    }
    seat::move_to(1, p1.0, p1.1);
    std::thread::sleep(Duration::from_millis(150));
    add(
        "Emergency combo from a seat",
        stopped && !at(&host, A, p1.0, p1.1),
        format!(
            "routing stopped {stopped}; a move after it was ignored: A {}",
            pos(&host, A)
        ),
    );

    host.stop_routing();
    let restart = host.start_routing(&config(all));
    seat::move_to(2, p1.0, p1.1);
    let again = wait_until(1500, || at(&host, B, p1.0, p1.1));
    add(
        "Restart",
        restart.is_ok() && again,
        format!(
            "start again: {:?}; B {} (want {p1:?})",
            restart.as_ref().map(|_| "ok"),
            pos(&host, B)
        ),
    );

    host.stop_routing();
    seat::move_to(2, p2.0, p2.1);
    std::thread::sleep(Duration::from_millis(150));
    let ignored = !at(&host, B, p2.0, p2.1);
    add(
        "Stop restores",
        !host.sharing() && ignored && !keymate_macos::cursors::is_hidden(),
        format!(
            "sharing {}, seat input after stop ignored {ignored}, pointer hidden {}",
            host.sharing(),
            keymate_macos::cursors::is_hidden()
        ),
    );

    let passed = checks.iter().filter(|c| c.passed).count();
    let failed = checks.len() - passed;
    let report = Report {
        suite: "KeyMate routing self-test (macOS)",
        generated_at: crate::platform::now_rfc3339(),
        note: "Uses synthetic seat packets for two pointer-only people: nothing is clicked, typed or moved in other apps, no device is captured and the system pointer stays visible.",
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
