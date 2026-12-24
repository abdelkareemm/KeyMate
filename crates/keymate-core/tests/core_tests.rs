//! Port of tests/KeyMate.Tests (the 40 C# core tests), one `#[test]` per C# `Test(...)`, same names and checks.
use keymate_core::clipboard::{ClipboardBroker, ClipboardTarget, LogicalClipboard};
use keymate_core::config::{self, ConfigStore};
use keymate_core::conflict::{ActionScope, ConflictArbiter, ConflictManager};
use keymate_core::engine::{InputEngine, UserInputState};
use keymate_core::layouts::{self, MonitorInfo};
use keymate_core::ownership::{WindowIdentity, WindowOwnership, WindowOwnershipManager};
use keymate_core::rules::ApplicationRuleResolver;
use keymate_core::shortcuts::{ShortcutChord, ShortcutIssueSeverity, ShortcutPolicy};
use keymate_core::*;
use std::fs;
use std::path::PathBuf;

fn engine() -> InputEngine {
    let mut c = KeyMateConfig::create_default();
    for (d, u) in [
        ("keyboard-a", "user-1"),
        ("mouse-a", "user-1"),
        ("keyboard-b", "user-2"),
        ("mouse-b", "user-2"),
    ] {
        c.assignments.insert(d, u.into());
    }
    InputEngine::new(c).unwrap()
}

