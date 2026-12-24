//! --perf: keyboard decide / hook round trip, raw-input coalescing, mouse 1/2/4 users (+ pointer-only) at 1000 Hz.
//! Same scenario as tests/KeyMate.RouterE2E/Perf.cs; adds a side-by-side table against the C# baseline.

use std::collections::HashSet;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::Instant;

use keymate_win32::cursors;
use keymate_win32::router::RouterOptions;
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT};

use crate::inp::*;
use crate::{owners, spawn_target, Checks, Host};

pub fn process_cpu_ms() -> f64 {
    let z = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
    // SAFETY: pseudo handle of this process; plain out values.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    let ft =
        |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0;
    ft(k) + ft(u)
}

/// Thread-cycle counter ticks per second, calibrated by spinning this thread for 200 ms (QueryThreadCycleTime counts
/// at the invariant TSC rate, so cycles / this = exact CPU seconds).
pub fn cycles_per_second() -> f64 {
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;
    let read = || {
        let mut c = 0u64;
        // SAFETY: pseudo handle of this thread; plain out value.
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut c) };
        c
    };
    let (c0, t0) = (read(), Instant::now());
    while t0.elapsed().as_millis() < 200 {
        std::hint::spin_loop();
    }
    let (c1, wall) = (read(), t0.elapsed().as_secs_f64());
    (c1 - c0) as f64 / wall
}

/// (peak working set MB, private bytes MB) of this process.
pub fn memory_mb() -> (f64, f64) {
    // SAFETY: zeroed POD struct with its size set; pseudo handle.
    unsafe {
        let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb);
        let mb = |b: usize| (b as f64 / 1048576.0 * 10.0).round() / 10.0;
        (mb(m.PeakWorkingSetSize), mb(m.PagefileUsage))
    }
}

fn spin_until(clock: &Instant, ms: f64) {
    while clock.elapsed().as_secs_f64() * 1000.0 < ms {
        std::hint::spin_loop();
    }
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub fn run(json_path: Option<&str>, baseline: Option<&str>) -> i32 {
    let mut c = Checks::default();
    let mut procs = [
        spawn_target("KM-E2E-Alice", 100, 100),
        spawn_target("KM-E2E-Bob", 700, 100),
    ];
    let own = owners(&[
        ("virtual-1", "u1"),
        ("virtual-2", "u2"),
        ("virtual-3", "u3"),
        ("virtual-4", "u4"),
    ]);
    let mut opts = RouterOptions {
        virtual_test_devices: true,
        hide_system_cursor: true,
        ..RouterOptions::default()
    };
    // Diagnostics knobs (not used for the recorded artifact): KM_PERF_SPI=<ms>, KM_PERF_HIDE=0.
    if let Some(v) = std::env::var("KM_PERF_SPI")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        opts.system_pointer_interval_ms = v;
    }
    if std::env::var("KM_PERF_HIDE").is_ok_and(|v| v == "0") {
        opts.hide_system_cursor = false;
    }
    // SAFETY: plain call, paired with timeEndPeriod below.
    unsafe { timeBeginPeriod(1) };
    let mut keyboard = Value::Null;
    let mut coalescing = Value::Null;
    let mut mouse: Vec<Value> = Vec::new();
    match Host::new(own, opts) {
        Err(e) => c.check("router started", false, e),
        Ok(host) => {
            body(&mut c, &host, &mut keyboard, &mut coalescing, &mut mouse);
            host.r().stop_routing();
            ms(100);
            c.check("cursor restored after stop", !cursors::is_hidden(), "");
        }
    }
    // SAFETY: paired with timeBeginPeriod above.
    unsafe { timeEndPeriod(1) };
    for p in procs.iter_mut().flatten() {
        let _ = p.kill();
    }
    let (ws, private) = memory_mb();
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let mut extra = json!({
        "RawInputCoalescing": coalescing,
        "Keyboard": keyboard,
        "Mouse": mouse,
        "Cores": cores,
        "ProcessMemory": { "Scenario": "perf run (router + harness in-process; targets are separate processes)", "PeakWorkingSetMB": ws, "PrivateBytesMB": private },
    });
    let base = baseline
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    if let Some(b) = base {
        extra["VsBaseline"] = compare(&b, &extra);
    }
    c.report(json_path, extra)
}

