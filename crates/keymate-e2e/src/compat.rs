//! --compat: per-application keyboard delivery probe (port of tests/KeyMate.RouterE2E/Compat.cs).
//! Bob owns the foreground (his own test window); Alice types a marker into the probed app in the
//! background under each delivery mode. Only windows this probe opens are touched and closed; Notepad and
//! Calculator are skipped when already running so the user's own documents are never touched.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use keymate_win32::cursors;
use keymate_win32::router::{KeyboardDelivery, RouterOptions};
use keymate_win32::util::{class_name, process_name, window_pid, window_title};
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W, TH32CS_SNAPMODULE,
    TH32CS_SNAPMODULE32,
};
use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, KEYEVENTF_KEYUP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, IsWindowVisible, PostMessageW, SetForegroundWindow,
    SetWindowPos, WM_CLOSE,
};

use crate::inp::*;
use crate::{exe_dir, owners, spawn_target, uia, Checks, Host};

type Hw = isize;

struct App {
    name: &'static str,
    kind: &'static str,
    digits: bool,
    skip: Option<String>,
    launch: Box<dyn Fn() -> Hw>,
    read: Box<dyn Fn(Hw) -> String>,
    clear: Box<dyn Fn(Hw)>,
    close: Box<dyn Fn(Hw)>,
    input_point: Box<dyn Fn(Hw) -> Option<(i32, i32)>>,
}

fn scratch() -> PathBuf {
    std::env::temp_dir().join("KeyMateCompatProbe")
}

fn top_windows(pred: &dyn Fn(Hw) -> bool) -> Vec<Hw> {
    unsafe extern "system" fn cb(w: windows_sys::Win32::Foundation::HWND, l: isize) -> i32 {
        // SAFETY: `l` is the &mut Vec<isize> passed below, alive for the EnumWindows call.
        let v = unsafe { &mut *(l as *mut Vec<isize>) };
        // SAFETY: plain query on an enumerated window.
        if unsafe { IsWindowVisible(w) } != 0 {
            v.push(w as isize);
        }
        1
    }
    let mut all: Vec<isize> = Vec::new();
    // SAFETY: callback only touches `all` during the call.
    unsafe { EnumWindows(Some(cb), &mut all as *mut _ as isize) };
    all.into_iter().filter(|&w| pred(w)).collect()
}

fn wait_top(pred: impl Fn(Hw) -> bool, timeout_ms: u64) -> Hw {
    let t = Instant::now();
    while t.elapsed().as_millis() < timeout_ms as u128 {
        if let Some(&w) = top_windows(&pred).first() {
            ms(800);
            return w;
        }
        ms(200);
    }
    0
}

fn kill_tree(h: Hw) {
    let pid = window_pid(h);
    if pid == 0 {
        return;
    }
    // Child processes first (browsers/Electron), then the window's process.
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .output();
    // SAFETY: terminate access only; handle closed.
    unsafe {
        let p = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !p.is_null() {
            TerminateProcess(p, 1);
            CloseHandle(p);
        }
    }
}

fn post_close(h: Hw) {
    // SAFETY: posting WM_CLOSE to a window this probe opened.
    unsafe { PostMessageW(h as _, WM_CLOSE, 0, 0) };
}

fn running(image: &str) -> bool {
    Command::new("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {image}"), "/NH"])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .to_lowercase()
                .contains(&image.to_lowercase())
        })
        .unwrap_or(false)
}

/// Harness (untagged, not a KeyMate user) presses Ctrl+<key> with the window in the foreground.
fn harness_keys(h: Hw, vk: u16) {
    // SAFETY: plain call on a window this probe opened.
    unsafe { SetForegroundWindow(h as _) };
    ms(300);
    let mut v: [INPUT; 4] = [
        key_input(0xA2, 0, 0),
        key_input(vk, 0, 0),
        key_input(vk, 0, KEYEVENTF_KEYUP),
        key_input(0xA2, 0, KEYEVENTF_KEYUP),
    ];
    for i in v.iter_mut() {
        i.Anonymous.ki.dwExtraInfo = 0;
    }
    // SAFETY: four valid INPUTs.
    unsafe { SendInput(4, v.as_mut_ptr(), std::mem::size_of::<INPUT>() as i32) };
}

