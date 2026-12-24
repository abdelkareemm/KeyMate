//! Port of tests/KeyMate.Sdk.Tests (17 tests) plus byte compatibility with real C# protocol output.
#![cfg(windows)]

use keymate_ipc::protocol::{
    self, normalize_virtual_key, Button, ButtonEvent, KeyEvent, Message, Modifiers, Pointer,
    ProtocolError, SdkUser, Welcome, WheelEvent,
};
use keymate_ipc::server::{
    default_translate_key, InputPacket, KeyTranslation, PointerUpdate, SdkServer, SdkServerOptions,
    ServerEvent, WindowSystem,
};
use keymate_ipc::{ClientEvent, KeyMateClient, KeyMateClientOptions, RawConnection};
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ============================================================ protocol units

#[test]
fn frame_header_is_4_byte_little_endian_length() {
    let f = protocol::encode_frame(&Message::Ping { id: 7 }).unwrap();
    let len = u32::from_le_bytes([f[0], f[1], f[2], f[3]]) as usize;
    assert_eq!(len, f.len() - 4);
    assert_eq!(
        std::str::from_utf8(&f[4..]).unwrap(),
        r#"{"t":"ping","id":7}"#
    );
}

#[test]
fn frames_round_trip_through_a_stream_sizes_1_to_64kib() {
    let sizes = [1usize, 2, 3, 4, 5, 255, 4096, 65535, 65536];
    let mut buf = Vec::new();
    for &n in &sizes {
        let payload: Vec<u8> = (0..n).map(|i| (i * 31) as u8).collect();
        buf.extend(protocol::frame(&payload).unwrap());
    }
    let mut r = Cursor::new(buf);
    for &n in &sizes {
        let p = protocol::read_frame(&mut r).unwrap().unwrap();
        assert_eq!(p.len(), n);
        assert!(
            p.iter().enumerate().all(|(i, b)| *b == (i * 31) as u8),
            "payload {n} corrupted"
        );
    }
    assert!(
        protocol::read_frame(&mut r).unwrap().is_none(),
        "clean EOF not None"
    );
}

#[test]
fn invalid_frames_rejected_zero_oversized_truncated() {
    let read = |b: &[u8]| protocol::read_frame(&mut Cursor::new(b.to_vec()));
    assert!(matches!(
        read(&[0, 0, 0, 0]),
        Err(ProtocolError::InvalidData(_))
    ));
    assert!(matches!(
        read(&65537u32.to_le_bytes()),
        Err(ProtocolError::InvalidData(_))
    ));
    assert!(matches!(read(&[5, 0]), Err(ProtocolError::EndOfStream(_))));
    assert!(matches!(
        read(&[5, 0, 0, 0, 1, 2]),
        Err(ProtocolError::EndOfStream(_))
    ));
    assert!(matches!(
        protocol::frame(&vec![0u8; 65537]),
        Err(ProtocolError::InvalidData(_))
    ));
    assert!(matches!(
        protocol::frame(&[]),
        Err(ProtocolError::InvalidData(_))
    ));
}

fn all_messages() -> Vec<Message> {
    vec![
        Message::Hello {
            protocol: 1,
            app: Some("App".into()),
            pid: 42,
            claim: true,
        },
        Message::Claim { enabled: false },
        Message::Ping { id: 9 },
        Message::Pong { id: 9 },
        Message::Bye,
        Message::Welcome(Welcome {
            protocol: 1,
            server_pid: 10,
            session: 2,
            routing: true,
            client_id: 3,
            client_pid: 42,
        }),
        Message::Denied {
            reason: Some("no".into()),
        },
        Message::State { routing: true },
        Message::Users {
            users: vec![
                SdkUser::new("u1", "Ana", "#FF0000"),
                SdkUser::new("u2", "Bo", "#00FF00"),
            ],
        },
        Message::Pointer(Pointer {
            user: Some("u1".into()),
            x: -1920.5,
            y: 33.0,
            buttons: 5,
            inside: true,
        }),
        Message::Button(ButtonEvent {
            user: Some("u1".into()),
            button: Button::X1,
            down: true,
            x: 1.0,
            y: 2.0,
        }),
        Message::Wheel(WheelEvent {
            user: Some("u2".into()),
            delta: -240,
            horizontal: true,
            x: 3.0,
            y: 4.0,
        }),
        Message::Key(KeyEvent {
            user: Some("u1".into()),
            vk: 0x41,
            scan: 0x1E,
            down: true,
            repeat: false,
            extended: false,
            mods: 1,
            text: Some("A".into()),
        }),
        Message::Key(KeyEvent {
            user: Some("u1".into()),
            vk: 0x0D,
            scan: 0x1C,
            down: false,
            repeat: false,
            extended: true,
            mods: 0,
            text: None,
        }),
        Message::Focus {
            user: Some("u2".into()),
            has: true,
        },
    ]
}

