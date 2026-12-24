//! KeyMate.Recovery: restores normal Windows input after KeyMate crashes, hangs or is killed.
//!
//! Commands (same surface as the C# 0.2.0 tool so installers, shortcuts and scripts keep working):
//! `--recover [--keep-app]`, `--restore-input`, `--status`, `--watch PID [HEARTBEAT START_TICKS]`,
//! `--safe-mode`, `--uninstall`, `--reset`, `--isolation-status`, `--sandbox OUT.wsb [--clipboard]`, `--self-test`, `--json`.
//! Nothing here ever logs typed text: only cursor states, modifier/button names, counts and process ids.
#![cfg(windows)]

pub mod paths;
pub mod procs;
pub mod report;
pub mod restore;
pub mod uninstall;

use procs::Proc;
use report::{RecoveryReport, StatusReport};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Heartbeat older than this means the app is hung (C# 0.2.0 value).
pub const HEARTBEAT_STALE: Duration = Duration::from_secs(15);
/// After an unexpected exit, give KeyMate.Hook32Host this long to notice and unhook by itself.
pub const HOOK32_GRACE: Duration = Duration::from_millis(150);
/// Graceful-close wait before terminating a KeyMate process.
pub const STOP_GRACE: Duration = Duration::from_secs(2);

pub const USAGE: &str = "KeyMate.Recovery\n\
  --recover [--keep-app] [--json]   stop KeyMate (unless --keep-app), kill KeyMate.Hook32Host, restore system cursors,\n\
                                    release stuck modifiers/mouse buttons, clear stale marker/heartbeat files\n\
  --restore-input [--json]          restore cursors + release stuck input only (no processes stopped)\n\
  --status [--json]                 report cursor state, marker files, KeyMate/Hook32Host processes, keys held down\n\
  --watch PID [HEARTBEAT START_TICKS]  watchdog: when KeyMate PID exits unexpectedly (or its heartbeat is stale\n\
                                    for 15 s), restore cursors, release stuck input and stop KeyMate.Hook32Host\n\
  --safe-mode                       restore input, then start KeyMate.exe --safe (routing off, defaults for risky options)\n\
  --uninstall [--json]              --recover plus removal of the start-with-Windows entry and marker files (MSI)\n\
  --reset | --isolation-status | --sandbox OUTPUT.wsb [--clipboard] | --self-test";

#[derive(Debug)]
pub enum RecoveryError {
    Usage,
    Identity(String),
    Io(std::io::Error),
}

impl std::fmt::Display for RecoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RecoveryError::Usage => f.write_str("invalid arguments"),
            RecoveryError::Identity(s) => f.write_str(s),
            RecoveryError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl From<std::io::Error> for RecoveryError {
    fn from(e: std::io::Error) -> Self {
        RecoveryError::Io(e)
    }
}

/// Installed app paths this recovery tool is allowed to watch (Rust and, for upgrades/tests, the legacy name).
pub fn owned_app_paths() -> [PathBuf; 2] {
    let dir = paths::install_dir();
    [dir.join(paths::APP_EXE), dir.join(paths::LEGACY_APP_EXE)]
}

fn is_owned_app(p: &Proc) -> bool {
    if p.pid == procs::current_pid() || procs::session_of(p.pid) != Some(procs::current_session()) {
        return false;
    }
    p.image_path()
        .is_some_and(|img| owned_app_paths().iter().any(|o| paths::same_path(&img, o)))
}

/// Every KeyMate app process (Rust or legacy) in this session except ourselves.
fn session_apps() -> Vec<Proc> {
    let me = procs::current_pid();
    [paths::APP_EXE, paths::LEGACY_APP_EXE]
        .iter()
        .flat_map(|n| procs::by_name_in_session(n))
        .filter(|e| e.pid != me)
        .filter_map(|e| Proc::open(e.pid))
        .collect()
}

/// One recovery pass. Every step is independent and best-effort; cursor restore always runs.
pub fn recover(
    trigger: &str,
    stop_app: bool,
    release_input: bool,
    kill_hook32: bool,
    dead_pid: u32,
) -> RecoveryReport {
    let t0 = Instant::now();
    let mut r = RecoveryReport::new(trigger);
    if stop_app {
        // --recover is the user's "make it stop" button: stop any KeyMate in this session, including a portable copy.
        for p in session_apps() {
            if !p.has_exited() {
                p.stop(STOP_GRACE);
                r.stopped_app_processes += 1;
            }
        }
        stop_other_watchdogs(&mut r); // lets an uninstaller remove KeyMate.Recovery.exe without files-in-use
    }
    let other_live = restore::any_live_app(dead_pid);
    if kill_hook32 {
        if other_live && !stop_app {
            r.notes
                .push("Another KeyMate instance is running; KeyMate.Hook32Host left alone.".into());
        } else {
            restore::kill_hook32_hosts(&mut r);
        }
    }
    restore::restore_cursors_into(&mut r, !stop_app);
    if release_input {
        restore::release_stuck_input(&mut r);
    }
    restore::clear_stale_heartbeats(&mut r);
    r.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    restore::log(&r);
    r
}

/// Watchdogs exit on their own once their app is gone; give them 5 s, then stop any that remain.
fn stop_other_watchdogs(r: &mut RecoveryReport) {
    let me = procs::current_pid();
    for e in procs::by_name_in_session(paths::RECOVERY_EXE) {
        if e.pid == me {
            continue;
        }
        if let Some(p) = Proc::open(e.pid) {
            if !p.wait(Duration::from_secs(5)) {
                p.terminate(1);
                p.wait(Duration::from_secs(3));
                r.notes.push(format!(
                    "Stopped lingering KeyMate.Recovery watchdog {}.",
                    e.pid
                ));
            }
        }
    }
}

pub fn status() -> StatusReport {
    let apps = [paths::APP_EXE, paths::LEGACY_APP_EXE]
        .iter()
        .map(|n| procs::by_name_in_session(n).len() as u32)
        .sum();
    StatusReport {
        cursor_state: restore::arrow_cursor_state().to_string(),
        cursor_marker: paths::cursor_marker().exists(),
        key_mate_app_processes: apps,
        hook32_host_processes: procs::by_name_in_session(paths::HOOK32_HOST_EXE).len() as u32,
        inputs_down: restore::down_inputs(),
        heartbeats: restore::heartbeat_files(),
    }
}

/// Outcome of a watch.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchOutcome {
    pub recovered: bool,
    pub hung: bool,
    pub exit_code: i32,
    pub report: Option<RecoveryReport>,
}