/// Mirrors the C# `new InputEvent(device, kind, ...)` call sites.
fn send(e: &mut InputEngine, device: &str, ev: impl FnOnce(DeviceHandle) -> InputEvent) -> bool {
    let h = e.device(device);
    e.process(&ev(h))
}
fn key(e: &mut InputEngine, device: &str, vk: i32, down: bool) -> bool {
    send(e, device, |h| InputEvent::key(h, vk, down))
}
fn st<'a>(e: &'a InputEngine, user: &str) -> &'a UserInputState {
    e.state(user).unwrap()
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "KeyMate-core-tests-{tag}-{}",
            keymate_core::time::new_guid_n()
        ));
        fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ms(v: u64) -> std::time::Duration {
    std::time::Duration::from_millis(v)
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> RectD {
    RectD::new(x, y, w, h)
}

#[test]
fn shared_desktop_defaults() {
    let c = KeyMateConfig::create_default();
    c.validate().unwrap();
    assert!(
        c.profiles.len() == 2 && c.mode == OperatingMode::SharedDesktop && !c.ownership_enabled
    );
    assert!(
        c.profiles
            .iter()
            .all(|p| p.show_cursor && !p.restrict_to_workspace),
        "Default restrictions enabled"
    );
}

#[test]
fn stable_identities_and_identical_models() {
    let id = |p: &str, s: Option<&str>, c: Option<&str>| DeviceInfo::stable_id(p, s, c).unwrap();
    assert_eq!(
        id("HID#a", None, None),
        id("hid#A", None, None),
        "Case normalization"
    );
    assert_ne!(
        id("HID#a", None, None),
        id("HID#b", None, None),
        "Identical device paths collapsed"
    );
    assert_eq!(
        id("port1#COL01", Some("SERIAL"), Some("CONTAINER")),
        id("port2#COL01", Some("SERIAL"), Some("CONTAINER")),
        "Serial identity changed across ports"
    );
    assert_ne!(
        id("port1#COL01", Some("SERIAL"), Some("CONTAINER")),
        id("port1#COL02", Some("SERIAL"), Some("CONTAINER")),
        "Composite collections merged"
    );
}

#[test]
fn modifier_isolation() {
    let mut e = engine();
    key(&mut e, "keyboard-a", 160, true);
    key(&mut e, "keyboard-b", 162, true);
    assert!(
        st(&e, "user-1").shift()
            && !st(&e, "user-1").control()
            && !st(&e, "user-2").shift()
            && st(&e, "user-2").control(),
        "Modifiers leaked"
    );
}

#[test]
fn same_user_two_keyboards_reference_counted_cleanup() {
    let mut e = engine();
    e.assign("keyboard-b", "user-1").unwrap();
    key(&mut e, "keyboard-a", 160, true);
    key(&mut e, "keyboard-b", 160, true);
    e.disconnect("keyboard-a");
    assert!(st(&e, "user-1").shift(), "Other held key released");
    key(&mut e, "keyboard-b", 160, false);
    assert!(!st(&e, "user-1").shift(), "Stuck modifier");
}

#[test]
fn mouse_drag_and_button_combinations_isolated() {
    let mut e = engine();
    send(&mut e, "mouse-a", |h| {
        InputEvent::button(h, MouseButton::Left, true)
    });
    send(&mut e, "mouse-a", |h| {
        InputEvent::button(h, MouseButton::X1, true)
    });
    send(&mut e, "mouse-b", |h| InputEvent::moved(h, 30.0, 40.0));
    assert!(
        st(&e, "user-1").dragging()
            && st(&e, "user-1").buttons.len() == 2
            && !st(&e, "user-2").dragging()
            && st(&e, "user-2").x == 30.0,
        "Mouse state leaked"
    );
    e.disconnect("mouse-a");
    assert_eq!(st(&e, "user-1").buttons.len(), 0, "Stuck button");
}

#[test]
fn all_keys_including_extended_and_repeats() {
    let mut e = engine();
    for k in [13, 9, 91, 112, 37, 96, 176, 165] {
        key(&mut e, "keyboard-a", k, true);
        key(&mut e, "keyboard-a", k, true);
    }
    assert_eq!(st(&e, "user-1").keys.len(), 8, "Repeats duplicate state");
    e.reset();
    assert!(e.states().all(|s| s.keys.is_empty()), "Reset stuck key");
}

#[test]
fn reassignment_releases_previous_owner() {
    let mut e = engine();
    key(&mut e, "keyboard-a", 17, true);
    e.assign("keyboard-a", "user-2").unwrap();
    assert!(!st(&e, "user-1").control(), "Reassignment leaked modifier");
    assert!(!st(&e, "user-2").control(), "New owner inherited state");
}

#[test]
fn negative_monitor_coordinates_and_workspace_opt_in() {
    let mut e = engine();
    e.desktop_bounds = Some(rect(-1920.0, -1080.0, 3840.0, 2160.0));
    send(&mut e, "mouse-a", |h| {
        InputEvent::absolute(h, -1600.0, -900.0)
    });
    assert_eq!(st(&e, "user-1").x, -1600.0, "Negative coordinates lost");
    let p = &mut e.config_mut().profiles[0];
    p.workspace = Some(rect(0.0, 0.0, 960.0, 1080.0));
    p.restrict_to_workspace = true;
    send(&mut e, "mouse-a", |h| InputEvent::moved(h, -5.0, -5.0));
    assert!(
        st(&e, "user-1").x == 0.0 && st(&e, "user-1").y == 0.0,
        "Boundary violation"
    );
    send(&mut e, "mouse-b", |h| {
        InputEvent::absolute(h, -1500.0, -100.0)
    });
    assert_eq!(st(&e, "user-2").x, -1500.0, "Other user restricted");
}

#[test]
fn scroll_directions_and_sensitivities() {
    let mut e = engine();
    e.config_mut().profiles[0].sensitivity = 2.0;
    e.config_mut().profiles[0].scroll_speed = 0.5;
    send(&mut e, "mouse-a", |h| InputEvent::moved(h, 5.0, 6.0));
    send(&mut e, "mouse-a", |h| InputEvent::scroll(h, 120.0, false));
    send(&mut e, "mouse-a", |h| InputEvent::scroll(h, -120.0, true));
    let s = st(&e, "user-1");
    assert!(
        s.x == 10.0 && s.y == 12.0 && s.vertical_scroll == 60.0 && s.horizontal_scroll == -60.0,
        "Scale incorrect"
    );
}

#[test]
fn double_click_state_per_user() {
    let mut e = engine();
    let t = 5_000_000_i64;
    send(&mut e, "mouse-a", |h| {
        InputEvent::button(h, MouseButton::Left, true).at(t)
    });
    send(&mut e, "mouse-a", |h| {
        InputEvent::button(h, MouseButton::Left, false).at(t)
    });
    send(&mut e, "mouse-a", |h| {
        InputEvent::button(h, MouseButton::Left, true).at(t + 100_000)
    });
    assert!(
        st(&e, "user-1").click_count == 2 && st(&e, "user-2").click_count == 0,
        "Double click merged"
    );
}

#[test]
fn touch_contact_lifecycle_by_source() {
    let mut e = engine();
    e.assign("touch-a", "user-1").unwrap();
    e.assign("touch-b", "user-1").unwrap();
    send(&mut e, "touch-a", |h| {
        InputEvent::touch(h, InputKind::TouchDown, 1, 1.0, 2.0)
    });
    send(&mut e, "touch-b", |h| {
        InputEvent::touch(h, InputKind::TouchDown, 1, 3.0, 4.0)
    });
    assert_eq!(st(&e, "user-1").touches.len(), 2, "Contact IDs collided");
    e.disconnect("touch-a");
    assert_eq!(st(&e, "user-1").touches.len(), 1, "Wrong contacts removed");
    send(&mut e, "touch-b", |h| {
        InputEvent::touch(h, InputKind::TouchUp, 1, 0.0, 0.0)
    });
    assert_eq!(st(&e, "user-1").touches.len(), 0, "Stuck touch");
}

#[test]
fn feedback_loops_and_malformed_events_rejected() {
    let mut e = engine();
    assert!(
        !send(&mut e, "mouse-a", |h| InputEvent::moved(h, 1.0, 2.0)
            .synthetic()),
        "Synthetic loop accepted"
    );
    assert!(!key(&mut e, "unknown", 13, true), "Unknown source accepted");
    assert!(
        !send(&mut e, "mouse-a", |h| InputEvent::moved(h, f64::NAN, 1.0)),
        "NaN accepted"
    );
    assert!(
        !key(&mut e, "keyboard-a", 99999, true),
        "Invalid key accepted"
    );
    assert_eq!(e.sequence(), 0, "Rejected event changed sequence");
}

#[test]
fn conflict_leases_only_block_same_object() {
    let mut m = ConflictManager::new();
    let now = 1_000_000;
    assert!(
        m.try_acquire("window1/field1", "u1", now, ms(1000))
            .unwrap(),
        "Acquire failed"
    );
    assert!(
        !m.try_acquire("window1/field1", "u2", now, ms(1000))
            .unwrap(),
        "Conflict allowed"
    );
    assert!(
        m.try_acquire("window1/field2", "u2", now, ms(1000))
            .unwrap(),
        "Whole app locked"
    );
    assert!(
        m.try_acquire("window1/field1", "u2", now + 2000, ms(1000))
            .unwrap(),
        "Expired lease blocked"
    );
    m.release("window1/field1", "u1");
    assert_eq!(
        m.owner("window1/field1", now + 2000),
        Some("u2"),
        "Nonowner released lease"
    );
    m.release_user("u2");
    assert_eq!(
        m.owner("window1/field1", now + 2000),
        None,
        "User cleanup failed"
    );
}

#[test]
fn clipboard_sharing_needs_approval_and_remains_memory_only() {
    let mut c = LogicalClipboard::new();
    c.set("u1", "test").unwrap();
    assert!(!c.transfer("u1", "u2", true), "Sharing enabled by default");
    c.sharing_enabled = true;
    assert!(!c.transfer("u1", "u2", false), "Approval ignored");
    assert!(
        c.transfer("u1", "u2", true) && c.get("u2") == Some("test"),
        "Transfer failed"
    );
    c.clear();
    assert_eq!(c.get("u1"), None, "Clear failed");
}

#[test]
fn optional_ownership_transfer_and_stale_window_reuse() {
    let mut m = WindowOwnershipManager::new();
    let w = WindowIdentity::new(123, 42, 100);
    assert!(m.claim(w, "u1").unwrap(), "Claim failed");
    assert!(m.can_interact(&w, "u2"), "Ownership enforced by default");
    m.enabled = true;
    assert!(!m.can_interact(&w, "u2"), "Owner ignored");
    assert!(
        !m.update(w, "u2", WindowOwnership::owned("u2", false)),
        "Nonowner transfer allowed"
    );
    assert!(
        m.update(w, "u1", WindowOwnership::owned("u2", false)),
        "Transfer failed"
    );
    assert!(
        m.update(w, "u2", WindowOwnership::owned("u2", false).locked(true)),
        "Lock failed"
    );
    assert!(!m.release(&w, "u2"), "Locked window released");
    assert!(m.unlock(w, "u2"), "Owner unlock failed");
    let reused = WindowIdentity::new(123, 43, 200);
    assert!(m.can_interact(&reused, "u1"), "HWND reuse inherited owner");
    m.prune([reused]);
    assert_eq!(m.get(&w).owner_id, None, "Stale window retained");
}

#[test]
fn odd_monitor_splits_preserve_all_pixels() {
    let regions = layouts::vertical_split(rect(-1920.0, 0.0, 1921.0, 1080.0), 3).unwrap();
    assert!(
        regions.len() == 3 && regions.iter().map(|r| r.width).sum::<f64>() == 1921.0,
        "Split lost pixels"
    );
    assert!(
        regions[0].x == -1920.0
            && regions[1].x == regions[0].x + regions[0].width
            && regions[2].x + regions[2].width == 1.0,
        "Split gap or overlap"
    );
}

#[test]
fn atomic_persistence_backup_and_restart() {
    let temp = TempDir::new("atomic");
    let store = ConfigStore::new(temp.join("config.json"));
    let mut c = KeyMateConfig::create_default();
    store.save(&c).unwrap();
    c.profiles[0].name = "Changed".into();
    store.save(&c).unwrap();
    assert_eq!(
        store.load().config.profiles[0].name,
        "Changed",
        "Restart lost profile"
    );
    assert!(store.backup_path().exists(), "Missing backup");
    fs::write(store.path(), "{ corrupt").unwrap();
    let recovered = store.load();
    assert!(
        recovered.config.profiles[0].name == "User 1" && recovered.recovery_message.is_some(),
        "Backup recovery failed"
    );
    store.save(&recovered.config).unwrap();
    let corrupt = fs::read_dir(&temp.0)
        .unwrap()
        .filter(|f| {
            f.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".corrupt-")
        })
        .count();
    assert_eq!(corrupt, 1, "Corrupt original lost");
}

