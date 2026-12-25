//! Pure-logic tests ported from tests/KeyMate.App.Tests (routing settings, option mapping, shortcut chords,
//! executable normalisation). Annotation and WPF page tests belong to the app/overlay crates.
use keymate_core::routing::{RoutingSettings, MSG_UNREADABLE};
use keymate_core::rules::{normalize_executable, ApplicationRuleResolver};
use keymate_core::shortcuts::{chord_for, ShortcutChord, ShortcutIssueSeverity, ShortcutPolicy};
use keymate_core::{ApplicationRule, KeyMateConfig, OperatingMode};
use std::fs;
use std::path::PathBuf;

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "keymate-app-logic-tests-{}",
            keymate_core::time::new_guid_n()
        ));
        fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const USERS: [&str; 3] = ["user-1", "user-2", "user-3"];

#[test]
fn routing_settings_missing_file_gives_defaults() {
    let t = TempDir::new();
    let (s, problem) = RoutingSettings::load(t.0.join("none.json"));
    assert!(
        problem.is_none()
            && s.route_mouse
            && s.route_keyboard
            && s.hover_lease_milliseconds == 140
            && s.presentation_pointer_only
            && s.presentation_tool == "Pen"
            && !s.sdk_enabled
            && s.find_pointer_double_ctrl
    );
}

#[test]
fn routing_settings_from_older_file_turn_find_pointer_on() {
    let t = TempDir::new();
    let path = t.0.join("old.json");
    fs::write(
        &path,
        r#"{"Version":1,"RouteMouse":true,"SdkEnabled":false}"#,
    )
    .unwrap();
    let (s, problem) = RoutingSettings::load(&path);
    assert!(problem.is_none() && s.find_pointer_double_ctrl);
    let off = RoutingSettings {
        find_pointer_double_ctrl: false,
        ..Default::default()
    };
    off.save(&path).unwrap();
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("\"FindPointerDoubleCtrl\": false"));
    assert!(!RoutingSettings::load(&path).0.find_pointer_double_ctrl);
}

#[test]
fn routing_settings_round_trip() {
    let t = TempDir::new();
    let path = t.0.join("rt").join("routing.json");
    let mut s = RoutingSettings {
        route_keyboard: false,
        hover_lease_milliseconds: 300,
        presentation_tool: "Laser".into(),
        presentation_pointer_only: false,
        ..Default::default()
    };
    s.presentation_click_through.push("user-1".into());
    s.save(&path).unwrap();
    let (l, problem) = RoutingSettings::load(&path);
    assert!(
        problem.is_none()
            && !l.route_keyboard
            && l.hover_lease_milliseconds == 300
            && l.presentation_tool == "Laser"
            && !l.presentation_pointer_only
            && l.presentation_click_through == ["user-1"]
    );
}

#[test]
fn routing_settings_atomic_write_leaves_no_temp_file_and_overwrites() {
    let t = TempDir::new();
    let dir = t.0.join("atomic");
    let path = dir.join("routing.json");
    RoutingSettings {
        hover_lease_milliseconds: 200,
        ..Default::default()
    }
    .save(&path)
    .unwrap();
    RoutingSettings {
        hover_lease_milliseconds: 500,
        ..Default::default()
    }
    .save(&path)
    .unwrap();
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| *p != path)
        .collect();
    assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    assert_eq!(
        RoutingSettings::load(&path).0.hover_lease_milliseconds,
        500,
        "not overwritten"
    );
    let _: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
}

#[test]
fn routing_settings_corrupt_file_reports_problem_and_uses_defaults() {
    let t = TempDir::new();
    let path = t.0.join("corrupt.json");
    fs::write(&path, "{ not json").unwrap();
    let (s, problem) = RoutingSettings::load(&path);
    assert!(problem.as_deref() == Some(MSG_UNREADABLE) && s.hover_lease_milliseconds == 140);
}