/// Watchdog. Waits for the KeyMate process; on unexpected exit (heartbeat file still present, non-zero exit
/// code, or hidden-cursor marker left behind) or a stale heartbeat, runs recovery. Fail-open bound: a crash is
/// detected immediately (kernel wait on the process handle) and input is restored within
/// `HOOK32_GRACE` + one recovery pass; a hang is detected within `HEARTBEAT_STALE` + 1 s + `STOP_GRACE`.
pub fn watch(
    pid: u32,
    heartbeat: Option<&Path>,
    start_ticks: Option<i64>,
) -> Result<WatchOutcome, RecoveryError> {
    if let Some(hb) = heartbeat {
        if !paths::is_heartbeat_path(hb, pid) {
            return Err(RecoveryError::Identity(
                "Heartbeat is outside the expected per-user location.".into(),
            ));
        }
    }
    let mismatch = || {
        RecoveryError::Identity(
            "Watch target identity does not match this KeyMate installation.".into(),
        )
    };
    let p = Proc::open(pid).ok_or_else(mismatch)?;
    if !is_owned_app(&p) {
        return Err(mismatch());
    }
    if let Some(s) = start_ticks {
        // .NET ticks are 100 ns; the C# app passes Process.StartTime ticks. Allow ±1 ms for rounding differences.
        if p.start_ticks().is_none_or(|t| (t - s).abs() > 10_000) {
            return Err(mismatch());
        }
    }
    let started = SystemTime::now();
    let mut hung = false;
    while !p.wait(Duration::from_secs(1)) {
        let Some(hb) = heartbeat else { continue };
        let last = fs::metadata(hb)
            .and_then(|m| m.modified())
            .unwrap_or(started);
        if SystemTime::now().duration_since(last).unwrap_or_default() > HEARTBEAT_STALE {
            hung = true;
            p.stop(STOP_GRACE);
            break;
        }
    }
    let detected = Instant::now();
    p.wait(Duration::from_secs(5));
    let exit_code = p.exit_code().unwrap_or(-1);
    let heartbeat_left = heartbeat.is_some_and(Path::exists);
    let marker_left = paths::cursor_marker().exists();
    let unexpected = hung || heartbeat_left || marker_left || exit_code != 0;
    if !unexpected {
        return Ok(WatchOutcome {
            recovered: false,
            hung,
            exit_code,
            report: None,
        });
    }
    std::thread::sleep(HOOK32_GRACE);
    let mut r = recover(
        &format!("watchdog pid={pid} exit={exit_code} hung={hung} heartbeatLeft={heartbeat_left} markerLeft={marker_left}"),
        false,
        true,
        true,
        pid,
    );
    if let Some(hb) = heartbeat {
        if hb.exists() && fs::remove_file(hb).is_ok() {
            r.cleared_files.push(hb.display().to_string());
        }
    }
    let ms = detected.elapsed().as_secs_f64() * 1000.0;
    r.detect_to_restored_ms = Some(ms);
    restore::append_log(&format!(
        "{} watchdog pid={pid} detect_to_restored_ms={ms:.1}",
        report::iso_utc_now()
    ));
    Ok(WatchOutcome {
        recovered: true,
        hung,
        exit_code,
        report: Some(r),
    })
}