#[test]
fn malformed_import_preserves_working_configuration() {
    let temp = TempDir::new("import");
    let store = ConfigStore::new(temp.join("import.json"));
    store.save(&KeyMateConfig::create_default()).unwrap();
    let original = fs::read(store.path()).unwrap();
    let malformed = temp.join("bad.json");
    fs::write(&malformed, "{\"Profiles\":null}").unwrap();
    assert!(
        matches!(store.import(&malformed), Err(Error::InvalidData(_))),
        "Malformed import accepted"
    );
    assert_eq!(
        fs::read(store.path()).unwrap(),
        original,
        "Working config overwritten"
    );
}

#[test]
fn version_migration_and_future_version_recovery() {
    let temp = TempDir::new("migrate");
    let p = temp.join("migration.json");
    let json = KeyMateConfig::create_default().to_json().replace(
        &format!(
            "\"SchemaVersion\": {}",
            KeyMateConfig::CURRENT_SCHEMA_VERSION
        ),
        "\"SchemaVersion\": 1",
    );
    assert!(
        json.contains("\"SchemaVersion\": 1"),
        "Fixture not downgraded"
    );
    fs::write(&p, &json).unwrap();
    let c = ConfigStore::new(&p).load().config;
    assert!(
        c.schema_version == KeyMateConfig::CURRENT_SCHEMA_VERSION && c.profiles.len() == 2,
        "Migration failed"
    );
    fs::write(&p, "{\"SchemaVersion\":999}").unwrap();
    let r = ConfigStore::new(&p).load();
    assert!(
        r.recovery_message.is_some() && fs::read_to_string(&p).unwrap().contains("999"),
        "Future config overwritten"
    );
}

#[test]
fn config_validation_rejects_privilege_and_geometry_mistakes() {
    let mutations: [fn(&mut KeyMateConfig); 6] = [
        |c| {
            let p = c.profiles[0].clone();
            c.profiles.push(p)
        },
        |c| {
            c.assignments.insert("d", "ghost".into());
        },
        |c| c.profiles[0].sensitivity = f64::NAN,
        |c| c.profiles[0].color = "red".into(),
        |c| c.profiles[0].restrict_to_workspace = true,
        |c| c.profiles[0].workspace = Some(rect(0.0, 0.0, -1.0, 5.0)),
    ];
    for (i, mutate) in mutations.iter().enumerate() {
        let mut c = KeyMateConfig::create_default();
        mutate(&mut c);
        assert!(
            matches!(c.validate(), Err(Error::InvalidData(_))),
            "Invalid config accepted (#{i})"
        );
    }
}

#[test]
fn import_export_roundtrip() {
    let temp = TempDir::new("roundtrip");
    let store = ConfigStore::new(temp.join("roundtrip.json"));
    let mut c = KeyMateConfig::create_default();
    c.assignments.insert("ABC", "user-2".into());
    store.export(&c, temp.join("export.json")).unwrap();
    let result = store.import(temp.join("export.json")).unwrap();
    assert_eq!(
        result.assignments.get("abc").map(String::as_str),
        Some("user-2"),
        "Assignment comparer lost"
    );
}

#[test]
fn repeated_activation_reconnect_stress() {
    let mut e = engine();
    for i in 0..10000 {
        key(&mut e, "keyboard-a", 160, true);
        send(&mut e, "mouse-a", |h| {
            InputEvent::button(h, MouseButton::Left, true)
        });
        e.disconnect("keyboard-a");
        e.disconnect("mouse-a");
        if i % 10 == 0 {
            e.reset();
        }
    }
    assert!(
        e.states()
            .all(|s| s.keys.is_empty() && s.buttons.is_empty()),
        "Stress stuck state"
    );
}

