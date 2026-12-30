//! KeyMate router end-to-end harness (Rust port of tests/KeyMate.RouterE2E).
//!
//! Modes:  (default) [--json report.json]   functional E2E (54 checks)
//!         --remote-bench [seconds]   Remote Desktop stream benchmark (fps, latency, bitrate, jitter; 0/40 ms RTT, jpeg + h264)
//!         --perf perf.json [--baseline b]   latency / CPU (keyboard decide, hook round trip, mouse 1/2/4 users @1000 Hz)
//!         --stress stress.json [--minutes N] stress + soak (§28)
//!         --compat compat.json              real-application compatibility probe
//!         target <title> <x> <y>            internal: test target window (EDIT control)
//!
//! Live input: hold artifacts/.live-input.lock while running (see run-locked.sh); never run alongside other live tests.

mod compat;
mod functional;
mod inp;
mod isolation;
mod perf;
mod stress;
mod target;
mod uia;

use std::collections::HashMap;
use std::process::{Child, Command};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicI64, AtomicU64};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

use keymate_win32::router::{
    OwnerOf, PointerSnapshot, RouterHandle, RouterOptions, SensitivityOf, SharedDesktopRouter,
};
use keymate_win32::{RawInputService, RawPayload, ServiceEvent};
use serde::Serialize;

pub type Owners = Arc<Mutex<HashMap<String, Arc<str>>>>;

pub fn owners(pairs: &[(&str, &str)]) -> Owners {
    Arc::new(Mutex::new(
        pairs
            .iter()
            .map(|(d, u)| (d.to_string(), Arc::from(*u)))
            .collect(),
    ))
}

/// Raw Input service + router, like the app's input thread. Router events are drained on a helper thread.
pub struct Host {
    pub router: Option<RouterHandle>,
    pub raw: Option<RawInputService>,
    /// Virtual-device mouse packets seen on the event channel and their summed dx.
    pub raw_mouse: Arc<AtomicU64>,
    pub raw_dx: Arc<AtomicI64>,
    drain: Option<thread::JoinHandle<()>>,
}

impl Host {
    pub fn new(owners: Owners, opts: RouterOptions) -> Result<Host, String> {
        let (tx, rx) = sync_channel::<ServiceEvent>(1024);
        let raw = RawInputService::start(tx).map_err(|e| format!("raw input: {e:?}"))?;
        let raw_mouse = Arc::new(AtomicU64::new(0));
        let raw_dx = Arc::new(AtomicI64::new(0));
        let (m2, d2) = (raw_mouse.clone(), raw_dx.clone());
        let drain = thread::spawn(move || drain_events(rx, m2, d2));
        let o = owners.clone();
        let owner_of: OwnerOf =
            Arc::new(move |d: &str| o.lock().ok().and_then(|m| m.get(d).cloned()));
        let sens: SensitivityOf = Arc::new(|_d: &str| 1.0);
        let router = SharedDesktopRouter::start(&raw, opts, owner_of, sens)
            .map_err(|e| format!("router: {e:?}"))?;
        Ok(Host {
            router: Some(router),
            raw: Some(raw),
            raw_mouse,
            raw_dx,
            drain: Some(drain),
        })
    }

    pub fn r(&self) -> &RouterHandle {
        self.router.as_ref().expect("router present until drop")
    }

    pub fn snap(&self, user: &str) -> Option<PointerSnapshot> {
        self.r()
            .snapshot()
            .into_iter()
            .find(|s| &*s.user_id == user)
    }

    pub fn x(&self, user: &str) -> f64 {
        self.snap(user).map_or(f64::NAN, |s| s.x)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(r) = self.router.take() {
            r.stop();
        }
        if let Some(raw) = self.raw.take() {
            raw.stop();
        }
        if let Some(d) = self.drain.take() {
            let _ = d.join();
        }
    }
}