#[test]
fn every_message_type_round_trips_with_t_first_and_camel_case() {
    for m in all_messages() {
        let bytes = protocol::serialize(&m);
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            text.starts_with(&format!("{{\"t\":\"{}\"", m.kind())),
            "t not first: {text}"
        );
        assert!(!text.contains("null"), "null serialized: {text}");
        let back = protocol::parse(&bytes).unwrap();
        assert_eq!(back, m, "round trip changed {text}");
        assert_eq!(String::from_utf8(protocol::serialize(&back)).unwrap(), text);
    }
    let b = String::from_utf8(protocol::serialize(&Message::Button(ButtonEvent {
        user: Some("u".into()),
        button: Button::X1,
        down: true,
        x: 0.0,
        y: 0.0,
    })))
    .unwrap();
    assert!(
        b.contains(r#""button":"x1""#),
        "button enum not camelCase string"
    );
    let k = protocol::parse(&protocol::serialize(&Message::Key(KeyEvent {
        user: Some("u".into()),
        vk: 65,
        scan: 30,
        down: true,
        mods: 17,
        text: Some("a".into()),
        ..Default::default()
    })))
    .unwrap();
    let Message::Key(k) = k else {
        panic!("not a key")
    };
    assert_eq!(k.modifiers(), Modifiers::SHIFT | Modifiers::CAPS_LOCK);
    let n = String::from_utf8(protocol::serialize(&Message::Key(KeyEvent {
        user: Some("u".into()),
        vk: 13,
        scan: 28,
        down: true,
        ..Default::default()
    })))
    .unwrap();
    assert!(!n.contains("text"), "null text serialized");
}

#[test]
fn serialization_is_byte_identical_to_csharp() {
    let fixture = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../keymate-core/tests/fixtures/sdk-messages.jsonl"
    ))
    .unwrap();
    let mut n = 0;
    for line in fixture.lines().filter(|l| !l.trim().is_empty()) {
        let m = protocol::parse(line.as_bytes()).unwrap_or_else(|e| panic!("{line}: {e:?}"));
        assert_eq!(String::from_utf8(protocol::serialize(&m)).unwrap(), line);
        n += 1;
    }
    assert_eq!(n, 15);
}

