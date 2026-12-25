//! Stress mode (`--stress report.json [--minutes N]`): masterprompt §28 stress tests with virtual devices.
//!
//! Scenarios: high-volume mouse bursts (1/2/4 users), interleaved typing from four keyboards into four windows,
//! simultaneous button presses, repeated device disconnect/reconnect with held keys and buttons, rapid window
//! creation/destruction while routing, repeated start/stop cycles, display-change handling, and a soak with
//! memory / handle / GDI / USER object / CPU sampling. Ends by checking that no key or button is held and the
//! system cursor is restored.
//!
//! Hold artifacts/.live-input.lock while running; the desktop is driven with injected input.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use keymate_win32::cursors;
use keymate_win32::desktop::virtual_screen;
use keymate_win32::router::RouterOptions;
use keymate_win32::util::wide;
use serde_json::{json, Value};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetGuiResources, GetProcessHandleCount, GR_GDIOBJECTS, GR_USEROBJECTS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, PeekMessageW, TranslateMessage, MSG,
    PM_REMOVE, WM_DISPLAYCHANGE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
};

use crate::inp::*;
use crate::perf::{memory_mb, process_cpu_ms};
use crate::{owners, spawn_target, Checks, Host};

const TARGETS: [(&str, i32, i32); 4] = [
    ("KM-Stress-1", 100, 100),
    ("KM-Stress-2", 560, 100),
    ("KM-Stress-3", 100, 440),
    ("KM-Stress-4", 560, 440),
];
const HELD: [i32; 9] = [1, 2, 4, 0x10, 0x11, 0x12, 0x5B, 0xA0, 0xA2];

fn users() -> [String; 4] {
    ["u1", "u2", "u3", "u4"].map(String::from)
}

#[derive(Clone, Copy, Default)]
struct Sample {
    t_s: f64,
    private_mb: f64,
    handles: u32,
    gdi: u32,
    user: u32,
    cpu_ms: f64,
}

fn sample(start: &Instant) -> Sample {
    let mut handles = 0u32;
    // SAFETY: pseudo handle of this process; plain out value.
    let (gdi, user) = unsafe {
        GetProcessHandleCount(GetCurrentProcess(), &mut handles);
        (
            GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS),
            GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS),
        )
    };
    Sample {
        t_s: start.elapsed().as_secs_f64(),
        private_mb: memory_mb().1,
        handles,
        gdi,
        user,
        cpu_ms: process_cpu_ms(),
    }
}

fn sample_json(s: &Sample) -> Value {
    json!({ "TSeconds": (s.t_s * 10.0).round() / 10.0, "PrivateMB": s.private_mb, "Handles": s.handles,
            "GdiObjects": s.gdi, "UserObjects": s.user, "ProcessCpuMs": s.cpu_ms.round() })
}

fn nothing_held() -> (bool, String) {
    let held: Vec<String> = HELD
        .iter()
        .filter(|&&k| async_down(k))
        .map(|k| format!("0x{k:02X}"))
        .collect();
    (held.is_empty(), held.join(","))
}

/// Make sure the test cannot leave anything pressed even when a check fails.
fn release_everything() {
    for d in 0..=4 {
        for vk in [0x10u16, 0x11, 0x12, 0xA0, 0xA2, 0x41, 0x42] {
            key_nowait(d, vk, true);
        }
        for f in [0x0004u32, 0x0010, 0x0040] {
            send(d, mouse(0, 0, 0, f));
        }
    }
}