#[test]
fn mixed_simultaneous_streams_preserve_deterministic_order() {
    let mut e = engine();
    let (ma, mb, ka, kb) = (
        e.device("mouse-a"),
        e.device("mouse-b"),
        e.device("keyboard-a"),
        e.device("keyboard-b"),
    );
    for _ in 0..100000 {
        e.process(&InputEvent::moved(ma, 1.0, 0.0));
        e.process(&InputEvent::key(kb, 65, true));
        e.process(&InputEvent::moved(mb, 0.0, 1.0));
        e.process(&InputEvent::key(ka, 160, true));
        e.process(&InputEvent::key(kb, 65, false));
        e.process(&InputEvent::key(ka, 160, false));
    }
    assert!(
        e.sequence() == 600000
            && e.ignored_events() == 0
            && st(&e, "user-1").x == 100000.0
            && st(&e, "user-2").y == 100000.0,
        "Stream ordering or loss"
    );
    assert!(
        e.states().all(|s| s.keys.is_empty()),
        "Mixed stream stuck key"
    );
}

#[test]
fn overflow_input_rejected_without_poisoning_state() {
    let mut e = engine();
    e.config_mut().profiles[0].sensitivity = 20.0;
    assert!(
        !send(&mut e, "mouse-a", |h| InputEvent::moved(h, f64::MAX, 0.0)),
        "Overflow accepted"
    );
    assert_eq!(st(&e, "user-1").x, 0.0, "State poisoned");
}

#[test]
fn position_reset_uses_validated_monitor_and_workspace_bounds() {
    let mut e = engine();
    e.desktop_bounds = Some(rect(-100.0, 0.0, 200.0, 100.0));
    e.set_position("user-1", 1000.0, -50.0).unwrap();
    assert!(
        st(&e, "user-1").x == 99.0 && st(&e, "user-1").y == 0.0,
        "Desktop clamp failed"
    );
    e.config_mut().profiles[0].restrict_to_workspace = true;
    e.config_mut().profiles[0].workspace = Some(rect(-50.0, 20.0, 40.0, 40.0));
    e.set_position("user-1", 100.0, 100.0).unwrap();
    assert!(
        st(&e, "user-1").x == -11.0 && st(&e, "user-1").y == 59.0,
        "Workspace clamp failed"
    );
    assert!(
        matches!(
            e.set_position("user-1", f64::NAN, 0.0),
            Err(Error::Argument(_))
        ),
        "Nonfinite accepted"
    );
}

#[test]
fn touch_lifecycle_rejects_stray_moves_and_bounds_contacts() {
    let mut e = engine();
    assert!(
        !send(&mut e, "mouse-a", |h| InputEvent::touch(
            h,
            InputKind::TouchMove,
            7,
            0.0,
            0.0
        )),
        "Stray move accepted"
    );
    for i in 0..128 {
        assert!(
            send(&mut e, "mouse-a", |h| InputEvent::touch(
                h,
                InputKind::TouchDown,
                i,
                0.0,
                0.0
            )),
            "Valid contact rejected"
        );
    }
    assert!(
        !send(&mut e, "mouse-a", |h| InputEvent::touch(
            h,
            InputKind::TouchDown,
            129,
            0.0,
            0.0
        )),
        "Unbounded contacts accepted"
    );
    e.reset();
    assert_eq!(st(&e, "user-1").touches.len(), 0, "Touch reset failed");
}

// ---- Collaboration policy ----

#[test]
fn schema_v2_to_v3_migration_captures_workspaces_and_preserves_original() {
    let temp = TempDir::new("v2");
    let mut c = KeyMateConfig::create_default();
    c.profiles[0].workspace = Some(rect(0.0, 0.0, 960.0, 1080.0));
    c.profiles[0].restrict_to_workspace = true;
    c.profiles[0].monitor_id = Some("MON1".into());
    let mut node: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&c.to_json()).unwrap();
    for k in [
        "ConflictPolicy",
        "ClipboardMode",
        "SavedLayouts",
        "ActiveLayout",
    ] {
        node.remove(k);
    }
    node.insert("SchemaVersion".into(), 2.into());
    let p = temp.join("v2.json");
    fs::write(&p, serde_json::to_string(&node).unwrap()).unwrap();
    let store = ConfigStore::new(&p);
    let r = store.load();
    let m = &r.config;
    assert!(
        m.schema_version == 3
            && m.conflict_policy == ConflictPolicy::FirstInteraction
            && m.clipboard_mode == ClipboardMode::SharedSystem,
        "Defaults not applied"
    );
    let a = &m.saved_layouts[0].assignments;
    assert!(
        m.saved_layouts.len() == 1
            && m.active_layout.as_deref() == Some("Migrated layout")
            && a.len() == 1
            && a[0].user_id == "user-1"
            && a[0].restricted
            && a[0].monitor_id.as_deref() == Some("MON1"),
        "Workspace not migrated"
    );
    assert!(
        m.profiles[0].workspace == Some(rect(0.0, 0.0, 960.0, 1080.0))
            && m.profiles[0].restrict_to_workspace,
        "Profile workspace lost"
    );
    let bak = PathBuf::from(format!("{}.v2.bak", p.display()));
    assert!(
        bak.exists()
            && fs::read_to_string(&bak)
                .unwrap()
                .contains("\"SchemaVersion\":2"),
        "Pre-migration file not preserved"
    );
    assert!(
        r.recovery_message.as_deref().unwrap().contains("version 2"),
        "Migration not reported"
    );
    store.save(m).unwrap();
    let again = ConfigStore::new(&p).load();
    assert!(
        again.recovery_message.is_none() && again.config.saved_layouts.len() == 1,
        "Saved v3 not stable"
    );
    let v2plain = KeyMateConfig::create_default()
        .to_json()
        .replace("\"SchemaVersion\": 3", "\"SchemaVersion\": 2");
    let p2 = temp.join("v2plain.json");
    fs::write(&p2, v2plain).unwrap();
    assert!(
        ConfigStore::new(&p2).load().config.saved_layouts.is_empty(),
        "Layout invented for config without workspaces"
    );
}