#[test]
fn unknown_types_tolerated_malformed_messages_rejected() {
    let unknown = protocol::parse(br#"{"t":"future","x":1}"#).unwrap();
    assert_eq!(
        unknown,
        Message::Unknown {
            kind: "future".into()
        }
    );
    for bad in [
        "[1]",
        r#"{"x":1,"t":"ping"}"#,
        r#"{"t":5}"#,
        r#"{"t":"ping","id":"x"}"#,
        r#"{"t":"ping","id":"#,
        "not json",
        r#"{"t":"future","#,
        r#"{"t":"button","user":"u","button":"nope","down":true,"x":0,"y":0}"#,
    ] {
        assert!(
            protocol::parse(bad.as_bytes()).is_err(),
            "accepted malformed {bad}"
        );
    }
}

#[test]
fn pipe_name_is_per_windows_session() {
    assert_eq!(protocol::pipe_name_for_session(3), "KeyMate.Sdk.3");
    assert_eq!(
        KeyMateClientOptions::default().pipe_name,
        SdkServerOptions::default().pipe_name,
        "client and server disagree on pipe name"
    );
    assert_eq!(
        SdkServerOptions::default().pipe_name,
        protocol::pipe_name_for_session(keymate_ipc::pipe::current_session_id())
    );
}

#[test]
fn side_specific_modifier_normalization() {
    assert_eq!(normalize_virtual_key(0x10, 0x2A, false), 0xA0);
    assert_eq!(normalize_virtual_key(0x10, 0x36, false), 0xA1);
    assert_eq!(normalize_virtual_key(0x11, 0x1D, false), 0xA2);
    assert_eq!(normalize_virtual_key(0x11, 0x1D, true), 0xA3);
    assert_eq!(normalize_virtual_key(0x12, 0x38, false), 0xA4);
    assert_eq!(normalize_virtual_key(0x12, 0x38, true), 0xA5);
    assert_eq!(normalize_virtual_key(0x41, 0x1E, false), 0x41);
}

#[test]
fn per_user_text_translation_uses_the_users_own_shift_state_real_to_unicode_ex() {
    let t = |state: &[u8; 256]| {
        default_translate_key(&KeyTranslation {
            virtual_key: 0x41,
            scan_code: 0x1E,
            key_state: state,
            target_window: 0,
        })
    };
    let mut state = [0u8; 256];
    let lower = t(&state).expect("VK_A produced no text");
    let c = lower.chars().next().unwrap();
    assert!(
        lower.chars().count() == 1 && c.is_alphabetic() && c.is_lowercase(),
        "VK_A did not produce a lowercase letter: {lower}"
    );
    state[0x10] = 0x80;
    state[0xA0] = 0x80;
    let upper = t(&state).unwrap();
    assert_eq!(upper, lower.to_uppercase(), "shift not applied");
    let mut caps = [0u8; 256];
    caps[0x14] = 1;
    assert_eq!(t(&caps).unwrap(), upper, "caps lock not applied");
    assert_eq!(
        t(&[0u8; 256]).unwrap(),
        lower,
        "translation changed keyboard state"
    );
}

// ============================================================ loopback (real server + real client in-process)

const OWN_WINDOW: isize = 100;
const OTHER_WINDOW: isize = 200;
const OTHER_PID: u32 = 999_999;

fn own_pid() -> u32 {
    std::process::id()
}

fn new_pipe() -> String {
    format!("KeyMate.Sdk.test-{}", keymate_core::time::new_guid_n())
}

struct Fake {
    foreground: AtomicIsize,
}

impl WindowSystem for Fake {
    fn window_at(&self, x: f64, _y: f64) -> isize {
        if x < 500.0 {
            OWN_WINDOW
        } else {
            OTHER_WINDOW
        }
    }
    fn process_of_window(&self, w: isize) -> u32 {
        match w {
            OWN_WINDOW => own_pid(),
            OTHER_WINDOW => OTHER_PID,
            _ => 0,
        }
    }
    fn foreground_window(&self) -> isize {
        self.foreground.load(Ordering::SeqCst)
    }
    fn translate_key(&self, k: &KeyTranslation<'_>) -> Option<String> {
        if !(0x41..=0x5A).contains(&k.virtual_key) {
            return None;
        }
        let upper = (k.key_state[0x10] & 0x80 != 0) ^ (k.key_state[0x14] & 1 != 0);
        let c = if upper {
            k.virtual_key
        } else {
            k.virtual_key + 32
        };
        char::from_u32(c as u32).map(String::from)
    }
}

struct TestServer {
    server: SdkServer,
    fake: Arc<Fake>,
    status: Arc<Mutex<Vec<String>>>,
}

fn new_server_with(
    pipe: &str,
    authorize: Option<Box<keymate_ipc::server::AuthorizeFn>>,
) -> TestServer {
    let fake = Arc::new(Fake {
        foreground: AtomicIsize::new(OTHER_WINDOW),
    });
    let status = Arc::new(Mutex::new(Vec::new()));
    let s2 = status.clone();
    let server = SdkServer::new(SdkServerOptions {
        pipe_name: pipe.to_string(),
        windows: fake.clone(),
        authorize,
        on_event: Some(Box::new(move |e| {
            if let ServerEvent::Status(s) = e {
                s2.lock().unwrap().push(s.clone());
            }
        })),
    })
    .unwrap();
    TestServer {
        server,
        fake,
        status,
    }
}

fn new_server(pipe: &str) -> TestServer {
    new_server_with(pipe, None)
}

fn snap(user: &str, x: f64, y: f64, target: isize) -> PointerUpdate {
    PointerUpdate::new(user, x, y, target)
}

fn mouse(dev: &str, flags: u16, wheel: i16) -> InputPacket {
    InputPacket::mouse(dev, flags, wheel)
}

fn key(dev: &str, vk: u16, scan: u16, up: bool) -> InputPacket {
    InputPacket::key(dev, vk, scan, up, false)
}

fn owner(device: &str) -> Option<String> {
    match device {
        "mouse-a" | "kbd-a" => Some("u1".into()),
        "mouse-b" | "kbd-b" => Some("u2".into()),
        _ => None,
    }
}

fn two_users() -> Vec<SdkUser> {
    vec![
        SdkUser::new("u1", "Ana", "#E81123"),
        SdkUser::new("u2", "Bo", "#0078D4"),
    ]
}

#[derive(Clone, Default)]
struct Recorder {
    all: Arc<Mutex<Vec<Message>>>,
    events: Arc<Mutex<Vec<ClientEvent>>>,
}

impl Recorder {
    fn client(&self, options: KeyMateClientOptions) -> KeyMateClient {
        let r = self.clone();
        KeyMateClient::new(options, move |e| {
            if let ClientEvent::Message(m) = e {
                r.all.lock().unwrap().push(m.clone());
            } else {
                r.events.lock().unwrap().push(e.clone());
            }
        })
        .unwrap()
    }
    fn snapshot(&self) -> Vec<Message> {
        self.all.lock().unwrap().clone()
    }
    fn clear(&self) {
        self.all.lock().unwrap().clear();
    }
    fn wait_for(&self, what: &str, pred: impl Fn(&Message) -> bool) -> Message {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if let Some(m) = self.all.lock().unwrap().iter().find(|m| pred(m)) {
                return m.clone();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no {what} matched. Got: {:?}", self.snapshot());
    }
    fn quiet(&self) {
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn until(what: &str, ms: u64, cond: impl Fn() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(
            start.elapsed() < Duration::from_millis(ms),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn opts(pipe: &str) -> KeyMateClientOptions {
    KeyMateClientOptions {
        pipe_name: pipe.to_string(),
        reconnect_delay: Duration::from_millis(50),
        ..Default::default()
    }
}

fn as_pointer(m: &Message) -> Option<&Pointer> {
    if let Message::Pointer(p) = m {
        Some(p)
    } else {
        None
    }
}
fn as_button(m: &Message) -> Option<&ButtonEvent> {
    if let Message::Button(b) = m {
        Some(b)
    } else {
        None
    }
}
fn as_wheel(m: &Message) -> Option<&WheelEvent> {
    if let Message::Wheel(w) = m {
        Some(w)
    } else {
        None
    }
}
fn as_key(m: &Message) -> Option<&KeyEvent> {
    if let Message::Key(k) = m {
        Some(k)
    } else {
        None
    }
}
fn is_focus(m: &Message, user: &str, has: bool) -> bool {
    matches!(m, Message::Focus { user: Some(u), has: h } if u == user && *h == has)
}
fn user_is(u: &Option<String>, id: &str) -> bool {
    u.as_deref() == Some(id)
}

#[test]
fn loopback_client_started_before_keymate_connects_when_server_appears_users_routing_claim_pid() {
    let pipe = new_pipe();
    let rec = Recorder::default();
    let client = rec.client(KeyMateClientOptions {
        app_name: "Loopback\u{7}Test".into(),
        ..opts(&pipe)
    });
    client.start();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!client.is_connected(), "connected without a server");
    let ts = new_server(&pipe);
    let server = &ts.server;
    server.set_users(&two_users());
    server.set_routing(true);
    server.start();
    let Message::Welcome(w) = rec.wait_for("welcome", |m| matches!(m, Message::Welcome(_))) else {
        unreachable!()
    };
    assert!(
        w.protocol == 1
            && w.server_pid == own_pid() as i32
            && w.client_pid == own_pid() as i32
            && w.routing,
        "welcome wrong: {w:?}"
    );
    let Message::Users { users } = rec.wait_for("users", |m| matches!(m, Message::Users { .. }))
    else {
        unreachable!()
    };
    assert_eq!(users.len(), 2);
    assert_eq!(users[0], SdkUser::new("u1", "Ana", "#E81123"));
    until("client state", 5000, || {
        client.is_connected() && client.routing_active() && client.users().len() == 2
    });
    let clients = server.clients();
    assert_eq!(clients.len(), 1);
    let info = &clients[0];
    assert!(
        info.process_id == own_pid() && info.app_name == "LoopbackTest" && info.claimed,
        "client info wrong: {info:?}"
    );
    assert!(
        server.is_claimed(OWN_WINDOW) && !server.is_claimed(OTHER_WINDOW),
        "claim scoping wrong"
    );
    assert!(client.set_claim(false));
    until("claim release", 5000, || !server.is_claimed(OWN_WINDOW));
    server.set_routing(false);
    rec.wait_for("state false", |m| {
        matches!(m, Message::State { routing: false })
    });
    server.set_users(&[SdkUser::new("u1", "Ana 2", "#E81123")]);
    rec.wait_for(
        "users update",
        |m| matches!(m, Message::Users { users } if users.len() == 1 && users[0].name == "Ana 2"),
    );
    assert!(client.send(&Message::Ping { id: 77 }), "ping not sent");
    rec.wait_for("pong", |m| matches!(m, Message::Pong { id: 77 }));
    client.close();
}

#[test]
fn loopback_pointers_buttons_capture_and_wheel_are_scoped_to_the_apps_own_windows() {
    let pipe = new_pipe();
    let ts = new_server(&pipe);
    let server = &ts.server;
    server.set_users(&two_users());
    server.set_routing(true);
    server.start();
    let rec = Recorder::default();
    let client = rec.client(opts(&pipe));
    client.start();
    rec.wait_for("welcome", |m| matches!(m, Message::Welcome(_)));

    server.publish_pointers(&[snap("u1", 10.0, 20.0, 0), snap("u2", 600.0, 20.0, 0)]);
    let p1 = rec.wait_for("u1 pointer", |m| {
        as_pointer(m).is_some_and(|p| user_is(&p.user, "u1"))
    });
    let p1 = as_pointer(&p1).unwrap();
    assert!(
        p1.inside && p1.x == 10.0 && p1.y == 20.0,
        "u1 pointer wrong"
    );
    server.publish_pointers(&[snap("u1", 11.0, 21.0, 0), snap("u2", 601.0, 20.0, 0)]);
    rec.wait_for("u1 x=11", |m| {
        as_pointer(m).is_some_and(|p| user_is(&p.user, "u1") && p.x == 11.0)
    });
    rec.quiet();
    assert!(
        !rec.snapshot()
            .iter()
            .filter_map(as_pointer)
            .any(|p| user_is(&p.user, "u2")),
        "u2 pointer over another app leaked"
    );
    let ptrs = client.pointers();
    assert!(
        ptrs.contains_key("u1") && !ptrs.contains_key("u2"),
        "client pointer state wrong"
    );

    // u1 leaves to the other app's window.
    server.publish_pointers(&[snap("u1", 700.0, 21.0, 0)]);
    rec.wait_for("u1 leave", |m| {
        as_pointer(m).is_some_and(|p| user_is(&p.user, "u1") && !p.inside)
    });
    until("pointer left applied", 5000, || {
        !client.pointers().contains_key("u1")
    });

    // Press inside, drag outside (capture keeps events), release outside -> button up, then leave.
    server.publish_pointers(&[snap("u1", 50.0, 50.0, 0)]);
    rec.wait_for("u1 at 50", |m| {
        as_pointer(m).is_some_and(|p| user_is(&p.user, "u1") && p.inside && p.x == 50.0)
    });
    rec.clear();
    server.publish_packets(&[mouse("mouse-a", 0x0001, 0)], owner);
    let down = rec.wait_for("down", |m| as_button(m).is_some_and(|b| b.down));
    let down = as_button(&down).unwrap();
    assert!(
        user_is(&down.user, "u1") && down.button == Button::Left && down.x == 50.0,
        "button down wrong"
    );
    server.publish_pointers(&[snap("u1", 800.0, 60.0, 0)]);
    let dragged = rec.wait_for("drag", |m| as_pointer(m).is_some_and(|p| p.x == 800.0));
    let dragged = as_pointer(&dragged).unwrap();
    assert!(
        dragged.inside && dragged.buttons == 1,
        "capture lost during drag"
    );
    server.publish_packets(&[mouse("mouse-a", 0x0002, 0)], owner);
    let up = rec.wait_for("up", |m| as_button(m).is_some_and(|b| !b.down));
    assert_eq!(as_button(&up).unwrap().x, 800.0, "button up wrong");
    rec.wait_for("leave after release", |m| {
        as_pointer(m).is_some_and(|p| !p.inside)
    });

    // Another user's clicks and wheel over the other app are never delivered; own wheel is.
    rec.clear();
    server.publish_pointers(&[snap("u1", 40.0, 40.0, 0), snap("u2", 650.0, 40.0, 0)]);
    server.publish_packets(
        &[
            mouse("mouse-b", 0x0001, 0),
            mouse("mouse-b", 0x0002, 0),
            mouse("mouse-b", 0x0400, 120),
            mouse("mouse-a", 0x0400, -120),
            mouse("mouse-a", 0x0800, 240),
            mouse("mouse-x", 0x0001, 0),
        ],
        owner,
    );
    let wheel = rec.wait_for("wheel", |m| as_wheel(m).is_some_and(|w| !w.horizontal));
    let wheel = as_wheel(&wheel).unwrap();
    assert!(
        user_is(&wheel.user, "u1") && wheel.delta == -120,
        "wheel wrong"
    );
    let hw = rec.wait_for("hwheel", |m| as_wheel(m).is_some_and(|w| w.horizontal));
    assert_eq!(as_wheel(&hw).unwrap().delta, 240, "horizontal wheel wrong");
    rec.quiet();
    assert!(
        !rec.snapshot()
            .iter()
            .any(|m| as_button(m).is_some() || as_wheel(m).is_some_and(|w| user_is(&w.user, "u2"))),
        "other app's input leaked"
    );

    // Several buttons, then the user is removed: the app gets releases and a leave.
    rec.clear();
    server.publish_packets(&[mouse("mouse-a", 0x0001 | 0x0004, 0)], owner);
    until("two downs", 5000, || {
        rec.snapshot()
            .iter()
            .filter_map(as_button)
            .filter(|b| b.down)
            .count()
            == 2
    });
    server.set_users(&[SdkUser::new("u2", "Bo", "#0078D4")]);
    until("removed user's buttons released", 5000, || {
        rec.snapshot()
            .iter()
            .filter_map(as_button)
            .filter(|b| !b.down)
            .count()
            == 2
    });
    rec.wait_for("u1 leave on removal", |m| {
        as_pointer(m).is_some_and(|p| user_is(&p.user, "u1") && !p.inside)
    });
    client.close();
}

#[test]
fn loopback_keys_go_only_to_the_process_owning_the_users_keyboard_target_with_per_user_text() {
    let pipe = new_pipe();
    let ts = new_server(&pipe);
    let server = &ts.server;
    server.set_users(&two_users());
    server.set_routing(true);
    server.start();
    let rec = Recorder::default();
    let client = rec.client(opts(&pipe));
    client.start();
    rec.wait_for("welcome", |m| matches!(m, Message::Welcome(_)));
    let key_down = |vk: i32| move |m: &Message| as_key(m).is_some_and(|k| k.down && k.vk == vk);

    // u1 targets our window; u2 has no own target -> foreground (another app).
    server.publish_pointers(&[
        snap("u1", 10.0, 10.0, OWN_WINDOW),
        snap("u2", 10.0, 10.0, 0),
    ]);
    rec.wait_for("focus u1", |m| is_focus(m, "u1", true));
    until("focus state", 5000, || {
        client.focused_users().contains("u1")
    });

    server.publish_packets(
        &[
            key("kbd-a", 0x41, 0x1E, false),
            key("kbd-a", 0x41, 0x1E, false),
            key("kbd-a", 0x41, 0x1E, true),
        ],
        owner,
    );
    let a = rec.wait_for("a", |m| as_key(m).is_some_and(|k| k.down && !k.repeat));
    let a = as_key(&a).unwrap();
    assert!(
        user_is(&a.user, "u1") && a.vk == 0x41 && a.text.as_deref() == Some("a") && a.mods == 0,
        "plain key wrong: {a:?}"
    );
    let rep = rec.wait_for("repeat", |m| as_key(m).is_some_and(|k| k.repeat));
    assert_eq!(
        as_key(&rep).unwrap().text.as_deref(),
        Some("a"),
        "repeat text wrong"
    );
    rec.wait_for("a up", |m| {
        as_key(m).is_some_and(|k| !k.down && k.vk == 0x41)
    });

    // u2 holds Shift (on another app): must not affect u1's text, and u2's keys must not arrive.
    rec.clear();
    server.publish_packets(
        &[
            key("kbd-b", 0x10, 0x2A, false),
            key("kbd-b", 0x42, 0x30, false),
            key("kbd-a", 0x43, 0x2E, false),
            key("kbd-a", 0x43, 0x2E, true),
        ],
        owner,
    );
    let c = rec.wait_for("c", key_down(0x43));
    let c = as_key(&c).unwrap();
    assert!(
        c.text.as_deref() == Some("c") && c.mods == 0,
        "other user's shift leaked: {c:?}"
    );
    rec.quiet();
    assert!(
        !rec.snapshot()
            .iter()
            .filter_map(as_key)
            .any(|k| user_is(&k.user, "u2")),
        "u2 keys leaked"
    );

    // u1's own Shift (right shift, scan 0x36) applies to u1; Caps toggles per user; Alt+key is not text; AltGr is.
    rec.clear();
    server.publish_packets(
        &[
            key("kbd-a", 0x10, 0x36, false),
            key("kbd-a", 0x44, 0x20, false),
            key("kbd-a", 0x44, 0x20, true),
            key("kbd-a", 0x10, 0x36, true),
        ],
        owner,
    );
    let sd = rec.wait_for("right shift", key_down(0xA1));
    let sd = as_key(&sd).unwrap();
    assert!(
        sd.mods == 1 && sd.text.is_none(),
        "right shift wrong: {sd:?}"
    );
    let d = rec.wait_for("D", key_down(0x44));
    let d = as_key(&d).unwrap();
    assert!(
        d.text.as_deref() == Some("D") && d.modifiers().contains(Modifiers::SHIFT),
        "own shift not applied: {d:?}"
    );
    server.publish_packets(
        &[
            key("kbd-a", 0x14, 0x3A, false),
            key("kbd-a", 0x14, 0x3A, true),
            key("kbd-a", 0x45, 0x12, false),
            key("kbd-a", 0x45, 0x12, true),
        ],
        owner,
    );
    let e = rec.wait_for("E", key_down(0x45));
    let e = as_key(&e).unwrap();
    assert!(
        e.text.as_deref() == Some("E") && e.modifiers().contains(Modifiers::CAPS_LOCK),
        "caps not per user: {e:?}"
    );
    server.publish_packets(
        &[
            key("kbd-a", 0x14, 0x3A, false),
            key("kbd-a", 0x14, 0x3A, true),
            key("kbd-a", 0x12, 0x38, false),
            key("kbd-a", 0x46, 0x21, false),
            key("kbd-a", 0x46, 0x21, true),
        ],
        owner,
    );
    let f = rec.wait_for("Alt+F", key_down(0x46));
    let f = as_key(&f).unwrap();
    assert!(
        f.text.is_none() && f.mods == 4,
        "Alt+F produced text: {f:?}"
    );
    server.publish_packets(
        &[
            key("kbd-a", 0x11, 0x1D, false),
            key("kbd-a", 0x47, 0x22, false),
            key("kbd-a", 0x47, 0x22, true),
            key("kbd-a", 0x11, 0x1D, true),
            key("kbd-a", 0x12, 0x38, true),
        ],
        owner,
    );
    let g = rec.wait_for("AltGr+G", key_down(0x47));
    let g = as_key(&g).unwrap();
    assert!(
        g.text.as_deref() == Some("g") && g.mods == 6,
        "AltGr text missing: {g:?}"
    );

    // u1 holds B, then clicks into another app: our app gets B up + focus loss; later keys are not delivered.
    rec.clear();
    server.publish_packets(&[key("kbd-a", 0x42, 0x30, false)], owner);
    rec.wait_for("B down", key_down(0x42));
    server.publish_pointers(&[snap("u1", 10.0, 10.0, OTHER_WINDOW)]);
    let rel = rec.wait_for("B released", |m| {
        as_key(m).is_some_and(|k| !k.down && k.vk == 0x42)
    });
    assert!(user_is(&as_key(&rel).unwrap().user, "u1"), "release wrong");
    rec.wait_for("focus loss", |m| is_focus(m, "u1", false));
    rec.clear();
    server.publish_packets(
        &[
            key("kbd-a", 0x42, 0x30, true),
            key("kbd-a", 0x48, 0x23, false),
            key("kbd-a", 0x48, 0x23, true),
        ],
        owner,
    );
    rec.quiet();
    assert!(
        !rec.snapshot().iter().any(|m| as_key(m).is_some()),
        "keys delivered after focus left the app"
    );

    // Focus comes back via the foreground fallback (no own target, our window foreground).
    ts.fake.foreground.store(OWN_WINDOW, Ordering::SeqCst);
    server.publish_pointers(&[snap("u2", 10.0, 10.0, 0)]);
    rec.wait_for("focus u2", |m| is_focus(m, "u2", true));
    let status = ts.status.lock().unwrap().clone();
    assert!(
        status.iter().all(|s| !s.contains("\"text\"")
            && !s.to_lowercase().contains("vk")
            && !s.contains("0x4")),
        "status mentions keys: {status:?}"
    );
    client.close();
}

#[test]
fn loopback_automatic_reconnect_after_keymate_restarts() {
    let pipe = new_pipe();
    let changes = Arc::new(Mutex::new(Vec::new()));
    let c2 = changes.clone();
    let client = KeyMateClient::new(opts(&pipe), move |e| {
        if let ClientEvent::ConnectionChanged(c) = e {
            c2.lock().unwrap().push(*c);
        }
    })
    .unwrap();
    let ts = new_server(&pipe);
    ts.server.set_users(&[SdkUser::new("u1", "Ana", "#E81123")]);
    ts.server.start();
    client.start();
    until("first connect", 5000, || {
        client.is_connected() && client.users().len() == 1
    });
    drop(ts);
    until("disconnect noticed", 5000, || {
        !client.is_connected() && client.users().is_empty()
    });
    let ts2 = new_server(&pipe);
    ts2.server.set_users(&[SdkUser::new("u9", "Cy", "#107C10")]);
    ts2.server.start();
    until("reconnect", 5000, || {
        client.is_connected() && client.find_user("u9").is_some()
    });
    assert_eq!(*changes.lock().unwrap(), vec![true, false, true]);
    client.close();
}

fn raw(pipe: &str) -> RawConnection {
    let start = Instant::now();
    loop {
        match RawConnection::connect(pipe, Duration::from_millis(500)) {
            Ok(c) => return c,
            Err(e) if start.elapsed() > Duration::from_secs(2) => panic!("raw connect failed: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn send_raw(c: &RawConnection, json: &str) {
    c.send_bytes(&protocol::frame(json.as_bytes()).unwrap())
        .unwrap();
}

fn read(c: &RawConnection) -> Option<Message> {
    c.read_message(Some(Duration::from_secs(5))).unwrap()
}

#[test]
fn security_identity_is_the_os_pipe_client_pid_not_the_pid_claimed_in_hello() {
    let pipe = new_pipe();
    let ts = new_server(&pipe);
    ts.server.start();
    let c = raw(&pipe);
    send_raw(
        &c,
        r#"{"t":"hello","protocol":1,"app":"spoof","pid":4,"claim":true}"#,
    );
    let Some(Message::Welcome(w)) = read(&c) else {
        panic!("no welcome")
    };
    assert_eq!(
        w.client_pid,
        own_pid() as i32,
        "server trusted the claimed PID"
    );
    until("client listed", 5000, || {
        ts.server
            .clients()
            .iter()
            .any(|c| c.process_id == own_pid())
    });
    assert!(
        !ts.server.is_claimed(OTHER_WINDOW),
        "spoofed PID gained another process's windows"
    );
}

#[test]
fn security_wrong_protocol_non_hello_first_message_policy_refusal_and_oversized_frames_are_rejected(
) {
    let pipe = new_pipe();
    let ts = new_server_with(&pipe, Some(Box::new(|info| info.app_name != "blocked")));
    ts.server.start();
    {
        let c = raw(&pipe);
        send_raw(
            &c,
            r#"{"t":"hello","protocol":2,"app":"x","pid":1,"claim":false}"#,
        );
        let m = read(&c);
        assert!(
            matches!(&m, Some(Message::Denied { reason: Some(r) }) if r.contains("protocol")),
            "version mismatch accepted: {m:?}"
        );
    }
    {
        let c = raw(&pipe);
        send_raw(&c, r#"{"t":"claim","enabled":true}"#);
        assert!(
            matches!(read(&c), Some(Message::Denied { .. })),
            "non-hello accepted"
        );
    }
    {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let blocked = KeyMateClient::new(
            KeyMateClientOptions {
                app_name: "blocked".into(),
                denied_retry_delay: Duration::from_secs(30),
                ..opts(&pipe)
            },
            move |e| {
                if let ClientEvent::Denied(r) = e {
                    let _ = tx.lock().unwrap().send(r.clone());
                }
            },
        )
        .unwrap();
        blocked.start();
        let reason = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("policy refusal not reported");
        assert!(
            reason.contains("authorize") && !blocked.is_connected(),
            "policy refusal wrong: {reason}"
        );
        blocked.stop();
    }
    {
        let c = raw(&pipe);
        send_raw(
            &c,
            r#"{"t":"hello","protocol":1,"app":"x","pid":1,"claim":false}"#,
        );
        assert!(matches!(read(&c), Some(Message::Welcome(_))), "no welcome");
        c.send_bytes(&10_000_000u32.to_le_bytes()).unwrap();
        until("oversized frame drops the client", 5000, || {
            ts.server.clients().is_empty()
        });
    }
}

#[test]
fn security_pipe_acl_grants_only_the_current_user_and_denies_network_logons() {
    let pipe = new_pipe();
    let ts = new_server(&pipe);
    ts.server.start();
    let c = raw(&pipe);
    let sddl = c.dacl_sddl().unwrap();
    let aces: Vec<&str> = sddl
        .split('(')
        .skip(1)
        .map(|a| a.trim_end_matches(')'))
        .collect();
    let me = keymate_ipc::pipe::current_user_sid().unwrap();
    let allows: Vec<&&str> = aces.iter().filter(|a| a.starts_with("A;")).collect();
    // Windows renders some well-known account SIDs as aliases (built-in Administrator -> LA, Guest -> LG).
    let alias = match me.rsplit('-').next() {
        Some("500") => Some("LA"),
        Some("501") => Some("LG"),
        _ => None,
    };
    let mine = |a: &str| {
        a.ends_with(&format!(";{me}")) || alias.is_some_and(|x| a.ends_with(&format!(";{x}")))
    };
    assert!(
        !allows.is_empty() && allows.iter().all(|a| mine(a)),
        "allow rule for someone else: {sddl}"
    );
    assert!(
        aces.iter()
            .any(|a| a.starts_with("D;") && a.ends_with(";NU")),
        "network not denied: {sddl}"
    );
}

#[test]
fn robustness_an_app_that_stops_reading_is_disconnected_instead_of_buffering_without_bound() {
    let pipe = new_pipe();
    let ts = new_server(&pipe);
    ts.server.set_users(&[SdkUser::new("u1", "Ana", "#E81123")]);
    ts.server.start();
    let c = raw(&pipe);
    send_raw(
        &c,
        r#"{"t":"hello","protocol":1,"app":"sleepy","pid":1,"claim":false}"#,
    );
    until("connected", 5000, || ts.server.clients().len() == 1);
    let mut i = 0;
    while i < 20_000 && ts.server.clients().len() == 1 {
        ts.server
            .publish_pointers(&[snap("u1", f64::from(i % 400), 7.0, 0)]);
        i += 1;
    }
    until("slow client dropped", 5000, || {
        ts.server.clients().is_empty()
    });
    let status = ts.status.lock().unwrap().clone();
    assert!(
        status
            .iter()
            .any(|s| s == "SDK app sleepy is not reading events; disconnected."),
        "{status:?}"
    );
}

#[test]
fn throughput_4_users_x_2000_pointer_frames_delivered_in_order() {
    let pipe = new_pipe();
    let ts = new_server(&pipe);
    let users: Vec<SdkUser> = (1..=4)
        .map(|i| SdkUser::new(format!("u{i}"), format!("U{i}"), "#112233"))
        .collect();
    ts.server.set_users(&users);
    ts.server.start();
    let last = Arc::new(Mutex::new((HashMap::<String, f64>::new(), true)));
    let l2 = last.clone();
    let client = KeyMateClient::new(opts(&pipe), move |e| {
        if let ClientEvent::PointerMoved(p) = e {
            let mut g = l2.lock().unwrap();
            let user = p.user.clone().unwrap_or_default();
            if g.0.get(&user).is_some_and(|prev| p.x <= *prev) {
                g.1 = false;
            }
            g.0.insert(user, p.x);
        }
    })
    .unwrap();
    client.start();
    until("connect", 5000, || client.is_connected());
    let start = Instant::now();
    for f in 1..=2000 {
        let snaps: Vec<PointerUpdate> = (1..=4)
            .map(|i| snap(&format!("u{i}"), f64::from(f) * 0.2, f64::from(i), 0))
            .collect();
        ts.server.publish_pointers(&snaps);
        if f % 10 == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    until("all frames arrived", 15_000, || {
        let g = last.lock().unwrap();
        g.0.len() == 4 && g.0.values().all(|v| *v == 400.0)
    });
    eprintln!(
        "     8000 pointer events in {} ms",
        start.elapsed().as_millis()
    );
    assert!(last.lock().unwrap().1, "out of order");
    client.close();
}
