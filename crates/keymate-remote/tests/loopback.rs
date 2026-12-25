//! Host ↔ client over 127.0.0.1 with a recording seat (no real input is injected).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keymate_remote::client::{self, ClientEvent};
use keymate_remote::host::{Host, HostConfig, HostEvent, SeatInput, SeatSink};
use keymate_remote::proto::{Button, Input, Permission};

type Log = Arc<Mutex<Vec<String>>>;

struct Recorder {
    log: Log,
}

impl SeatSink for Recorder {
    fn apply(&mut self, input: &SeatInput) -> Result<(), String> {
        self.log.lock().unwrap().push(format!("{input:?}"));
        Ok(())
    }
    fn color(&self) -> Option<String> {
        Some("#E5484D".into())
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.log.lock().unwrap().push("seat removed".into());
    }
}

fn host() -> (Host, Log) {
    let log: Log = Arc::default();
    let l2 = log.clone();
    let cfg = HostConfig {
        port: 0,
        bind: std::net::Ipv4Addr::LOCALHOST.into(),
        max_width: 480,
        fps: 30,
        approval_timeout: Duration::from_secs(10),
        ..HostConfig::default()
    };
    let h = Host::start(
        cfg,
        Arc::new(move |name: &str| {
            l2.lock().unwrap().push(format!("seat for {name}"));
            Ok(Box::new(Recorder { log: l2.clone() }) as Box<dyn SeatSink>)
        }),
    )
    .unwrap();
    (h, log)
}

fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn next_event(c: &client::Connection, mut pred: impl FnMut(&ClientEvent) -> bool) -> ClientEvent {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let ev = c.events.recv_timeout(left).expect("event");
        if pred(&ev) {
            return ev;
        }
    }
}

#[test]
fn full_session_with_approval_frames_input_permission_and_kick() {
    let (h, log) = host();
    let inv = h.invite(Permission::FullInput);
    let addr = format!("127.0.0.1:{}", h.port());
    let c = client::connect(&addr, &inv.code, "Sam", Duration::from_secs(5)).unwrap();
    assert!(matches!(next_event(&c, |_| true), ClientEvent::Waiting));
    let p = wait("pending", || h.pending().into_iter().next());
    assert_eq!(p.name, "Sam");
    assert_eq!(p.permission, Permission::FullInput);
    assert!(h.current_invite().is_none(), "the code is single-use");
    h.approve(p.id, Permission::FullInput);
    match next_event(&c, |e| matches!(e, ClientEvent::Welcome { .. })) {
        ClientEvent::Welcome {
            permission, color, ..
        } => {
            assert_eq!(permission, Permission::FullInput);
            assert_eq!(color.as_deref(), Some("#E5484D"));
        }
        _ => unreachable!(),
    }
    // frames arrive and decode
    if let ClientEvent::Frame {
        width,
        height,
        rgba,
        ..
    } = next_event(&c, |e| matches!(e, ClientEvent::Frame { .. }))
    {
        assert!(width > 0 && width <= 480);
        assert_eq!(rgba.len(), width * height * 4);
    }
    // several frames (flow control acks keep the stream going)
    for _ in 0..3 {
        next_event(&c, |e| matches!(e, ClientEvent::Frame { .. }));
    }
    c.input.send(Input::Move { x: 0.0, y: 0.0 }).unwrap();
    c.input
        .send(Input::Button {
            button: Button::Left,
            down: true,
        })
        .unwrap();
    c.input
        .send(Input::Key {
            vk: 0x41,
            down: true,
        })
        .unwrap();
    c.input.send(Input::Text { text: "hi".into() }).unwrap();
    c.input
        .send(Input::Key {
            vk: 0x5B,
            down: true,
        })
        .unwrap(); // Win key: blocked
    wait("input", || {
        let l = log.lock().unwrap();
        l.iter().any(|e| e.contains("Text(\"hi\")")).then_some(())
    });
    {
        let l = log.lock().unwrap();
        assert!(l.iter().any(|e| e == "seat for Sam"));
        assert!(l.iter().any(|e| e.starts_with("Move")));
        assert!(
            !l.iter().any(|e| e.contains("vk: 91")),
            "Win key must be blocked: {l:?}"
        );
    }
    let s = wait("session", || h.sessions().into_iter().next());
    assert!(s.has_seat && s.frames_sent > 0);
    // lowering to pointer-only releases the held key but keeps the button
    h.set_permission(s.id, Permission::PointerOnly);
    assert!(matches!(
        next_event(&c, |e| matches!(e, ClientEvent::Permission(_))),
        ClientEvent::Permission(Permission::PointerOnly)
    ));
    wait("key released", || {
        let l = log.lock().unwrap();
        l.iter()
            .any(|e| e.contains("Key { vk: 65, down: false }"))
            .then_some(())
    });
    c.input
        .send(Input::Text {
            text: "dropped".into(),
        })
        .unwrap();
    // view only removes the seat (and releases the button)
    h.set_permission(s.id, Permission::ViewOnly);
    wait("seat removed", || {
        let l = log.lock().unwrap();
        l.iter().any(|e| e == "seat removed").then_some(())
    });
    {
        let l = log.lock().unwrap();
        assert!(
            l.iter()
                .any(|e| e.contains("Button { button: Left, down: false }")),
            "{l:?}"
        );
        assert!(!l.iter().any(|e| e.contains("dropped")));
    }
    h.kick(s.id, "Session ended by the host");
    match next_event(&c, |e| matches!(e, ClientEvent::Closed(_))) {
        ClientEvent::Closed(r) => assert_eq!(r, "Session ended by the host"),
        _ => unreachable!(),
    }
    wait("session gone", || h.sessions().is_empty().then_some(()));
    let evs = h.take_events();
    assert!(evs.iter().any(|e| matches!(e, HostEvent::Connected { .. })));
    assert!(evs
        .iter()
        .any(|e| matches!(e, HostEvent::Disconnected { .. })));
}

