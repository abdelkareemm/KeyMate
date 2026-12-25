//! Functional E2E: the 54 checks of tests/KeyMate.RouterE2E/Program.cs, same order and names.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use keymate_win32::cursors;
use keymate_win32::desktop::{monitors, RectI};
use keymate_win32::router::{ClaimedWindow, RouterOptions, WindowAccess};

use crate::inp::*;
use crate::{exe_dir, owners, spawn_target, Checks, Host};

pub fn run(json: Option<&str>) -> i32 {
    let mut c = Checks::default();
    let mut procs = vec![
        spawn_target("KM-E2E-Alice", 100, 100),
        spawn_target("KM-E2E-Bob", 700, 100),
    ];
    let own = owners(&[("virtual-1", "alice"), ("virtual-2", "bob")]);
    let opts = RouterOptions {
        virtual_test_devices: true,
        hide_system_cursor: true,
        ..RouterOptions::default()
    };
    let saved_clip = clipboard::get();
    let host = match Host::new(own.clone(), opts) {
        Ok(h) => h,
        Err(e) => {
            c.check("router started", false, e);
            for p in procs.iter_mut().flatten() {
                let _ = p.kill();
            }
            return c.report(json, serde_json::Value::Null);
        }
    };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        body(&mut c, &host, &own, &mut procs)
    }));
    if let Err(e) = r {
        let msg = e
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
        c.check("exception", false, msg.unwrap_or_default());
    }
    host.r().stop_routing();
    ms(100);
    c.check("cursor restored after stop", !cursors::is_hidden(), "");
    c.check(
        "no keys or buttons left pressed",
        [1, 2, 4, 0x10, 0x11, 0x12, 0x5B]
            .iter()
            .all(|&k| !async_down(k)),
        "",
    );
    let stats = host.r().stats();
    drop(host);
    for p in procs.iter_mut().flatten() {
        let _ = p.kill();
    }
    if let Some(s) = saved_clip {
        clipboard::set(&s);
    }
    c.report(
        json,
        serde_json::json!({ "FinalStats": format!("{stats:?}") }),
    )
}

