//! Client for the long-lived AI-seat automation session (`KeyMate.exe --automation-host --session`).
//!
//! One worker process per seat keeps the element table behind the refs. Requests are one JSON line each; a request
//! that outlives its timeout kills the worker (a hung application cannot hang KeyMate) and the next request starts a
//! fresh one, so refs from before the kill are reported as stale.

use crate::{SESSION_ARG, WORKER_ARG};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

pub struct Session {
    worker: PathBuf,
    live: Option<Live>,
}

struct Live {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
}

impl Session {
    pub fn new() -> Self {
        Session {
            worker: crate::client::default_worker_path(),
            live: None,
        }
    }

    pub fn with_worker(worker: PathBuf) -> Self {
        Session { worker, live: None }
    }

    fn start(&mut self) -> Result<(), String> {
        if !self.worker.is_file() {
            return Err(crate::client::MSG_MISSING.into());
        }
        let mut cmd = Command::new(&self.worker);
        cmd.arg(WORKER_ARG)
            .arg(SESSION_ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd
            .spawn()
            .map_err(|_| crate::client::MSG_START.to_string())?;
        let stdin = child.stdin.take().ok_or(crate::client::MSG_START)?;
        let stdout = child.stdout.take().ok_or(crate::client::MSG_START)?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(stdout).lines() {
                let Ok(l) = l else { break };
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        self.live = Some(Live { child, stdin, rx });
        Ok(())
    }

    /// Sends one request and waits for its answer (at most `timeout`).
    pub fn call(&mut self, req: &Value, timeout: Duration) -> Result<Value, String> {
        if self.live.is_none() {
            self.start()?;
        }
        let live = self.live.as_mut().expect("started");
        while live.rx.try_recv().is_ok() {} // drop stale output
        let line = format!("{req}\n");
        if live
            .stdin
            .write_all(line.as_bytes())
            .and_then(|_| live.stdin.flush())
            .is_err()
        {
            self.stop();
            self.start()?;
            let live = self.live.as_mut().expect("started");
            live.stdin
                .write_all(line.as_bytes())
                .and_then(|_| live.stdin.flush())
                .map_err(|_| crate::client::MSG_FAILED.to_string())?;
        }
        let live = self.live.as_mut().expect("started");
        match live.rx.recv_timeout(timeout) {
            Ok(text) => {
                serde_json::from_str(&text).map_err(|_| crate::client::MSG_INVALID.to_string())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.stop();
                Err(crate::client::MSG_TIMEOUT.to_string())
            }
            Err(_) => {
                self.stop();
                Err(crate::client::MSG_FAILED.to_string())
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut l) = self.live.take() {
            let _ = l.child.kill();
            let _ = l.child.wait();
        }
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_worker_is_an_error() {
        let mut s = Session::with_worker(PathBuf::from(r"C:\nope\KeyMate.exe"));
        assert!(s
            .call(&serde_json::json!({"op":"ping"}), Duration::from_secs(1))
            .is_err());
    }
}
