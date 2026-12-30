//! `KeyMate.exe --selftest-seats <report.json> [keymate-e2e.exe]`: end-to-end check of AI agent / remote seats.
//!
//! Starts the real input host and router, opens two test target windows (from `keymate-e2e target`), starts the
//! seat server on a private pipe with one pre-approved seat name, and drives it through [`keymate_ipc::SeatClient`]
//! exactly like `KeyMate.exe --mcp` would. A virtual "human" (test device `virtual-2`) uses the other window at the
//! same time. Hold `artifacts/.live-input.lock` while running it: it injects input.

use crate::host::{Host, Pointer, RouteConfig};
use keymate_ipc::seat::{SeatButton, SeatKind};
use keymate_ipc::{SeatClient, SeatError};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetSystemMetrics, GetWindowRect, IsWindowVisible, SendMessageW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_GETTEXT,
    WM_GETTEXTLENGTH, WM_SETTEXT,
};

const VIRTUAL_MARKER: usize = 0x4B4D_0000;
const HUMAN: usize = 2;
const AGENT_NAME: &str = "Selftest agent";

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

fn desk() -> (i32, i32, i32, i32) {
    // SAFETY: plain metric queries.
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

fn mouse(flags: u32, x: i32, y: i32) {
    let (dx, dy, dw, dh) = desk();
    let nx = (((x - dx) as f64 * 65535.0) / (dw - 1).max(1) as f64).round() as i32;
    let ny = (((y - dy) as f64 * 65535.0) / (dh - 1).max(1) as f64).round() as i32;
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: nx,
                dy: ny,
                mouseData: 0,
                dwFlags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: VIRTUAL_MARKER | HUMAN,
            },
        },
    };
    // SAFETY: one fully initialised INPUT.
    unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
    std::thread::sleep(Duration::from_millis(25));
}

fn human_key(vk: u16, up: bool) {
    // SAFETY: MapVirtualKeyW is a pure lookup; one fully initialised INPUT.
    unsafe {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: VIRTUAL_MARKER | HUMAN,
                },
            },
        };
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
    std::thread::sleep(Duration::from_millis(12));
}

fn human_click(x: i32, y: i32) {
    mouse(MOUSEEVENTF_MOVE, x, y);
    mouse(MOUSEEVENTF_LEFTDOWN, x, y);
    mouse(MOUSEEVENTF_LEFTUP, x, y);
}

