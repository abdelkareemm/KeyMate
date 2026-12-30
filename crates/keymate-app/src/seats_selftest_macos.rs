//! `KeyMate --selftest-seats <report.json>` on macOS: end-to-end check of AI agent / remote seats.
//!
//! Starts the real input host and Mac router in this process, starts the seat server on a private socket with one
//! pre-approved seat name and drives it through [`keymate_ipc::SeatClient`] exactly like `KeyMate --mcp` does. The
//! agent opens its own scratch text file in TextEdit (in the background, `open -g`), clicks into it, types, saves
//! with Cmd+S and closes it with Cmd+W; the check reads the saved file back.
//!
//! Safe beside a running KeyMate: no primary person is set, so this process captures no keyboard or mouse, the
//! system pointer is never hidden, and the live KeyMate's seat socket and settings are not used. Run it as KeyMate
//! itself so its permissions apply:
//! `open -n -W -a /Applications/KeyMate.app --args --selftest-seats /tmp/keymate-seats.json`.

use crate::host::{Host, Pointer, RouteConfig};
use keymate_ipc::seat::{SeatButton, SeatKind, SeatWindow};
use keymate_ipc::{SeatClient, SeatError};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const AGENT_NAME: &str = "Selftest agent";
/// Windows virtual keys the seat protocol uses (the router maps them to Mac key codes).
const VK_CMD: u16 = 0x5B;
const VK_S: u16 = 0x53;
const VK_W: u16 = 0x57;
const VK_Q: u16 = 0x51;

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
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn pointer(host: &Host, user: &str) -> Option<Pointer> {
    host.snapshot().into_iter().find(|p| p.user_id == user)
}

