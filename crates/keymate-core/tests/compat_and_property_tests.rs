//! Byte-compatibility against JSON captured from the C# implementation, plus randomized property and stress tests.
use keymate_core::config::{self, ConfigStore};
use keymate_core::engine::InputEngine;
use keymate_core::portability;
use keymate_core::*;
use std::fs;

fn fixture(name: &str) -> String {
    fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/").to_owned() + name)
        .unwrap()
        // Git may check textual fixtures out with LF on macOS. Restore the canonical
        // C# bytes here; the serializer itself must continue emitting CRLF everywhere.
        .replace("\r\n", "\n")
        .replace('\n', "\r\n")
}

// ---------------------------------------------------------------- C# byte compatibility

#[test]
fn default_config_serializes_byte_identical_to_csharp() {
    assert_eq!(
        KeyMateConfig::create_default().to_json(),
        fixture("default-config.json")
    );
}

#[test]
fn rich_config_round_trips_byte_identical_to_csharp() {
    let text = fixture("rich-config.json");
    let (cfg, version) = config::parse(text.as_bytes()).unwrap();
    assert_eq!(version, 3);
    cfg.validate().unwrap();
    assert_eq!(cfg.to_json(), text);
    assert_eq!(cfg.mode, OperatingMode::Presentation);
    assert_eq!(cfg.conflict_policy, ConflictPolicy::ExplicitHandoff);
    assert!(cfg.profiles[0].name.contains('\u{1F600}') && cfg.profiles[0].name.contains("\\ /"));
    // Assignment keys stay case-insensitive after load, as with the C# OrdinalIgnoreCase dictionary.
    assert_eq!(
        cfg.assignments.get("abc").map(String::as_str),
        cfg.assignments.get("ABC").map(String::as_str)
    );
}

#[test]
fn profile_export_byte_identical_to_csharp() {
    let text = fixture("profile-export.json");
    let mut dst = KeyMateConfig::create_default();
    dst.profiles.clear();
    let mut base = KeyMateConfig::create_default();
    let imported = portability::import(&mut base, &text, true).unwrap();
    assert_eq!(portability::export(&imported), text);
    dst.profiles.push(imported);
}

#[test]
fn camel_case_and_lowercase_property_names_load_like_csharp() {
    // PropertyNameCaseInsensitive = true in ConfigStore.JsonOptions.
    let json = KeyMateConfig::create_default()
        .to_json()
        .replace("\"SchemaVersion\"", "\"schemaversion\"")
        .replace("\"Profiles\"", "\"profiles\"")
        .replace("\"DisplayName\"", "\"displayName\"");
    let (cfg, _) = config::parse(json.as_bytes()).unwrap();
    assert_eq!(cfg.profiles.len(), 2);
    assert_eq!(cfg.profiles[1].display_name, "User 2");
}

#[test]
fn enums_accept_numbers_and_any_case_like_json_string_enum_converter() {
    let json = KeyMateConfig::create_default()
        .to_json()
        .replace("\"Mode\": \"SharedDesktop\"", "\"Mode\": 3")
        .replace(
            "\"ClipboardMode\": \"SharedSystem\"",
            "\"ClipboardMode\": \"peruserlogical\"",
        );
    let (cfg, _) = config::parse(json.as_bytes()).unwrap();
    assert_eq!(cfg.mode, OperatingMode::Presentation);
    assert_eq!(cfg.clipboard_mode, ClipboardMode::PerUserLogical);
}

