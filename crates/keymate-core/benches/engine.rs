//! Engine benchmark mirroring the C# loop in tests/KeyMate.Tests/Program.cs: per user count (1/2/4), 10 000 warm-up
//! events, then 20 000 samples of 50 `Move(.01, -.01)` events, latency per event = sample time / 50.
//!
//! `cargo bench -p keymate-core --bench engine` prints one JSON row per run; with `--write` it also writes
//! artifacts/rust-core-bench.json next to the C# numbers from artifacts/core-test-report.json.
use keymate_core::engine::InputEngine;
use keymate_core::{InputEvent, KeyMateConfig, UserProfile};
use serde_json::{json, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

struct Counting;
static ALLOCATED: AtomicU64 = AtomicU64::new(0);
// SAFETY: forwards to the system allocator unchanged and only counts bytes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATED.fetch_add(layout.size() as u64, Ordering::Relaxed);
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: ptr was allocated by System with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

const SAMPLES: usize = 20_000;
const BATCH: usize = 50;
const WARMUP: usize = 10_000;

fn engine(count: usize) -> InputEngine {
    let mut c = KeyMateConfig::create_default();
    while c.profiles.len() < count {
        let n = c.profiles.len() + 1;
        c.profiles.push(UserProfile {
            id: format!("user-{n}"),
            name: "Extra".into(),
            display_name: "Extra".into(),
            ..Default::default()
        });
    }
    for i in 0..count {
        let id = c.profiles[i].id.clone();
        c.assignments.insert(format!("d{i}"), id);
    }
    InputEngine::new(c).expect("valid benchmark config")
}

fn run(count: usize, by_name: bool) -> Value {
    let mut e = engine(count);
    let names: Vec<String> = (0..count).map(|i| format!("d{i}")).collect();
    let events: Vec<InputEvent> = names
        .iter()
        .map(|n| InputEvent::moved(e.device(n), 0.01, -0.01))
        .collect();
    let step = |e: &mut InputEngine, i: usize| {
        if by_name {
            // Comparable to C#: device resolved from its string id on every event.
            e.process_from(&names[i % count], events[i % count]);
        } else {
            e.process(&events[i % count]);
        }
    };
    for i in 0..WARMUP {
        step(&mut e, i);
    }
    let mut lat = vec![0f64; SAMPLES];
    let alloc0 = ALLOCATED.load(Ordering::Relaxed);
    let total = Instant::now();
    for (sample, slot) in lat.iter_mut().enumerate() {
        let begin = Instant::now();
        for i in 0..BATCH {
            step(&mut e, sample + i);
        }
        *slot = begin.elapsed().as_secs_f64() * 1e6 / BATCH as f64;
    }
    let elapsed = total.elapsed();
    let allocated = ALLOCATED.load(Ordering::Relaxed) - alloc0;
    black_box(e.state("user-1").map(|s| s.x));
    let avg = lat.iter().sum::<f64>() / SAMPLES as f64;
    lat.sort_by(f64::total_cmp);
    json!({
        "Users": count,
        "DeviceLookup": if by_name { "string id per event (C#-equivalent)" } else { "interned DeviceHandle" },
        "Events": SAMPLES * BATCH,
        "ElapsedMs": elapsed.as_secs_f64() * 1e3,
        "AverageMicroseconds": avg,
        "P50Microseconds": lat[SAMPLES / 2],
        "P95Microseconds": lat[SAMPLES * 95 / 100],
        "P99Microseconds": lat[SAMPLES * 99 / 100],
        "AllocatedBytes": allocated,
        "DroppedEvents": e.ignored_events(),
    })
}

fn main() {
    let write = std::env::args().any(|a| a == "--write");
    let mut rows = Vec::new();
    for by_name in [false, true] {
        for count in [1, 2, 4] {
            let row = run(count, by_name);
            println!("{row}");
            rows.push(row);
        }
    }
    if !write {
        return;
    }
    // Canonicalize so a junctioned crate directory still resolves to the real repository.
    let manifest = std::fs::canonicalize(env!("CARGO_MANIFEST_DIR"))
        .unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").into());
    let root = manifest.join("..").join("..").join("artifacts");
    let csharp = std::fs::read_to_string(root.join("core-test-report.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
        .map(|v| json!({ "Source": "artifacts/core-test-report.json", "TimestampUtc": v["TimestampUtc"], "Runtime": v["Runtime"], "Benchmarks": v["Benchmarks"] }))
        .unwrap_or(Value::Null);
    let report = json!({
        "TimestampUtc": keymate_core::time::UtcDateTime::now().sortable(),
        "Runtime": format!("Rust (release, {} {})", std::env::consts::OS, std::env::consts::ARCH),
        "Method": "Same loop as tests/KeyMate.Tests: users 1/2/4, 10000 warm-up events, 20000 samples x 50 Move(.01,-.01); per-event latency = sample/50",
        "Scope": "Simulated engine processing only; no physical-device, native-target, render or end-to-end latency verification",
        "Rust": rows,
        "CSharp": csharp,
    });
    let text = serde_json::to_string_pretty(&report).expect("serializable");
    std::fs::write(root.join("rust-core-bench.json"), text)
        .expect("write artifacts/rust-core-bench.json");
    println!("wrote {}", root.join("rust-core-bench.json").display());
}