fn body(
    c: &mut Checks,
    host: &Host,
    keyboard: &mut Value,
    coalescing: &mut Value,
    mouse: &mut Vec<Value>,
) {
    let r = host.r();
    let (wa, wb) = (wait_window("KM-E2E-Alice"), wait_window("KM-E2E-Bob"));
    let (ea, eb) = (first_child(wa, None), first_child(wb, None));
    let (ra, rb) = (rect(wa), rect(wb));
    move_to(1, ra.cx(), ra.cy());
    click(1);
    ms(200);
    move_to(2, rb.cx(), rb.cy());
    click(2);
    ms(300);

    // Keyboard: 150 keystrokes per user, interleaved (u2 foreground → native, u1 background → posted).
    r.reset_latency_stats();
    let t: Vec<char> = "the quick brown fox jumps over the lazy dog "
        .chars()
        .collect();
    for i in 0..150 {
        type_char(1, t[i % t.len()], false);
        type_char(2, t[i % t.len()], false);
    }
    ms(400);
    let ks = r.stats();
    let (la, lb) = (text(ea).chars().count(), text(eb).chars().count());
    let ok = la == 150 && lb == 150;
    *keyboard = json!({
        "Keystrokes": 600, "KeyQueries": ks.key_queries, "DecideAverageMicroseconds": ks.decide_avg_us,
        "DecideP99Microseconds": ks.decide_p99_us, "HookRoundTripAverageMicroseconds": ks.hook_rtt_avg_us,
        "HookRoundTripMaxMicroseconds": ks.hook_rtt_max_us, "HookTimeouts": ks.hook_timeouts, "DeliveredCorrectly": ok,
    });
    c.check(
        "keyboard: 300 keystrokes delivered to correct windows",
        ok,
        format!("alice={la} bob={lb}"),
    );
    c.check(
        "keyboard: decision p99 below hook timeout",
        ks.decide_p99_us < 35000.0,
        format!(
            "avg {:.1} µs p99 {:.0} µs hook rtt avg {:.0} µs max {:.0} µs",
            ks.decide_avg_us, ks.decide_p99_us, ks.hook_rtt_avg_us, ks.hook_rtt_max_us
        ),
    );

    // Raw input coalescing: 1000 moves of dx=+1 at 1 ms.
    {
        let mut o = r.options();
        o.pointer_only_users = HashSet::from([Arc::<str>::from("u1")]);
        r.configure(o);
        r.place_user("u1", 600.0, 500.0);
        ms(100);
        let (c0, d0) = (host.raw_mouse.load(Relaxed), host.raw_dx.load(Relaxed));
        let one = mouse_input(1, 0, 1);
        let clock = Instant::now();
        for i in 0..1000 {
            // SAFETY: one valid INPUT.
            unsafe { SendInput(1, &one, std::mem::size_of::<INPUT>() as i32) };
            spin_until(&clock, (i + 1) as f64);
        }
        ms(300);
        let (packets, dx) = (
            host.raw_mouse.load(Relaxed) - c0,
            host.raw_dx.load(Relaxed) - d0,
        );
        *coalescing = json!({ "SentMoves": 1000, "SentDeltaX": 1000, "RawPackets": packets, "RawDeltaXSum": dx });
        c.check(
            "raw input: movement deltas preserved (packets may be coalesced by Windows)",
            dx == 1000,
            format!("packets {packets}, ΣdX {dx} of 1000"),
        );
    }

    let cps = cycles_per_second();
    for (users, pointer_only) in [(1usize, false), (2, false), (4, false), (1, true)] {
        let mut o = r.options();
        o.pointer_only_users = if pointer_only {
            HashSet::from([Arc::<str>::from("u1")])
        } else {
            HashSet::new()
        };
        r.configure(o);
        for u in 1..=users {
            r.place_user(&format!("u{u}"), 600.0 + u as f64 * 150.0, 500.0);
        }
        ms(200);
        r.reset_latency_stats();
        let s0 = r.stats();
        let raw0 = host.raw_mouse.load(Relaxed);
        let (cpu0, pcpu0) = (s0.router_thread_cpu_ms, process_cpu_ms());
        let cyc0 = s0.router_thread_cycles;
        let mut inputs: Vec<INPUT> = (0..users)
            .map(|u| mouse_input(0, 0, u as u32 + 1))
            .collect();
        let clock = Instant::now();
        let (mut sent, mut tick) = (0u64, 0u64);
        while clock.elapsed().as_millis() < 3000 {
            let a = tick as f64 * 0.2;
            tick += 1;
            for (u, inp) in inputs.iter_mut().enumerate() {
                *inp = mouse_input(
                    (3.0 * (a + u as f64).cos()).round() as i32,
                    (3.0 * (a + u as f64).sin()).round() as i32,
                    u as u32 + 1,
                );
            }
            // SAFETY: `inputs` holds `users` valid INPUTs.
            sent += unsafe {
                SendInput(
                    users as u32,
                    inputs.as_mut_ptr(),
                    std::mem::size_of::<INPUT>() as i32,
                )
            } as u64;
            spin_until(&clock, tick as f64);
        }
        let wall = clock.elapsed().as_secs_f64();
        ms(300);
        let s1 = r.stats();
        let router_cpu_ticks = (s1.router_thread_cpu_ms - cpu0) / 1000.0 / wall * 100.0;
        // Exact (cycle-based) router CPU; falls back to the tick-sampled figure if cycles are unavailable.
        let router_cpu = if s1.router_thread_cycles > cyc0 && cps > 0.0 {
            (s1.router_thread_cycles - cyc0) as f64 / cps / wall * 100.0
        } else {
            router_cpu_ticks
        };
        let proc_cpu = (process_cpu_ms() - pcpu0) / 1000.0 / wall * 100.0;
        let processed = s1.mouse_events - s0.mouse_events;
        let raw_seen = host.raw_mouse.load(Relaxed) - raw0;
        mouse.push(json!({
            "Users": users, "PointerOnly": pointer_only, "RateHzPerUser": (sent as f64 / users as f64 / wall).round(),
            "Sent": sent, "RawInputReceived": raw_seen, "Processed": processed,
            "MouseAverageMicroseconds": s1.mouse_avg_us, "MouseP99Microseconds": s1.mouse_p99_us,
            "RouterThreadCpuPercentOfOneCore": (router_cpu * 100.0).round() / 100.0,
            "RouterThreadCpuPercentTickSampled": (router_cpu_ticks * 100.0).round() / 100.0,
            "ProcessCpuPercentOfOneCoreInclSyntheticSender": (proc_cpu * 100.0).round() / 100.0,
            "CoalescedPointerMoves": s1.coalesced_pointer_moves - s0.coalesced_pointer_moves,
            "SystemPointerMoves": s1.system_pointer_moves - s0.system_pointer_moves,
        }));
        c.check(
            &format!(
                "mouse {users} user(s){} @1000 Hz: router processes every delivered packet",
                if pointer_only { " pointer-only" } else { "" }
            ),
            processed == raw_seen,
            format!(
                "sent {sent} raw received {raw_seen} processed {processed} avg {:.1} µs p99 {:.1} µs router CPU {:.1}% of one core",
                s1.mouse_avg_us, s1.mouse_p99_us, router_cpu
            ),
        );
    }
}

