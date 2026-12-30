//! A seized HID device is released by the kernel when its owning process exits.
//! Restrict termination to the sibling KeyMate executable and guard against PID reuse.
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant, SystemTime};

#[link(name = "proc")]
unsafe extern "C" {
    fn proc_pidpath(pid: i32, buffer: *mut std::ffi::c_void, size: u32) -> i32;
}

fn identity(pid: u32) -> Option<String> {
    if pid == std::process::id() || pid > i32::MAX as u32 {
        return None;
    }
    let mut buffer = [0u8; 4096];
    // SAFETY: writable buffer and bounded capacity; proc_pidpath never retains the buffer.
    let n = unsafe { proc_pidpath(pid as i32, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if n <= 0 {
        return None;
    }
    let end = buffer.iter().position(|b| *b == 0)?;
    let path = PathBuf::from(std::str::from_utf8(&buffer[..end]).ok()?);
    let expected = std::env::current_exe().ok()?.parent()?.join("KeyMate");
    if path.canonicalize().ok()? != expected.canonicalize().ok()? {
        return None;
    }
    let out = Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "lstart=", "-o", "uid="])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stamp = String::from_utf8(out.stdout).ok()?;
    (!stamp.trim().is_empty()).then_some(stamp)
}

fn stop(pid: u32, expected: &str) -> bool {
    if identity(pid).as_deref() != Some(expected) {
        return false;
    }
    let _ = Command::new("/bin/kill")
        .args(["-TERM", &pid.to_string()])
        .status();
    for _ in 0..20 {
        if identity(pid).as_deref() != Some(expected) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if identity(pid).as_deref() == Some(expected) {
        let _ = Command::new("/bin/kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
    identity(pid).as_deref() != Some(expected)
}

fn watch(pid: u32, heartbeat: &Path) -> Result<(), String> {
    let root = keymate_platform::paths::data_dir();
    if heartbeat != root.join(format!("heartbeat-{pid}.txt")) {
        return Err("Heartbeat path does not match the per-user KeyMate directory.".into());
    }
    let expected = identity(pid).ok_or("Watch target is not this installation's KeyMate")?;
    let began = Instant::now();
    while identity(pid).as_deref() == Some(&expected) {
        let age = std::fs::metadata(heartbeat)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .unwrap_or_else(|| began.elapsed());
        if age > Duration::from_secs(15) {
            if !stop(pid, &expected) {
                return Err("Unable to stop unresponsive KeyMate".into());
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = std::fs::remove_file(heartbeat);
    Ok(())
}

/// The helper mode a KeyMate process runs in (`--watch`, `--mcp`, a self-test ...), or `None` for the app itself.
fn helper_mode(pid: u32) -> Option<String> {
    let o = Command::new("/bin/ps")
        .args(["-o", "args=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&o.stdout)
        .split_whitespace()
        .skip(1)
        .find(|a| a.starts_with("--"))
        .map(str::to_string)
}

/// KeyMate processes of this installation: the app and its helpers (watchdog, seats, self-tests).
fn instances() -> Vec<u32> {
    Command::new("/usr/bin/pgrep")
        .args(["-x", "KeyMate"])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .filter_map(|p| p.parse().ok())
                .filter(|p| identity(*p).is_some())
                .collect()
        })
        .unwrap_or_default()
}

fn age(path: &Path) -> Option<Duration> {
    let t = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    Some(SystemTime::now().duration_since(t).unwrap_or_default())
}

fn marker() -> PathBuf {
    keymate_platform::paths::data_dir().join("cursor-hidden.marker")
}

/// Read-only report: what is running, whether its watchdog heartbeat is fresh, and pointer state.
fn status() {
    let root = keymate_platform::paths::data_dir();
    println!("KeyMate data: {}", root.display());
    let pids = instances();
    if pids.is_empty() {
        println!("KeyMate is not running.");
    }
    for pid in &pids {
        if let Some(mode) = helper_mode(*pid) {
            println!("KeyMate pid {pid}: helper ({mode})");
            continue;
        }
        let hb = root.join(format!("heartbeat-{pid}.txt"));
        match age(&hb) {
            Some(a) => println!(
                "KeyMate pid {pid}: running; watchdog heartbeat {:.1} s old",
                a.as_secs_f64()
            ),
            None => println!("KeyMate pid {pid}: running; no watchdog heartbeat file"),
        }
    }
    let m = marker();
    if m.exists() {
        println!(
            "Pointer: hidden by KeyMate ({}){}",
            m.display(),
            if pids.is_empty() {
                "; stale: macOS showed the pointer again when KeyMate exited"
            } else {
                ""
            }
        );
    } else {
        println!("Pointer: not hidden by KeyMate.");
    }
    println!("Seized keyboards and mice are released by macOS when KeyMate exits; `KeyMate --recover` stops it.");
}

/// Read-only checks of the recovery contract; exits non-zero when one fails.
fn self_test() -> Result<(), String> {
    let mut checks: Vec<(&str, bool, String)> = Vec::new();
    let root = keymate_platform::paths::data_dir();
    let probe = root.join(format!("recovery-selftest-{}.tmp", std::process::id()));
    let writable = std::fs::create_dir_all(&root).is_ok()
        && std::fs::write(&probe, b"ok").is_ok()
        && std::fs::remove_file(&probe).is_ok();
    checks.push(("data folder writable", writable, root.display().to_string()));
    let app = std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.parent()?.join("KeyMate")))
        .filter(|p| p.is_file());
    checks.push((
        "app executable beside recovery",
        app.is_some(),
        format!("{app:?}"),
    ));
    let pid = std::process::id();
    let wrong = watch(
        pid,
        &std::env::temp_dir().join(format!("heartbeat-{pid}.txt")),
    );
    checks.push((
        "watch refuses a heartbeat outside the data folder",
        wrong.is_err(),
        format!("{wrong:?}"),
    ));
    let me = watch(pid, &root.join(format!("heartbeat-{pid}.txt")));
    checks.push((
        "watch refuses a process that is not the app",
        me.is_err(),
        format!("{me:?}"),
    ));
    checks.push((
        "stop refuses a process that is not the app",
        !stop(pid, "x"),
        "this helper process is never a stop target".into(),
    ));
    for p in instances()
        .into_iter()
        .filter(|p| helper_mode(*p).is_none())
    {
        let hb = root.join(format!("heartbeat-{p}.txt"));
        let a = age(&hb);
        checks.push((
            "running app is identified",
            true,
            format!(
                "pid {p}, heartbeat {}",
                a.map(|a| format!("{:.1} s old", a.as_secs_f64()))
                    .unwrap_or_else(|| "missing".into())
            ),
        ));
    }
    let failed = checks.iter().filter(|c| !c.1).count();
    for (name, ok, detail) in &checks {
        println!("{} {name}: {detail}", if *ok { "PASS" } else { "FAIL" });
    }
    if failed > 0 {
        return Err(format!(
            "recovery self-test: {failed} of {} checks failed",
            checks.len()
        ));
    }
    println!(
        "PASS recovery self-test ({}/{} checks)",
        checks.len(),
        checks.len()
    );
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("--watch") => {
            let pid = args.get(1).and_then(|p| p.parse().ok()).ok_or("Expected PID")?;
            watch(pid, Path::new(args.get(2).ok_or("Expected heartbeat path")?))
        }
        Some("--recover" | "--restore-input") => {
            if args.iter().any(|a| a == "--keep-app") {
                return Err("Seized devices belong to KeyMate; use Pause in KeyMate or --recover to stop it.".into());
            }
            let out = Command::new("/usr/bin/pgrep").args(["-x", "KeyMate"]).output().map_err(|e| e.to_string())?;
            for pid in String::from_utf8_lossy(&out.stdout).split_whitespace().filter_map(|p| p.parse().ok()) {
                if let Some(stamp) = identity(pid) {
                    if !stop(pid, &stamp) { return Err("Unable to stop KeyMate".into()); }
                }
            }
            println!("KeyMate and its helper processes stopped; macOS releases their seized devices and event taps.");
            Ok(())
        }
        Some("--safe-mode") => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            Command::new(exe.parent().ok_or("Missing application folder")?.join("KeyMate"))
                .arg("--safe").spawn().map_err(|e| e.to_string())?;
            Ok(())
        }
        Some("--reset") => {
            let path = keymate_platform::paths::data_dir().join("config.json");
            if path.exists() {
                let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos();
                std::fs::rename(&path, path.with_extension(format!("json.reset-{stamp}"))).map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        Some("--status") => {
            status();
            Ok(())
        }
        Some("--self-test") => self_test(),
        _ => Err("Usage: KeyMate --recover | --restore-input | --watch PID HEARTBEAT [START_TICKS] | --safe-mode | --reset | --status".into()),
    }
}

pub fn main(args: &[String]) -> ExitCode {
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Recovery: {e}");
            ExitCode::from(1)
        }
    }
}
