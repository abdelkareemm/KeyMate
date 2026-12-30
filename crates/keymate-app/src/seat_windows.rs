//! Window and app management for AI seats: activate (raise), minimize, restore, open a URL, launch an app.
//! These act on the shared desktop the way a person at the PC would; the person keeps priority (a request that
//! would take the foreground away from a window a person just used is answered `deferred`).

use crate::host::{Host, Pointer};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// A person who typed or clicked within this many ms owns the foreground window.
pub const PERSON_WINDOW_MS: u64 = 1500;
/// How long to wait for a started app's window (event-driven poll, returns at the first sign of it).
const WINDOW_WAIT: Duration = Duration::from_secs(10);

/// Programs a seat may never start, whatever the Start menu says.
const DENIED: [&str; 12] = [
    "cmd",
    "powershell",
    "pwsh",
    "wscript",
    "cscript",
    "mshta",
    "regedit",
    "reg",
    "rundll32",
    "wt",
    "bash",
    "msiexec",
];
/// Always startable by name.
const BUILTIN: [(&str, &str); 4] = [
    ("notepad", "notepad.exe"),
    ("calc", "calc.exe"),
    ("calculator", "calc.exe"),
    ("paint", "mspaint.exe"),
];
const BROWSERS: [&str; 6] = ["chrome", "msedge", "firefox", "brave", "opera", "vivaldi"];

#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub last_activity_ms: u64,
    /// Top-level windows the person is working in (keyboard target, window under the pointer).
    pub roots: Vec<isize>,
}

/// True when a person used `window` within `PERSON_WINDOW_MS` of `now` (a plain number so tests can fake the clock).
pub fn person_busy_in(now: u64, people: &[Person], window: isize) -> bool {
    window != 0
        && people.iter().any(|p| {
            p.last_activity_ms > 0
                && now.saturating_sub(p.last_activity_ms) < PERSON_WINDOW_MS
                && p.roots.contains(&window)
        })
}

#[derive(Clone, Debug, PartialEq)]
pub struct WinInfo {
    pub hwnd: isize,
    pub title: String,
    pub process: String,
}

/// First window matching both filters (case-insensitive substrings; empty filter matches anything).
pub fn pick<'a>(windows: &'a [WinInfo], process: &str, title: &str) -> Option<&'a WinInfo> {
    let (p, t) = (process.to_lowercase(), title.to_lowercase());
    windows.iter().find(|w| {
        (p.is_empty() || w.process.to_lowercase().contains(&p))
            && (t.is_empty() || w.title.to_lowercase().contains(&t))
    })
}

/// What `launch` will start for a name: an allow-listed built-in, or a Start-menu entry; never a denied program.
#[derive(Clone, Debug, PartialEq)]
pub enum Launch {
    Run(String),
    Denied,
    Unknown,
}

pub fn resolve_app(query: &str, start_menu: &[(String, String)]) -> Launch {
    let q = query.trim().to_lowercase();
    let q = q.strip_suffix(".exe").unwrap_or(&q);
    if DENIED.contains(&q) {
        return Launch::Denied;
    }
    // The built-in names are Windows programs; on macOS only installed apps resolve.
    if !cfg!(target_os = "macos") {
        if let Some((_, exe)) = BUILTIN.iter().find(|(n, _)| *n == q) {
            return Launch::Run((*exe).into());
        }
    }
    let exact = start_menu.iter().find(|(n, _)| n.to_lowercase() == q);
    let loose = || {
        start_menu
            .iter()
            .find(|(n, _)| n.to_lowercase().contains(q))
    };
    match exact.or_else(loose) {
        Some((n, path)) if !DENIED.contains(&n.to_lowercase().as_str()) => {
            Launch::Run(path.clone())
        }
        Some(_) => Launch::Denied,
        None => Launch::Unknown,
    }
}

fn people(host: &Host, seat_uid: &str) -> Vec<Person> {
    host.snapshot()
        .iter()
        .filter(|p| p.user_id != seat_uid && !crate::seats::is_seat_user(&p.user_id))
        .map(person)
        .collect()
}

fn person(p: &Pointer) -> Person {
    let mut roots = Vec::new();
    for h in [p.keyboard_target, sys::top_window_at(p.x, p.y)] {
        let r = sys::root(h);
        if r != 0 {
            roots.push(r);
        }
    }
    Person {
        last_activity_ms: p.last_activity_ms,
        roots,
    }
}

fn s<'a>(a: &'a Value, k: &str) -> &'a str {
    a.get(k).and_then(Value::as_str).unwrap_or("")
}

fn info(h: isize) -> Value {
    json!({"hwnd": h as i64, "title": sys::title(h), "process": sys::process(h)})
}