fn notepad_edit(h: Hw) -> Hw {
    unsafe extern "system" fn cb(c: windows_sys::Win32::Foundation::HWND, l: isize) -> i32 {
        // SAFETY: `l` is the &mut isize passed below.
        let out = unsafe { &mut *(l as *mut isize) };
        // SAFETY: plain query on an enumerated child.
        if class_name(c as isize).starts_with("RichEditD2DPT") && unsafe { IsWindowVisible(c) } != 0
        {
            *out = c as isize;
            return 0;
        }
        1
    }
    let mut found: isize = 0;
    // SAFETY: callback only writes `found` during the call.
    unsafe { EnumChildWindows(h as _, Some(cb), &mut found as *mut _ as isize) };
    found
}

/// "yes"/"no"/"unknown (...)": whether Windows loaded a KeyMate.Hook*.dll into the window's process.
fn hook_loaded(h: Hw) -> String {
    let pid = window_pid(h);
    // SAFETY: snapshot handle closed below; MODULEENTRY32W is POD with dwSize set.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snap == INVALID_HANDLE_VALUE {
            return "unknown (access denied)".into();
        }
        let mut me: MODULEENTRY32W = std::mem::zeroed();
        me.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut ok = Module32FirstW(snap, &mut me) != 0;
        let mut found = false;
        while ok {
            let n = keymate_win32::util::from_wide(&me.szModule);
            if n.to_lowercase().starts_with("keymate.hook") {
                found = true;
                break;
            }
            ok = Module32NextW(snap, &mut me) != 0;
        }
        CloseHandle(snap);
        if found { "yes" } else { "no" }.into()
    }
}

fn marker(digits: bool, mode: KeyboardDelivery) -> &'static str {
    match (digits, mode) {
        (true, KeyboardDelivery::Auto) => "41",
        (true, KeyboardDelivery::Posted) => "52",
        (true, _) => "63",
        (false, KeyboardDelivery::Auto) => "qjza",
        (false, KeyboardDelivery::Posted) => "qjzp",
        (false, _) => "qjzc",
    }
}

fn trim(s: &str) -> String {
    let s = s.replace(['\r', '\n'], " ");
    let v: Vec<char> = s.chars().collect();
    if v.len() > 80 {
        format!("…{}", v[v.len() - 80..].iter().collect::<String>())
    } else {
        s
    }
}

fn rect_of(h: Hw) -> R {
    rect(h)
}