#[test]
fn oversized_and_too_deep_configs_rejected_and_preserved() {
    let dir = std::env::temp_dir().join(format!(
        "keymate-compat-{}",
        keymate_core::time::new_guid_n()
    ));
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join("config.json");
    let deep = "[".repeat(40) + &"]".repeat(40);
    fs::write(&p, format!("{{\"SchemaVersion\":3,\"X\":{deep}}}")).unwrap();
    let r = ConfigStore::new(&p).load();
    assert!(r.recovery_message.is_some() && r.config.profiles.len() == 2);
    fs::write(&p, vec![b' '; 5 * 1024 * 1024]).unwrap();
    let r = ConfigStore::new(&p).load();
    assert!(r.recovery_message.is_some());
    assert_eq!(
        fs::metadata(&p).unwrap().len(),
        5 * 1024 * 1024,
        "original not preserved"
    );
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- randomized properties

/// xorshift64*: deterministic, dependency-free.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const DEVICES: [&str; 6] = ["kb-1", "kb-2", "kb-3", "mouse-1", "mouse-2", "touch-1"];

fn random_engine(users: usize) -> InputEngine {
    let mut c = KeyMateConfig::create_default();
    while c.profiles.len() < users {
        let n = c.profiles.len() + 1;
        c.profiles.push(UserProfile {
            id: format!("user-{n}"),
            ..Default::default()
        });
    }
    for (i, d) in DEVICES.iter().enumerate() {
        c.assignments.insert(*d, format!("user-{}", i % users + 1));
    }
    c.validate().unwrap();
    InputEngine::new(c).unwrap()
}

fn random_event(rng: &mut Rng, h: DeviceHandle) -> InputEvent {
    let buttons = [
        MouseButton::Left,
        MouseButton::Right,
        MouseButton::Middle,
        MouseButton::X1,
        MouseButton::X2,
    ];
    let f = |rng: &mut Rng| (rng.below(4001) as f64) - 2000.0;
    let ev = match rng.below(11) {
        0 => InputEvent::moved(h, f(rng), f(rng)),
        1 => InputEvent::absolute(h, f(rng), f(rng)),
        2 => InputEvent::button(h, buttons[rng.below(5) as usize], true),
        3 => InputEvent::button(h, buttons[rng.below(5) as usize], false),
        4 => InputEvent::key(h, rng.below(300) as i32 - 20, true),
        5 => InputEvent::key(h, rng.below(300) as i32 - 20, false),
        6 => InputEvent::scroll(h, f(rng), rng.below(2) == 0),
        7 => InputEvent::touch(
            h,
            InputKind::TouchDown,
            rng.below(140) as i32,
            f(rng),
            f(rng),
        ),
        8 => InputEvent::touch(
            h,
            InputKind::TouchMove,
            rng.below(140) as i32,
            f(rng),
            f(rng),
        ),
        9 => InputEvent::touch(h, InputKind::TouchUp, rng.below(140) as i32, f(rng), f(rng)),
        _ => InputEvent::moved(h, f64::NAN, 0.0),
    };
    let ev = ev.at(rng.below(1 << 40) as i64);
    if rng.below(50) == 0 {
        ev.synthetic()
    } else {
        ev
    }
}

#[test]
fn random_event_streams_never_leave_stuck_state_after_disconnect() {
    for seed in 1..=64u64 {
        let users = (seed % 4 + 1) as usize;
        let mut e = random_engine(users);
        let handles: Vec<_> = DEVICES.iter().map(|d| e.device(d)).collect();
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for _ in 0..5_000 {
            let h = handles[rng.below(handles.len() as u64) as usize];
            e.process(&random_event(&mut rng, h));
            // Invariants that must hold after every event.
            for s in e.states() {
                assert!(
                    s.x.is_finite() && s.y.is_finite(),
                    "seed {seed}: non-finite cursor"
                );
                assert!(
                    s.touches.len() <= keymate_core::engine::MAX_TOUCH_CONTACTS,
                    "seed {seed}: touch bound"
                );
            }
            if rng.below(200) == 0 {
                // Occasional reassignment must not hand held state to the new owner.
                let d = DEVICES[rng.below(DEVICES.len() as u64) as usize];
                let u = format!("user-{}", rng.below(users as u64) + 1);
                e.assign(d, &u).unwrap();
            }
        }
        for d in DEVICES {
            e.disconnect(d);
        }
        for s in e.states() {
            assert!(
                s.keys.is_empty() && s.buttons.is_empty() && s.touches.is_empty(),
                "seed {seed}: stuck state for {}",
                s.user_id()
            );
        }
        assert_eq!(
            e.sequence(),
            e.processed_events(),
            "seed {seed}: sequence counts accepted events"
        );
    }
}

#[test]
fn per_device_disconnect_releases_only_that_devices_contribution() {
    for seed in 1..=32u64 {
        let mut e = random_engine(1);
        let (a, b) = (e.device("kb-1"), e.device("kb-2"));
        let mut rng = Rng((seed * 7919) | 1);
        let mut held_a = [false; 256];
        let mut held_b = [false; 256];
        for _ in 0..2_000 {
            let vk = rng.below(256) as usize;
            let down = rng.below(2) == 0;
            let (h, held) = if rng.below(2) == 0 {
                (a, &mut held_a)
            } else {
                (b, &mut held_b)
            };
            if e.process(&InputEvent::key(h, vk as i32, down)) {
                held[vk] = down;
            }
        }
        e.disconnect("kb-1");
        let s = e.state("user-1").unwrap();
        for (vk, held) in held_b.iter().enumerate() {
            assert_eq!(s.keys.contains(vk as u8), *held, "seed {seed}: vk {vk}");
        }
    }
}

#[test]
fn users_never_observe_each_others_keys_or_buttons() {
    let mut e = random_engine(2);
    let (k1, k2, m1, m2) = (
        e.device("kb-1"),
        e.device("kb-2"),
        e.device("mouse-1"),
        e.device("mouse-2"),
    );
    // DEVICES order alternates users: kb-1→user-1, kb-2→user-2, kb-3→user-1, mouse-1→user-2, mouse-2→user-1.
    let mut rng = Rng(42);
    for _ in 0..20_000 {
        let vk = rng.below(256) as i32;
        let h = [k1, k2][rng.below(2) as usize];
        e.process(&InputEvent::key(h, vk, rng.below(2) == 0));
        let m = [m1, m2][rng.below(2) as usize];
        e.process(&InputEvent::button(m, MouseButton::Left, rng.below(2) == 0));
    }
    e.disconnect("kb-1");
    e.disconnect("mouse-2");
    assert!(
        e.state("user-1").unwrap().keys.is_empty() && e.state("user-1").unwrap().buttons.is_empty()
    );
    e.disconnect("kb-2");
    e.disconnect("mouse-1");
    assert!(
        e.state("user-2").unwrap().keys.is_empty() && e.state("user-2").unwrap().buttons.is_empty()
    );
}

#[test]
fn random_configs_round_trip_through_json() {
    let mut rng = Rng(7);
    for i in 0..200 {
        let mut c = KeyMateConfig::create_default();
        c.profiles[0].sensitivity = 0.05 + (rng.below(1_000_000) as f64) / 52_631.0;
        c.profiles[1].cursor_size = 12.0 + (rng.below(116_000) as f64) / 1000.0;
        c.profiles[0].workspace = Some(RectD::new(
            -(rng.below(5000) as f64) / 3.0,
            rng.below(5000) as f64 * 1.000_001,
            1.0 + rng.below(4000) as f64 / 7.0,
            1.0 + rng.below(4000) as f64,
        ));
        c.conflict_timeout_milliseconds = 100 + rng.below(59_900) as i32;
        c.assignments
            .insert(format!("HID\\VID_{:04X}&PID_{i}", i * 31), "user-2".into());
        c.validate().unwrap();
        let json = c.to_json();
        let (back, _) = config::parse(json.as_bytes()).unwrap();
        assert_eq!(back.to_json(), json, "iteration {i}");
        assert_eq!(
            back.profiles[0].sensitivity.to_bits(),
            c.profiles[0].sensitivity.to_bits()
        );
    }
}

#[test]
fn fuzzed_config_bytes_never_panic() {
    let base = fixture("rich-config.json").into_bytes();
    let mut rng = Rng(99);
    for _ in 0..3_000 {
        let mut b = base.clone();
        for _ in 0..1 + rng.below(8) {
            if b.is_empty() {
                break;
            }
            let i = rng.below(b.len() as u64) as usize;
            match rng.below(3) {
                0 => b[i] = rng.below(256) as u8,
                1 => {
                    b.remove(i);
                }
                _ => b.truncate(i),
            }
        }
        if let Ok((c, _)) = config::parse(&b) {
            let _ = c.validate();
        }
    }
}
