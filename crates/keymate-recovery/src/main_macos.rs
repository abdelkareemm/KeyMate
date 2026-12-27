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
            println!("KeyMate input owners stopped; macOS releases their seized devices and event taps.");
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
        Some("--status" | "--self-test") => {
            println!("Recovery helper available. macOS closes HID seizure handles and event taps when KeyMate exits.");
            Ok(())
        }
        _ => Err("Usage: keymate-recovery --recover | --restore-input | --watch PID HEARTBEAT [START_TICKS] | --safe-mode | --reset | --status".into()),
    }
}

pub fn main() -> ExitCode {
    match run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Recovery: {e}");
            ExitCode::from(1)
        }
    }
}