fn with_wait(mut v: Value, started: Instant) -> Value {
    v["waited_ms"] = json!(started.elapsed().as_millis() as u64);
    v
}

/// Handles `SeatRequest::Window`. Errors starting with `deferred:` mean a person has priority right now.
pub fn handle(uid: &str, args: &Value, host: &Host) -> Result<Value, String> {
    let started = Instant::now();
    let now = crate::os::util::tick_ms();
    let busy = |w: isize| person_busy_in(now, &people(host, uid), w);
    let deferred = || {
        Err(
            "deferred: a person is using the foreground window; try again in a moment, or ask them"
                .to_string(),
        )
    };
    match s(args, "op") {
        op @ ("activate" | "minimize" | "restore") => {
            let target = find_target(args)?;
            if op != "restore" && busy(sys::foreground()) && sys::root(target) != sys::foreground()
            {
                return deferred();
            }
            if op == "minimize" && busy(target) {
                return deferred();
            }
            match op {
                "minimize" => sys::minimize(target),
                "restore" => sys::restore(target),
                _ => {
                    if !sys::raise(target) {
                        return Err(
                            "could not bring that window to the front (Windows refused); try again"
                                .into(),
                        );
                    }
                    host.set_keyboard_target(uid, target);
                }
            }
            Ok(with_wait(info(target), started))
        }
        "open_url" => {
            let url = keymate_ipc::seat::validate_url(s(args, "url"))?;
            let browser = s(args, "browser").to_lowercase();
            let browser = browser.strip_suffix(".exe").unwrap_or(&browser).to_string();
            if !browser.is_empty() && !BROWSERS.contains(&browser.as_str()) {
                return Err(format!("browser must be one of {}", BROWSERS.join(", ")));
            }
            if busy(sys::foreground()) {
                return deferred();
            }
            let before = sys::windows();
            sys::open_url(&url, &browser)?;
            finish_start(uid, host, &before, &browser, started)
        }
        "launch" => {
            let app = keymate_ipc::seat::validate_app(s(args, "app"))?;
            let target = match resolve_app(&app, &sys::start_menu()) {
                Launch::Run(t) => t,
                Launch::Denied => return Err(format!("{app} cannot be started by a seat")),
                Launch::Unknown => {
                    return Err(if cfg!(target_os = "macos") {
                        format!("no app named {app}: use the name of an installed application, for example TextEdit")
                    } else {
                        format!("no app named {app}: use the name of a Start-menu app, notepad, calc or paint")
                    })
                }
            };
            if busy(sys::foreground()) {
                return deferred();
            }
            let before = sys::windows();
            sys::start(&target)?;
            let name = std::path::Path::new(&target)
                .file_stem()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            finish_start(uid, host, &before, &name, started)
        }
        other => Err(format!("unknown window operation {other:?}")),
    }
}

fn find_target(args: &Value) -> Result<isize, String> {
    let all = sys::windows();
    if let Some(h) = args.get("hwnd").and_then(Value::as_i64).filter(|h| *h != 0) {
        let h = sys::root(h as isize);
        return all
            .iter()
            .find(|w| w.hwnd == h)
            .map(|w| w.hwnd)
            .ok_or_else(|| "no such window (call list_windows for current handles)".into());
    }
    let (p, t) = (s(args, "process"), s(args, "title"));
    if p.is_empty() && t.is_empty() {
        return Err("give hwnd, title or process".into());
    }
    pick(&all, p, t)
        .map(|w| w.hwnd)
        .ok_or_else(|| "no window matches that process/title filter".into())
}