#[test]
fn wrong_code_is_refused_and_invite_is_revoked_after_five_failures() {
    let (h, _log) = host();
    let inv = h.invite(Permission::PointerOnly);
    let wrong = if inv.code == "000000" {
        "111111"
    } else {
        "000000"
    };
    let addr = format!("127.0.0.1:{}", h.port());
    for i in 1..=5 {
        let r = client::connect(&addr, wrong, "Mallory", Duration::from_secs(5));
        assert!(
            matches!(r, Err(keymate_remote::Error::Pairing(_))),
            "attempt {i}"
        );
        if i < 5 {
            wait("failure counted", || {
                h.current_invite()
                    .filter(|v| v.failed_attempts == i)
                    .map(|_| ())
            });
        }
    }
    wait("revoked", || h.current_invite().is_none().then_some(()));
    // even the right code no longer works
    assert!(client::connect(&addr, &inv.code, "Sam", Duration::from_secs(5)).is_err());
    assert!(h.pending().is_empty());
}

#[test]
fn denied_and_stop_all() {
    let (h, log) = host();
    let addr = format!("127.0.0.1:{}", h.port());
    let inv = h.invite(Permission::FullInput);
    let c = client::connect(&addr, &inv.code, "Ann", Duration::from_secs(5)).unwrap();
    let p = wait("pending", || h.pending().into_iter().next());
    h.deny(p.id);
    assert!(matches!(
        next_event(&c, |e| matches!(e, ClientEvent::Closed(_))),
        ClientEvent::Closed(_)
    ));
    assert!(!log
        .lock()
        .unwrap()
        .iter()
        .any(|e| e.starts_with("seat for")));

    let inv = h.invite(Permission::PointerOnly);
    let c = client::connect(&addr, &inv.code, "Ben", Duration::from_secs(5)).unwrap();
    let p = wait("pending", || h.pending().into_iter().next());
    h.approve(p.id, Permission::PointerOnly);
    next_event(&c, |e| matches!(e, ClientEvent::Welcome { .. }));
    h.invite(Permission::FullInput);
    h.stop_all("KeyMate stopped");
    assert!(h.current_invite().is_none());
    match next_event(&c, |e| matches!(e, ClientEvent::Closed(_))) {
        ClientEvent::Closed(r) => assert_eq!(r, "KeyMate stopped"),
        _ => unreachable!(),
    }
    wait("seat removed", || {
        log.lock()
            .unwrap()
            .iter()
            .any(|e| e == "seat removed")
            .then_some(())
    });
}

#[test]
fn no_invite_means_no_entry() {
    let (h, _log) = host();
    let addr = format!("127.0.0.1:{}", h.port());
    assert!(client::connect(&addr, "123456", "Eve", Duration::from_secs(5)).is_err());
    assert!(h.pending().is_empty());
}
