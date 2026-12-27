//! Run on a Mac with `cargo test -p keymate-macos --test native_smoke -- --ignored`.
//! These checks neither request TCC permissions nor seize devices or inject input.
#![cfg(target_os = "macos")]

#[test]
#[ignore = "requires Input Monitoring permission and physical macOS HID devices"]
fn hid_enumeration_observes_without_seizing() {
    let service = keymate_macos::RawInputService::start_with(None)
        .expect("Input Monitoring must be granted before running this test");
    std::thread::sleep(std::time::Duration::from_millis(250));
    let devices = service.devices();
    let mut ids = std::collections::HashSet::new();
    for device in devices {
        assert!(!device.id.is_empty());
        assert!(ids.insert(device.id));
        assert!(device.connected);
    }
    service.stop();
}

#[test]
#[ignore = "requires an interactive macOS session"]
fn permissions_can_be_queried_without_prompting() {
    let permissions = keymate_macos::permissions::all();
    assert_eq!(permissions.len(), 3);
    for (permission, _) in permissions {
        assert!(!permission.name().is_empty());
        assert!(permission
            .settings_url()
            .starts_with("x-apple.systempreferences:"));
    }
}

#[test]
#[ignore = "requires an interactive macOS display session"]
fn display_enumeration_has_valid_geometry() {
    let bounds = keymate_macos::desktop::display_bounds(
        *keymate_macos::desktop::display_ids()
            .first()
            .expect("a display"),
    );
    assert!(bounds.right > bounds.left);
    assert!(bounds.bottom > bounds.top);
}