pub fn run(json_path: Option<&str>, minutes: f64) -> i32 {
    let mut c = Checks::default();
    let mut procs: Vec<_> = TARGETS
        .iter()
        .map(|(t, x, y)| spawn_target(t, *x, *y))
        .collect();
    let own = owners(&[
        ("virtual-1", "u1"),
        ("virtual-2", "u2"),
        ("virtual-3", "u3"),
        ("virtual-4", "u4"),
    ]);
    let opts = RouterOptions {
        virtual_test_devices: true,
        hide_system_cursor: true,
        ..RouterOptions::default()
    };
    // SAFETY: paired with timeEndPeriod below.
    unsafe { timeBeginPeriod(1) };
    let mut extra = json!({});
    let started = Instant::now();
    match Host::new(own.clone(), opts) {
        Err(e) => c.check("router started", false, e),
        Ok(host) => {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                body(&mut c, &host, &own, &mut extra, minutes)
            }));
            if let Err(e) = r {
                let msg = e
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
                c.check("exception", false, msg.unwrap_or_default());
            }
            host.r().stop_routing();
            ms(150);
            let st = host.r().stats();
            extra["FinalStats"] = json!({
                "MouseEvents": st.mouse_events, "BlockedMouse": st.blocked_mouse, "InjectedMouse": st.injected_mouse,
                "KeyQueries": st.key_queries, "KeysPosted": st.keys_posted, "KeysNative": st.keys_native,
                "HookTimeouts": st.hook_timeouts, "MouseAvgUs": st.mouse_avg_us, "MouseP99Us": st.mouse_p99_us,
                "DecideAvgUs": st.decide_avg_us, "DecideP99Us": st.decide_p99_us,
                "RouterThreadCpuMs": st.router_thread_cpu_ms.round(), "LastFailOpen": st.last_fail_open,
            });
            c.check("cursor restored at end", !cursors::is_hidden(), "");
        }
    }
    // SAFETY: paired with timeBeginPeriod above.
    unsafe { timeEndPeriod(1) };
    ms(100);
    let (ok, held) = nothing_held();
    c.check("no keys or buttons left pressed at end", ok, held);
    release_everything();
    for p in procs.iter_mut().flatten() {
        let _ = p.kill();
    }
    extra["TotalSeconds"] = json!(started.elapsed().as_secs());
    extra["Scenario"] = json!("virtual devices (injected input tagged 0x4B4D00nn); router + harness in one process; targets are separate processes");
    c.report(json_path, extra)
}