fn body(
    c: &mut Checks,
    host: &Host,
    own: &crate::Owners,
    procs: &mut Vec<Option<std::process::Child>>,
) {
    let r = host.r();
    let (wa, wb) = (wait_window("KM-E2E-Alice"), wait_window("KM-E2E-Bob"));
    c.check("target windows started", wa != 0 && wb != 0, "");
    let (ea, eb) = (first_child(wa, None), first_child(wb, None));
    r.start_routing();
    c.check(
        "router active with mouse+keyboard routing",
        r.mouse_routing_active() && r.keyboard_routing_active(),
        r.stats().last_fail_open.unwrap_or_default(),
    );
    c.check(
        "system cursor hidden while routing",
        cursors::is_hidden(),
        "",
    );
    let (ra, rb) = (rect(wa), rect(wb));
    let (ax, ay, bx, by) = (ra.cx(), ra.cy(), rb.cx(), rb.cy());
    move_to(1, ax, ay);
    click(1);
    ms(250);
    move_to(2, bx, by);
    click(2);
    ms(300);
    let alice = host.snap("alice");
    let bob = host.snap("bob");
    let (al, bo) = (
        alice.clone().unwrap_or_else(empty_snap),
        bob.clone().unwrap_or_else(empty_snap),
    );
    c.check(
        "independent pointer positions",
        (al.x - ax).abs() < 3.0 && (bo.x - bx).abs() < 3.0,
        format!(
            "alice=({:.0},{:.0}) bob=({:.0},{:.0})",
            al.x, al.y, bo.x, bo.y
        ),
    );
    c.check(
        "alice keyboard target is her window",
        root(al.keyboard_target) == wa,
        al.target_title.to_string(),
    );
    c.check(
        "bob keyboard target is his window",
        root(bo.keyboard_target) == wb,
        bo.target_title.to_string(),
    );
    c.check(
        "bob's click made his window foreground",
        foreground() == wb,
        "",
    );

    // Simultaneous typing: interleave keystrokes from both keyboards.
    let (ta, mut tb) = ("hello alice".to_string(), "hi bob".to_string());
    let (av, bv): (Vec<char>, Vec<char>) = (ta.chars().collect(), tb.chars().collect());
    for i in 0..av.len().max(bv.len()) {
        if i < av.len() {
            type_char(1, av[i], false);
        }
        if i < bv.len() {
            type_char(2, bv[i], false);
        }
    }
    type_char(1, 'X', true);
    ms(500);
    c.check(
        "alice typed into background window",
        text(ea) == ta.clone() + "X",
        format!("'{}'", text(ea)),
    );
    c.check(
        "bob typed natively into foreground window",
        text(eb) == tb,
        format!("'{}'", text(eb)),
    );
    c.check(
        "foreground unchanged by background typing",
        foreground() == wb,
        "",
    );
    // Bob drags (button held) while Alice clicks: Alice's click must not break Bob's drag.
    down(2);
    move_to(2, bx + 40.0, by + 10.0);
    click(1);
    ms(150);
    let s2 = host.snap("bob").unwrap_or_else(empty_snap);
    c.check(
        "bob holds system pointer during his drag",
        s2.holds_system_pointer && s2.buttons == 1,
        "",
    );
    up(2);
    ms(150);
    let st = r.stats();
    c.check(
        "background click delivered during drag",
        st.background_clicks >= 1,
        format!("bg={}", st.background_clicks),
    );

    // ---- background editing keys (posted WM_KEYDOWN): End, Backspace, arrows, Enter
    tap(1, 0x23);
    tap(1, 0x08);
    for _ in 0..5 {
        tap(1, 0x25);
    }
    type_char(1, '_', false);
    tap(1, 0x23);
    tap(1, 0x0D);
    type_char(1, 'z', false);
    ms(400);
    let mut expect_a = "hello _alice\r\nz".to_string();
    c.check(
        "background Backspace/arrows/End/Enter",
        text(ea) == expect_a,
        format!("'{}'", esc(&text(ea))),
    );
    c.check(
        "foreground unchanged by background editing keys",
        foreground() == wb,
        "",
    );

    // ---- key auto-repeat in background
    key(1, 0x52, false);
    key(1, 0x52, false);
    key(1, 0x52, false);
    key(1, 0x52, true);
    ms(300);
    expect_a += "rrr";
    c.check(
        "background key auto-repeat",
        text(ea) == expect_a,
        format!("'{}'", esc(&text(ea))),
    );

    // ---- background Ctrl+A / Ctrl+C / Ctrl+V (coordinated shared control)
    let coord0 = r.stats().keys_coordinated;
    chord(1, 0xA2, 0x41);
    chord(1, 0xA2, 0x43);
    tap(1, 0x23);
    chord(1, 0xA2, 0x56);
    let mut fg_back = wait_until(2000, || foreground() == wb);
    ms(200);
    let clip = clipboard::get();
    c.check(
        "background Ctrl+A/Ctrl+C/Ctrl+V edits only alice's window",
        text(ea) == expect_a.repeat(2) && text(eb) == tb,
        format!("'{}' bob='{}'", esc(&text(ea)), text(eb)),
    );
    c.check(
        "background Ctrl+C copied alice's selection",
        clip.as_deref() == Some(expect_a.as_str()),
        format!("'{}'", esc(clip.as_deref().unwrap_or(""))),
    );
    c.check(
        "foreground returned to bob after coordinated shortcuts",
        fg_back,
        "",
    );
    let coord = r.stats().keys_coordinated - coord0;
    c.check(
        "shortcuts used coordinated delivery",
        coord >= 6,
        format!("coordinated={coord}"),
    );
    expect_a = expect_a.repeat(2);

    // ---- background Shift+Left selection (coordinated) then typed replacement (posted, ordered)
    key(1, 0xA0, false);
    tap(1, 0x25);
    tap(1, 0x25);
    key(1, 0xA0, true);
    type_char(1, 'Q', true);
    fg_back = wait_until(2000, || foreground() == wb);
    ms(200);
    expect_a = expect_a[..expect_a.len() - 2].to_string() + "Q";
    let tail: String = {
        let t = text(ea);
        let v: Vec<char> = t.chars().collect();
        v[v.len().saturating_sub(12)..].iter().collect()
    };
    c.check(
        "background Shift+arrow selection + replacement in order",
        text(ea) == expect_a,
        format!("'{}'", esc(&tail)),
    );
    c.check(
        "foreground returned to bob after shift-selection",
        fg_back,
        "",
    );

    // ---- foreground user's text keys while a background user holds Shift (modifier isolation)
    let sel_before = get_sel(eb);
    let text_before = text(eb);
    key(1, 0xA0, false);
    type_char(2, 'k', false);
    key(1, 0xA0, true);
    ms(200);
    c.check(
        "foreground typing unaffected by background user's held Shift",
        text(eb) == tb.clone() + "k",
        format!(
            "'{}' (before '{}' sel {}-{}, fg bob={})",
            text(eb),
            text_before,
            sel_before.0,
            sel_before.1,
            foreground() == wb
        ),
    );
    tb += "k";

    // ---- wheel by a background user (system pointer hover lease, injected wheel)
    let lines: Vec<String> = (1..=80).map(|i| format!("line {i}")).collect();
    set_text(ea, &lines.join("\r\n"));
    send_msg(ea, 0xB1, 0, 0);
    send_msg(ea, 0xB7, 0, 0);
    ms(100);
    let top0 = send_msg(ea, 0xCE, 0, 0);
    move_to(1, ax, ay + 20.0);
    wheel(1, -120);
    wheel(1, -120);
    wheel(1, -120);
    ms(300);
    let top1 = send_msg(ea, 0xCE, 0, 0);
    c.check(
        "background user's wheel scrolls her window",
        top1 > top0,
        format!("first visible line {top0}->{top1}"),
    );
    c.check(
        "foreground unchanged by background wheel",
        foreground() == wb,
        "",
    );
    // ---- wheel while another user drags (posted WM_MOUSEWHEEL to the window under her pointer)
    move_to(2, bx, by);
    down(2);
    move_to(2, bx + 10.0, by + 5.0);
    wheel(1, -120);
    wheel(1, -120);
    ms(300);
    let top2 = send_msg(ea, 0xCE, 0, 0);
    let bob_drag = host.snap("bob").unwrap_or_else(empty_snap);
    up(2);
    ms(150);
    c.check(
        "background wheel during another user's drag (posted)",
        top2 > top1 && bob_drag.holds_system_pointer,
        format!("first visible line {top1}->{top2}"),
    );

    // ---- simultaneous drags
    let blines: Vec<String> = (1..=8).map(|i| format!("bob text line {i}")).collect();
    set_text(eb, &blines.join("\r\n"));
    send_msg(ea, 0xB1, 0, 0);
    send_msg(ea, 0xB7, 0, 0);
    let (rea, reb) = (rect(ea), rect(eb));
    let bg0 = r.stats().background_clicks;
    move_to(2, (reb.l + 12) as f64, (reb.t + 12) as f64);
    down(2);
    move_to(1, (rea.l + 12) as f64, (rea.t + 12) as f64);
    down(1);
    for i in 1..=6 {
        move_to(
            2,
            (reb.l + 12 + i * 30) as f64,
            (reb.t + 12 + i * 12) as f64,
        );
        move_to(
            1,
            (rea.l + 12 + i * 30) as f64,
            (rea.t + 12 + i * 12) as f64,
        );
    }
    let da = host.snap("alice").unwrap_or_else(empty_snap);
    let db = host.snap("bob").unwrap_or_else(empty_snap);
    up(1);
    up(2);
    ms(250);
    let ((sa0, sa1), (sb0, sb1)) = (get_sel(ea), get_sel(eb));
    c.check(
        "simultaneous drags: both users hold a button",
        da.buttons == 1 && db.buttons == 1 && db.holds_system_pointer && !da.holds_system_pointer,
        "",
    );
    c.check(
        "simultaneous drags: bob selected text (system pointer)",
        sb1 > sb0,
        format!("sel {sb0}-{sb1}"),
    );
    c.check(
        "simultaneous drags: alice selected text (posted drag)",
        sa1 > sa0 && r.stats().background_clicks > bg0,
        format!("sel {sa0}-{sa1}"),
    );
    c.check(
        "no buttons held after simultaneous drags",
        !async_down(1) && buttons(host, "alice") == 0 && buttons(host, "bob") == 0,
        "",
    );

    // ---- background double-click: alice's quick second click (posted, during bob's drag) selects a word
    set_text(ea, "alpha beta gamma");
    send_msg(ea, 0xB1, 0, 0);
    let reb = rect(eb);
    move_to(2, (reb.l + 12) as f64, (reb.t + 12) as f64);
    down(2);
    let (wx, wy) = char_pos(ea, 7);
    move_to(1, wx, wy);
    down(1);
    up(1);
    ms(40);
    down(1);
    up(1);
    ms(200);
    up(2);
    ms(150);
    let (d0, d1) = get_sel(ea);
    c.check(
        "background double-click selects a word",
        d0 == 6 && (d1 == 10 || d1 == 11),
        format!("sel {d0}-{d1}"),
    );

    // ---- device disconnect: release_user releases keys and buttons held on the user's behalf
    move_to(2, bx, by);
    click(2);
    ms(150);
    set_text(ea, "");
    set_text(eb, "");
    key(2, 0xA0, false);
    down(2);
    move_to(1, ax, ay);
    click(1);
    key(1, 0x4B, false);
    down(1);
    ms(200);
    let held_before = async_down(0xA0) && async_down(1);
    r.release_user("bob");
    r.release_user("alice");
    ms(150);
    c.check(
        "background key typed with own modifier state while other user holds Shift",
        text(ea) == "k",
        format!("'{}'", text(ea)),
    );
    c.check(
        "disconnect release: Shift and button released",
        held_before && !async_down(0xA0) && !async_down(0x10) && !async_down(1),
        format!("heldBefore={held_before}"),
    );
    c.check(
        "disconnect release: router holds no buttons",
        buttons(host, "alice") == 0 && buttons(host, "bob") == 0,
        "",
    );
    key(1, 0x4B, true);
    key(2, 0xA0, true);
    up(1);
    up(2);
    ms(100);

    // ---- stop while keys/buttons are held leaves nothing stuck; restart works
    move_to(2, bx, by);
    key(2, 0xA2, false);
    down(2);
    move_to(1, ax, ay);
    key(1, 0x4D, false);
    ms(150);
    let held2 = async_down(0xA2) && async_down(1);
    r.stop_routing();
    ms(100);
    c.check(
        "stop while held: no keys/buttons stuck, cursor restored",
        held2 && !async_down(0x11) && !async_down(1) && !cursors::is_hidden(),
        format!("heldBefore={held2}"),
    );
    key(1, 0x4D, true);
    key(2, 0xA2, true);
    up(2);
    r.start_routing();
    c.check(
        "router restarts after stop",
        r.mouse_routing_active() && r.keyboard_routing_active() && cursors::is_hidden(),
        "",
    );

    // ---- hook fail-open: router thread stalls → keys delivered natively after the hook timeout, exactly once
    set_text(ea, "");
    set_text(eb, "");
    move_to(2, bx, by);
    click(2);
    move_to(1, ax, ay);
    click(1);
    move_to(2, bx, by);
    click(2);
    ms(300);
    let before = r.stats();
    let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
    r.run_on_input_thread(move || {
        let _ = tx.send(());
        std::thread::sleep(Duration::from_millis(1500)); // no message pumping
    });
    let _ = rx.recv_timeout(Duration::from_secs(2));
    ms(20);
    let t = Instant::now();
    type_char(2, 'o', false);
    type_char(2, 'k', false);
    type_char(1, 'q', false);
    let stall_type_ms = t.elapsed().as_millis();
    ms(2000);
    let stalled = text(eb);
    type_char(1, 'w', false);
    type_char(2, 'y', false);
    ms(300);
    let after = r.stats();
    c.check(
        "fail-open: keys delivered natively while router is unresponsive (exactly once)",
        stalled == "okq",
        format!("'{stalled}' typing took {stall_type_ms} ms"),
    );
    c.check(
        "fail-open: hook timeouts counted",
        after.hook_timeouts > before.hook_timeouts,
        format!(
            "timeouts +{} stale +{}",
            after.hook_timeouts - before.hook_timeouts,
            after.stale_queries - before.stale_queries
        ),
    );
    c.check(
        "fail-open: routing resumes after stall",
        text(ea) == "w" && text(eb) == "okqy",
        format!("alice='{}' bob='{}'", text(ea), text(eb)),
    );

    // ---- 32-bit target: keys arriving while a 32-bit app is foreground go through KeyMate.Hook32Host
    let t32 = exe_dir().join("KeyMate.TestTarget32.exe");
    if t32.exists() {
        procs.push(
            std::process::Command::new(&t32)
                .args(["target", "KM-E2E-Bob32", "1250", "100"])
                .spawn()
                .ok(),
        );
        let w32 = wait_window("KM-E2E-Bob32");
        let e32 = first_child(w32, Some("Edit"));
        let r32 = rect(w32);
        set_text(ea, "");
        let t0 = r.stats().hook_timeouts;
        move_to(2, r32.cx(), r32.cy());
        click(2);
        ms(300);
        c.check(
            "32-bit target is foreground (bob)",
            foreground() == w32 && r.stats().hook32,
            "",
        );
        type_str(2, "abc");
        type_str(1, "def");
        ms(400);
        c.check(
            "32-bit foreground: bob native, alice routed by Hook32Host",
            text(e32) == "abc" && text(ea) == "def",
            format!("bob32='{}' alice='{}'", text(e32), text(ea)),
        );
        move_to(1, ax, ay);
        click(1);
        ms(300);
        type_str(2, "gh");
        type_str(1, "ij");
        ms(400);
        c.check(
            "background typing into 32-bit window (posted)",
            text(e32) == "abcgh" && text(ea) == "defij",
            format!("bob32='{}' alice='{}'", text(e32), text(ea)),
        );
        c.check(
            "no hook timeouts with 32-bit hook",
            r.stats().hook_timeouts == t0,
            "",
        );
    } else {
        c.check(
            "32-bit test target present",
            false,
            format!(
                "{} missing (run crates/keymate-hook/stage.ps1)",
                t32.display()
            ),
        );
    }

    // ---- pointer-only (presentation) user
    move_to(2, bx, by);
    click(2);
    ms(150);
    let mut o = r.options();
    o.pointer_only_users = HashSet::from([Arc::<str>::from("alice")]);
    r.configure(o);
    let sys_before = cursor();
    let (inj0, bgc0) = (r.stats().injected_mouse, r.stats().background_clicks);
    move_to(1, ax, ay);
    down(1);
    ms(80);
    let po = host.snap("alice").unwrap_or_else(empty_snap);
    up(1);
    wheel(1, -120);
    ms(150);
    let sys_after = cursor();
    c.check(
        "pointer-only user: buttons reported, pointer moves",
        po.buttons == 1 && !po.holds_system_pointer && (po.x - ax).abs() < 3.0,
        format!("buttons={} at ({:.0},{:.0})", po.buttons, po.x, po.y),
    );
    c.check(
        "pointer-only user's click/wheel never reach apps",
        foreground() == wb
            && r.stats().injected_mouse == inj0
            && r.stats().background_clicks == bgc0
            && sys_after == sys_before
            && buttons(host, "alice") == 0,
        format!("system pointer {sys_before:?}->{sys_after:?}"),
    );
    let mut o = r.options();
    o.pointer_only_users.clear();
    r.configure(o);

    // ---- claimed windows
    set_text(ea, "");
    set_text(eb, "");
    let claimed_top = wa;
    let mut o = r.options();
    o.claimed_window = Some(Arc::new(move |h| h == claimed_top) as ClaimedWindow);
    r.configure(o);
    let c0 = r.stats();
    type_char(1, 'm', false);
    type_char(1, 'n', false);
    type_char(2, 'o', false);
    move_to(2, bx, by);
    down(2);
    move_to(1, ax, ay);
    click(1);
    wheel(1, -120);
    up(2);
    ms(250);
    let c1 = r.stats();
    c.check(
        "claimed window: background keys and posted clicks are not delivered",
        text(ea).is_empty()
            && c1.keys_claimed - c0.keys_claimed >= 2
            && c1.mouse_claimed - c0.mouse_claimed >= 2
            && c1.background_clicks == c0.background_clicks,
        format!(
            "alice='{}' keys +{} mouse +{}",
            text(ea),
            c1.keys_claimed - c0.keys_claimed,
            c1.mouse_claimed - c0.mouse_claimed
        ),
    );
    c.check(
        "claimed window: foreground user's native typing unaffected",
        text(eb) == "o",
        format!("bob='{}'", text(eb)),
    );
    let mut o = r.options();
    o.claimed_window =
        Some(Arc::new(|_h: isize| -> bool { panic!("faulty predicate") }) as ClaimedWindow);
    r.configure(o);
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {})); // the predicate panics on the input thread by design: keep output clean
    type_char(1, 'p', false);
    ms(200);
    std::panic::set_hook(prev_hook);
    c.check(
        "claimed window: a throwing predicate fails open (key delivered)",
        text(ea) == "p",
        format!("alice='{}'", text(ea)),
    );
    let mut o = r.options();
    o.claimed_window = None;
    r.configure(o);
    set_text(ea, "");
    set_text(eb, "");

    // ---- optional window ownership (WindowAccess)
    let owned_top = wa;
    let mut o = r.options();
    o.window_access =
        Some(Arc::new(move |u: &str, h: isize| !(u == "alice" && h == owned_top)) as WindowAccess);
    r.configure(o);
    let d0 = r.stats();
    type_char(1, 'q', false);
    type_char(2, 'r', false);
    move_to(1, ax, ay);
    click(1);
    wheel(1, -120);
    ms(250);
    let d1 = r.stats();
    c.check(
        "window ownership: refused user's keys, clicks and wheel are held back",
        text(ea).is_empty()
            && d1.keys_denied - d0.keys_denied >= 1
            && d1.mouse_denied - d0.mouse_denied >= 2,
        format!(
            "alice='{}' keys +{} mouse +{}",
            text(ea),
            d1.keys_denied - d0.keys_denied,
            d1.mouse_denied - d0.mouse_denied
        ),
    );
    c.check(
        "window ownership: the allowed user keeps typing",
        text(eb) == "r",
        format!("bob='{}'", text(eb)),
    );
    let mut o = r.options();
    o.window_access = Some(
        Arc::new(|_u: &str, _h: isize| -> bool { panic!("faulty access check") }) as WindowAccess,
    );
    r.configure(o);
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    type_char(1, 's', false);
    ms(200);
    std::panic::set_hook(prev_hook);
    c.check(
        "window ownership: a panicking check fails open",
        text(ea) == "s",
        format!("alice='{}'", text(ea)),
    );
    let mut o = r.options();
    o.window_access = None;
    r.configure(o);
    set_text(ea, "");
    set_text(eb, "");

    // ---- per-user confinement
    r.set_user_bounds("alice", Some(RectI::new(ra.l, ra.t, ra.r, ra.b)));
    move_to(1, (ra.r + 600) as f64, (ra.b + 400) as f64);
    let conf = host.snap("alice").unwrap_or_else(empty_snap);
    r.set_user_bounds("alice", None);
    move_to(1, (ra.r + 300) as f64, (ra.b + 200) as f64);
    let free = host.snap("alice").unwrap_or_else(empty_snap);
    c.check(
        "SetUserBounds confines the user's pointer; null releases it",
        conf.x <= (ra.r - 1) as f64
            && conf.y <= (ra.b - 1) as f64
            && conf.x >= ra.l as f64
            && free.x > ra.r as f64,
        format!(
            "confined=({:.0},{:.0}) free=({:.0},{:.0})",
            conf.x, conf.y, free.x, free.y
        ),
    );

    // ---- live device reassignment
    move_to(2, bx, by);
    click(2);
    ms(100);
    key(2, 0xA0, false);
    down(2);
    ms(100);
    let held_r = async_down(0xA0) && async_down(1);
    set_owner(own, "virtual-2", "carol");
    r.refresh_owners();
    ms(100);
    let released_r = !async_down(0x10) && !async_down(1) && buttons(host, "bob") == 0;
    key(2, 0xA0, true);
    up(2);
    move_to(2, bx + 30.0, by + 30.0);
    let carol = host.snap("carol");
    c.check(
        "RefreshOwners releases previous owner's held keys/buttons",
        held_r && released_r,
        format!("heldBefore={held_r}"),
    );
    let cx = carol.as_ref().map_or(f64::NAN, |s| s.x);
    c.check(
        "reassigned device drives the new owner's pointer without restart",
        carol.is_some() && (cx - (bx + 30.0)).abs() < 3.0,
        format!(
            "carol=({:.0},{:.0})",
            cx,
            carol.as_ref().map_or(f64::NAN, |s| s.y)
        ),
    );
    set_owner(own, "virtual-2", "bob");
    move_to(2, bx, by);
    down(2);
    ms(80);
    set_owner(own, "virtual-2", "carol");
    move_to(2, bx + 5.0, by + 5.0);
    ms(80);
    c.check(
        "per-packet reassignment releases the previous owner's button",
        !async_down(1) && buttons(host, "bob") == 0,
        "",
    );
    up(2);
    set_owner(own, "virtual-2", "bob");
    move_to(2, bx, by);

    // ---- per-user clipboards: each user pastes their own copy
    let mut o = r.options();
    o.per_user_clipboard = true;
    r.configure(o.clone());
    c.check(
        "per-user clipboard broker running",
        r.clipboard().is_some(),
        r.stats().last_fail_open.unwrap_or_default(),
    );
    move_to(1, ax, ay);
    click(1);
    ms(250);
    move_to(2, bx, by);
    click(2);
    ms(300);
    set_text(ea, "alice-clip");
    set_text(eb, "bob-clip");
    chord(1, 0xA2, 0x41);
    chord(1, 0xA2, 0x43);
    wait_until(2000, || foreground() == wb);
    ms(200);
    chord(2, 0xA2, 0x41);
    chord(2, 0xA2, 0x43);
    ms(200);
    let slots = r.clipboard().map(|b| b.slots()).unwrap_or_default();
    c.check(
        "copies attributed to alice and bob",
        slots.iter().any(|s| &*s.user_id == "alice") && slots.iter().any(|s| &*s.user_id == "bob"),
        format!("{slots:?}"),
    );
    set_text(ea, "");
    set_text(eb, "");
    chord(1, 0xA2, 0x56);
    wait_until(2000, || foreground() == wb);
    ms(200);
    chord(2, 0xA2, 0x56);
    ms(300);
    c.check(
        "alice pastes her own copy",
        text(ea) == "alice-clip",
        format!("'{}'", esc(&text(ea))),
    );
    c.check(
        "bob pastes his own copy",
        text(eb) == "bob-clip",
        format!("'{}'", esc(&text(eb))),
    );
    c.check(
        "clipboard swaps counted",
        r.clipboard().is_some_and(|b| b.stats().swaps >= 2),
        format!("{:?}", r.clipboard().map(|b| b.stats())),
    );
    o.per_user_clipboard = false;
    r.configure(o);
    c.check(
        "per-user clipboard stops when disabled",
        r.clipboard().is_none(),
        "",
    );

    // ---- unassigned device and monitor clamping
    rel(3, 5, 5);
    ms(100);
    c.check(
        "unassigned device gets the shared 'unassigned' pointer",
        host.snap("unassigned").is_some(),
        "",
    );
    let (cx, cy) = r.clamp_to_monitors(-1e6, -1e6);
    c.check(
        "pointer clamped onto a monitor",
        monitors()
            .iter()
            .any(|m| m.bounds.contains(cx as i32, cy as i32)),
        format!("({cx},{cy})"),
    );
    println!("  stats: {:?}", r.stats());
}

fn set_owner(own: &crate::Owners, dev: &str, user: &str) {
    if let Ok(mut m) = own.lock() {
        m.insert(dev.into(), Arc::from(user));
    }
}

fn buttons(host: &Host, user: &str) -> u32 {
    host.snap(user).map_or(0, |s| s.buttons)
}

fn empty_snap() -> keymate_win32::router::PointerSnapshot {
    keymate_win32::router::PointerSnapshot {
        user_id: Arc::from(""),
        x: f64::NAN,
        y: f64::NAN,
        buttons: 0,
        holds_system_pointer: false,
        pointer_only: false,
        keyboard_target: 0,
        target_title: Arc::from(""),
        last_activity_ms: 0,
    }
}
