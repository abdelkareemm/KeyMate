//! Stable device identities for IOHID devices.
//!
//! Windows ids are the SHA-256 of the Raw Input interface path. On macOS there is no such path, so KeyMate builds a
//! canonical one from the IOHID properties and hashes it the same way ([`keymate_platform::device::device_id`]):
//!
//! `IOHID\VID_05AC&PID_0342\SN_<serial>`  — when the device reports a serial number (stable across USB ports), or
//! `IOHID\VID_05AC&PID_0342\LOC_<location id>` — otherwise (stable while it stays on the same port / internal bus).
//!
//! A device that exposes several HID interfaces (keyboard + consumer keys, mouse + keyboard on a receiver) gets one
//! id per usage pair so a person can own the keyboard part without the pointer part, like Windows.

use keymate_platform::device::{device_id, DeviceKind};

/// Properties KeyMate reads from an `IOHIDDeviceRef`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HidIdentity {
    pub vendor_id: u32,
    pub product_id: u32,
    pub serial: Option<String>,
    pub location_id: Option<u32>,
    pub usage_page: u32,
    pub usage: u32,
    pub product: String,
    pub manufacturer: String,
    pub transport: String,
    /// `IOHIDDevice` registry entry id; only a last-resort tie-breaker (changes on every reconnect).
    pub registry_id: u64,
}

/// Generic Desktop usages.
pub const PAGE_GENERIC_DESKTOP: u32 = 0x01;
pub const USAGE_POINTER: u32 = 0x01;
pub const USAGE_MOUSE: u32 = 0x02;
pub const USAGE_KEYBOARD: u32 = 0x06;
pub const USAGE_KEYPAD: u32 = 0x07;
pub const PAGE_DIGITIZER: u32 = 0x0D;
pub const USAGE_PEN: u32 = 0x02;
pub const USAGE_TOUCH_SCREEN: u32 = 0x04;
pub const USAGE_TOUCH_PAD: u32 = 0x05;
pub const PAGE_CONSUMER: u32 = 0x0C;

fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect::<String>()
        .to_uppercase()
}

/// Canonical "interface path" for a HID device (what [`stable_id`] hashes).
pub fn device_path(d: &HidIdentity) -> String {
    let tail = match (d.serial.as_deref().map(clean), d.location_id) {
        (Some(s), _) if !s.is_empty() && s != "0" => format!("SN_{s}"),
        (_, Some(loc)) if loc != 0 => format!("LOC_{loc:08X}"),
        _ => format!("REG_{:X}", d.registry_id),
    };
    format!(
        "IOHID\\VID_{:04X}&PID_{:04X}&UP_{:04X}&U_{:04X}\\{tail}",
        d.vendor_id, d.product_id, d.usage_page, d.usage
    )
}

/// KeyMate device id (uppercase hex SHA-256 of [`device_path`]), same format as on Windows.
pub fn stable_id(d: &HidIdentity) -> String {
    device_id(&device_path(d))
}

/// Device kind from the primary usage and product name.
pub fn kind_of(d: &HidIdentity) -> DeviceKind {
    let name = d.product.to_ascii_lowercase();
    match (d.usage_page, d.usage) {
        (PAGE_DIGITIZER, USAGE_TOUCH_PAD) => DeviceKind::Touchpad,
        (PAGE_DIGITIZER, USAGE_TOUCH_SCREEN) => DeviceKind::Touchscreen,
        (PAGE_DIGITIZER, USAGE_PEN) => DeviceKind::Stylus,
        (PAGE_DIGITIZER, _) => DeviceKind::Digitizer,
        (PAGE_GENERIC_DESKTOP, USAGE_MOUSE | USAGE_POINTER)
            if name.contains("trackpad") || name.contains("touchpad") =>
        {
            DeviceKind::Touchpad
        }
        (PAGE_GENERIC_DESKTOP, USAGE_MOUSE | USAGE_POINTER) => DeviceKind::Mouse,
        (PAGE_GENERIC_DESKTOP, USAGE_KEYBOARD | USAGE_KEYPAD) => DeviceKind::Keyboard,
        (PAGE_CONSUMER, _) => DeviceKind::Consumer,
        _ => DeviceKind::Hid,
    }
}

/// Friendly connection label.
pub fn connection_of(d: &HidIdentity) -> String {
    let t = d.transport.to_ascii_lowercase();
    if t.contains("bluetooth") {
        "Bluetooth".into()
    } else if t.contains("usb") {
        "USB".into()
    } else if t.contains("spi") || t.contains("fifo") || t.contains("i2c") || t.is_empty() {
        "Built-in".into()
    } else {
        d.transport.clone()
    }
}

/// Display name: product name, else a generic name for the kind.
pub fn name_of(d: &HidIdentity) -> String {
    let p = d.product.trim();
    if !p.is_empty() {
        return p.to_string();
    }
    match kind_of(d) {
        DeviceKind::Keyboard => "Keyboard".into(),
        DeviceKind::Touchpad => "Trackpad".into(),
        DeviceKind::Mouse => "Mouse".into(),
        k => k.as_str().to_string(),
    }
}

/// Hardware id shown in Diagnostics (no serial number: it is personal data).
pub fn hardware_id(d: &HidIdentity) -> String {
    format!("HID\\VID_{:04X}&PID_{:04X}", d.vendor_id, d.product_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kb() -> HidIdentity {
        HidIdentity {
            vendor_id: 0x05AC,
            product_id: 0x0342,
            location_id: Some(0x1420_0000),
            usage_page: 1,
            usage: 6,
            product: "Apple Internal Keyboard / Trackpad".into(),
            transport: "SPI".into(),
            registry_id: 77,
            ..Default::default()
        }
    }

    #[test]
    fn serial_wins_over_location_and_ids_are_stable() {
        let mut d = kb();
        assert_eq!(
            device_path(&d),
            "IOHID\\VID_05AC&PID_0342&UP_0001&U_0006\\LOC_14200000"
        );
        let a = stable_id(&d);
        d.registry_id = 99; // reconnect: registry id changes, id must not
        assert_eq!(stable_id(&d), a);
        assert_eq!(a.len(), 64);
        assert!(a
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));
        d.serial = Some("ab:cd 12".into());
        assert!(device_path(&d).ends_with("\\SN_ABCD12"));
        d.location_id = Some(1); // moved to another port: serial keeps the id
        let b = stable_id(&d);
        assert_eq!(b, stable_id(&d));
        assert_ne!(a, b);
    }

    #[test]
    fn interfaces_of_one_device_get_distinct_ids() {
        let k = kb();
        let mut t = kb();
        t.usage = 2;
        assert_ne!(stable_id(&k), stable_id(&t));
        assert_eq!(kind_of(&k), DeviceKind::Keyboard);
        assert_eq!(kind_of(&t), DeviceKind::Touchpad); // "Trackpad" in the product name
        t.product = "MX Master 3".into();
        assert_eq!(kind_of(&t), DeviceKind::Mouse);
    }

    #[test]
    fn falls_back_to_registry_id_without_serial_or_location() {
        let mut d = kb();
        d.location_id = None;
        assert!(device_path(&d).ends_with("\\REG_4D"));
        assert_eq!(connection_of(&d), "Built-in");
        d.transport = "Bluetooth Low Energy".into();
        assert_eq!(connection_of(&d), "Bluetooth");
        assert_eq!(hardware_id(&d), "HID\\VID_05AC&PID_0342");
        d.product.clear();
        assert_eq!(name_of(&d), "Keyboard");
    }
}