fn body(c: &mut Checks, host: &Host, own: &crate::Owners, extra: &mut Value, minutes: f64) {
    let r = host.r();
    let wins: Vec<isize> = TARGETS.iter().map(|(t, _, _)| wait_window(t)).collect();
    c.check(
        "four target windows started",
        wins.iter().all(|&w| w != 0),
        "",
    );
    let edits: Vec<isize> = wins.iter().map(|&w| first_child(w, None)).collect();
    r.start_routing();
    c.check(
        "routing active",
        r.mouse_routing_active() && r.keyboard_routing_active(),
        r.stats().last_fail_open.unwrap_or_default(),
    );
    let focus_all = || {
        for (i, &w) in wins.iter().enumerate() {
            let rc = rect(w);
            move_to(i as u32 + 1, rc.cx(), rc.cy());
            click(i as u32 + 1);
            ms(120);
        }
        ms(200);
    };
    focus_all();
    let targets_ok = users().iter().enumerate().all(|(i, u)| {
        host.snap(u)
            .is_some_and(|s| root(s.keyboard_target) == wins[i])
    });
    let target_detail = if targets_ok {
        String::new()
    } else {
        let got: Vec<String> = users()
            .iter()
            .map(|u| {
                host.snap(u)
                    .map(|s| format!("{:#x}", root(s.keyboard_target)))
                    .unwrap_or_else(|| "none".into())
            })
            .collect();
        let st = r.stats();
        format!(
            "wanted {:x?}, got {got:?}, keyboard routing {}, fail-open {:?}",
            wins,
            r.keyboard_routing_active(),
            st.last_fail_open
        )
    };
    c.check(
        "each of 4 users targets their own window",
        targets_ok,
        target_detail,
    );

    // ---- 1. high-volume mouse bursts
    let vs = virtual_screen();
    let mut bursts = Vec::new();
    for n in [1u32, 2, 4] {
        let before = r.stats();
        let per_user = 20_000u32;
        let t = Instant::now();
        let mut sent = 0u32;
        for k in 0..per_user {
            for d in 1..=n {
                let dx = if (k / 50) % 2 == 0 { 1 } else { -1 };
                send(d, mouse(dx, 0, 0, 0x0001));
                sent += 1;
            }
        }
        let secs = t.elapsed().as_secs_f64();
        // Windows merges queued raw moves from the same source while the reader is busy, so the router
        // may see fewer (larger) packets than were sent; motion is checked separately below.
        let drained = wait_until(3000, || {
            r.stats().blocked_mouse - before.blocked_mouse >= sent as u64
        });
        ms(300);
        let after = r.stats();
        let inside = users().iter().take(n as usize).all(|u| {
            host.snap(u).is_some_and(|s| {
                s.x >= vs.left as f64
                    && s.x < vs.right as f64
                    && s.y >= vs.top as f64
                    && s.y < vs.bottom as f64
            })
        });
        let rate = sent as f64 / secs;
        c.check(
            &format!("mouse burst {n} user(s): all suppressed, pointers valid"),
            drained && inside && r.mouse_routing_active(),
            format!(
                "{sent} moves at {rate:.0}/s, router saw {}, blocked {}, sys moves {}, coalesced {}, p99 {:.0} µs",
                after.mouse_events - before.mouse_events,
                after.blocked_mouse - before.blocked_mouse,
                after.system_pointer_moves - before.system_pointer_moves,
                after.coalesced_pointer_moves - before.coalesced_pointer_moves,
                after.mouse_p99_us
            ),
        );
        bursts.push(json!({ "Users": n, "Moves": sent, "InjectedPerSecond": rate.round(),
            "RouterSaw": after.mouse_events - before.mouse_events, "MouseAvgUs": after.mouse_avg_us, "MouseP99Us": after.mouse_p99_us }));
    }
    extra["MouseBursts"] = json!(bursts);
    // Motion must survive merging: the same 400 moves sent slowly (no merging) and as a burst.
    let travel = |gap: bool| {
        r.place_user("u1", vs.left as f64 + 400.0, vs.top as f64 + 300.0);
        ms(100);
        let x0 = host.snap("u1").map_or(0.0, |s| s.x);
        for _ in 0..400 {
            send(1, mouse(1, 0, 0, 0x0001));
            if gap {
                ms(1);
            }
        }
        ms(400);
        host.snap("u1").map_or(0.0, |s| s.x) - x0
    };
    let (slow, fast) = (travel(true), travel(false));
    c.check(
        "burst motion preserved when Windows merges raw moves",
        fast >= slow * 0.9 && slow > 0.0,
        format!("400 moves of +1: paced {slow:.0} px, burst {fast:.0} px"),
    );
    if std::env::var("KEYMATE_STRESS_ONLY").is_ok_and(|v| v == "bursts") {
        return;
    }

    // ---- 2. interleaved typing from four keyboards
    focus_all();
    for &e in &edits {
        set_text(e, "");
    }
    let words = ["alpha", "bravo", "charlie", "delta"];
    let rounds = 25;
    let t = Instant::now();
    for _ in 0..rounds {
        for (i, w) in words.iter().enumerate() {
            type_str(i as u32 + 1, w);
        }
        for i in 0..4u32 {
            tap(i + 1, 0x20);
        }
    }
    let typed_ms = t.elapsed().as_millis();
    let all_ok = wait_until(4000, || {
        edits
            .iter()
            .enumerate()
            .all(|(i, &e)| text(e) == format!("{} ", words[i]).repeat(rounds))
    });
    let lens: Vec<usize> = edits.iter().map(|&e| text(e).len()).collect();
    c.check(
        "interleaved typing from 4 keyboards lands in 4 windows",
        all_ok,
        format!(
            "lengths {lens:?} (expected {:?}) in {typed_ms} ms",
            words.map(|w| (w.len() + 1) * rounds)
        ),
    );
    let st = r.stats();
    c.check(
        "no hook timeouts while typing",
        st.hook_timeouts == 0,
        format!("timeouts {}", st.hook_timeouts),
    );

    // simultaneous modifier holds: each user holds Shift while another types
    set_text(edits[0], "");
    set_text(edits[1], "");
    key(2, 0x10, false);
    type_str(1, "abc");
    key(2, 0x10, true);
    ms(300);
    c.check(
        "one user's held Shift does not leak into another's typing",
        wait_until(2000, || text(edits[0]) == "abc"),
        format!("got {:?}", text(edits[0])),
    );

    // ---- 3. simultaneous button presses
    for (i, &w) in wins.iter().enumerate() {
        let rc = rect(w);
        move_to(i as u32 + 1, rc.cx(), rc.cy() - 60.0);
    }
    for _ in 0..50 {
        for d in 1..=4 {
            down(d);
        }
        for d in 1..=4 {
            up(d);
        }
    }
    ms(300);
    let buttons_clear = r.snapshot().iter().all(|s| s.buttons == 0);
    let (none_held, held) = nothing_held();
    c.check(
        "200 simultaneous button presses: all released",
        buttons_clear && none_held,
        held,
    );

    // ---- 4. repeated disconnect / reconnect with held input
    let cycles = 100;
    let mut leftovers = 0;
    let t = Instant::now();
    for k in 0..cycles {
        let dev = format!("virtual-{}", k % 4 + 1);
        let d = (k % 4 + 1) as u32;
        let user: Arc<str> = Arc::from(format!("u{}", k % 4 + 1));
        key(d, 0x10, false);
        down(d);
        ms(5);
        own.lock().unwrap().remove(&dev);
        r.refresh_owners();
        ms(15);
        if r.snapshot()
            .iter()
            .any(|s| s.user_id == user && s.buttons != 0)
            || async_down(0x10)
            || async_down(1)
        {
            leftovers += 1;
        }
        // The physical "release" arrives after the device was unplugged (as for a real cable pull).
        up(d);
        key(d, 0x10, true);
        own.lock().unwrap().insert(dev, user);
        r.refresh_owners();
    }
    ms(200);
    let (none_held, held) = nothing_held();
    c.check(
        &format!(
            "{cycles} disconnect/reconnect cycles with held Shift+button: released every time"
        ),
        leftovers == 0 && none_held && r.mouse_routing_active(),
        format!(
            "leftovers {leftovers}, held now [{held}], {} ms",
            t.elapsed().as_millis()
        ),
    );
    focus_all();
    set_text(edits[2], "");
    type_str(3, "back");
    c.check(
        "reconnected device routes again",
        wait_until(2000, || text(edits[2]) == "back"),
        format!("got {:?}", text(edits[2])),
    );

    // ---- 5. rapid window creation/destruction while routing
    let stop = Arc::new(AtomicBool::new(false));
    let made = Arc::new(AtomicU64::new(0));
    let churn = {
        let (stop, made) = (stop.clone(), made.clone());
        let at = (rect(wins[3]).cx() as i32 + 260, rect(wins[3]).cy() as i32);
        thread::spawn(move || churn_windows(&stop, &made, at))
    };
    for &e in &edits {
        set_text(e, "");
    }
    let t = Instant::now();
    let mut n = 0;
    while t.elapsed().as_millis() < 4000 {
        for d in 1..=4u32 {
            rel(d, if n % 2 == 0 { 3 } else { -3 }, 0);
        }
        type_str(1, "x");
        type_str(2, "y");
        n += 1;
    }
    stop.store(true, Relaxed);
    let _ = churn.join();
    let ok = wait_until(3000, || {
        text(edits[0]).len() == n && text(edits[1]).len() == n
    });
    c.check(
        "rapid window create/destroy while routing",
        ok && r.mouse_routing_active() && r.keyboard_routing_active(),
        format!(
            "{} windows created+destroyed, {n} keys per user, got {}/{}",
            made.load(Relaxed),
            text(edits[0]).len(),
            text(edits[1]).len()
        ),
    );

    // ---- 6. repeated start / stop
    let cycles = 200;
    let mut restore_failures = 0;
    let mut start_ms = Vec::with_capacity(cycles);
    let mut stop_ms = Vec::with_capacity(cycles);
    for _ in 0..cycles {
        let t = Instant::now();
        r.start_routing();
        start_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        rel(1, 2, 0);
        let t = Instant::now();
        r.stop_routing();
        stop_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        if cursors::is_hidden() || r.is_active() {
            restore_failures += 1;
        }
    }
    let p = |v: &mut Vec<f64>, q: f64| {
        v.sort_by(|a, b| a.total_cmp(b));
        v[((v.len() - 1) as f64 * q) as usize]
    };
    let (s50, s99, t50, t99) = (
        p(&mut start_ms, 0.5),
        p(&mut start_ms, 0.99),
        p(&mut stop_ms, 0.5),
        p(&mut stop_ms, 0.99),
    );
    let (none_held, held) = nothing_held();
    c.check(
        &format!("{cycles} start/stop cycles restore the cursor every time"),
        restore_failures == 0 && none_held,
        format!("failures {restore_failures}, start p50 {s50:.1} ms p99 {s99:.1} ms, stop p50 {t50:.1} ms p99 {t99:.1} ms {held}"),
    );
    extra["StartStop"] = json!({ "Cycles": cycles, "Failures": restore_failures,
        "StartP50Ms": s50, "StartP99Ms": s99, "StopP50Ms": t50, "StopP99Ms": t99 });
    r.start_routing();
    c.check(
        "routing restarts after cycles",
        r.mouse_routing_active() && r.keyboard_routing_active(),
        "",
    );

    // ---- 7. display change: a pointer left on a monitor that disappeared is pulled back on screen
    let vs = virtual_screen();
    r.place_user("u4", vs.right as f64 + 4000.0, vs.bottom as f64 + 4000.0);
    // SAFETY: notification-only message to our own router window.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(
            h(r.router_hwnd()),
            WM_DISPLAYCHANGE,
            32,
            0,
        )
    };
    ms(1500);
    rel(4, -1, 0);
    ms(150);
    let s = host.snap("u4");
    let on_screen = s.as_ref().is_some_and(|s| {
        s.x >= vs.left as f64
            && s.x < vs.right as f64
            && s.y >= vs.top as f64
            && s.y < vs.bottom as f64
    });
    c.check(
        "pointer off a removed monitor is clamped back on screen",
        on_screen && r.mouse_routing_active(),
        s.map(|s| format!("u4 at ({:.0},{:.0}), screen {vs:?}", s.x, s.y))
            .unwrap_or_default(),
    );

    // ---- 8. soak
    soak(c, host, &wins, &edits, extra, minutes);
}