/// Waits for the window the new app or page produced: a window that was not there before, or (a browser tab opened in a
/// window that already existed) one of the app's windows whose title changed. Returns at the first sign of it.
fn finish_start(
    uid: &str,
    host: &Host,
    before: &[WinInfo],
    process_hint: &str,
    started: Instant,
) -> Result<Value, String> {
    let deadline = started + WINDOW_WAIT;
    loop {
        let now = sys::windows();
        let fresh = now.iter().find(|w| {
            before.iter().all(|b| b.hwnd != w.hwnd)
                || (!process_hint.is_empty()
                    && w.process.to_lowercase().contains(process_hint)
                    && before
                        .iter()
                        .any(|b| b.hwnd == w.hwnd && b.title != w.title))
        });
        if let Some(w) = fresh {
            let h = w.hwnd;
            // let a splash screen or a half-built window settle for a moment, then take the final handle
            std::thread::sleep(Duration::from_millis(150));
            if sys::raise(h) {
                host.set_keyboard_target(uid, h);
            }
            return Ok(with_wait(info(h), started));
        }
        if Instant::now() >= deadline {
            return Err(
                "started, but no new window appeared within 10 s (call list_windows)".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[cfg(windows)]
mod sys {
    use super::WinInfo;
    use crate::os::util;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowTextLengthW,
        IsWindowVisible, ShowWindowAsync, GWL_EXSTYLE, GW_OWNER, SW_MINIMIZE, SW_RESTORE,
        SW_SHOWNORMAL, WS_EX_TOOLWINDOW,
    };

    pub fn root(h: isize) -> isize {
        util::root(h)
    }
    pub fn foreground() -> isize {
        // SAFETY: no preconditions.
        util::root(unsafe { GetForegroundWindow() } as isize)
    }
    pub fn top_window_at(x: f64, y: f64) -> isize {
        crate::platform::top_window_at(x, y)
    }
    pub fn title(h: isize) -> String {
        util::window_title(h)
    }
    pub fn process(h: isize) -> String {
        util::process_name(util::window_pid(h))
    }

    /// Top-level, visible, titled, uncloaked windows of other programs, minimized ones included.
    pub fn windows() -> Vec<WinInfo> {
        unsafe extern "system" fn cb(h: HWND, data: LPARAM) -> i32 {
            // SAFETY: `data` is the &mut Vec passed below; the rest are plain queries on a handle EnumWindows gave.
            unsafe {
                let out = &mut *(data as *mut Vec<WinInfo>);
                if IsWindowVisible(h) == 0
                    || !GetWindow(h, GW_OWNER).is_null()
                    || (GetWindowLongW(h, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW != 0
                    || GetWindowTextLengthW(h) <= 0
                {
                    return 1;
                }
                let mut cloaked = 0u32;
                DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut cloaked as *mut _ as *mut _, 4);
                let hw = h as isize;
                if cloaked != 0 || util::window_pid(hw) == std::process::id() {
                    return 1;
                }
                out.push(WinInfo {
                    hwnd: hw,
                    title: util::window_title(hw),
                    process: util::process_name(util::window_pid(hw)),
                });
            }
            1
        }
        let mut out: Vec<WinInfo> = Vec::new();
        // SAFETY: the callback only runs during this call and `out` outlives it.
        unsafe { EnumWindows(Some(cb), &mut out as *mut _ as LPARAM) };
        out
    }

    pub fn raise(h: isize) -> bool {
        let ok = crate::os::router::force_foreground(h);
        // the foreground change is asynchronous for some apps: give it a moment
        for _ in 0..10 {
            if foreground() == util::root(h) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        ok && foreground() == util::root(h)
    }
    pub fn minimize(h: isize) {
        // SAFETY: plain call; ShowWindowAsync never blocks on a hung app.
        unsafe { ShowWindowAsync(util::hwnd(h), SW_MINIMIZE) };
    }
    pub fn restore(h: isize) {
        // SAFETY: as above.
        unsafe { ShowWindowAsync(util::hwnd(h), SW_RESTORE) };
    }

    fn exec(file: &str, params: Option<&str>) -> Result<(), String> {
        let f = crate::platform::wide(file);
        let p = params.map(crate::platform::wide);
        let op = crate::platform::wide("open");
        // SAFETY: NUL-terminated wide strings that outlive the call.
        let r = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                f.as_ptr(),
                p.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if r > 32 {
            Ok(())
        } else {
            Err(format!("could not start it (Windows error {r})"))
        }
    }
    pub fn open_url(url: &str, browser: &str) -> Result<(), String> {
        if browser.is_empty() {
            exec(url, None)
        } else {
            exec(&format!("{browser}.exe"), Some(url))
        }
    }
    pub fn start(target: &str) -> Result<(), String> {
        exec(target, None)
    }

    /// Start-menu shortcuts as (name, path of the .lnk).
    pub fn start_menu() -> Vec<(String, String)> {
        fn walk(dir: &std::path::Path, depth: u32, out: &mut Vec<(String, String)>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && depth < 3 {
                    walk(&p, depth + 1, out);
                } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                    if let Some(n) = p.file_stem() {
                        out.push((n.to_string_lossy().into(), p.to_string_lossy().into()));
                    }
                }
            }
        }
        let mut out = Vec::new();
        for var in ["ProgramData", "APPDATA"] {
            if let Ok(base) = std::env::var(var) {
                let dir =
                    std::path::Path::new(&base).join(r"Microsoft\Windows\Start Menu\Programs");
                walk(&dir, 0, &mut out);
            }
        }
        out
    }
}

#[cfg(not(windows))]
mod sys {
    use super::WinInfo;
    use std::process::Command;

    pub fn root(h: isize) -> isize {
        h
    }
    pub fn foreground() -> isize {
        0
    }
    pub fn top_window_at(x: f64, y: f64) -> isize {
        crate::platform::top_window_at(x, y)
    }
    pub fn title(h: isize) -> String {
        crate::platform::top_windows()
            .into_iter()
            .find(|w| w.hwnd == h)
            .map(|w| w.title)
            .unwrap_or_default()
    }
    pub fn process(h: isize) -> String {
        crate::platform::top_windows()
            .into_iter()
            .find(|w| w.hwnd == h)
            .map(|w| {
                std::path::Path::new(&w.exe)
                    .file_stem()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    }
    pub fn windows() -> Vec<WinInfo> {
        crate::platform::top_windows()
            .into_iter()
            .map(|w| WinInfo {
                hwnd: w.hwnd,
                title: w.title,
                process: std::path::Path::new(&w.exe)
                    .file_stem()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            })
            .collect()
    }
    /// NSRunningApplication activate and AXRaise (macOS).
    pub fn raise(h: isize) -> bool {
        crate::os::desktop::bring_to_front(h)
    }
    pub fn minimize(_h: isize) {}
    pub fn restore(h: isize) {
        raise(h);
    }
    fn run(args: &[&str]) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            let st = Command::new("open")
                .args(args)
                .status()
                .map_err(|e| e.to_string())?;
            if st.success() {
                Ok(())
            } else {
                Err("could not start it".into())
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = args;
            let _ = Command::new("true");
            Err("starting apps is not supported on this system".into())
        }
    }
    pub fn open_url(url: &str, browser: &str) -> Result<(), String> {
        if browser.is_empty() {
            run(&[url])
        } else {
            let app = match browser {
                "chrome" => "Google Chrome",
                "msedge" => "Microsoft Edge",
                "firefox" => "Firefox",
                "brave" => "Brave Browser",
                "opera" => "Opera",
                _ => "Vivaldi",
            };
            run(&["-a", app, url])
        }
    }
    pub fn start(target: &str) -> Result<(), String> {
        run(&["-a", target])
    }
    /// Installed apps in /Applications as (name, name) so `open -a <name>` resolves them.
    pub fn start_menu() -> Vec<(String, String)> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir("/Applications") {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "app") {
                    if let Some(n) = p.file_stem() {
                        let n: String = n.to_string_lossy().into();
                        out.push((n.clone(), n));
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(at: u64, roots: &[isize]) -> Person {
        Person {
            last_activity_ms: at,
            roots: roots.to_vec(),
        }
    }

    #[test]
    fn a_person_in_the_window_defers_for_a_short_while_only() {
        let people = [p(10_000, &[5])];
        assert!(person_busy_in(10_000, &people, 5));
        assert!(person_busy_in(11_499, &people, 5));
        assert!(!person_busy_in(11_500, &people, 5), "1.5 s passed");
        assert!(!person_busy_in(10_100, &people, 6), "another window");
        assert!(!person_busy_in(10_100, &people, 0));
        assert!(!person_busy_in(10_100, &[p(0, &[5])], 5), "never active");
        // time going backwards must not underflow into "busy forever"
        assert!(person_busy_in(9_000, &people, 5));
    }

    fn w(hwnd: isize, title: &str, process: &str) -> WinInfo {
        WinInfo {
            hwnd,
            title: title.into(),
            process: process.into(),
        }
    }

    #[test]
    fn pick_matches_process_and_title() {
        let all = [
            w(1, "Docs - Chrome", "chrome"),
            w(2, "main.rs - Code", "Code"),
        ];
        assert_eq!(pick(&all, "chrome", "").unwrap().hwnd, 1);
        assert_eq!(pick(&all, "", "MAIN").unwrap().hwnd, 2);
        assert_eq!(pick(&all, "code", "docs"), None);
    }

    #[test]
    fn apps_resolve_only_to_safe_targets() {
        let menu = vec![
            ("Visual Studio Code".to_string(), "C:/m/vs.lnk".to_string()),
            ("PowerShell".to_string(), "C:/m/ps.lnk".to_string()),
        ];
        assert_eq!(
            resolve_app("Notepad", &menu),
            Launch::Run("notepad.exe".into())
        );
        assert_eq!(
            resolve_app("visual studio", &menu),
            Launch::Run("C:/m/vs.lnk".into())
        );
        assert_eq!(resolve_app("cmd.exe", &menu), Launch::Denied);
        assert_eq!(resolve_app("powershell", &menu), Launch::Denied);
        assert_eq!(resolve_app("nothing here", &menu), Launch::Unknown);
    }
}
