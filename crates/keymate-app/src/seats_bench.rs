//! `KeyMate.exe --selftest-seats <report.json> [keymate-e2e.exe] --bench [--iterations N]`: end-to-end latency
//! benchmark of the AI seat path.
//!
//! Starts the real input host and seat server on a private pipe, opens one test window (an edit box and two
//! buttons, from `keymate-e2e target ... buttons`) and drives the MCP dispatcher ([`keymate_mcp::Server`]) with real
//! `tools/call` messages over one persistent [`SeatClient`], exactly like `KeyMate.exe --mcp` does after reading a
//! line from stdin. Each row times the whole call, including building the reply and serialising it to a line.
//! Prints a table and writes the same numbers as JSON. It injects input: hold `artifacts/.live-input.lock`.

use crate::host::{Host, RouteConfig};
use crate::seats_selftest::{default_e2e, open_target, wait_until, Target};
use keymate_ipc::seat::{SeatButton, SeatKind, SeatRect, SeatStatus, SeatWindow};
use keymate_ipc::{SeatClient, SeatError};
use keymate_mcp::{Seat, Server};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowRect, SetWindowTextW};

const AGENT_NAME: &str = "Bench agent";

struct BenchSeat(SeatClient);

fn e(r: SeatError) -> String {
    r.to_string()
}

impl Seat for BenchSeat {
    fn move_to(&mut self, x: i32, y: i32) -> Result<(), String> {
        self.0.move_to(x, y).map_err(e)
    }
    fn button(&mut self, b: SeatButton, down: bool) -> Result<(), String> {
        self.0.button(b, down).map_err(e)
    }
    fn click(&mut self, b: SeatButton, count: u32) -> Result<(), String> {
        self.0.click(b, count).map_err(e)
    }
    fn wheel(&mut self, d: i32, h: bool) -> Result<(), String> {
        self.0.wheel(d, h).map_err(e)
    }
    fn key(&mut self, vk: u16, down: bool) -> Result<(), String> {
        self.0.key(vk, down).map_err(e)
    }
    fn type_text(&mut self, t: &str) -> Result<(), String> {
        self.0.type_text(t).map_err(e)
    }
    fn list_windows(&mut self) -> Result<Vec<SeatWindow>, String> {
        self.0.list_windows().map_err(e)
    }
    fn claim(&mut self, h: i64) -> Result<(), String> {
        self.0.claim(h).map_err(e)
    }
    fn screenshot(
        &mut self,
        rect: Option<SeatRect>,
        max_width: Option<u32>,
    ) -> Result<(Vec<u8>, SeatRect, u32, u32), String> {
        self.0.screenshot(rect, max_width).map_err(e)
    }
    fn status(&mut self) -> Result<SeatStatus, String> {
        self.0.status().map_err(e)
    }
    fn ui(&mut self, args: &Value) -> Result<Value, String> {
        self.0.ui(args.clone()).map_err(e)
    }
    fn pause_ms(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

struct Row {
    name: String,
    samples: Vec<f64>,
    errors: usize,
}

impl Row {
    fn pct(&self, p: f64) -> f64 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let mut v = self.samples.clone();
        v.sort_by(|a, b| a.total_cmp(b));
        v[(((v.len() - 1) as f64) * p).round() as usize]
    }
}

struct Bench {
    server: Server<BenchSeat>,
    rows: Vec<Row>,
    id: u64,
    iterations: usize,
}

impl Bench {
    /// One `tools/call` through the dispatcher, timed in milliseconds; the reply is serialised like the stdio loop.
    fn call(&mut self, tool: &str, args: Value) -> (f64, Result<Value, String>) {
        self.id += 1;
        let msg = json!({"jsonrpc": "2.0", "id": self.id, "method": "tools/call",
            "params": {"name": tool, "arguments": args}});
        let t0 = Instant::now();
        let reply = self.server.handle(&msg);
        let line = reply
            .as_ref()
            .map(|r| serde_json::to_string(r).unwrap_or_default())
            .unwrap_or_default();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let r = reply.ok_or_else(|| "no reply".to_string()).and_then(|r| {
            let res = &r["result"];
            if res["isError"].as_bool() == Some(true) || r.get("error").is_some() {
                Err(res["content"][0]["text"]
                    .as_str()
                    .unwrap_or("error")
                    .to_string())
            } else {
                Ok(json!({"line": line.len(), "text": res["content"]
                    .as_array()
                    .map(|c| c.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join("\n"))
                    .unwrap_or_default()}))
            }
        });
        (ms, r)
    }

    /// Runs `f` `n` times (after one unmeasured warm-up), pacing under the seat rate limit.
    fn measure(
        &mut self,
        name: &str,
        n: usize,
        mut f: impl FnMut(&mut Bench, usize) -> Option<f64>,
    ) {
        let mut row = Row {
            name: name.into(),
            samples: Vec::new(),
            errors: 0,
        };
        let _ = f(self, usize::MAX);
        for i in 0..n {
            std::thread::sleep(Duration::from_millis(25));
            match f(self, i) {
                Some(ms) => row.samples.push(ms),
                None => row.errors += 1,
            }
        }
        println!(
            "{:<28} p50 {:>8.2}  p95 {:>8.2}  max {:>8.2} ms  ({} ok, {} failed)",
            row.name,
            row.pct(0.5),
            row.pct(0.95),
            row.pct(1.0),
            row.samples.len(),
            row.errors
        );
        self.rows.push(row);
    }

