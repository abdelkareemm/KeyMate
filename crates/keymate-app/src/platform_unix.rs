//! The UI's OS helpers on macOS (and other non-Windows systems): same functions and signatures as the Windows
//! `platform.rs`. Desktop queries go through the OS backend (`crate::os::desktop` / `crate::os::util`); the rest
//! uses std plus the standard macOS tools (`open`, `osascript`, `defaults`, `ps`, LaunchAgents).

use crate::config::RectD;
use crate::logic::Monitor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

pub const WINDOW_TITLE: &str = "KeyMate";
/// Tray / menu-bar emergency item.
pub const EMERGENCY_MENU_LABEL: &str = "Emergency restore (Ctrl+Option+F11)";
/// Reason logged when the tray emergency item is picked.
pub const EMERGENCY_TRAY_REASON: &str =
    "Emergency restore from the menu bar. Normal macOS input is restored.";

/// Single-instance lock: an exclusive lock on a file in the data folder, released when the process exits.
pub struct SingleInstance(#[allow(dead_code)] std::fs::File);

impl SingleInstance {
    pub fn acquire() -> Option<SingleInstance> {
        let dir = crate::config::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("instance.lock"))
            .ok()?;
        #[allow(clippy::incompatible_msrv)] // the pinned toolchain has File::try_lock
        match f.try_lock() {
            Ok(()) => Some(SingleInstance(f)),
            Err(_) => {
                activate_existing();
                None
            }
        }
    }
}

fn activate_existing() {
    #[cfg(target_os = "macos")]
    let _ = Command::new("osascript")
        .args(["-e", "tell application \"KeyMate\" to activate"])
        .status();
}

fn osascript(script: &str) -> Option<String> {
    let out = Command::new("osascript")
        .arg("-e")
        .arg(script)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// AppleScript string literal.
fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// macOS appearance (`AppleInterfaceStyle == Dark`). Called every frame, so the answer comes from a
/// background thread that re-reads it every two seconds instead of starting `defaults` on the UI thread.
pub fn system_prefers_dark() -> bool {
    use std::sync::atomic::{AtomicU8, Ordering};
    static DARK: AtomicU8 = AtomicU8::new(2); // 2 = not read yet
    fn read() -> bool {
        Command::new("defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .eq_ignore_ascii_case("dark")
            })
            .unwrap_or(false)
    }
    match DARK.load(Ordering::Relaxed) {
        2 => {
            let now = read();
            DARK.store(now as u8, Ordering::Relaxed);
            let _ = std::thread::Builder::new()
                .name("appearance".into())
                .spawn(|| loop {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    DARK.store(read() as u8, Ordering::Relaxed);
                });
            now
        }
        v => v == 1,
    }
}

const AGENT_LABEL: &str = "com.keymate.app";

fn agent_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join("Library/LaunchAgents")
        .join(format!("{AGENT_LABEL}.plist"))
}

#[allow(dead_code)] // autostart is a LaunchAgent on macOS
pub fn autostart_command() -> String {
    let exe = std::env::current_exe().unwrap_or_default();
    format!("\"{}\" --safe", exe.display())
}

pub fn autostart_enabled() -> bool {
    std::fs::read_to_string(agent_path()).is_ok_and(|s| s.to_ascii_lowercase().contains("keymate"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let path = agent_path();
    if !on {
        return match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Could not update the login items ({e}).")),
        };
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let shown = exe.display().to_string();
    // A copy run from the DMG or from Gatekeeper's randomised read-only copy disappears after this session.
    if shown.starts_with("/Volumes/") || shown.contains("/AppTranslocation/") {
        return Err("Move KeyMate to the Applications folder and open it from there first, so it can start at login.".into());
    }
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key><string>{AGENT_LABEL}</string>\n  <key>ProgramArguments</key><array><string>{}</string><string>--safe</string></array>\n  <key>RunAtLoad</key><true/>\n</dict>\n</plist>\n",
        xml_escape(&exe.display().to_string())
    );
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("Could not update the login items ({e})."))?;
    }
    std::fs::write(&path, plist).map_err(|e| format!("Could not update the login items ({e})."))
}

pub fn confirm(title: &str, text: &str) -> bool {
    osascript(&format!(
        "display dialog {} with title {} buttons {{\"No\", \"Yes\"}} default button \"No\" with icon caution",
        q(text),
        q(title)
    ))
    .is_some_and(|r| r.contains("Yes"))
}