fn apps() -> Vec<App> {
    let me = std::env::current_exe().unwrap_or_default();
    let own = |name: &'static str,
               kind: &'static str,
               file: PathBuf,
               args: Vec<String>,
               title: &'static str| App {
        name,
        kind,
        digits: false,
        skip: if file.exists() {
            None
        } else {
            Some(format!("{} not built", file.display()))
        },
        launch: Box::new(move || {
            if Command::new(&file).args(&args).spawn().is_err() {
                return 0;
            }
            wait_top(move |w| window_title(w) == title, 10000)
        }),
        read: Box::new(|h| uia::text(h, false)),
        clear: Box::new(|h| {
            let e = first_child(h, None);
            if e != 0 {
                set_text(e, "");
            }
        }),
        close: Box::new(kill_tree),
        input_point: Box::new(|h| uia::input_point(h, None)),
    };
    let a = |s: &str| s.to_string();
    let mut v = vec![
        own(
            "Win32 EDIT (x64, KeyMate test target)",
            "Win32",
            me.clone(),
            vec![a("target"), a("KM-Probe-Win64"), a("1250"), a("80")],
            "KM-Probe-Win64",
        ),
        own(
            "Classic Win32 EDIT (x86 process)",
            "Win32 x86",
            exe_dir().join("KeyMate.TestTarget32.exe"),
            vec![a("target"), a("KM-Probe-Win32"), a("1250"), a("80")],
            "KM-Probe-Win32",
        ),
        App {
            name: "WPF TextBox",
            kind: "WPF",
            digits: false,
            skip: wpf_host()
                .is_none()
                .then(|| "Windows PowerShell (WPF host) not found".into()),
            launch: Box::new(|| {
                let Some((ps, script)) = wpf_host() else {
                    return 0;
                };
                if Command::new(ps)
                    .args(["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File"])
                    .arg(script)
                    .args(["KM-Probe-WPF", "1250", "80"])
                    .spawn()
                    .is_err()
                {
                    return 0;
                }
                let h = wait_top(|w| window_title(w) == "KM-Probe-WPF", 30000);
                ms(500);
                h
            }),
            read: Box::new(|h| uia::text(h, false)),
            clear: Box::new(|_h| {}),
            close: Box::new(kill_tree),
            input_point: Box::new(|h| uia::input_point(h, None)),
        },
    ];

    let notepad_file = scratch().join("kmprobe-notepad.txt");
    let nf = notepad_file.clone();
    v.push(App {
        name: "Notepad (Windows 11)",
        kind: "Win32 + RichEditD2DPT (WinUI title bar)",
        digits: false,
        skip: running("Notepad.exe").then(|| {
            "Notepad is already running with the user's own documents; not touched".into()
        }),
        launch: Box::new(move || {
            let _ = std::fs::write(&nf, "");
            if Command::new("cmd")
                .args(["/c", "start", "", "notepad.exe"])
                .arg(&nf)
                .spawn()
                .is_err()
            {
                return 0;
            }
            let h = wait_top(
                |w| class_name(w) == "Notepad" && window_title(w).contains("kmprobe-notepad"),
                15000,
            );
            ms(1000);
            h
        }),
        read: Box::new(|h| {
            let e = notepad_edit(h);
            if e == 0 {
                "<no RichEdit>".into()
            } else {
                text(e)
            }
        }),
        clear: Box::new(|h| {
            let e = notepad_edit(h);
            if e != 0 {
                set_text(e, "");
            }
        }),
        close: Box::new(|h| {
            let e = notepad_edit(h);
            if e != 0 && window_title(h).contains("kmprobe-notepad") {
                set_text(e, "");
                harness_keys(h, 0x53); // Ctrl+S: our temp file, now unmodified
                ms(500);
                if window_title(h).contains("kmprobe-notepad") {
                    harness_keys(h, 0x57); // Ctrl+W: close only our tab
                }
                ms(500);
            }
            post_close(h);
        }),
        input_point: Box::new(|h| {
            let e = notepad_edit(h);
            (e != 0).then(|| {
                let r = rect(e);
                (r.l + 150, r.t + 40)
            })
        }),
    });

    let html = "data:text/html,<title>KMPROBE</title><body style='margin:0'><textarea style='width:96vw;height:90vh;font-size:20px' autofocus></textarea>";
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into());
    let pfx =
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".into());
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let browser = |name: &'static str, file: PathBuf| {
        let profile = scratch().join(format!(
            "{}-profile",
            file.file_stem().and_then(|s| s.to_str()).unwrap_or("b")
        ));
        App {
            name,
            kind: "Chromium (Chrome_RenderWidgetHostHWND)",
            digits: false,
            skip: (!file.exists()).then(|| "not installed".into()),
            launch: Box::new(move || {
                let r = Command::new(&file)
                    .arg(format!("--user-data-dir={}", profile.display()))
                    .args([
                        "--no-first-run",
                        "--no-default-browser-check",
                        "--disable-sync",
                        "--new-window",
                        "--force-renderer-accessibility",
                        html,
                    ])
                    .spawn();
                if r.is_err() {
                    return 0;
                }
                wait_top(
                    |w| {
                        class_name(w) == "Chrome_WidgetWin_1" && window_title(w).contains("KMPROBE")
                    },
                    20000,
                )
            }),
            read: Box::new(|h| uia::text(h, false)),
            clear: Box::new(|_h| {}),
            close: Box::new(kill_tree),
            input_point: Box::new(|h| uia::input_point(h, None)),
        }
    };
    v.push(browser(
        "Microsoft Edge",
        Path::new(&pfx).join("Microsoft\\Edge\\Application\\msedge.exe"),
    ));
    v.push(browser(
        "Google Chrome",
        Path::new(&pf).join("Google\\Chrome\\Application\\chrome.exe"),
    ));

    let code = Path::new(&local).join("Programs\\Microsoft VS Code\\Code.exe");
    let code_file = scratch().join("kmprobe.txt");
    let (cf1, cf2) = (code_file.clone(), code_file.clone());
    v.push(App {
        name: "Visual Studio Code (Electron)",
        kind: "Electron/Chromium",
        digits: false,
        skip: (!code.exists()).then(|| "not installed".into()),
        launch: Box::new(move || {
            let _ = std::fs::write(&cf1, "");
            let user_dir = scratch().join("code-profile").join("User");
            let _ = std::fs::create_dir_all(&user_dir);
            let _ = std::fs::write(
                user_dir.join("settings.json"),
                r#"{ "files.autoSave": "afterDelay", "files.autoSaveDelay": 100, "workbench.startupEditor": "none", "window.restoreWindows": "none", "security.workspace.trust.enabled": false, "workbench.tips.enabled": false, "update.mode": "none", "telemetry.telemetryLevel": "off", "editor.accessibilitySupport": "off" }"#,
            );
            let r = Command::new(&code)
                .arg("--user-data-dir")
                .arg(scratch().join("code-profile"))
                .arg("--extensions-dir")
                .arg(scratch().join("code-ext"))
                .args(["--disable-extensions", "--disable-workspace-trust", "--skip-release-notes", "--new-window"])
                .arg(&cf1)
                .spawn();
            if r.is_err() {
                return 0;
            }
            let h = wait_top(|w| class_name(w) == "Chrome_WidgetWin_1" && window_title(w).contains("kmprobe.txt"), 30000);
            ms(3000);
            h
        }),
        read: Box::new(move |_h| {
            ms(600);
            std::fs::read_to_string(&cf2).unwrap_or_else(|e| format!("<{e}>"))
        }),
        clear: Box::new(|_h| {}),
        close: Box::new(kill_tree),
        input_point: Box::new(|h| {
            let r = rect_of(h);
            Some(((r.l + r.r) / 2 + 100, r.t + (r.b - r.t) / 3))
        }),
    });

    v.push(App {
        name: "Windows Terminal",
        kind: "WinUI/XAML island (CASCADIA_HOSTING_WINDOW_CLASS)",
        digits: false,
        skip: None,
        launch: Box::new(|| {
            let before: HashSet<Hw> =
                top_windows(&|w| class_name(w) == "CASCADIA_HOSTING_WINDOW_CLASS")
                    .into_iter()
                    .collect();
            if Command::new("wt.exe")
                .args([
                    "-w",
                    "new",
                    "--title",
                    "KMPROBE-WT",
                    "cmd.exe",
                    "/k",
                    "echo ready",
                ])
                .spawn()
                .is_err()
            {
                return 0;
            }
            let h = wait_top(
                move |w| class_name(w) == "CASCADIA_HOSTING_WINDOW_CLASS" && !before.contains(&w),
                15000,
            );
            ms(2000);
            h
        }),
        read: Box::new(|h| uia::text(h, false)),
        clear: Box::new(|_h| {}),
        close: Box::new(post_close),
        input_point: Box::new(|h| {
            let r = rect_of(h);
            Some(((r.l + r.r) / 2, (r.t + r.b) / 2))
        }),
    });

    let sc = scratch();
    v.push(App {
        name: "File Explorer (search box)",
        kind: "Win32 shell + XAML island",
        digits: false,
        skip: None,
        launch: Box::new(move || {
            let before: HashSet<Hw> = top_windows(&|w| class_name(w) == "CabinetWClass")
                .into_iter()
                .collect();
            if Command::new("explorer.exe").arg(&sc).spawn().is_err() {
                return 0;
            }
            let h = wait_top(
                move |w| class_name(w) == "CabinetWClass" && !before.contains(&w),
                10000,
            );
            ms(1500);
            h
        }),
        read: Box::new(|h| uia::text(h, false)),
        clear: Box::new(|_h| {}),
        close: Box::new(post_close),
        input_point: Box::new(|h| uia::input_point(h, Some("Search"))),
    });

    v.push(App {
        name: "Calculator",
        kind: "UWP (ApplicationFrameWindow/CoreWindow)",
        digits: true,
        skip: running("CalculatorApp.exe")
            .then(|| "Calculator is already running; not touched".into()),
        launch: Box::new(|| {
            if Command::new("calc.exe").spawn().is_err() {
                return 0;
            }
            let h = wait_top(
                |w| {
                    class_name(w) == "ApplicationFrameWindow"
                        && window_title(w).contains("Calculator")
                },
                10000,
            );
            ms(1500);
            h
        }),
        read: Box::new(|h| uia::text(h, true)),
        clear: Box::new(|_h| {}),
        close: Box::new(post_close),
        input_point: Box::new(|h| {
            let r = rect_of(h);
            Some(((r.l + r.r) / 2, r.t + (r.b - r.t) / 4))
        }),
    });
    v
}

