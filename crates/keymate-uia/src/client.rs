//! Client used by KeyMate.exe: one request per short-lived worker process, bounded by a timeout.

use crate::protocol::{WorkerRequest, WorkerResponse};
use crate::{MAX_RESPONSE_CHARS, MAX_VALUE_CHARS, WORKER_ARG, WORKER_EXE};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(4);
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const MSG_TOO_LARGE: &str = "The explicit value is too large.";
pub const MSG_MISSING: &str =
    "The automation worker is missing. Reinstall KeyMate or rebuild the release bundle.";
pub const MSG_START: &str = "The automation worker could not start.";
pub const MSG_TIMEOUT: &str = "The application did not respond. Its automation worker was stopped.";
pub const MSG_CANCELLED: &str = "Automation cancelled.";
pub const MSG_INVALID: &str = "The automation worker returned invalid data.";
pub const MSG_NO_RESULT: &str = "The automation worker returned no result.";
pub const MSG_FAILED: &str = "The automation worker failed. The desktop remains available.";

/// The worker executable: KeyMate itself (run as `KeyMate.exe --automation-host`). When the running executable is
/// something else (a test binary), the development worker `KeyMate.AutomationHost.exe` next to it.
pub fn default_worker_path() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    if exe
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("KeyMate"))
    {
        return exe;
    }
    exe.parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
        .join(WORKER_EXE)
}

/// Runs one automation request with the default worker path and timeout.
pub fn run(request: &WorkerRequest) -> WorkerResponse {
    run_with(request, &default_worker_path(), DEFAULT_TIMEOUT, None)
}

/// Runs one request in a fresh worker. Never blocks longer than `timeout` (plus process teardown); the worker
/// is always killed afterwards. `cancel` lets the caller abort early (e.g. the user dismissed the action).
pub fn run_with(
    request: &WorkerRequest,
    worker: &Path,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> WorkerResponse {
    if request
        .value
        .as_ref()
        .is_some_and(|v| v.encode_utf16().count() > MAX_VALUE_CHARS)
    {
        return WorkerResponse::fail(MSG_TOO_LARGE);
    }
    if !worker.is_file() {
        return WorkerResponse::fail(MSG_MISSING);
    }
    let Ok(line) = serde_json::to_string(request) else {
        return WorkerResponse::fail(MSG_FAILED);
    };
    let mut cmd = Command::new(worker);
    // KeyMate.exe needs the mode argument; the development worker binary ignores its arguments.
    cmd.arg(WORKER_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let Ok(mut child) = cmd.spawn() else {
        return WorkerResponse::fail(MSG_START);
    };
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::sync_channel::<Result<String, ()>>(1);
    // Writer and reader run off-thread so a worker that never reads stdin cannot block us past the timeout.
    std::thread::spawn(move || {
        if let Some(mut w) = stdin {
            let _ = w.write_all(line.as_bytes());
            let _ = w.write_all(b"\n");
        }
    });
    std::thread::spawn(move || {
        let Some(out) = stdout else {
            let _ = tx.send(Err(()));
            return;
        };
        // Bounded read: at most the max response plus slack for multi-byte UTF-8.
        let mut buf = Vec::new();
        let limit = (MAX_RESPONSE_CHARS * 4 + 2) as u64;
        let res = out.take(limit).read_to_end(&mut buf).map_err(|_| ());
        let _ = tx.send(res.map(|_| String::from_utf8_lossy(&buf).into_owned()));
    });
    let deadline = Instant::now() + timeout;
    let outcome = loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break Err(MSG_CANCELLED);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Err(MSG_TIMEOUT);
        }
        match rx.recv_timeout(left.min(Duration::from_millis(50))) {
            Ok(r) => break r.map_err(|_| MSG_FAILED),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err(MSG_FAILED),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    match outcome {
        Ok(text) => parse_response(&text),
        Err(m) => WorkerResponse::fail(m),
    }
}

/// Validates the worker's single output line and strips any control name that slipped through.
pub fn parse_response(text: &str) -> WorkerResponse {
    let line = text.lines().find(|l| !l.trim().is_empty());
    let Some(line) = line else {
        return WorkerResponse::fail(MSG_NO_RESULT);
    };
    if line.chars().count() > MAX_RESPONSE_CHARS {
        return WorkerResponse::fail(MSG_INVALID);
    }
    match serde_json::from_str::<WorkerResponse>(line.trim()) {
        Ok(mut r) => {
            if let Some(t) = r.target.as_mut() {
                t.name.clear();
            }
            r
        }
        Err(_) => WorkerResponse::fail(MSG_INVALID),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Action;

    fn req(action: Action) -> WorkerRequest {
        WorkerRequest {
            x: 0,
            y: 0,
            action,
            value: None,
            expected_target_id: None,
        }
    }

    #[test]
    fn missing_worker() {
        let r = run_with(
            &req(Action::Inspect),
            Path::new(r"C:\nope\KeyMate.AutomationHost.exe"),
            DEFAULT_TIMEOUT,
            None,
        );
        assert_eq!(r, WorkerResponse::fail(MSG_MISSING));
    }

    #[test]
    fn value_too_large() {
        let mut r = req(Action::SetValue);
        r.value = Some("x".repeat(MAX_VALUE_CHARS + 1));
        assert_eq!(
            run_with(&r, Path::new("whatever"), DEFAULT_TIMEOUT, None).message,
            MSG_TOO_LARGE
        );
    }

    #[test]
    fn hung_worker_is_killed_within_timeout() {
        // ping.exe ignores stdin and runs for ~30 s: stands in for a worker stuck in a hung provider.
        let ping = PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\PING.EXE");
        let t = Instant::now();
        let r = run_with(
            &req(Action::Invoke),
            &ping,
            Duration::from_millis(600),
            None,
        );
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        // ping prints to stdout immediately, so either it is read as invalid data or the timeout fires.
        assert!(!r.success);
    }

    #[test]
    fn timeout_kills_silent_worker() {
        let cmd = PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\timeout.exe");
        let t = Instant::now();
        let r = run_with(&req(Action::Invoke), &cmd, Duration::from_millis(500), None);
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(!r.success);
    }

    #[test]
    fn cancel_flag() {
        let cmd = PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\timeout.exe");
        let flag = AtomicBool::new(true);
        let r = run_with(
            &req(Action::Invoke),
            &cmd,
            Duration::from_secs(10),
            Some(&flag),
        );
        assert_eq!(r.message, MSG_CANCELLED);
    }

    #[test]
    fn response_parsing() {
        assert_eq!(parse_response(""), WorkerResponse::fail(MSG_NO_RESULT));
        assert_eq!(
            parse_response("not json"),
            WorkerResponse::fail(MSG_INVALID)
        );
        let r = parse_response(
            r#"{"Success":true,"Message":"ok","Target":{"Id":"1:2","Name":"secret"}}"#,
        );
        assert!(r.success);
        assert_eq!(r.target.unwrap().name, "", "names never reach the app");
        let long = format!(
            r#"{{"Success":true,"Message":"{}"}}"#,
            "m".repeat(MAX_RESPONSE_CHARS)
        );
        assert_eq!(parse_response(&long), WorkerResponse::fail(MSG_INVALID));
    }
}