#[test]
fn routing_settings_out_of_range_values_normalized() {
    let t = TempDir::new();
    let path = t.0.join("range.json");
    fs::write(&path, "{\"HoverLeaseMilliseconds\": 5, \"PresentationTool\": \"Flamethrower\", \"PresentationClickThrough\": null}").unwrap();
    let (s, problem) = RoutingSettings::load(&path);
    assert!(
        problem.is_none()
            && s.hover_lease_milliseconds == 40
            && s.presentation_tool == "Pen"
            && s.presentation_click_through.is_empty(),
        "hover={} tool={}",
        s.hover_lease_milliseconds,
        s.presentation_tool
    );
}

#[test]
fn options_settings_map_onto_router_options() {
    let o = RoutingSettings {
        route_mouse: false,
        route_keyboard: true,
        hide_system_cursor: false,
        background_clicks_during_drag: false,
        hover_lease_milliseconds: 5000,
        ..Default::default()
    }
    .to_options();
    assert!(
        !o.route_mouse
            && o.route_keyboard
            && !o.hide_system_cursor
            && !o.background_clicks_during_drag
            && o.hover_lease_milliseconds == 1000
    );
}

#[test]
fn options_shared_desktop_has_no_pointer_only_users() {
    assert!(RoutingSettings::default()
        .to_options_for(OperatingMode::SharedDesktop, USERS)
        .pointer_only_users
        .is_none());
}

#[test]
fn options_presentation_makes_everyone_except_click_through_pointer_only() {
    let mut s = RoutingSettings::default();
    s.presentation_click_through.push("user-1".into());
    let set = s
        .to_options_for(OperatingMode::Presentation, USERS)
        .pointer_only_users
        .unwrap();
    assert_eq!(
        set.iter().map(String::as_str).collect::<Vec<_>>(),
        ["user-2", "user-3"]
    );
}

#[test]
fn options_presentation_pointer_only_off_or_all_click_through_gives_none() {
    let off = RoutingSettings {
        presentation_pointer_only: false,
        ..Default::default()
    };
    assert!(
        off.to_options_for(OperatingMode::Presentation, USERS)
            .pointer_only_users
            .is_none(),
        "off still set"
    );
    let mut all = RoutingSettings::default();
    all.presentation_click_through
        .extend(USERS.iter().map(|u| u.to_string()));
    assert!(
        all.to_options_for(OperatingMode::Presentation, USERS)
            .pointer_only_users
            .is_none(),
        "empty set not null"
    );
}

#[test]
fn shortcuts_routed_key_state_forms_the_stored_chord() {
    let held = |keys: &'static [i32]| move |vk: i32| keys.contains(&vk);
    let chord = chord_for(117, held(&[162, 164])).unwrap();
    assert_eq!(chord, ShortcutChord::parse("Ctrl+Alt+F6").unwrap());
    assert!(
        chord_for(162, held(&[164])).is_none(),
        "modifier alone produced a chord"
    );
    let shift_p = chord_for('P' as i32, held(&[17, 16])).unwrap();
    assert_eq!(shift_p, ShortcutChord::parse("Ctrl+Shift+P").unwrap());
    assert_eq!(chord.to_string(), "Ctrl+Alt+F6");
}

#[test]
fn shortcuts_emergency_chord_is_reported_as_an_error_by_policy() {
    let mut config = KeyMateConfig::create_default();
    config.profiles[0]
        .shortcuts
        .insert("Ctrl+Alt+F11", "Toggle cursor".into());
    let issues = ShortcutPolicy::validate(&config.profiles);
    assert!(issues
        .iter()
        .any(|i| i.user_id.as_deref() == Some("user-1")
            && i.severity == ShortcutIssueSeverity::Error));
}

#[test]
fn applications_executable_names_normalized() {
    assert_eq!(normalize_executable(" notepad "), "notepad.exe");
    assert_eq!(
        normalize_executable("\"C:\\Tools\\x.exe\""),
        "C:\\Tools\\x.exe"
    );
    assert_eq!(normalize_executable("Code.EXE"), "Code.EXE");
    let rules = [ApplicationRule {
        executable: normalize_executable("notepad"),
        ..Default::default()
    }];
    assert!(
        ApplicationRuleResolver::matches(&rules, "C:\\Windows\\notepad.exe").is_some(),
        "resolver does not match normalized rule"
    );
}