fn churn_windows(stop: &AtomicBool, made: &AtomicU64, at: (i32, i32)) {
    let cls = wide("STATIC");
    let title = wide("KM-Stress-Churn");
    while !stop.load(Relaxed) {
        // SAFETY: windows created and destroyed on this thread; messages pumped below.
        unsafe {
            let w = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                cls.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                at.0,
                at.1,
                120,
                80,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !w.is_null() {
                DestroyWindow(w);
                made.fetch_add(1, Relaxed);
            }
        }
    }
}

fn soak(
    c: &mut Checks,
    host: &Host,
    wins: &[isize],
    edits: &[isize],
    extra: &mut Value,
    minutes: f64,
) {
    let r = host.r();
    let start = Instant::now();
    let total = minutes * 60.0;
    let every = (total / 30.0).clamp(2.0, 30.0);
    let mut samples = vec![sample(&start)];
    let mut next = every;
    let mut keys = 0u64;
    let mut lost = 0u64;
    let mut k = 0u64;
    for (i, &w) in wins.iter().enumerate().take(2) {
        let rc = rect(w);
        move_to(i as u32 + 1, rc.cx(), rc.cy());
        click(i as u32 + 1);
        ms(150);
    }
    let base_cpu = r.stats().router_thread_cpu_ms;
    while start.elapsed().as_secs_f64() < total {
        // ~500 Hz moves for 2 users plus moderate typing; clear the targets every 200 characters.
        for _ in 0..10 {
            rel(1, if k % 40 < 20 { 2 } else { -2 }, 0);
            rel(2, 0, if k % 40 < 20 { 2 } else { -2 });
            k += 1;
            ms(2);
        }
        type_str(1, "s");
        type_str(2, "t");
        keys += 2;
        if keys % 400 == 0 {
            ms(200);
            let (a, b) = (text(edits[0]).len(), text(edits[1]).len());
            lost += (200usize.saturating_sub(a) + 200usize.saturating_sub(b)) as u64;
            set_text(edits[0], "");
            set_text(edits[1], "");
        }
        if start.elapsed().as_secs_f64() >= next {
            samples.push(sample(&start));
            next += every;
            if !r.mouse_routing_active() || !r.keyboard_routing_active() {
                break;
            }
        }
    }
    samples.push(sample(&start));
    let first = samples[1.min(samples.len() - 1)];
    let last = *samples.last().unwrap();
    let secs = last.t_s.max(1.0);
    let router_cpu = (r.stats().router_thread_cpu_ms - base_cpu) / (secs * 1000.0) * 100.0;
    let proc_cpu = (last.cpu_ms - samples[0].cpu_ms) / (secs * 1000.0) * 100.0;
    let grow_mb = last.private_mb - first.private_mb;
    let grow_handles = last.handles as i64 - first.handles as i64;
    let grow_gdi = last.gdi as i64 - first.gdi as i64;
    let grow_user = last.user as i64 - first.user as i64;
    c.check(
        &format!("soak {:.1} min: routing stayed active", secs / 60.0),
        r.mouse_routing_active() && r.keyboard_routing_active(),
        r.stats().last_fail_open.unwrap_or_default(),
    );
    c.check(
        "soak: no keys lost",
        lost == 0,
        format!("{keys} keys typed, {lost} missing"),
    );
    c.check(
        "soak: no memory/handle/GDI/USER growth",
        grow_mb < 8.0 && grow_handles < 50 && grow_gdi < 20 && grow_user < 20,
        format!("private {grow_mb:+.1} MB, handles {grow_handles:+}, GDI {grow_gdi:+}, USER {grow_user:+}; router thread CPU {router_cpu:.1}% of a core, process {proc_cpu:.1}%"),
    );
    extra["Soak"] = json!({
        "Minutes": (secs / 60.0 * 10.0).round() / 10.0, "KeysTyped": keys, "KeysMissing": lost,
        "PointerMovesPerUser": k, "RouterThreadCpuPercentOfOneCore": (router_cpu * 10.0).round() / 10.0,
        "ProcessCpuPercentOfOneCore": (proc_cpu * 10.0).round() / 10.0,
        "Growth": { "PrivateMB": grow_mb, "Handles": grow_handles, "GdiObjects": grow_gdi, "UserObjects": grow_user },
        "Samples": samples.iter().map(sample_json).collect::<Vec<_>>(),
    });
}