#[test]
fn saved_layout_persistence_roundtrip() {
    let temp = TempDir::new("layouts");
    let store = ConfigStore::new(temp.join("layouts.json"));
    let mut c = KeyMateConfig::create_default();
    let mons = [
        MonitorInfo::new("A", rect(0.0, 0.0, 1920.0, 1080.0), true),
        MonitorInfo::new("B", rect(1920.0, 0.0, 1280.0, 1024.0), false),
    ];
    let ids: Vec<&str> = c.profiles.iter().map(|p| p.id.as_str()).collect();
    let layout = layouts::build(
        WorkspacePreset::OnePerMonitor,
        &ids,
        &mons,
        false,
        Some("Desk"),
    )
    .unwrap();
    c.saved_layouts.push(layout);
    c.active_layout = Some("Desk".into());
    c.conflict_policy = ConflictPolicy::OwnerPriority;
    c.clipboard_mode = ClipboardMode::PerUserLogical;
    store.save(&c).unwrap();
    let r = store.load().config;
    assert!(
        r.active_layout.as_deref() == Some("Desk")
            && r.saved_layouts[0].assignments[1].monitor_id.as_deref() == Some("B")
            && r.conflict_policy == ConflictPolicy::OwnerPriority
            && r.clipboard_mode == ClipboardMode::PerUserLogical,
        "Layout roundtrip lost data"
    );
}

#[test]
fn config_validation_rejects_bad_layouts_and_policies() {
    let mons = [MonitorInfo::new("A", rect(0.0, 0.0, 1920.0, 1080.0), true)];
    let assignment = |user: &str, region: RectD| WorkspaceAssignment {
        user_id: user.into(),
        region,
        ..Default::default()
    };
    let layout = |name: &str, assignments: Vec<WorkspaceAssignment>| SavedLayout {
        name: name.into(),
        assignments,
        ..Default::default()
    };
    #[allow(clippy::type_complexity)]
    let mutations: Vec<Box<dyn Fn(&mut KeyMateConfig)>> = vec![
        Box::new(|c| c.active_layout = Some("missing".into())),
        Box::new(move |c| {
            c.saved_layouts.push(layout(
                "x",
                vec![assignment("ghost", rect(0.0, 0.0, 10.0, 10.0))],
            ))
        }),
        Box::new(move |c| {
            c.saved_layouts.push(layout(
                "x",
                vec![assignment("user-1", rect(0.0, 0.0, 0.0, 10.0))],
            ))
        }),
        Box::new(move |c| {
            c.saved_layouts.push(layout("Dup", vec![]));
            c.saved_layouts.push(layout("dup", vec![]));
        }),
    ];
    for (i, mutate) in mutations.iter().enumerate() {
        let mut c = KeyMateConfig::create_default();
        mutate(&mut c);
        assert!(
            matches!(c.validate(), Err(Error::InvalidData(_))),
            "Invalid config accepted (#{i})"
        );
    }
    // (ConflictPolicy)99, (ClipboardMode)99 and SavedLayouts = null cannot be expressed in Rust types; the equivalent
    // is a file carrying them, which must be rejected.
    let json = KeyMateConfig::create_default().to_json();
    for (from, to) in [
        (
            "\"ConflictPolicy\": \"FirstInteraction\"",
            "\"ConflictPolicy\": 99",
        ),
        (
            "\"ClipboardMode\": \"SharedSystem\"",
            "\"ClipboardMode\": 99",
        ),
        ("\"SavedLayouts\": []", "\"SavedLayouts\": null"),
    ] {
        assert!(json.contains(from), "{from}");
        assert!(
            config::parse(json.replace(from, to).as_bytes()).is_err(),
            "Invalid config accepted: {to}"
        );
    }
    let mut ok = KeyMateConfig::create_default();
    ok.saved_layouts.push(
        layouts::build(
            WorkspacePreset::SideBySide,
            &["user-1", "user-2"],
            &mons,
            false,
            None,
        )
        .unwrap(),
    );
    ok.active_layout = Some("SIDEBYSIDE".into());
    ok.validate().unwrap();
}

#[test]
fn shortcut_parsing_normalizes_and_rejects_malformed_chords() {
    assert_eq!(
        ShortcutChord::parse(" ctrl + alt + f6 ")
            .unwrap()
            .to_string(),
        "Ctrl+Alt+F6",
        "Normalization"
    );
    assert_eq!(
        ShortcutChord::parse("Shift+Control+a").unwrap().to_string(),
        "Ctrl+Shift+A",
        "Modifier order"
    );
    assert!(
        ShortcutPolicy::is_windows_global(&ShortcutChord::parse("Win+L").unwrap()),
        "Win+L global"
    );
    assert_eq!(
        ShortcutChord::parse("Ctrl+PgDn").unwrap().key,
        "PageDown",
        "Named key alias"
    );
    let long = "x".repeat(200);
    for bad in [
        "",
        "Ctrl",
        "Ctrl+",
        "Ctrl+Ctrl+A",
        "A+B",
        "F25",
        "Ctrl+Alt+Foo",
        "A+Ctrl",
        long.as_str(),
    ] {
        assert!(ShortcutChord::parse(bad).is_none(), "Accepted {bad}");
    }
}

#[test]
fn shortcut_conflicts_detected_per_user_and_across_windows() {
    let mut c = KeyMateConfig::create_default();
    for (k, v) in [
        ("Ctrl+Alt+F6", "identify"),
        ("ctrl+alt+f6", "dup"),
        ("Ctrl+Alt+F11", "x"),
        ("Win+D", "x"),
        ("Alt+Tab", "x"),
        ("Ctrl+C", "x"),
        ("Q", "x"),
        ("nonsense", "x"),
    ] {
        c.profiles[0].shortcuts.insert(k, v.into());
    }
    c.profiles[1]
        .shortcuts
        .insert("Ctrl+Alt+F6", "identify".into());
    let issues = ShortcutPolicy::validate(&c.profiles);
    let has = |s: &str, sev: ShortcutIssueSeverity, u: Option<&str>| {
        issues
            .iter()
            .any(|i| i.shortcut == s && i.severity == sev && i.user_id.as_deref() == u)
    };
    let u1 = Some("user-1");
    assert!(
        has("Ctrl+Alt+F6", ShortcutIssueSeverity::Error, u1),
        "Duplicate after normalization missed"
    );
    assert!(
        has("Ctrl+Alt+F11", ShortcutIssueSeverity::Error, u1),
        "Emergency chord assignable"
    );
    assert!(
        has("Win+D", ShortcutIssueSeverity::Error, u1)
            && has("Alt+Tab", ShortcutIssueSeverity::Error, u1),
        "Windows global allowed"
    );
    assert!(
        has("Ctrl+C", ShortcutIssueSeverity::Warning, u1)
            && has("Q", ShortcutIssueSeverity::Warning, u1)
            && has("nonsense", ShortcutIssueSeverity::Error, u1),
        "Warnings missing"
    );
    assert!(
        has("Ctrl+Alt+F6", ShortcutIssueSeverity::Info, None),
        "Cross-user reuse not surfaced"
    );
    assert!(
        !issues
            .iter()
            .any(|i| i.user_id.as_deref() == Some("user-2")),
        "Legal per-user shortcut flagged"
    );
}