/// A real WPF TextBox window hosted by Windows PowerShell 5.1 (.NET Framework WPF ships with Windows), so the WPF
/// compatibility row needs no .NET build. Returns (powershell.exe, script path).
fn wpf_host() -> Option<(PathBuf, PathBuf)> {
    let root = std::env::var_os("SystemRoot")?;
    let ps = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    if !ps.exists() {
        return None;
    }
    let script = scratch().join("kmprobe-wpf.ps1");
    std::fs::write(&script, WPF_SCRIPT).ok()?;
    Some((ps, script))
}

const WPF_SCRIPT: &str = r#"param([string]$Title, [int]$X, [int]$Y)
Add-Type -AssemblyName PresentationFramework
$w = New-Object System.Windows.Window
$w.Title = $Title; $w.Left = $X; $w.Top = $Y; $w.Width = 420; $w.Height = 300; $w.Topmost = $true
$t = New-Object System.Windows.Controls.TextBox
$t.AcceptsReturn = $true; $t.FontSize = 16
$w.Content = $t
$w.Add_ContentRendered({ $t.Focus() | Out-Null })
[void]$w.ShowDialog()
"#;

pub fn run(json_path: Option<&str>) -> i32 {
    let _ = std::fs::create_dir_all(scratch());
    let mut c = Checks::default();
    let mut procs = [spawn_target("KM-E2E-Bob", 700, 100)];
    let own = owners(&[("virtual-1", "alice"), ("virtual-2", "bob")]);
    let opts = RouterOptions {
        virtual_test_devices: true,
        hide_system_cursor: true,
        ..RouterOptions::default()
    };
    let mut rows: Vec<Value> = Vec::new();
    match Host::new(own, opts) {
        Err(e) => c.check("router started", false, e),
        Ok(host) => {
            let only = std::env::var("KM_COMPAT_ONLY")
                .ok()
                .map(|s| s.to_lowercase());
            let wb = wait_window("KM-E2E-Bob");
            let eb = first_child(wb, None);
            for app in apps() {
                if only
                    .as_ref()
                    .is_some_and(|o| !app.name.to_lowercase().contains(o))
                {
                    continue;
                }
                println!("== {}", app.name);
                if let Some(s) = &app.skip {
                    rows.push(json!({ "App": app.name, "Kind": app.kind, "Classification": "NotProbed", "Note": s }));
                    continue;
                }
                let hw = (app.launch)();
                if hw == 0 {
                    rows.push(json!({ "App": app.name, "Kind": app.kind, "Classification": "NotProbed", "Note": "not installed or window not found" }));
                    continue;
                }
                let row = probe(&mut c, &host, &app, hw, wb, eb);
                rows.push(row);
                (app.close)(hw);
                ms(800);
            }
            host.r().stop_routing();
            ms(100);
            c.check("cursor restored after stop", !cursors::is_hidden(), "");
        }
    }
    for p in procs.iter_mut().flatten() {
        let _ = p.kill();
    }
    c.report(
        json_path,
        json!({ "Note": "Virtual test devices (injected, tagged input) on one live Windows 11 session; not physical hardware.", "Apps": rows }),
    )
}