    /// Times one simple tool; records the error text on failure.
    fn simple(&mut self, name: &str, n: usize, tool: &'static str, args: Value) {
        self.measure(name, n, |b, _| {
            let (ms, r) = b.call(tool, args.clone());
            match r {
                Ok(_) => Some(ms),
                Err(e) => {
                    eprintln!("  {tool}: {e}");
                    None
                }
            }
        });
    }
}

fn rect_of(h: HWND) -> RECT {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: valid window handle and out pointer.
    unsafe { GetWindowRect(h, &mut r) };
    r
}

fn child(parent: HWND, class: &str, title: &str) -> HWND {
    let c = crate::platform::wide(class);
    let t = crate::platform::wide(title);
    // SAFETY: NUL-terminated strings.
    unsafe { FindWindowExW(parent, std::ptr::null_mut(), c.as_ptr(), t.as_ptr()) }
}

fn set_text(h: isize, text: &str) {
    let t = crate::platform::wide(text);
    // SAFETY: NUL-terminated string; the handle belongs to a window of the bench target.
    unsafe { SetWindowTextW(h as HWND, t.as_ptr()) };
}

fn centre(r: &RECT) -> (i32, i32) {
    ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
}

fn ref_of(text: &str, role: &str) -> Option<String> {
    text.lines()
        .find(|l| l.contains(&format!("] {role}")))
        .and_then(|l| l.split(']').next())
        .map(|l| l.trim_start_matches('[').trim().to_string())
}

/// Runs the benchmark; returns the process exit code.
pub fn run(report_path: &Path, e2e: Option<PathBuf>, iterations: usize) -> i32 {
    let e2e = e2e.unwrap_or_else(default_e2e);
    let started = Host::start(false);
    let host = started.host;
    wait_until(3000, || host.input_running());
    host.set_maps(HashMap::new(), HashMap::new());
    let routing = host.start_routing(&RouteConfig {
        virtual_test_devices: true,
        hide_system_cursor: false,
        ..RouteConfig::default()
    });
    wait_until(5000, || host.stats().is_some_and(|s| s.keyboard_routing));
    println!("routing: {routing:?}");
    let primary = crate::platform::primary_bounds();
    let (cx, cy) = (
        (primary.x + primary.width / 2.0) as i32,
        (primary.y + primary.height / 2.0) as i32,
    );
    let target: Target = match open_target(&e2e, "KM-Bench", cx - 250, cy - 160, true) {
        Ok(t) => t,
        Err(why) => {
            eprintln!("{why}");
            host.shutdown();
            return 2;
        }
    };
    let settings =
        std::env::temp_dir().join(format!("keymate-seat-bench-{}.json", std::process::id()));
    let pipe = format!("KeyMate.Seats.bench-{}", std::process::id());
    crate::seats::init_selftest(
        host.clone(),
        settings,
        pipe.clone(),
        &[(SeatKind::Agent, AGENT_NAME)],
    );
    let client = SeatClient::connect_to(&pipe, Duration::from_secs(3)).and_then(|mut c| {
        c.register(AGENT_NAME, SeatKind::Agent, Duration::from_secs(5))
            .map(|_| c)
    });
    let client = match client {
        Ok(c) => c,
        Err(err) => {
            eprintln!("seat did not register: {err}");
            crate::seats::shutdown();
            host.shutdown();
            return 2;
        }
    };
    let mut b = Bench {
        server: Server::new(BenchSeat(client)),
        rows: Vec::new(),
        id: 0,
        iterations,
    };
    let _ = b.server.handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "bench", "version": "1"}}}));
    let n = iterations;
    let win = rect_of(target.hwnd);
    let go = child(target.hwnd, "Button", "Go");
    let other = child(target.hwnd, "Button", "Other");
    let go_c = centre(&rect_of(go));
    let edit_c = centre(&rect_of(target.edit));
    let hwnd = target.hwnd as isize as i64;
    let tgt = json!({"hwnd": hwnd});

    // own pointer + keyboard target first
    let _ = b.call("click", json!({"x": edit_c.0, "y": edit_c.1}));
    std::thread::sleep(Duration::from_millis(300));

    b.simple("status", n, "status", json!({}));
    b.measure("move", n, |b, i| {
        let k = (i % 8) as i32 * 9;
        let (ms, r) = b.call("move", json!({"x": edit_c.0 + k, "y": edit_c.1 + k}));
        r.ok().map(|_| ms)
    });
    b.measure("click", n, |b, _| {
        let (ms, r) = b.call("click", json!({"x": go_c.0, "y": go_c.1}));
        r.ok().map(|_| ms)
    });
    // refs from a find on the window (refs stay valid while the tree does not change)
    let (_, found) = b.call("find", json!({"hwnd": hwnd, "role": "button"}));
    let go_ref = found
        .as_ref()
        .ok()
        .and_then(|v| ref_of(v["text"].as_str().unwrap_or(""), "button"));
    let (_, found) = b.call("find", json!({"hwnd": hwnd, "role": "edit"}));
    let edit_ref = found
        .as_ref()
        .ok()
        .and_then(|v| ref_of(v["text"].as_str().unwrap_or(""), "edit"));
    println!("refs: go {go_ref:?}, edit {edit_ref:?}");
    if let Some(r) = go_ref.clone() {
        b.measure("click_element", n, |b, _| {
            let (ms, r) = b.call("click_element", json!({"ref": r}));
            r.ok().map(|_| ms)
        });
    }
    let hundred = "The quick brown fox jumps over the lazy dog. Pack my box with five dozen liquor jugs! 0123456789".to_string();
    let _ = b.call("click", json!({"x": edit_c.0, "y": edit_c.1}));
    std::thread::sleep(Duration::from_millis(300));
    let nt = (n / 3).max(5);
    b.measure("type_text (100 chars)", nt, |b, _| {
        let (ms, r) = b.call("type_text", json!({"text": hundred}));
        r.ok().map(|_| ms)
    });
    if let Some(r) = edit_ref.clone() {
        b.measure("type_into (20 chars)", nt, |b, _| {
            let (ms, r) = b.call(
                "type_into",
                json!({"ref": r, "text": "twenty chars of text", "clear": true}),
            );
            r.ok().map(|_| ms)
        });
    }
    b.simple("snapshot (test window)", n, "snapshot", tgt.clone());
    b.simple(
        "find (role button)",
        n,
        "find",
        json!({"hwnd": hwnd, "role": "button"}),
    );
    let steps: Vec<Value> = (0..10)
        .map(|i| json!({"tool": "move", "x": edit_c.0 + i * 5, "y": edit_c.1 + i * 3}))
        .collect();
    b.simple("batch (10 moves)", n, "batch", json!({"steps": steps}));
    let other_h = other as isize;
    b.measure("wait_for (true after 50 ms)", n, |b, _| {
        set_text(other_h, "Other");
        std::thread::sleep(Duration::from_millis(60));
        let h = other_h;
        let flip = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            set_text(h, "Ready");
        });
        let (ms, r) = b.call(
            "wait_for",
            json!({"hwnd": hwnd, "name": "Ready", "role": "button", "timeout_ms": 3000}),
        );
        let _ = flip.join();
        r.ok().map(|_| ms)
    });
    set_text(other_h, "Other");
    let region = json!({"x": win.left, "y": win.top, "width": win.right - win.left, "height": win.bottom - win.top});
    let ns = (n / 2).max(5);
    b.measure("screenshot (window region)", ns, |b, _| {
        let (ms, r) = b.call("screenshot", region.clone());
        r.ok().map(|_| ms)
    });
    b.measure("screenshot (full screen)", ns, |b, _| {
        let (ms, r) = b.call("screenshot", json!({}));
        r.ok().map(|_| ms)
    });
    b.measure("screenshot (full, 3840 wide)", ns, |b, _| {
        let (ms, r) = b.call("screenshot", json!({"max_width": 3840}));
        r.ok().map(|_| ms)
    });

    // report
    let rows: Vec<Value> = b
        .rows
        .iter()
        .map(|r| {
            let mean = if r.samples.is_empty() {
                0.0
            } else {
                r.samples.iter().sum::<f64>() / r.samples.len() as f64
            };
            json!({"name": r.name, "ok": r.samples.len(), "failed": r.errors,
                "p50_ms": round(r.pct(0.5)), "p95_ms": round(r.pct(0.95)), "max_ms": round(r.pct(1.0)),
                "min_ms": round(r.pct(0.0)), "mean_ms": round(mean)})
        })
        .collect();
    let screen = crate::platform::primary_bounds();
    let report = json!({
        "suite": "seat-bench",
        "unix_time": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        "iterations": b.iterations,
        "primary_screen": [screen.width, screen.height],
        "rows": rows,
    });
    let _ = std::fs::write(
        report_path,
        serde_json::to_string_pretty(&report).unwrap_or_default(),
    );
    println!("\n| step | p50 ms | p95 ms | max ms | ok/failed |\n|---|---:|---:|---:|---:|");
    for r in &b.rows {
        println!(
            "| {} | {:.2} | {:.2} | {:.2} | {}/{} |",
            r.name,
            r.pct(0.5),
            r.pct(0.95),
            r.pct(1.0),
            r.samples.len(),
            r.errors
        );
    }
    println!("report: {}", report_path.display());
    let failed: usize = b.rows.iter().map(|r| r.errors).sum();
    drop(b);
    crate::seats::shutdown();
    host.shutdown();
    drop(target);
    i32::from(failed > 0)
}

fn round(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