fn drain_events(rx: Receiver<ServiceEvent>, mice: Arc<AtomicU64>, dxs: Arc<AtomicI64>) {
    while let Ok(e) = rx.recv() {
        match e {
            ServiceEvent::Status(s) => println!("  router: {s}"),
            ServiceEvent::Packets(batch) => {
                for p in &batch {
                    if let (Some(_), RawPayload::Mouse { dx, .. }) = (p.virtual_device, &p.payload)
                    {
                        mice.fetch_add(1, Relaxed);
                        dxs.fetch_add(*dx as i64, Relaxed);
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct CheckResult {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Default)]
pub struct Checks {
    pub results: Vec<CheckResult>,
}

impl Checks {
    pub fn check(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        let detail = detail.into();
        println!("{} {name} {detail}", if ok { "PASS" } else { "FAIL" });
        self.results.push(CheckResult {
            name: name.into(),
            ok,
            detail,
        });
    }

    pub fn report(&self, path: Option<&str>, extra: serde_json::Value) -> i32 {
        let failed = self.results.iter().filter(|r| !r.ok).count();
        let passed = self.results.len() - failed;
        if let Some(p) = path {
            let v = serde_json::json!({
                "TimestampUtc": now_utc(),
                "Machine": "local",
                "Os": os_version(),
                "Implementation": "rust (keymate-win32 + keymate-hook)",
                "Note": "Verified with virtual test devices (injected input tagged 0x4B4D00nn), not physical hardware.",
                "Passed": passed,
                "Failed": failed,
                "Results": self.results,
                "Extra": extra,
            });
            write_json(p, &v);
        }
        println!("{passed} passed, {failed} failed");
        if failed == 0 {
            0
        } else {
            1
        }
    }
}

pub fn write_json(path: &str, v: &serde_json::Value) {
    if let Some(dir) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(path, serde_json::to_string_pretty(v).unwrap_or_default()) {
        eprintln!("cannot write {path}: {e}");
    }
}

pub fn now_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rem) = (secs / 86400, secs % 86400);
    // civil-from-days (Howard Hinnant)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

pub fn os_version() -> String {
    let out = Command::new("cmd").args(["/c", "ver"]).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Spawns this executable in `target` mode.
pub fn spawn_target(title: &str, x: i32, y: i32) -> Option<Child> {
    let exe = std::env::current_exe().ok()?;
    Command::new(exe)
        .args(["target", title, &x.to_string(), &y.to_string()])
        .spawn()
        .ok()
}

pub fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_default()
}

fn main() {
    keymate_win32::desktop::set_per_monitor_v2();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() >= 4 && args[0] == "target" {
        let x = args[2].parse().unwrap_or(100);
        let y = args[3].parse().unwrap_or(100);
        std::process::exit(target::run(
            &args[1],
            x,
            y,
            args.get(4).is_some_and(|a| a == "buttons"),
        ));
    }
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .map(|s| s.as_str())
    };
    let code = if args.iter().any(|a| a == "--virtual-api-target") {
        isolation::target()
    } else if args.iter().any(|a| a == "--isolation") {
        isolation::run()
    } else if args.iter().any(|a| a == "--remote-bench") {
        let seconds = arg("--remote-bench")
            .and_then(|s| s.parse().ok())
            .unwrap_or(8);
        for (o, r) in keymate_remote::bench::run_matrix(seconds) {
            match r {
                Ok(r) => println!("{}", r.line(&o)),
                Err(e) => println!("rtt {} ms, link {} k: {e}", o.rtt_ms, o.bandwidth_kbps),
            }
        }
        0
    } else if args.iter().any(|a| a == "--perf") {
        perf::run(arg("--perf"), arg("--baseline"))
    } else if args.iter().any(|a| a == "--stress") {
        let minutes = arg("--minutes")
            .and_then(|m| m.parse().ok())
            .unwrap_or(30.0);
        stress::run(arg("--stress"), minutes)
    } else if args.iter().any(|a| a == "--compat") {
        compat::run(arg("--compat"))
    } else {
        functional::run(arg("--json"))
    };
    std::process::exit(code);
}