#[test]
fn action_scope_classification() {
    let s = |t: &str| {
        ShortcutPolicy::classify(&ShortcutChord::parse(t).unwrap_or_else(|| panic!("parse {t}")))
    };
    assert!(
        s("Alt+F4") == ActionScope::Destructive
            && s("Win+L") == ActionScope::Destructive
            && s("Shift+Delete") == ActionScope::Destructive,
        "Destructive"
    );
    assert!(
        s("Win+E") == ActionScope::GlobalSystem && s("Alt+Tab") == ActionScope::GlobalSystem,
        "Global"
    );
    assert!(
        s("Ctrl+B") == ActionScope::SharedApplication && s("A") == ActionScope::Local,
        "Local"
    );
}

#[test]
fn conflict_arbiter_first_interaction_with_timeout_and_request_control() {
    let t0 = 0;
    let mut arb = ConflictArbiter::new(ConflictPolicy::FirstInteraction, Some(ms(1000))).unwrap();
    let mut notified = Vec::new();
    let l = ActionScope::Local;
    assert!(
        arb.request("slider", "u1", t0, l, None).unwrap().granted,
        "First denied"
    );
    let d = arb.request("slider", "u2", t0 + 500, l, None).unwrap();
    notified.extend(arb.drain_control_requested());
    assert!(
        !d.granted
            && d.holder_id.as_deref() == Some("u1")
            && notified.len() == 1
            && arb.pending_requests().len() == 1,
        "Conflict not arbitrated"
    );
    arb.request("slider", "u2", t0 + 600, l, None).unwrap();
    notified.extend(arb.drain_control_requested());
    assert_eq!(notified.len(), 1, "Duplicate request notification");
    assert!(
        arb.request("slider", "u1", t0 + 900, l, None)
            .unwrap()
            .granted,
        "Holder renewal denied"
    );
    assert!(
        !arb.request("slider", "u2", t0 + 1800, l, None)
            .unwrap()
            .granted,
        "Renewal ignored"
    );
    assert!(
        arb.request("slider", "u2", t0 + 2000, l, None)
            .unwrap()
            .granted
            && arb.pending_requests().is_empty(),
        "Expired lease not reclaimed"
    );
    assert!(
        arb.request("other", "u1", t0 + 2000, l, None)
            .unwrap()
            .granted,
        "Independent resources coupled"
    );
}

#[test]
fn conflict_arbiter_owner_priority_handoff_and_shared_policies() {
    let t0 = 0;
    let l = ActionScope::Local;
    let mut owner = ConflictArbiter::new(ConflictPolicy::OwnerPriority, None).unwrap();
    owner.request("win", "guest", t0, l, None).unwrap();
    assert!(
        owner
            .request("win", "alice", t0, l, Some("alice"))
            .unwrap()
            .granted,
        "Owner not prioritized"
    );
    assert!(
        !owner
            .request("win", "guest", t0, l, Some("alice"))
            .unwrap()
            .granted,
        "Guest preempted owner"
    );
    let dz = owner
        .request("win", "alice", t0, ActionScope::Destructive, Some("alice"))
        .unwrap();
    assert!(
        dz.granted && dz.requires_confirmation,
        "Owner destructive action must require confirmation"
    );
    let mut hand = ConflictArbiter::new(ConflictPolicy::ExplicitHandoff, Some(ms(10))).unwrap();
    hand.request("doc", "u1", t0, l, None).unwrap();
    assert!(
        !hand
            .request("doc", "u2", t0 + 3_600_000, l, None)
            .unwrap()
            .granted,
        "Handoff lease expired by time"
    );
    assert!(
        !hand.handoff("doc", "u2", "u2", t0),
        "Non-holder handed off"
    );
    assert!(
        hand.handoff("doc", "u1", "u2", t0)
            && hand.holder("doc", t0) == Some("u2")
            && hand.pending_requests().is_empty(),
        "Handoff failed"
    );
    hand.release_user("u2");
    assert_eq!(hand.holder("doc", t0), None, "ReleaseUser kept lease");
    let mut shared = ConflictArbiter::new(ConflictPolicy::Shared, None).unwrap();
    assert!(
        shared.request("x", "u1", t0, l, None).unwrap().granted
            && shared.request("x", "u2", t0, l, None).unwrap().granted,
        "Shared blocked"
    );
    let g = ActionScope::GlobalSystem;
    assert!(
        shared.request("os", "u1", t0, g, None).unwrap().granted
            && !shared.request("os", "u2", t0, g, None).unwrap().granted,
        "Global action not exclusive"
    );
    let del = shared
        .request("del", "u1", t0, ActionScope::Destructive, None)
        .unwrap();
    assert!(
        del.granted && del.requires_confirmation,
        "Destructive needs confirmation"
    );
}

#[test]
fn clipboard_modes_and_approval_flow() {
    let mut sys = ClipboardBroker::new(ClipboardMode::SharedSystem);
    assert!(
        sys.copy("u1", "a").unwrap() == ClipboardTarget::SystemClipboard
            && sys.paste("u1").is_none()
            && sys.request_transfer("u1", "u2").is_none(),
        "Shared system mode"
    );
    let mut per = ClipboardBroker::new(ClipboardMode::PerUserLogical);
    assert!(
        per.copy("u1", "one").unwrap() == ClipboardTarget::LogicalClipboard
            && per.copy("u2", "two").unwrap() == ClipboardTarget::LogicalClipboard,
        "Logical copy"
    );
    assert!(
        per.paste("u1") == Some("one") && per.paste("u2") == Some("two"),
        "Per-user isolation"
    );
    let req = per.request_transfer("u1", "u2").unwrap();
    assert!(!per.approve(req.id, "u1"), "Sender approved own transfer");
    assert_eq!(per.paste("u2"), Some("two"), "Transferred without approval");
    assert!(
        per.approve(req.id, "u2")
            && per.paste("u2") == Some("one")
            && per.pending_transfers().is_empty(),
        "Approved transfer failed"
    );
    let r2 = per.request_transfer("u2", "u1").unwrap();
    assert!(
        per.deny(r2.id) && !per.approve(r2.id, "u1"),
        "Denied transfer applied"
    );
    let mut exp = ClipboardBroker::new(ClipboardMode::ExplicitCommands);
    assert!(
        exp.copy("u1", "x").unwrap() == ClipboardTarget::Rejected
            && exp.copy_explicit("u1", "x").unwrap()
            && exp.paste("u1") == Some("x"),
        "Explicit mode"
    );
    let mut off = ClipboardBroker::new(ClipboardMode::Disabled);
    assert!(
        off.copy("u1", "x").unwrap() == ClipboardTarget::Rejected
            && !off.copy_explicit("u1", "x").unwrap()
            && off.paste("u1").is_none(),
        "Disabled mode leaked"
    );
    per.clear();
    assert!(per.paste("u1").is_none(), "Clear failed");
}