fn running(app: &str) -> bool {
    Command::new("/usr/bin/pgrep")
        .args(["-x", app])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// The agent's chord on its own keyboard (Cmd+key), released in reverse order.
fn cmd(client: &mut SeatClient, vk: u16) -> Result<(), SeatError> {
    client.key(VK_CMD, true)?;
    let r = client.key(vk, true).and_then(|_| client.key(vk, false));
    client.key(VK_CMD, false)?;
    r
}

fn find_window(client: &mut SeatClient, file: &str) -> Option<SeatWindow> {
    client
        .list_windows()
        .ok()?
        .into_iter()
        .find(|w| w.process.contains("TextEdit") && w.title.contains(file))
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
    let started = Host::start(false);
    let host = started.host;
    let up = wait_until(3000, || host.input_running());
    host.set_maps(HashMap::new(), HashMap::new());
    let routing = host.start_routing(&RouteConfig {
        primary_user: None,
        hide_system_cursor: false,
        ..RouteConfig::default()
    });
    add(
        "Router running",
        up && routing.is_ok() && host.sharing(),
        format!(
            "input {up}, routing {routing:?}{}",
            if started.problems.is_empty() {
                String::new()
            } else {
                format!(" ({})", started.problems.join("; "))
            }
        ),
    );
    let settings =
        std::env::temp_dir().join(format!("keymate-seat-selftest-{}.json", std::process::id()));
    let pipe = format!("KeyMate.Seats.selftest-{}", std::process::id());
    crate::seats::init_selftest(
        host.clone(),
        settings.clone(),
        pipe.clone(),
        &[(SeatKind::Agent, AGENT_NAME)],
    );
    let connect = || {
        SeatClient::connect_to(&pipe, Duration::from_secs(3)).and_then(|mut c| {
            c.register(AGENT_NAME, SeatKind::Agent, Duration::from_secs(5))
                .map(|_| c)
        })
    };
    let mut client = match connect() {
        Ok(c) => c,
        Err(e) => {
            add(
                "Seat registers",
                false,
                format!("{e}; server {:?}", crate::seats::server_state()),
            );
            crate::seats::shutdown();
            host.stop_routing();
            return finish(report_path, checks);
        }
    };
    let info = client.info().cloned().unwrap_or_default();
    let seat_user = crate::seats::user_id(info.seat);
    add(
        "Seat registers",
        crate::seats::seat_users()
            .iter()
            .any(|(n, _)| *n == info.seat),
        format!(
            "seat {} as {} ({}, {})",
            info.seat, info.user_id, info.name, info.color
        ),
    );

    let real_before = crate::os::util::cursor_pos();
    let (vx, vy, vw, vh) = crate::os::router::seat::virtual_screen();
    let (mx, my) = (vx + vw / 3, vy + vh / 3);
    let moved = client.move_to(mx, my);
    let own = wait_until(1000, || {
        pointer(&host, &seat_user)
            .is_some_and(|p| (p.x - mx as f64).abs() < 2.0 && (p.y - my as f64).abs() < 2.0)
    });
    add(
        "Seat has its own pointer",
        moved.is_ok() && own,
        format!(
            "{moved:?}; seat pointer {:?}",
            pointer(&host, &seat_user).map(|p| (p.x as i32, p.y as i32))
        ),
    );

    let agent_text = "KeyMate seat selftest Mixed Case 42!";
    let (ok, detail) = textedit_check(&host, &mut client, &seat_user, agent_text);
    add("Agent types into TextEdit", ok, detail);

    let real_after = crate::os::util::cursor_pos();
    let hidden = keymate_macos::cursors::is_hidden();
    add(
        "Mac pointer untouched",
        !hidden && (real_after.0 - mx as f64).abs() + (real_after.1 - my as f64).abs() > 2.0,
        format!(
            "system pointer ({:.0}, {:.0}) before, ({:.0}, {:.0}) after; hidden by this test {hidden}",
            real_before.0, real_before.1, real_after.0, real_after.1
        ),
    );

    crate::seats::set_paused(true);
    let p = client.move_to(mx, my + 20);
    crate::seats::set_paused(false);
    let r = client.move_to(mx, my + 20);
    add(
        "Pause stops seats",
        p.is_err() && r.is_ok(),
        format!("while paused {p:?}; after resume {r:?}"),
    );

    // The seat limiter allows a burst of 240 actions, then 120 per second. Keep moving until it refuses (at most
    // 4 s): a fixed count of moves only reaches the limit when each round trip is quick, which a busy Mac is not.
    let (mut accepted, mut refused) = (0u32, 0u32);
    let start = Instant::now();
    let mut i = 0;
    while refused < 20 && start.elapsed() < Duration::from_secs(4) {
        if client.move_to(mx + (i % 40), my).is_ok() {
            accepted += 1;
        } else {
            refused += 1;
        }
        i += 1;
    }
    let secs = start.elapsed().as_secs_f64();
    let allowed = 240.0 + 120.0 * secs;
    add(
        "Rate limit",
        refused > 0 && f64::from(accepted) <= allowed + 2.0,
        format!(
            "{accepted} accepted, {refused} refused in {secs:.2} s ({:.0} moves/s; limit allows {allowed:.0})",
            f64::from(accepted + refused) / secs.max(0.001)
        ),
    );
    std::thread::sleep(Duration::from_millis(2100));

    let log = crate::seats::recent_log();
    add(
        "Action log has no typed text",
        log.iter()
            .any(|l| l.contains(&format!("typed {} chars", agent_text.chars().count())))
            && !log.iter().any(|l| l.contains(agent_text)),
        format!("{} lines, last: {:?}", log.len(), log.last()),
    );

    drop(client);
    let gone = wait_until(2000, || crate::seats::seat_users().is_empty());
    add(
        "Disconnect removes the seat",
        gone && crate::seats::owner_of(&format!("seat-{}", info.seat)).is_none(),
        format!("seats left: {:?}", crate::seats::seat_users()),
    );

    let mut c = connect();
    host.emergency("seat selftest");
    let refused = match c.as_mut() {
        Ok(c) => c.move_to(mx, my).is_err(),
        Err(_) => false,
    };
    add(
        "Emergency stop pauses seats",
        crate::seats::paused() && refused && !host.sharing(),
        format!(
            "paused {}, sharing {}, move refused {refused}",
            crate::seats::paused(),
            host.sharing()
        ),
    );
    drop(c);
    crate::seats::set_paused(false);

    crate::seats::set_allowed(false);
    let off = SeatClient::connect_to(&pipe, Duration::from_millis(500));
    add(
        "Seats off refuses connections",
        matches!(off, Err(SeatError::Unavailable)),
        format!("{:?}", off.err()),
    );

    crate::seats::shutdown();
    host.stop_routing();
    let _ = std::fs::remove_file(settings);
    finish(report_path, checks)
}

/// Opens a scratch file in TextEdit without activating it, has the seat click into it, type `text`, save and close.
/// Quits TextEdit with the agent's own Cmd+Q when this test started it. Sending it Apple events instead
/// (`osascript ... to quit`) would make macOS ask the person for Automation access.
fn quit_textedit(client: &mut SeatClient, name: &str, was_running: bool) {
    if was_running {
        return;
    }
    if find_window(client, name).is_some() {
        let _ = cmd(client, VK_W);
        wait_until(3000, || find_window(client, name).is_none());
    }
    let _ = cmd(client, VK_Q);
    wait_until(3000, || !running("TextEdit"));
}

fn textedit_check(
    host: &Host,
    client: &mut SeatClient,
    seat_user: &str,
    text: &str,
) -> (bool, String) {
    let name = format!("keymate-seat-selftest-{}.txt", std::process::id());
    let file: PathBuf = std::env::temp_dir().join(&name);
    if let Err(e) = std::fs::write(&file, b"") {
        return (false, format!("could not create {}: {e}", file.display()));
    }
    let was_running = running("TextEdit");
    let opened = Command::new("/usr/bin/open")
        // In front: macOS drops posted keys for an app that is not active, so the scratch document must be the
        // key window before the agent types (a background `open -g` left the file empty).
        .args(["-a", "TextEdit"])
        .arg(&file)
        .status()
        .is_ok_and(|s| s.success());
    let mut window = None;
    wait_until(8000, || {
        window = find_window(client, &name);
        window.is_some()
    });
    let Some(w) = window else {
        let _ = std::fs::remove_file(&file);
        return (
            false,
            format!(
                "open -g -a TextEdit {}: {opened}; its window never appeared in list_windows",
                file.display()
            ),
        );
    };
    // Type only when the scratch document is the frontmost window at the point the agent clicks: then the
    // click (which also gives the router its text target) and every key land in it and nowhere else.
    let (x, y) = (w.rect.x + w.rect.width / 2, w.rect.y + w.rect.height / 2);
    let mut front = None;
    let in_front = wait_until(4000, || {
        front = client.list_windows().ok().and_then(|ws| {
            ws.into_iter().find(|v| {
                x >= v.rect.x
                    && y >= v.rect.y
                    && x < v.rect.x + v.rect.width
                    && y < v.rect.y + v.rect.height
            })
        });
        front.as_ref().is_some_and(|v| v.hwnd == w.hwnd)
    });
    let claim = client.claim(w.hwnd);
    let click = if in_front {
        client
            .move_to(x, y)
            .and_then(|_| client.click(SeatButton::Left, 1))
    } else {
        Ok(())
    };
    let target = in_front
        && wait_until(1500, || {
            pointer(host, seat_user).is_some_and(|p| p.keyboard_target as i64 == w.hwnd)
        });
    if !target {
        // Never type when the keys could go anywhere but the scratch document.
        quit_textedit(client, &name, was_running);
        let _ = std::fs::remove_file(&file);
        return (
            false,
            format!(
                "TextEdit window {} \"{}\": topmost window at ({x}, {y}) is {:?}; claim {claim:?}, click {click:?}; keyboard target {:?}; nothing was typed",
                w.hwnd,
                w.title,
                front.map(|v| (v.hwnd, v.process, v.title)),
                pointer(host, seat_user).map(|p| p.keyboard_target)
            ),
        );
    }
    let typed = client.type_text(text);
    std::thread::sleep(Duration::from_millis(300));
    let save = cmd(client, VK_S);
    let saved = wait_until(4000, || {
        std::fs::read_to_string(&file).is_ok_and(|s| s.trim_end() == text)
    });
    let content = std::fs::read_to_string(&file).unwrap_or_default();
    let close = cmd(client, VK_W);
    let closed = wait_until(3000, || find_window(client, &name).is_none());
    quit_textedit(client, &name, was_running);
    let _ = std::fs::remove_file(&file);
    (
        saved && closed,
        format!(
            "window {} \"{}\" at ({}, {}) {}x{}; claim {claim:?}, click {click:?}, keyboard target set {target}; type {typed:?}; Cmd+S {save:?} -> file {content:?}; Cmd+W {close:?}, closed {closed}; TextEdit was running before {was_running}",
            w.hwnd, w.title, w.rect.x, w.rect.y, w.rect.width, w.rect.height
        ),
    )
}

fn finish(report_path: &Path, checks: Vec<Check>) -> i32 {
    let failed = checks.iter().filter(|c| !c.passed).count();
    let report = Report {
        suite: "KeyMate seat selftest (macOS)",
        generated_at: crate::platform::now_rfc3339(),
        note: "Agent seat via a private seat socket + the Mac router; the agent types only into its own scratch file in TextEdit.",
        passed: checks.len() - failed,
        failed,
        checks,
    };
    if let Some(dir) = report_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(
        report_path,
        serde_json::to_vec_pretty(&report).unwrap_or_default(),
    );
    println!(
        "{} passed, {} failed. Report: {}",
        report.passed,
        report.failed,
        report_path.display()
    );
    i32::from(failed > 0)
}