fn probe(c: &mut Checks, host: &Host, app: &App, hw: Hw, wb: Hw, eb: Hw) -> Value {
    let r = host.r();
    // SAFETY: repositioning a window this probe opened (SWP_SHOWWINDOW).
    unsafe { SetWindowPos(hw as _, std::ptr::null_mut(), 1250, 80, 1100, 720, 0x40) };
    ms(1500);
    let (cls, proc) = (class_name(hw), process_name(window_pid(hw)));
    let mut modes: Vec<Value> = Vec::new();
    let mut outcome: HashMap<&str, bool> = HashMap::new();
    let mut focus_cls = String::new();
    for (mode_name, mode) in [
        ("Auto", KeyboardDelivery::Auto),
        ("Posted", KeyboardDelivery::Posted),
        ("Coordinated", KeyboardDelivery::Coordinated),
    ] {
        let mut o = r.options();
        o.keyboard_delivery_by_process = if mode == KeyboardDelivery::Auto {
            HashMap::new()
        } else {
            HashMap::from([(proc.clone(), mode)])
        };
        r.configure(o);
        let Some((px, py)) = (app.input_point)(hw) else {
            modes.push(json!({ "Mode": mode_name, "Error": "input element not found" }));
            continue;
        };
        (app.clear)(hw);
        move_to(1, px as f64, py as f64);
        click(1);
        ms(500);
        focus_cls = host
            .snap("alice")
            .map(|s| class_name(s.keyboard_target))
            .unwrap_or_default();
        let rb = rect(wb);
        move_to(2, rb.cx(), rb.cy());
        click(2);
        ms(400);
        set_text(eb, "");
        let s0 = r.stats();
        let m = marker(app.digits, mode);
        let extra = if app.digits { '9' } else { 'x' };
        let mc: Vec<char> = m.chars().chain(std::iter::once(extra)).collect();
        let bob: Vec<char> = "bob".chars().collect();
        for i in 0..mc.len().max(bob.len()) {
            if i < mc.len() {
                type_char(1, mc[i], false);
            }
            if i < bob.len() {
                type_char(2, bob[i], false);
            }
        }
        tap(1, 0x08);
        let fg_back = wait_until(2500, || foreground() == wb);
        ms(700);
        let t = (app.read)(hw);
        let s1 = r.stats();
        let text_ok = t.contains(m);
        let backspace_ok = text_ok && !t.contains(&format!("{m}{extra}"));
        let bob_text = text(eb);
        let bob_ok = bob_text == "bob";
        outcome.insert(mode_name, text_ok && backspace_ok && bob_ok && fg_back);
        modes.push(json!({
            "Mode": mode_name, "Marker": m, "TextDelivered": text_ok, "BackspaceDelivered": backspace_ok,
            "ForegroundUserUnaffected": bob_ok, "ForegroundUserText": bob_text, "ForegroundRestored": fg_back,
            "Posted": s1.keys_posted - s0.keys_posted, "Coordinated": s1.keys_coordinated - s0.keys_coordinated,
            "Native": s1.keys_native - s0.keys_native, "AppText": trim(&t),
        }));
        println!(
            "   {mode_name}: text={text_ok} backspace={backspace_ok} bob={bob_ok} fgBack={fg_back}"
        );
    }
    // Native foreground baseline: alice is the foreground user.
    let mut o = r.options();
    o.keyboard_delivery_by_process = HashMap::new();
    r.configure(o);
    let mut native_ok = false;
    if let Some((px, py)) = (app.input_point)(hw) {
        (app.clear)(hw);
        move_to(1, px as f64, py as f64);
        click(1);
        ms(400);
        type_str(1, if app.digits { "147" } else { "qjzn" });
        ms(600);
        native_ok = (app.read)(hw).contains(if app.digits { "147" } else { "qjzn" });
    }
    let posted = outcome.get("Posted").copied().unwrap_or(false);
    let coord = outcome.get("Coordinated").copied().unwrap_or(false);
    let auto = outcome.get("Auto").copied().unwrap_or(false);
    let classification = if posted {
        "FullyIndependent"
    } else if coord {
        "CoordinatedSharedControl"
    } else if native_ok {
        "MonitorOnly"
    } else {
        "Unsupported"
    };
    let hook = hook_loaded(hw);
    c.check(
        &format!("compat {}: {classification}", app.name),
        auto || !native_ok || hook == "no",
        format!(
            "auto={auto} posted={posted} coordinated={coord} native={native_ok} hookLoaded={hook}"
        ),
    );
    json!({
        "App": app.name, "Kind": app.kind, "Process": proc, "TopClass": cls, "FocusClass": focus_cls,
        "KeyboardHookLoadedInApp": hook, "Classification": classification, "AutoWorks": auto,
        "NativeForegroundTyping": native_ok, "Modes": modes,
    })
}