pub(crate) fn wait_until(ms: u64, mut f: impl FnMut() -> bool) -> bool {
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

fn pointer(host: &Host, user: &str) -> Option<Pointer> {
    host.snapshot().into_iter().find(|p| p.user_id == user)
}

pub(crate) struct Target {
    child: Child,
    pub(crate) hwnd: HWND,
    pub(crate) edit: HWND,
    pub(crate) center: (i32, i32),
}

impl Drop for Target {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn open_target(
    exe: &Path,
    title: &str,
    x: i32,
    y: i32,
    buttons: bool,
) -> Result<Target, String> {
    let mut cmd = Command::new(exe);
    cmd.args(["target", title, &x.to_string(), &y.to_string()]);
    if buttons {
        cmd.arg("buttons");
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    let cls = crate::os::util::wide("KeyMateTestTarget");
    let t = crate::os::util::wide(title);
    let edit_cls = crate::os::util::wide("Edit");
    let mut found = (std::ptr::null_mut(), std::ptr::null_mut());
    wait_until(5000, || {
        // SAFETY: lookups with valid NUL-terminated strings.
        unsafe {
            let h = FindWindowW(cls.as_ptr(), t.as_ptr());
            if !h.is_null() {
                let e = FindWindowExW(h, std::ptr::null_mut(), edit_cls.as_ptr(), std::ptr::null());
                if !e.is_null() {
                    found = (h, e);
                    return true;
                }
            }
            false
        }
    });
    if found.0.is_null() {
        let mut child = child;
        let _ = child.kill();
        return Err(format!("target window {title} did not appear"));
    }
    let mut r = windows_sys::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: valid window and out pointer.
    unsafe { GetWindowRect(found.0, &mut r) };
    Ok(Target {
        child,
        hwnd: found.0,
        edit: found.1,
        center: ((r.left + r.right) / 2, (r.top + r.bottom) / 2 + 10),
    })
}

fn fg_window() -> isize {
    // SAFETY: no preconditions.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as isize }
}

fn edit_text(h: HWND) -> String {
    // SAFETY: WM_GETTEXT into a buffer of the advertised size (+1 for NUL).
    unsafe {
        let n = SendMessageW(h, WM_GETTEXTLENGTH, 0, 0).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = SendMessageW(h, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize).max(0) as usize;
        String::from_utf16_lossy(&buf[..got.min(n)])
    }
}

fn stuck_keys() -> Vec<u16> {
    (1u16..=254)
        .filter(|vk| !matches!(vk, 0x14 | 0x90 | 0x91 | 0x15 | 0x19))
        // SAFETY: plain state query.
        .filter(|vk| unsafe { GetAsyncKeyState(*vk as i32) } as u16 & 0x8000 != 0)
        .collect()
}

pub(crate) fn default_e2e() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    for name in ["keymate-e2e.exe", "KeyMate.E2E.exe"] {
        if dir.join(name).exists() {
            return dir.join(name);
        }
    }
    dir.join("keymate-e2e.exe")
}

/// Runs the suite; returns the process exit code (0 = all passed).
pub fn run(report_path: &Path, e2e: Option<PathBuf>) -> i32 {
    let mut checks: Vec<Check> = Vec::new();
    let mut add = |name: &str, passed: bool, detail: String| {
        println!("{} {name}: {detail}", if passed { "PASS" } else { "FAIL" });
        checks.push(Check {
            name: name.into(),
            passed,
            detail,
        });
    };
    let e2e = e2e.unwrap_or_else(default_e2e);
    let started = Host::start(false);
    let host = started.host;
    let up = wait_until(3000, || host.input_running());
    host.set_maps(
        HashMap::from([("virtual-2".to_string(), "human".to_string())]),
        HashMap::new(),
    );
    let routing = host.start_routing(&RouteConfig {
        virtual_test_devices: true,
        hide_system_cursor: false,
        ..RouteConfig::default()
    });
    // The keyboard hook thread (and the 32-bit host) attach asynchronously after routing starts.
    let keys = wait_until(5000, || host.stats().is_some_and(|s| s.keyboard_routing));
    add(
        "Router running",
        up && routing.is_ok() && host.sharing() && keys,
        format!(
            "input {up}, routing {routing:?}, keyboard routing {keys}, last fail-open {:?}",
            host.stats().and_then(|s| s.last_fail_open)
        ),
    );
    let primary = crate::platform::primary_bounds();
    let (cx, cy) = (
        (primary.x + primary.width / 2.0) as i32,
        (primary.y + primary.height / 2.0) as i32,
    );
    let a = open_target(&e2e, "KM-Seat-Agent", cx - 460, cy - 160, false);
    let b = open_target(&e2e, "KM-Seat-Human", cx + 40, cy - 160, false);
    let (a, b) = match (a, b) {
        (Ok(a), Ok(b)) => (a, b),
        (a, b) => {
            let why = [a.err(), b.err()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("; ");
            add("Test windows", false, why);
            host.shutdown();
            return finish(report_path, checks);
        }
    };
    let settings =
        std::env::temp_dir().join(format!("keymate-seat-selftest-{}.json", std::process::id()));
    let pipe = format!("KeyMate.Seats.selftest-{}", std::process::id());
    crate::seats::init_selftest(
        host.clone(),
        settings.clone(),
        pipe.clone(),
        &[(SeatKind::Agent, AGENT_NAME)],
    );

    // registration
    let client = SeatClient::connect_to(&pipe, Duration::from_secs(3)).and_then(|mut c| {
        c.register(AGENT_NAME, SeatKind::Agent, Duration::from_secs(5))
            .map(|_| c)
    });
    let mut client = match client {
        Ok(c) => c,
        Err(e) => {
            add(
                "Seat registers",
                false,
                format!("{e}; server {:?}", crate::seats::server_state()),
            );
            crate::seats::shutdown();
            host.shutdown();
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

    // own pointer
    let moved = client.move_to(a.center.0, a.center.1);
    let ok = wait_until(1000, || {
        pointer(&host, &seat_user).is_some_and(|p| {
            (p.x - a.center.0 as f64).abs() < 6.0 && (p.y - a.center.1 as f64).abs() < 6.0
        })
    });
    add(
        "Seat has its own pointer",
        moved.is_ok() && ok,
        format!(
            "{moved:?}; seat pointer {:?}",
            pointer(&host, &seat_user).map(|p| (p.x as i32, p.y as i32))
        ),
    );

    // clicks set keyboard targets independently
    let c1 = client.click(SeatButton::Left, 1);
    human_click(b.center.0, b.center.1);
    std::thread::sleep(Duration::from_millis(250));
    let at = pointer(&host, &seat_user)
        .map(|p| p.keyboard_target)
        .unwrap_or(0);
    let ht = pointer(&host, "human")
        .map(|p| p.keyboard_target)
        .unwrap_or(0);
    let root = |h: isize| crate::os::util::root(h);
    add(
        "Independent keyboard targets",
        c1.is_ok() && root(at) == a.hwnd as isize && root(ht) == b.hwnd as isize,
        format!(
            "click {c1:?}; seat → {at:#x} {:?}, human → {ht:#x} {:?} (A {:#x}, B {:#x})",
            crate::os::util::window_title(root(at)),
            crate::os::util::window_title(root(ht)),
            a.hwnd as isize,
            b.hwnd as isize
        ),
    );

    // simultaneous typing: the agent types into A while the human types into B
    std::thread::sleep(Duration::from_millis(600)); // let the human's click age past the yield window
    let agent_text = "Agent wrote This: Merry Christmas :) ABC, xyz! (Hi?)";
    let human_vks: Vec<u16> = "HUMAN".bytes().map(u16::from).collect();
    let typer = std::thread::spawn(move || {
        for vk in human_vks {
            human_key(vk, false);
            human_key(vk, true);
        }
    });
    let typed = client.type_text(agent_text);
    let _ = typer.join();
    let ok = wait_until(2000, || {
        edit_text(a.edit).contains(agent_text) && edit_text(b.edit).to_lowercase().contains("human")
    });
    add(
        "Agent and person type at the same time",
        typed.is_ok() && ok,
        {
            let st = host.stats().unwrap_or_default();
            format!(
                "{typed:?}; A = {:?}, B = {:?}; keyboard routing {}; {:?}",
                edit_text(a.edit),
                edit_text(b.edit),
                st.keyboard_routing,
                st.rows
                    .iter()
                    .filter(|r| r.0.to_lowercase().contains("key"))
                    .collect::<Vec<_>>()
            )
        },
    );
    add(
        "No cross-talk",
        !edit_text(a.edit).to_lowercase().contains("human") && !edit_text(b.edit).contains("agent"),
        "each window only has its own person's text".into(),
    );

    // accessibility tree: snapshot window A as text, then fill and read back its edit by ref (no screenshot, no pixels)
    {
        let t0 = Instant::now();
        let snap = client.ui(serde_json::json!({"op": "snapshot", "hwnd": a.hwnd as isize as i64}));
        let ms = t0.elapsed().as_millis();
        let (text, ok_snap) = match &snap {
            Ok(v) => (v["text"].as_str().unwrap_or("").to_string(), true),
            Err(e) => (e.to_string(), false),
        };
        let edit_ref = text
            .lines()
            .find(|l| l.contains("] edit"))
            .and_then(|l| l.split(']').next())
            .map(|l| l.trim_start_matches('[').to_string());
        let mut detail = format!(
            "snapshot {ms} ms: {:?}",
            text.lines().take(4).collect::<Vec<_>>()
        );
        let mut passed = ok_snap && edit_ref.is_some();
        if let (true, Some(r)) = (passed, edit_ref) {
            let marker = "ref-typed by selftest";
            let t1 = Instant::now();
            let act = client.ui(serde_json::json!({"op": "act", "ref": r, "action": "type", "value": marker, "clear": true}));
            let used = act
                .as_ref()
                .map(|v| v["used"].as_str().unwrap_or("").to_string())
                .unwrap_or_default();
            if used == "keyboard" || used == "pointer" {
                if let Ok(v) = &act {
                    let (x, y) = (
                        v["x"].as_i64().unwrap_or(0) as i32,
                        v["y"].as_i64().unwrap_or(0) as i32,
                    );
                    let _ = client.move_to(x, y);
                    let _ = client.click(SeatButton::Left, 1);
                    let _ = client.type_text(marker);
                }
            }
            let got = wait_until(2000, || edit_text(a.edit) == marker);
            // stale refs are refused clearly after a fresh snapshot of a different state
            let stale =
                client.ui(serde_json::json!({"op": "act", "ref": "e99999", "action": "click"}));
            passed = act.is_ok()
                && got
                && stale
                    .as_ref()
                    .is_err_and(|e| e.to_string().contains("snapshot"));
            detail = format!(
                "{detail}; type by ref via {used} in {} ms, edit now {:?}; stale ref -> {:?}",
                t1.elapsed().as_millis(),
                edit_text(a.edit),
                stale.as_ref().err().map(|e| e.to_string())
            );
        }
        add("Snapshot and act by element ref", passed, detail);
        let _ = client.move_to(a.center.0, a.center.1);
        let _ = client.click(SeatButton::Left, 1);
    }

    // Element actions on a covered window with coordinated keyboard delivery (what Chromium needs): the element's
    // window becomes the keyboard target without a click, a pointer click never lands in the window on top (it is
    // brought forward first), and text arrives exactly and in order.
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetAncestor, GetForegroundWindow, SetWindowPos, WindowFromPoint, GA_ROOT, HWND_TOP,
            SWP_NOSIZE, SWP_SHOWWINDOW,
        };
        let proc_name = e2e
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        host.stop_routing();
        let _ = host.start_routing(&RouteConfig {
            virtual_test_devices: true,
            hide_system_cursor: false,
            delivery_by_process: vec![(proc_name, crate::host::Delivery::Coordinated)],
            ..RouteConfig::default()
        });
        wait_until(5000, || host.stats().is_some_and(|s| s.keyboard_routing));
        let mut ra = windows_sys::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: valid window and out pointer.
        unsafe { GetWindowRect(a.hwnd, &mut ra) };
        let cover = |b_hwnd: HWND| {
            // SAFETY: plain window call; B is moved on top of A.
            unsafe {
                SetWindowPos(
                    b_hwnd,
                    HWND_TOP,
                    ra.left + 10,
                    ra.top + 10,
                    0,
                    0,
                    SWP_NOSIZE | SWP_SHOWWINDOW,
                )
            };
        };
        let top_at = |x: i32, y: i32| -> isize {
            // SAFETY: plain queries.
            unsafe {
                let w = WindowFromPoint(windows_sys::Win32::Foundation::POINT { x, y });
                GetAncestor(w, GA_ROOT) as isize
            }
        };
        cover(b.hwnd);
        std::thread::sleep(Duration::from_millis(150));
        let _ = client.claim(b.hwnd as isize as i64); // wrong target on purpose
        let snap = client.ui(serde_json::json!({"op": "snapshot", "hwnd": a.hwnd as isize as i64}));
        let edit_ref = snap.as_ref().ok().and_then(|v| {
            v["text"]
                .as_str()?
                .lines()
                .find(|l| l.contains("] edit"))
                .and_then(|l| l.split(']').next())
                .map(|l| l.trim_start_matches('[').to_string())
        });
        let mut detail = String::new();
        let mut passed = edit_ref.is_some();
        if let Some(r) = edit_ref {
            // bug 2: pointer click on the covered element
            let click = client.ui(
                serde_json::json!({"op": "act", "ref": r, "action": "click", "mode": "pointer"}),
            );
            let (cxp, cyp) = click
                .as_ref()
                .map(|v| {
                    (
                        v["x"].as_i64().unwrap_or(0) as i32,
                        v["y"].as_i64().unwrap_or(0) as i32,
                    )
                })
                .unwrap_or((0, 0));
            let landed = top_at(cxp, cyp) == a.hwnd as isize;
            detail = format!(
                "covered pointer click {:?}, lands in A {landed}",
                click
                    .as_ref()
                    .map(|v| v["used"].clone())
                    .map_err(|e| e.to_string())
            );
            passed &= click.is_ok() && landed;
            // bugs 1 and 6: with the wrong target claimed, typing into the element retargets to its window
            cover(b.hwnd);
            std::thread::sleep(Duration::from_millis(150));
            let _ = client.claim(b.hwnd as isize as i64);
            let snap =
                client.ui(serde_json::json!({"op": "snapshot", "hwnd": a.hwnd as isize as i64}));
            let r2 = snap.as_ref().ok().and_then(|v| {
                v["text"]
                    .as_str()?
                    .lines()
                    .find(|l| l.contains("] edit"))
                    .and_then(|l| l.split(']').next())
                    .map(|l| l.trim_start_matches('[').to_string())
            });
            let marker = "monkeytype.com the quick brown fox jumps over 13 lazy dogs";
            // SAFETY: WM_SETTEXT with a NUL-terminated wide string.
            unsafe {
                let w = crate::os::util::wide("");
                SendMessageW(a.edit, WM_SETTEXT, 0, w.as_ptr() as isize);
            }
            let before_b = edit_text(b.edit);
            let act = r2.as_ref().map(|r| {
                client.ui(serde_json::json!({"op": "act", "ref": r, "action": "type", "value": marker, "mode": "keyboard"}))
            });
            let acted = matches!(&act, Some(Ok(_)));
            let typed = client.type_text(marker);
            let got = wait_until(4000, || edit_text(a.edit) == marker);
            // SAFETY: plain query.
            let fg = unsafe { GetForegroundWindow() } as isize;
            detail = format!(
                "{detail}; act {acted}, type {typed:?}, A has {:?}, B unchanged {}, foreground now {:#x} (B {:#x})",
                edit_text(a.edit),
                edit_text(b.edit) == before_b,
                fg,
                b.hwnd as isize
            );
            passed &= acted && typed.is_ok() && got && edit_text(b.edit) == before_b;
        }
        add(
            "Covered window: element retargets keyboard, click never lands elsewhere, text exact",
            passed,
            detail,
        );
        // back to the default routing and layout for the rest of the suite
        host.stop_routing();
        let _ = host.start_routing(&RouteConfig {
            virtual_test_devices: true,
            hide_system_cursor: false,
            ..RouteConfig::default()
        });
        wait_until(5000, || host.stats().is_some_and(|s| s.keyboard_routing));
        // SAFETY: plain window call.
        unsafe {
            SetWindowPos(
                b.hwnd,
                HWND_TOP,
                ra.left + 500,
                ra.top,
                0,
                0,
                SWP_NOSIZE | SWP_SHOWWINDOW,
            )
        };
        let _ = client.move_to(a.center.0, a.center.1);
        let _ = client.click(SeatButton::Left, 1);
    }

    // Optional (KEYMATE_SELFTEST_NOTEPAD=1, needs no Notepad open): the Windows 11 tabbed Notepad, while the person types.
    if std::env::var_os("KEYMATE_SELFTEST_NOTEPAD").is_some() {
        let (passed, detail) = notepad_check(&mut client, &b);
        let st = host.stats().unwrap_or_default();
        let keys: Vec<_> = st
            .rows
            .iter()
            .filter(|r| r.0.contains("Key") || r.0.contains("Hook"))
            .collect();
        add(
            "Agent types into Windows 11 Notepad",
            passed,
            format!("{detail}; {keys:?}"),
        );
        // back to A for the checks below
        let _ = client.move_to(a.center.0, a.center.1);
    }

    if std::env::var_os("KEYMATE_TRACE").is_some() {
        // stopping the router writes the keyboard trace; start it again for the rest of the suite
        host.stop_routing();
        let _ = host.start_routing(&RouteConfig {
            virtual_test_devices: true,
            ..RouteConfig::default()
        });
    }

    // yield: the human moves inside A, then the agent clicks there
    mouse(MOUSEEVENTF_MOVE, a.center.0 + 40, a.center.1 + 30);
    let busy = crate::seats::human_busy(&host, a.center.0, a.center.1);
    let t0 = Instant::now();
    let c2 = client.click(SeatButton::Left, 1);
    let waited = t0.elapsed().as_millis();
    add(
        "Agent yields to a person in the same window",
        busy && c2.is_ok() && waited >= 250,
        format!("person active {busy}; agent click waited {waited} ms then {c2:?}"),
    );

    // activate_window: B is moved over A, the seat brings A back and its typing lands in A
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOP, SWP_NOSIZE};
        let mut ra: windows_sys::Win32::Foundation::RECT = unsafe { std::mem::zeroed() };
        // SAFETY: valid windows and out pointer; B is a test window of this selftest.
        unsafe {
            GetWindowRect(a.hwnd, &mut ra);
            SetWindowPos(b.hwnd, HWND_TOP, ra.left + 5, ra.top + 5, 0, 0, SWP_NOSIZE);
        }
        crate::os::router::force_foreground(b.hwnd as isize);
        std::thread::sleep(Duration::from_millis(1700)); // the person's last input ages past the 1.5 s window
        let covered = crate::os::util::root(fg_window()) == b.hwnd as isize;
        let before = edit_text(a.edit);
        let t0 = Instant::now();
        let act = client.window(serde_json::json!({"op": "activate", "hwnd": a.hwnd as i64}));
        let took = t0.elapsed().as_millis();
        let marker = "ACT-OK";
        let typed = client.type_text(marker);
        let landed = wait_until(2000, || {
            edit_text(a.edit).len() >= before.len() + marker.len()
        });
        let fg = crate::os::util::root(fg_window()) == a.hwnd as isize;
        add(
            "activate_window raises a covered window and typing lands in it",
            covered && act.is_ok() && fg && typed.is_ok() && landed && edit_text(a.edit).contains(marker),
            format!("covered {covered}; activate {act:?} in {took} ms; foreground A {fg}; type {typed:?}; landed {landed}"),
        );
        // a bad URL and a denied app are refused before anything starts
        let bad = client
            .window(serde_json::json!({"op": "open_url", "url": "file:///C:/Windows/notepad.exe"}));
        let deny = client.window(serde_json::json!({"op": "launch", "app": "cmd"}));
        add(
            "open_url and launch refuse unsafe targets",
            bad.is_err() && deny.is_err(),
            format!("file: {bad:?}; cmd {deny:?}"),
        );
    }

    // pause
    crate::seats::set_paused(true);
    let p = client.move_to(a.center.0, a.center.1 + 20);
    crate::seats::set_paused(false);
    let r = client.move_to(a.center.0, a.center.1 + 20);
    add(
        "Pause stops seats",
        p.is_err() && r.is_ok(),
        format!("while paused {p:?}; after resume {r:?}"),
    );

    // rate limit
    let mut refused = 0;
    for i in 0..400 {
        if client.move_to(a.center.0 + (i % 40), a.center.1).is_err() {
            refused += 1;
        }
    }
    add(
        "Rate limit",
        refused > 0,
        format!("{refused} of 400 back-to-back moves refused"),
    );
    std::thread::sleep(Duration::from_millis(1200));

    // the log never contains typed text
    let log = crate::seats::recent_log();
    add(
        "Action log has no typed text",
        log.iter()
            .any(|l| l.contains(&format!("typed {} chars", agent_text.chars().count())))
            && !log.iter().any(|l| l.contains(agent_text)),
        format!("{} lines, last: {:?}", log.len(), log.last()),
    );

    // a second registration under a name that is not approved waits; it is refused when seats are turned off
    // (covered by unit tests); here: disconnect removes the seat
    drop(client);
    let gone = wait_until(2000, || crate::seats::seat_users().is_empty());
    add(
        "Disconnect removes the seat",
        gone && crate::seats::owner_of(&format!("seat-{}", info.seat)).is_none(),
        format!("seats left: {:?}", crate::seats::seat_users()),
    );

    // emergency stop pauses seats
    let mut c = SeatClient::connect_to(&pipe, Duration::from_secs(3)).and_then(|mut c| {
        c.register(AGENT_NAME, SeatKind::Agent, Duration::from_secs(5))
            .map(|_| c)
    });
    host.emergency("seat selftest");
    let refused = match c.as_mut() {
        Ok(c) => c.move_to(cx, cy).is_err(),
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

    // turning seats off closes the pipe
    crate::seats::set_allowed(false);
    let off = SeatClient::connect_to(&pipe, Duration::from_millis(500));
    add(
        "Seats off refuses connections",
        matches!(off, Err(SeatError::Unavailable)),
        format!("{:?}", off.err()),
    );

    let stuck = stuck_keys();
    add("No stuck keys", stuck.is_empty(), format!("{stuck:?}"));
    drop(a);
    drop(b);
    crate::seats::shutdown();
    host.shutdown();
    let _ = std::fs::remove_file(settings);
    finish(report_path, checks)
}

fn finish(report_path: &Path, checks: Vec<Check>) -> i32 {
    let failed = checks.iter().filter(|c| !c.passed).count();
    let report = Report {
        suite: "KeyMate seat selftest",
        generated_at: crate::platform::now_rfc3339(),
        note: "Agent seat via the real seat pipe + router; human = tagged virtual test device virtual-2.",
        passed: checks.len() - failed,
        failed,
        checks,
    };
    if let Some(dir) = report_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(
        report_path,
        serde_json::to_vec_pretty(&report).unwrap_or_default(),
    );
    println!("{} passed, {} failed", report.passed, report.failed);
    i32::from(failed > 0)
}

/// Opens a fresh Notepad, has the seat click into it and type mixed-case text while the person types into `b`.
fn notepad_check(client: &mut SeatClient, b: &Target) -> (bool, String) {
    // Windows 11 Notepad restores every tab of the previous session, including unsaved ones. The check therefore
    // never touches a Notepad that is already open, opens its own empty file, and only ever reads or clears the
    // visible editor of that file's tab (the window title must name the file).
    let cls = crate::os::util::wide("Notepad");
    // SAFETY: lookup with a NUL-terminated class name.
    if !unsafe { FindWindowW(cls.as_ptr(), std::ptr::null()) }.is_null() {
        return (true, "skipped: a Notepad is already open".into());
    }
    let name = format!("keymate-seat-selftest-{}.txt", std::process::id());
    let file = std::env::temp_dir().join(&name);
    if std::fs::write(&file, b"").is_err() {
        return (false, format!("cannot create {}", file.display()));
    }
    let Ok(mut child) = Command::new("notepad.exe").arg(&file).spawn() else {
        return (false, "cannot start notepad.exe".into());
    };
    let stem = name.trim_end_matches(".txt").to_string();
    let rich = crate::os::util::wide("RichEditD2DPT");
    let mut edit: HWND = std::ptr::null_mut();
    wait_until(10000, || {
        // SAFETY: lookup with a NUL-terminated class name.
        let np = unsafe { FindWindowW(cls.as_ptr(), std::ptr::null()) };
        if np.is_null() || !crate::os::util::window_title(np as isize).contains(&stem) {
            return false;
        }
        // SAFETY: valid parent window; NUL-terminated class.
        edit = unsafe { find_descendant(np, rich.as_ptr()) };
        !edit.is_null() && edit_text(edit).is_empty()
    });
    let close = |child: &mut Child| {
        let _ = child.kill();
        let _ = std::process::Command::new("taskkill")
            .args(["/IM", "notepad.exe", "/F"])
            .output();
    };
    if edit.is_null() {
        close(&mut child);
        return (
            false,
            "Notepad did not show the test file's empty tab".into(),
        );
    }
    let mut r = windows_sys::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: valid window and out pointer.
    unsafe { GetWindowRect(edit, &mut r) };
    let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    // a freshly started Notepad finishes laying out its tab after the window appears
    std::thread::sleep(Duration::from_millis(1000));
    // the person takes the foreground back first, so Notepad stays a background window for the seat
    human_click(b.center.0, b.center.1);
    std::thread::sleep(Duration::from_millis(700));
    let moved = client.move_to(x, y);
    let clicked = client.click(SeatButton::Left, 1);
    std::thread::sleep(Duration::from_millis(300));
    human_click(b.center.0, b.center.1);
    std::thread::sleep(Duration::from_millis(700));
    let before_b = edit_text(b.edit);
    let text =
        "Hi Kareem! This is Claude, typing with my own keyboard. Merry Christmas :) ABC xyz?";
    let person = "PERSONTYPINGTOO";
    let human_vks: Vec<u16> = person.bytes().map(u16::from).collect();
    let typer = std::thread::spawn(move || {
        for vk in human_vks {
            human_key(vk, false);
            human_key(vk, true);
            std::thread::sleep(Duration::from_millis(25));
        }
    });
    let typed = client.type_text(text);
    let _ = typer.join();
    let ok = wait_until(3000, || {
        edit_text(edit) == text && edit_text(b.edit).to_uppercase().ends_with(person)
    });
    let got = edit_text(edit);
    let got_b = edit_text(b.edit);
    // only the test file's own tab is emptied (it then matches the empty file on disk)
    // SAFETY: valid window; empty NUL-terminated string.
    unsafe { SendMessageW(edit, WM_SETTEXT, 0, [0u16].as_ptr() as isize) };
    close(&mut child);
    let _ = std::fs::remove_file(&file);
    (
        moved.is_ok() && clicked.is_ok() && typed.is_ok() && ok,
        format!(
            "move {moved:?}, click {clicked:?}, type {typed:?}; Notepad has {got:?}; person's window went from {before_b:?} to {got_b:?}"
        ),
    )
}

/// Depth-first search for a visible descendant window of class `cls`.
unsafe fn find_descendant(parent: HWND, cls: *const u16) -> HWND {
    let mut m = FindWindowExW(parent, std::ptr::null_mut(), cls, std::ptr::null());
    while !m.is_null() {
        if IsWindowVisible(m) != 0 {
            return m;
        }
        m = FindWindowExW(parent, m, cls, std::ptr::null());
    }
    let mut child = FindWindowExW(
        parent,
        std::ptr::null_mut(),
        std::ptr::null(),
        std::ptr::null(),
    );
    while !child.is_null() {
        let f = find_descendant(child, cls);
        if !f.is_null() {
            return f;
        }
        child = FindWindowExW(parent, child, std::ptr::null(), std::ptr::null());
    }
    std::ptr::null_mut()
}