/// Moves config.json aside as a dated backup so the next launch uses defaults.
pub fn reset_settings() -> Result<Option<PathBuf>, RecoveryError> {
    fs::create_dir_all(paths::data_root())?;
    let cfg = paths::config_path();
    if !cfg.exists() {
        return Ok(None);
    }
    let dest = PathBuf::from(format!(
        "{}.reset-{}",
        cfg.display(),
        report::file_stamp_now()
    ));
    fs::rename(&cfg, &dest)?;
    Ok(Some(dest))
}

/// Windows Sandbox configuration with everything that could leak redirected off by default.
pub fn sandbox_configuration(clipboard: bool) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<Configuration>\r\n  <Networking>Disable</Networking>\r\n  \
<ClipboardRedirection>{}</ClipboardRedirection>\r\n  <AudioInput>Disable</AudioInput>\r\n  <VideoInput>Disable</VideoInput>\r\n  \
<PrinterRedirection>Disable</PrinterRedirection>\r\n  <MemoryInMB>4096</MemoryInMB>\r\n</Configuration>",
        if clipboard { "Enable" } else { "Disable" }
    )
}

/// Restores input, then launches KeyMate.exe with `--safe` from the install directory.
pub fn safe_mode() -> Result<(RecoveryReport, u32), RecoveryError> {
    let r = recover("safe mode launch", true, true, true, 0);
    let exe = paths::install_dir().join(paths::APP_EXE);
    let child = std::process::Command::new(&exe)
        .arg("--safe")
        .current_dir(paths::install_dir())
        .spawn()?;
    restore::append_log(&format!(
        "{} safe mode launched pid={}",
        report::iso_utc_now(),
        child.id()
    ));
    Ok((r, child.id()))
}

/// Built-in checks that need no live session changes.
pub fn self_test() -> (u32, u32, Vec<String>) {
    let mut pass = 0;
    let mut total = 0;
    let mut fails = Vec::new();
    let mut check = |ok: bool, name: &str| {
        total += 1;
        if ok {
            pass += 1
        } else {
            fails.push(name.to_string())
        }
    };
    let root = paths::data_root();
    check(
        paths::is_heartbeat_path(&root.join("heartbeat-123.txt"), 123),
        "heartbeat path accepted",
    );
    check(
        !paths::is_heartbeat_path(&root.join("..").join("heartbeat-123.txt"), 123),
        "heartbeat traversal rejected",
    );
    check(
        !paths::is_heartbeat_path(&root.join("heartbeat-456.txt"), 123),
        "heartbeat pid mismatch rejected",
    );
    check(
        sandbox_configuration(false)
            .contains("<ClipboardRedirection>Disable</ClipboardRedirection>"),
        "sandbox clipboard default",
    );
    check(
        matches!(restore::arrow_cursor_state(), "normal" | "hidden"),
        "arrow cursor readable",
    );
    check(
        std::mem::size_of::<windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT>()
            == if cfg!(target_pointer_width = "64") {
                40
            } else {
                28
            },
        "INPUT struct is 40 bytes on x64",
    );
    check(
        paths::recovery_log().starts_with(paths::logs_dir()),
        "log under %LOCALAPPDATA%\\KeyMate\\logs",
    );
    (pass, total, fails)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_defaults_disable_everything() {
        let x = sandbox_configuration(false);
        for k in [
            "Networking",
            "ClipboardRedirection",
            "AudioInput",
            "VideoInput",
            "PrinterRedirection",
        ] {
            assert!(x.contains(&format!("<{k}>Disable</{k}>")), "{k}");
        }
        assert!(sandbox_configuration(true)
            .contains("<ClipboardRedirection>Enable</ClipboardRedirection>"));
    }

    #[test]
    fn self_test_passes() {
        let (pass, total, fails) = self_test();
        assert_eq!(pass, total, "{fails:?}");
    }

    #[test]
    fn watch_rejects_foreign_process_and_bad_heartbeat() {
        let me = procs::current_pid();
        assert!(matches!(
            watch(me, None, None),
            Err(RecoveryError::Identity(_))
        ));
        let bad = paths::data_root()
            .join("..")
            .join(format!("heartbeat-{me}.txt"));
        assert!(matches!(
            watch(me, Some(&bad), None),
            Err(RecoveryError::Identity(_))
        ));
        assert!(matches!(
            watch(u32::MAX - 3, None, None),
            Err(RecoveryError::Identity(_))
        ));
    }

    #[test]
    fn status_is_consistent() {
        let s = status();
        assert!(matches!(
            s.cursor_state.as_str(),
            "normal" | "hidden" | "unknown"
        ));
    }
}