/// Native open/save dialog. `filter` pairs are (label, pattern); patterns like `*.json` restrict the file type.
pub fn file_dialog(
    save: bool,
    title: &str,
    filter: &[(&str, &str)],
    default_name: Option<&str>,
) -> Option<PathBuf> {
    let script = if save {
        format!(
            "POSIX path of (choose file name with prompt {} default name {})",
            q(title),
            q(default_name.unwrap_or(""))
        )
    } else {
        let types: Vec<String> = filter
            .iter()
            .flat_map(|(_, p)| p.split(';'))
            .filter_map(|p| p.trim().strip_prefix("*."))
            .filter(|e| !e.is_empty() && *e != "*")
            .map(q)
            .collect();
        let of_type = if types.is_empty() {
            String::new()
        } else {
            format!(" of type {{{}}}", types.join(", "))
        };
        format!(
            "POSIX path of (choose file with prompt {}{of_type})",
            q(title)
        )
    };
    osascript(&script)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

/// (working set MB, private MB, total CPU ms). Diagnostics asks ten times a second; `ps` is a process
/// start on the UI thread, so the answer is reused for half a second.
pub fn process_metrics() -> (f64, f64, f64) {
    type Cached = Option<(std::time::Instant, (f64, f64, f64))>;
    static LAST: Mutex<Cached> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((at, m)) = *last {
        if at.elapsed() < std::time::Duration::from_millis(500) {
            return m;
        }
    }
    let m = read_process_metrics();
    *last = Some((std::time::Instant::now(), m));
    m
}

fn read_process_metrics() -> (f64, f64, f64) {
    let out = Command::new("ps")
        .args(["-o", "rss=,time=", "-p", &std::process::id().to_string()])
        .output();
    let Ok(out) = out else { return (0.0, 0.0, 0.0) };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.split_whitespace();
    let rss_mb = parts
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0)
        / 1024.0;
    // `time` is [[dd-]hh:]mm:ss.cc
    let cpu_ms = parts
        .next()
        .map(|t| {
            let (days, rest) = t
                .split_once('-')
                .map_or((0.0, t), |(d, r)| (d.parse().unwrap_or(0.0), r));
            let secs = rest
                .split(':')
                .fold(0.0, |acc, p| acc * 60.0 + p.parse::<f64>().unwrap_or(0.0));
            (days * 86_400.0 + secs) * 1000.0
        })
        .unwrap_or(0.0);
    (rss_mb, rss_mb, cpu_ms)
}

/// Process start time as .NET ticks (UTC), the format the recovery watchdog expects.
pub fn process_start_ticks() -> i64 {
    static START: OnceLock<i64> = OnceLock::new();
    *START.get_or_init(|| {
        let d = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        d.as_secs() as i64 * 10_000_000
            + i64::from(d.subsec_nanos() / 100)
            + 621_355_968_000_000_000
    })
}

fn rectd(r: crate::os::desktop::RectI) -> RectD {
    RectD::new(
        r.left as f64,
        r.top as f64,
        (r.right - r.left) as f64,
        (r.bottom - r.top) as f64,
    )
}

pub fn monitors() -> Vec<Monitor> {
    crate::os::desktop::monitors()
        .into_iter()
        .enumerate()
        .map(|(i, m)| Monitor {
            id: format!("display-{}", i + 1),
            bounds: rectd(m.bounds),
            primary: m.primary,
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct TopWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub exe: String,
    pub bounds: RectD,
}

pub fn exe_of(pid: u32) -> String {
    crate::os::util::process_name(pid)
}

/// Top-level window under a screen point, or 0.
pub fn top_window_at(x: f64, y: f64) -> isize {
    crate::os::desktop::window_at(x.round() as i32, y.round() as i32)
}

/// True while one of KeyMate's own windows is the foreground window.
pub fn self_is_foreground() -> bool {
    let h = crate::os::desktop::foreground_window();
    h != 0 && window_pid(h) == std::process::id()
}

/// True while the handle names an existing window.
pub fn window_exists(hwnd: isize) -> bool {
    hwnd != 0
        && crate::os::desktop::enumerate_windows()
            .iter()
            .any(|w| w.handle == hwnd)
}

/// Process id owning a window (0 for a stale handle).
pub fn window_pid(hwnd: isize) -> u32 {
    crate::os::util::window_pid(hwnd)
}

/// Window frame tint: macOS has no API for other apps' frames, so this is a no-op.
pub fn set_border_color(_hwnd: isize, _rgb: Option<(u8, u8, u8)>) -> bool {
    false
}

/// Visible, titled top-level windows of other processes.
pub fn top_windows() -> Vec<TopWindow> {
    let me = std::process::id();
    crate::os::desktop::enumerate_windows()
        .into_iter()
        .filter(|w| w.pid != me && !w.title.is_empty())
        .filter(|w| w.bounds.right - w.bounds.left >= 50 && w.bounds.bottom - w.bounds.top >= 30)
        .map(|w| TopWindow {
            hwnd: w.handle,
            pid: w.pid,
            exe: exe_of(w.pid),
            title: w.title,
            bounds: rectd(w.bounds),
        })
        .collect()
}

pub fn move_window(hwnd: isize, r: RectD) -> bool {
    crate::os::desktop::move_window(
        hwnd,
        crate::os::desktop::RectI {
            left: r.x as i32,
            top: r.y as i32,
            right: (r.x + r.width) as i32,
            bottom: (r.y + r.height) as i32,
        },
    )
    .is_ok()
}

/// Starts a program (an executable or, on macOS, an `.app` bundle) and returns its process id.
pub fn launch(path: &str) -> Result<u32, String> {
    let mut cmd = if path.ends_with(".app") || path.ends_with(".app/") {
        let mut c = Command::new("open");
        c.arg("-n").arg(path);
        c
    } else {
        Command::new(path)
    };
    cmd.spawn().map(|c| c.id()).map_err(|e| e.to_string())
}

pub fn open_folder(path: &Path) {
    let _ = Command::new(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    })
    .arg(path)
    .spawn();
}

/// Recovery watchdog: a second process of this same executable, `KeyMate --watch <pid> <heartbeat> <startTicks>`.
pub fn spawn_watchdog(heartbeat: &Path) -> Result<std::process::Child, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Command::new(exe)
        .arg("--watch")
        .arg(std::process::id().to_string())
        .arg(heartbeat)
        .arg(process_start_ticks().to_string())
        .spawn()
        .map_err(|e| e.to_string())
}