#[test]
fn workspace_presets_cover_single_and_multi_monitor_setups() {
    let one = [MonitorInfo::new("A", rect(0.0, 0.0, 1920.0, 1080.0), true)];
    let two = [
        MonitorInfo::new("B", rect(1920.0, 0.0, 1280.0, 1024.0), false),
        MonitorInfo::new("A", rect(0.0, 0.0, 1920.0, 1080.0), true),
    ];
    let mut three = two.to_vec();
    three.push(MonitorInfo::new(
        "C",
        rect(-1024.0, 0.0, 1024.0, 768.0),
        false,
    ));
    let users2 = ["u1", "u2"];
    let users3 = ["u1", "u2", "u3"];
    let b = |p, u: &[&str], m: &[MonitorInfo], r| layouts::build(p, u, m, r, None).unwrap();
    let shared = b(WorkspacePreset::Shared, &users2, &two, false);
    assert!(
        shared
            .assignments
            .iter()
            .all(|a| a.region == rect(0.0, 0.0, 3200.0, 1080.0) && !a.restricted),
        "Shared"
    );
    let sbs = b(WorkspacePreset::SideBySide, &users2, &one, false);
    assert!(
        sbs.assignments[0].region == rect(0.0, 0.0, 960.0, 1080.0)
            && sbs.assignments[1].region == rect(960.0, 0.0, 960.0, 1080.0)
            && sbs.assignments.iter().all(|a| !a.restricted),
        "Side by side (restriction must stay opt-in)"
    );
    let tb = b(WorkspacePreset::TopBottom, &users2, &one, true);
    assert!(
        tb.assignments[1].region == rect(0.0, 540.0, 1920.0, 540.0)
            && tb.assignments.iter().all(|a| a.restricted),
        "Top/bottom"
    );
    let pm = b(WorkspacePreset::OnePerMonitor, &users2, &two, false);
    assert!(
        pm.assignments[0].monitor_id.as_deref() == Some("A")
            && pm.assignments[1].monitor_id.as_deref() == Some("B")
            && pm.assignments[1].region == two[0].bounds,
        "Primary first ordering"
    );
    let pm3 = b(WorkspacePreset::OnePerMonitor, &users3, &three, false);
    let mut ids: Vec<_> = pm3
        .assignments
        .iter()
        .map(|a| a.monitor_id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 3, "Three monitors three users");
    let crowd = b(WorkspacePreset::OnePerMonitor, &users3, &one, false);
    assert!(
        crowd.assignments.len() == 3
            && crowd
                .assignments
                .iter()
                .map(|a| a.region.width)
                .sum::<f64>()
                == 1920.0,
        "Users beyond monitors not split"
    );
    let sp = b(WorkspacePreset::SharedPrimary, &users2, &two, false);
    assert!(
        sp.assignments
            .iter()
            .all(|a| a.monitor_id.as_deref() == Some("A")),
        "Shared primary"
    );
    let pa = b(WorkspacePreset::PresenterAudience, &users3, &two, false);
    assert!(
        pa.assignments[0].monitor_id.is_none()
            && pa.assignments[1..]
                .iter()
                .all(|a| a.monitor_id.as_deref() == Some("B")),
        "Presenter/audience"
    );
    let mut c = KeyMateConfig::create_default();
    layouts::apply(
        &mut c,
        &b(
            WorkspacePreset::SideBySide,
            &["user-1", "user-2", "ghost"],
            &one,
            true,
        ),
    );
    c.validate().unwrap();
    assert!(
        c.profiles[1].workspace == Some(rect(640.0, 0.0, 640.0, 1080.0))
            && c.profiles[1].restrict_to_workspace,
        "Apply"
    );
    assert!(
        matches!(
            layouts::build(WorkspacePreset::Custom, &users2, &one, false, None),
            Err(Error::Argument(_))
        ),
        "Custom built"
    );
}

#[test]
fn layouts_survive_monitor_reconnection_and_resolution_change() {
    let two = [
        MonitorInfo::new("A", rect(0.0, 0.0, 1920.0, 1080.0), true),
        MonitorInfo::new("B", rect(1920.0, 0.0, 1280.0, 1024.0), false),
    ];
    let saved = layouts::build(
        WorkspacePreset::OnePerMonitor,
        &["u1", "u2"],
        &two,
        true,
        None,
    )
    .unwrap();
    let same = layouts::reconcile(&saved, &two).unwrap();
    assert!(
        same.assignments.iter().all(|a| !a.fallback)
            && same.assignments[1].region == saved.assignments[1].region,
        "Identity reconcile changed layout"
    );
    let only_a = layouts::reconcile(&saved, &two[..1]).unwrap();
    assert!(
        only_a.assignments[1].fallback
            && only_a.assignments[1].monitor_id.as_deref() == Some("A")
            && only_a.assignments[1].region == two[0].bounds,
        "Disconnected monitor not mapped to primary"
    );
    let back = layouts::reconcile(&saved, &two).unwrap();
    assert!(
        back.assignments[1].monitor_id.as_deref() == Some("B") && !back.assignments[1].fallback,
        "Reconnected monitor not restored"
    );
    let sbs = layouts::build(
        WorkspacePreset::SideBySide,
        &["u1", "u2"],
        &two[..1],
        false,
        None,
    )
    .unwrap();
    let hidpi = layouts::reconcile(
        &sbs,
        &[MonitorInfo::new("A", rect(0.0, 0.0, 3840.0, 2160.0), true)],
    )
    .unwrap();
    assert_eq!(
        hidpi.assignments[1].region,
        rect(1920.0, 0.0, 1920.0, 2160.0),
        "Resolution change not rescaled"
    );
}

