//! The automation worker (`KeyMate.exe --automation-host`): reads one JSON request line from stdin, performs it,
//! writes one JSON response line. Exit code 0 on success, 2 otherwise. KeyMate.exe kills it if it does not answer in time.

use crate::protocol::{parse_request, WorkerResponse};
#[cfg(windows)]
use crate::worker::{Automation, MSG_INVALID_REQUEST, MSG_PROVIDER_FAILED};
#[cfg(not(windows))]
const MSG_INVALID_REQUEST: &str = "Invalid automation request.";
#[cfg(not(windows))]
const MSG_PROVIDER_FAILED: &str = "UI Automation is not available on this operating system.";
use crate::MAX_REQUEST_CHARS;
use std::io::{BufRead, Read, Write};
use std::process::ExitCode;

fn read_line() -> Option<String> {
    let stdin = std::io::stdin();
    let mut buf = Vec::new();
    // Bounded: a request is at most MAX_REQUEST_CHARS UTF-16 units → at most 3 UTF-8 bytes each.
    let limit = (MAX_REQUEST_CHARS * 3 + 2) as u64;
    stdin.lock().take(limit).read_until(b'\n', &mut buf).ok()?;
    String::from_utf8(buf).ok()
}

/// Runs the worker on this process's stdin/stdout.
pub fn worker_main() -> ExitCode {
    if std::env::args().any(|a| a == crate::SESSION_ARG) {
        #[cfg(windows)]
        return crate::session_worker::run_loop();
        #[cfg(not(windows))]
        return ExitCode::from(2);
    }
    let response = match read_line().as_deref().and_then(parse_request) {
        None => WorkerResponse::fail(MSG_INVALID_REQUEST),
        #[cfg(not(windows))]
        Some(_) => WorkerResponse::fail(MSG_PROVIDER_FAILED),
        #[cfg(windows)]
        Some(req) => match std::panic::catch_unwind(|| Automation::new().map(|a| a.handle(&req))) {
            Ok(Ok(r)) => r,
            _ => WorkerResponse::fail(MSG_PROVIDER_FAILED),
        },
    };
    let line = serde_json::to_string(&response)
        .unwrap_or_else(|_| format!("{{\"Success\":false,\"Message\":\"{MSG_PROVIDER_FAILED}\"}}"));
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
    if response.success {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    }
}