pub fn write_heartbeat(path: &Path) {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let _ = std::fs::write(path, ms.to_string());
}

/// Restores the system pointer when a previous run crashed while it was hidden.
pub fn restore_cursor_if_marker() -> bool {
    crate::os::cursors::restore_if_marker_present()
}

/// Our own window is styled by the system on macOS.
pub fn style_window(_hwnd: isize, _dark: bool) {}

pub fn now_tick_ms() -> u64 {
    crate::os::util::tick_ms()
}

pub fn cpu_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

/// System font file by Windows name, mapped to the closest macOS font.
pub fn font_path(name: &str) -> PathBuf {
    let mac = match name.to_ascii_lowercase().as_str() {
        "segoeui.ttf" | "seguisb.ttf" | "segoeuib.ttf" => "/System/Library/Fonts/SFNS.ttf",
        "seguisym.ttf" | "seguiemj.ttf" => "/System/Library/Fonts/Apple Symbols.ttf",
        "consola.ttf" => "/System/Library/Fonts/SFNSMono.ttf",
        _ => "/System/Library/Fonts/Helvetica.ttc",
    };
    PathBuf::from(mac)
}

/// Our own top-level window handle; the macOS window is driven through egui, so there is none to hand out.
pub fn own_main_window() -> Option<isize> {
    None
}

/// Brings KeyMate forward.
pub fn bring_to_front(_hwnd: isize) {
    activate_existing();
}

/// Primary monitor bounds (falls back to 1920×1080 at the origin).
pub fn primary_bounds() -> RectD {
    monitors()
        .into_iter()
        .find(|m| m.primary)
        .map(|m| m.bounds)
        .unwrap_or(RectD::new(0.0, 0.0, 1920.0, 1080.0))
}

/// Current UTC time as RFC 3339 (second precision).
pub fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Console output already goes to the launching terminal.
pub fn attach_console() {}

/// Opens the `-dev` console. Started from a terminal, the log prints right there; started from
/// Finder (`open KeyMate.app --args -dev`), a Terminal window follows the log file instead.
pub fn open_dev_console(log: &Path) {
    use std::io::IsTerminal;
    if std::io::stdout().is_terminal() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let cmd = format!(
            "printf '\\033]0;KeyMate developer console\\007'; tail -n +1 -F {log} & t=$!; \
             while kill -0 {pid} 2>/dev/null; do sleep 1; done; kill $t; echo; echo 'KeyMate has exited.'",
            log = sh_quote(&log.to_string_lossy()),
            pid = std::process::id()
        );
        let _ = osascript(&format!(
            "tell application \"Terminal\" to do script {}\ntell application \"Terminal\" to activate",
            q(&cmd)
        ));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = log;
}

#[cfg(target_os = "macos")]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Error message box.
pub fn confirm_error(title: &str, text: &str) {
    let _ = osascript(&format!(
        "display dialog {} with title {} buttons {{\"OK\"}} default button \"OK\" with icon stop",
        q(text),
        q(title)
    ));
}

/// Accessibility-tree request of an AI seat (`snapshot` / `act`); see `keymate_macos::ui`.
pub fn ui_request(req: &serde_json::Value) -> Result<serde_json::Value, String> {
    #[cfg(target_os = "macos")]
    return keymate_macos::ui::request(req);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = req;
        Err("accessibility snapshots are not available on this system; use screenshot".into())
    }
}