#[test]
fn application_rules_matching_auto_ownership_locks_compatibility() {
    let mut c = KeyMateConfig::create_default();
    c.application_rules.push(ApplicationRule {
        executable: "notepad.exe".into(),
        shared: false,
        owner_id: None,
        ..Default::default()
    });
    c.application_rules.push(ApplicationRule {
        executable: r"C:\Tools\notepad.exe".into(),
        owner_id: Some("user-2".into()),
        locked: true,
        ..Default::default()
    });
    c.application_rules.push(ApplicationRule {
        executable: "mspaint.exe".into(),
        shared: true,
        backend: "TargetableWithLimitations".into(),
        ..Default::default()
    });
    c.validate().unwrap();
    let m = |p: &str| ApplicationRuleResolver::matches(&c.application_rules, p);
    assert_eq!(
        m(r"c:\tools\NOTEPAD.EXE").unwrap().owner_id.as_deref(),
        Some("user-2"),
        "Full path must win"
    );
    assert_eq!(
        m(r"C:\Windows\notepad.exe").unwrap().owner_id,
        None,
        "File name match"
    );
    assert!(m(r"C:\x\calc.exe").is_none(), "Spurious match");
    assert_eq!(
        ApplicationRuleResolver::owner_for_new_window(
            &c,
            r"C:\Windows\notepad.exe",
            Some("user-1")
        ),
        None,
        "Auto-ownership while ownership disabled"
    );
    assert!(
        ApplicationRuleResolver::can_interact(&c, r"C:\Tools\notepad.exe", "user-1"),
        "Lock enforced while ownership disabled (shared default)"
    );
    c.ownership_enabled = true;
    assert_eq!(
        ApplicationRuleResolver::owner_for_new_window(
            &c,
            r"C:\Windows\notepad.exe",
            Some("user-1")
        ),
        Some("user-1"),
        "Launching user not auto-assigned"
    );
    assert_eq!(
        ApplicationRuleResolver::owner_for_new_window(&c, r"C:\Tools\notepad.exe", Some("user-1")),
        Some("user-2"),
        "Rule owner ignored"
    );
    assert_eq!(
        ApplicationRuleResolver::owner_for_new_window(&c, r"C:\x\mspaint.exe", Some("user-1")),
        None,
        "Shared app got owner"
    );
    assert!(
        !ApplicationRuleResolver::can_interact(&c, r"C:\Tools\notepad.exe", "user-1")
            && ApplicationRuleResolver::can_interact(&c, r"C:\Tools\notepad.exe", "user-2"),
        "Lock"
    );
    assert_eq!(
        ApplicationRuleResolver::compatibility(&c, r"C:\x\mspaint.exe"),
        CompatibilityLevel::TargetableWithLimitations,
        "Backend level"
    );
    c.compatibility_overrides
        .insert("mspaint.exe", CompatibilityLevel::MonitorOnly);
    assert_eq!(
        ApplicationRuleResolver::compatibility(&c, r"C:\x\mspaint.exe"),
        CompatibilityLevel::MonitorOnly,
        "Override"
    );
}

#[test]
fn color_palettes_defaults_high_contrast_and_next_color() {
    use keymate_core::palettes::*;
    assert_eq!(
        STANDARD,
        ["#168BFF", "#00A875", "#9868E8", "#F18A30", "#E85AA6", "#00B7CA"],
        "Default colors changed"
    );
    assert!(
        HIGH_CONTRAST
            .iter()
            .all(|h| contrast_ratio(h, "#FFFFFF").unwrap() >= 4.5),
        "High contrast palette below 4.5:1 on white"
    );
    assert!(
        (contrast_ratio("#000000", "#FFFFFF").unwrap() - 21.0).abs() < 1e-9,
        "Contrast formula"
    );
    for p in [&STANDARD[..], &HIGH_CONTRAST[..], &COLOR_BLIND_SAFE[..]] {
        let mut v: Vec<String> = p.iter().map(|s| s.to_ascii_uppercase()).collect();
        v.sort();
        v.dedup();
        assert_eq!(v.len(), 6, "Palette duplicates");
    }
    let c = KeyMateConfig::create_default();
    assert_eq!(next_color(&c.profiles, None), "#9868E8", "Next color");
    assert!(
        matches!(relative_luminance("red"), Err(Error::Argument(_))),
        "Bad color accepted"
    );
}

#[test]
fn profile_export_import_with_collision_handling_and_rollback() {
    use keymate_core::portability;
    let mut src = KeyMateConfig::create_default();
    src.profiles[0].display_name = "Alice".into();
    src.profiles[0]
        .shortcuts
        .insert("Ctrl+Alt+F6", "identify".into());
    let json = portability::export(&src.profiles[0]);
    let mut dst = KeyMateConfig::create_default();
    let added = portability::import(&mut dst, &json, false).unwrap();
    assert!(
        dst.profiles.len() == 3
            && added.id == "user-3"
            && added.display_name == "Alice"
            && added.shortcuts.get("Ctrl+Alt+F6").map(String::as_str) == Some("identify"),
        "Import with new id"
    );
    portability::import(&mut dst, &json, true).unwrap();
    assert!(
        dst.profiles.len() == 3 && dst.profiles[0].display_name == "Alice",
        "Replace"
    );
    let before = dst.profiles.len();
    let red = json.replace("#168BFF", "red");
    for bad in [
        "{}",
        "not json",
        "{\"Format\":\"keymate-profile\",\"Version\":9,\"Profile\":{}}",
        red.as_str(),
    ] {
        assert!(
            matches!(
                portability::import(&mut dst, bad, false),
                Err(Error::InvalidData(_))
            ),
            "Bad profile accepted: {bad}"
        );
    }
    assert_eq!(dst.profiles.len(), before, "Failed import mutated config");
    dst.validate().unwrap();
}