fn mouse_input(dx: i32, dy: i32, dev: u32) -> INPUT {
    let mut i = mouse(dx, dy, 0, 1);
    i.Anonymous.mi.dwExtraInfo = VIRTUAL_MARK | dev as usize;
    i
}

/// Side-by-side table (C# baseline vs Rust) of the headline numbers.
fn compare(b: &Value, rust: &Value) -> Value {
    let f = |v: &Value| v.as_f64().unwrap_or(f64::NAN);
    let row = |name: &str, base: f64, now: f64, lower_better: bool| {
        let ratio = if base > 0.0 { now / base } else { f64::NAN };
        json!({ "Metric": name, "CSharp": r1(base), "Rust": r1(now),
                "Change": if ratio.is_finite() { format!("{:+.0}%", (ratio - 1.0) * 100.0) } else { "n/a".into() },
                "Better": if lower_better { now <= base } else { now >= base } })
    };
    let mut rows = vec![
        row(
            "keyboard decide avg (µs)",
            f(&b["Keyboard"]["DecideAverageMicroseconds"]),
            f(&rust["Keyboard"]["DecideAverageMicroseconds"]),
            true,
        ),
        row(
            "keyboard decide p99 (µs)",
            f(&b["Keyboard"]["DecideP99Microseconds"]),
            f(&rust["Keyboard"]["DecideP99Microseconds"]),
            true,
        ),
        row(
            "hook round trip avg (µs)",
            f(&b["Keyboard"]["HookRoundTripAverageMicroseconds"]),
            f(&rust["Keyboard"]["HookRoundTripAverageMicroseconds"]),
            true,
        ),
        row(
            "hook round trip max (µs)",
            f(&b["Keyboard"]["HookRoundTripMaxMicroseconds"]),
            f(&rust["Keyboard"]["HookRoundTripMaxMicroseconds"]),
            true,
        ),
    ];
    let bm = b["Mouse"].as_array().cloned().unwrap_or_default();
    let rm = rust["Mouse"].as_array().cloned().unwrap_or_default();
    for m in &rm {
        let key = |x: &Value| (x["Users"].as_u64(), x["PointerOnly"].as_bool());
        if let Some(bb) = bm.iter().find(|x| key(x) == key(m)) {
            let label = format!(
                "{} user(s){}",
                m["Users"],
                if m["PointerOnly"].as_bool() == Some(true) {
                    " pointer-only"
                } else {
                    ""
                }
            );
            rows.push(row(
                &format!("mouse avg µs/event, {label}"),
                f(&bb["MouseAverageMicroseconds"]),
                f(&m["MouseAverageMicroseconds"]),
                true,
            ));
            rows.push(row(
                &format!("mouse p99 µs, {label}"),
                f(&bb["MouseP99Microseconds"]),
                f(&m["MouseP99Microseconds"]),
                true,
            ));
            rows.push(row(
                &format!("router thread CPU % of a core, {label}"),
                f(&bb["RouterThreadCpuPercentOfOneCore"]),
                f(&m["RouterThreadCpuPercentOfOneCore"]),
                true,
            ));
        }
    }
    rows.push(row(
        "process peak working set MB",
        f(&b["ProcessMemory"]["PeakWorkingSetMB"]),
        f(&rust["ProcessMemory"]["PeakWorkingSetMB"]),
        true,
    ));
    rows.push(row(
        "process private MB",
        f(&b["ProcessMemory"]["PeakPrivateBytesMB"]),
        f(&rust["ProcessMemory"]["PrivateBytesMB"]),
        true,
    ));
    Value::Array(rows)
}
