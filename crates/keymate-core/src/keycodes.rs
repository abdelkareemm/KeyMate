//! Key-code translation shared by every platform.
//!
//! KeyMate's portable key vocabulary is the Windows virtual-key code (VK): profiles, shortcuts, the SDK, the seat
//! API and the remote protocol all speak VK on every OS. This table maps each physical key position between
//!
//! * USB HID usages (usage page 0x07, what IOHIDManager reports on macOS),
//! * Windows virtual-key codes,
//! * macOS virtual key codes (`kVK_*` from Carbon `Events.h`, what a `CGEvent` carries),
//! * PC/AT set-1 scan codes (what `RAWKEYBOARD.MakeCode` carries on Windows).
//!
//! Rows describe physical positions, so a Windows PC keyboard and a Mac keyboard agree on "the key left of Z"
//! even when the legends differ (Command ↔ Windows key, Option ↔ Alt, Help ↔ Insert, Clear ↔ Num Lock).

/// One physical key position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyRow {
    /// USB HID usage on the keyboard page (0x07); 0 = none.
    pub hid: u16,
    /// Windows virtual-key code; 0 = none.
    pub vk: u8,
    /// macOS `kVK_*` code; `NO_MAC` = none.
    pub mac: u16,
    /// Set-1 make code (without the E0 prefix); 0 = none.
    pub scan: u16,
    /// Scan code carries the E0 prefix (RI_KEY_E0).
    pub e0: bool,
}

/// Marker for "no macOS key code" (kVK 0 is the A key).
pub const NO_MAC: u16 = 0xFFFF;

const fn r(hid: u16, vk: u8, mac: u16, scan: u16, e0: bool) -> KeyRow {
    KeyRow {
        hid,
        vk,
        mac,
        scan,
        e0,
    }
}

/// The table. The first row for a VK is its canonical macOS key (used by [`vk_to_mac`]).
pub const KEYS: &[KeyRow] = &[
    // Letters.
    r(0x04, 0x41, 0x00, 0x1E, false), // A
    r(0x05, 0x42, 0x0B, 0x30, false), // B
    r(0x06, 0x43, 0x08, 0x2E, false), // C
    r(0x07, 0x44, 0x02, 0x20, false), // D
    r(0x08, 0x45, 0x0E, 0x12, false), // E
    r(0x09, 0x46, 0x03, 0x21, false), // F
    r(0x0A, 0x47, 0x05, 0x22, false), // G
    r(0x0B, 0x48, 0x04, 0x23, false), // H
    r(0x0C, 0x49, 0x22, 0x17, false), // I
    r(0x0D, 0x4A, 0x26, 0x24, false), // J
    r(0x0E, 0x4B, 0x28, 0x25, false), // K
    r(0x0F, 0x4C, 0x25, 0x26, false), // L
    r(0x10, 0x4D, 0x2E, 0x32, false), // M
    r(0x11, 0x4E, 0x2D, 0x31, false), // N
    r(0x12, 0x4F, 0x1F, 0x18, false), // O
    r(0x13, 0x50, 0x23, 0x19, false), // P
    r(0x14, 0x51, 0x0C, 0x10, false), // Q
    r(0x15, 0x52, 0x0F, 0x13, false), // R
    r(0x16, 0x53, 0x01, 0x1F, false), // S
    r(0x17, 0x54, 0x11, 0x14, false), // T
    r(0x18, 0x55, 0x20, 0x16, false), // U
    r(0x19, 0x56, 0x09, 0x2F, false), // V
    r(0x1A, 0x57, 0x0D, 0x11, false), // W
    r(0x1B, 0x58, 0x07, 0x2D, false), // X
    r(0x1C, 0x59, 0x10, 0x15, false), // Y
    r(0x1D, 0x5A, 0x06, 0x2C, false), // Z
    // Digit row.
    r(0x1E, 0x31, 0x12, 0x02, false), // 1
    r(0x1F, 0x32, 0x13, 0x03, false), // 2
    r(0x20, 0x33, 0x14, 0x04, false), // 3
    r(0x21, 0x34, 0x15, 0x05, false), // 4
    r(0x22, 0x35, 0x17, 0x06, false), // 5
    r(0x23, 0x36, 0x16, 0x07, false), // 6
    r(0x24, 0x37, 0x1A, 0x08, false), // 7
    r(0x25, 0x38, 0x1C, 0x09, false), // 8
    r(0x26, 0x39, 0x19, 0x0A, false), // 9
    r(0x27, 0x30, 0x1D, 0x0B, false), // 0
    // Editing and punctuation.
    r(0x28, 0x0D, 0x24, 0x1C, false), // Return
    r(0x29, 0x1B, 0x35, 0x01, false), // Escape
    r(0x2A, 0x08, 0x33, 0x0E, false), // Backspace (mac "Delete")
    r(0x2B, 0x09, 0x30, 0x0F, false), // Tab
    r(0x2C, 0x20, 0x31, 0x39, false), // Space
    r(0x2D, 0xBD, 0x1B, 0x0C, false), // - _
    r(0x2E, 0xBB, 0x18, 0x0D, false), // = +
    r(0x2F, 0xDB, 0x21, 0x1A, false), // [ {
    r(0x30, 0xDD, 0x1E, 0x1B, false), // ] }
    r(0x31, 0xDC, 0x2A, 0x2B, false), // \ |
    r(0x32, 0xDC, 0x2A, 0x2B, false), // Non-US # (ISO): same position as backslash
    r(0x33, 0xBA, 0x29, 0x27, false), // ; :
    r(0x34, 0xDE, 0x27, 0x28, false), // ' "
    r(0x35, 0xC0, 0x32, 0x29, false), // ` ~
    r(0x36, 0xBC, 0x2B, 0x33, false), // , <
    r(0x37, 0xBE, 0x2F, 0x34, false), // . >
    r(0x38, 0xBF, 0x2C, 0x35, false), // / ?
    r(0x39, 0x14, 0x39, 0x3A, false), // Caps Lock
    // Function keys.
    r(0x3A, 0x70, 0x7A, 0x3B, false), // F1
    r(0x3B, 0x71, 0x78, 0x3C, false), // F2
    r(0x3C, 0x72, 0x63, 0x3D, false), // F3
    r(0x3D, 0x73, 0x76, 0x3E, false), // F4
    r(0x3E, 0x74, 0x60, 0x3F, false), // F5
    r(0x3F, 0x75, 0x61, 0x40, false), // F6
    r(0x40, 0x76, 0x62, 0x41, false), // F7
    r(0x41, 0x77, 0x64, 0x42, false), // F8
    r(0x42, 0x78, 0x65, 0x43, false), // F9
    r(0x43, 0x79, 0x6D, 0x44, false), // F10
    r(0x44, 0x7A, 0x67, 0x57, false), // F11
    r(0x45, 0x7B, 0x6F, 0x58, false), // F12
    // Print Screen / Scroll Lock / Pause sit where a Mac keyboard has F13 / F14 / F15.
    r(0x46, 0x2C, 0x69, 0x37, true),  // Print Screen ↔ F13 position
    r(0x47, 0x91, 0x6B, 0x46, false), // Scroll Lock ↔ F14 position
    r(0x48, 0x13, 0x71, 0x45, false), // Pause ↔ F15 position (scan is E1 1D 45 on PCs)
    r(0x49, 0x2D, 0x72, 0x52, true),  // Insert ↔ Help
    r(0x4A, 0x24, 0x73, 0x47, true),  // Home
    r(0x4B, 0x21, 0x74, 0x49, true),  // Page Up
    r(0x4C, 0x2E, 0x75, 0x53, true),  // Delete (forward)
    r(0x4D, 0x23, 0x77, 0x4F, true),  // End
    r(0x4E, 0x22, 0x79, 0x51, true),  // Page Down
    r(0x4F, 0x27, 0x7C, 0x4D, true),  // Right
    r(0x50, 0x25, 0x7B, 0x4B, true),  // Left
    r(0x51, 0x28, 0x7D, 0x50, true),  // Down
    r(0x52, 0x26, 0x7E, 0x48, true),  // Up
    r(0x53, 0x90, 0x47, 0x45, false), // Num Lock ↔ Clear
    r(0x54, 0x6F, 0x4B, 0x35, true),  // Keypad /
    r(0x55, 0x6A, 0x43, 0x37, false), // Keypad *
    r(0x56, 0x6D, 0x4E, 0x4A, false), // Keypad -
    r(0x57, 0x6B, 0x45, 0x4E, false), // Keypad +
    r(0x58, 0x0D, 0x4C, 0x1C, true),  // Keypad Enter (VK_RETURN + E0 on Windows)
    r(0x59, 0x61, 0x53, 0x4F, false), // Keypad 1
    r(0x5A, 0x62, 0x54, 0x50, false), // Keypad 2
    r(0x5B, 0x63, 0x55, 0x51, false), // Keypad 3
    r(0x5C, 0x64, 0x56, 0x4B, false), // Keypad 4
    r(0x5D, 0x65, 0x57, 0x4C, false), // Keypad 5
    r(0x5E, 0x66, 0x58, 0x4D, false), // Keypad 6
    r(0x5F, 0x67, 0x59, 0x47, false), // Keypad 7
    r(0x60, 0x68, 0x5B, 0x48, false), // Keypad 8
    r(0x61, 0x69, 0x5C, 0x49, false), // Keypad 9
    r(0x62, 0x60, 0x52, 0x52, false), // Keypad 0
    r(0x63, 0x6E, 0x41, 0x53, false), // Keypad .
    r(0x64, 0xE2, 0x0A, 0x56, false), // Non-US \ | (ISO key beside left Shift) ↔ kVK_ISO_Section
    r(0x65, 0x5D, 0x6E, 0x5D, true),  // Application / context menu
    r(0x67, 0x92, 0x51, 0x59, false), // Keypad = (VK_OEM_NEC_EQUAL)
    r(0x68, 0x7C, 0x69, 0x64, false), // F13 (shares the mac key with Print Screen)
    r(0x69, 0x7D, 0x6B, 0x65, false), // F14
    r(0x6A, 0x7E, 0x71, 0x66, false), // F15
    r(0x6B, 0x7F, 0x6A, 0x67, false), // F16
    r(0x6C, 0x80, 0x40, 0x68, false), // F17
    r(0x6D, 0x81, 0x4F, 0x69, false), // F18
    r(0x6E, 0x82, 0x50, 0x6A, false), // F19
    r(0x6F, 0x83, 0x5A, 0x6B, false), // F20
    r(0x7F, 0xAD, 0x4A, 0x20, true),  // Mute
    r(0x80, 0xAF, 0x48, 0x30, true),  // Volume Up
    r(0x81, 0xAE, 0x49, 0x2E, true),  // Volume Down
    r(0x87, 0xC1, 0x5E, 0x73, false), // International1 (JIS _ / Ro)
    r(0x89, 0xFF, 0x5D, 0x7D, false), // International3 (JIS Yen); no stable VK
    r(0x90, 0x15, 0x68, 0x72, false), // Lang1 (Kana / Hangul)
    r(0x91, 0x1A, 0x66, 0x71, false), // Lang2 (Eisu / Hanja)
    // Modifiers.
    r(0xE0, 0xA2, 0x3B, 0x1D, false), // Left Control
    r(0xE1, 0xA0, 0x38, 0x2A, false), // Left Shift
    r(0xE2, 0xA4, 0x3A, 0x38, false), // Left Alt ↔ Option
    r(0xE3, 0x5B, 0x37, 0x5B, true),  // Left Windows ↔ Command
    r(0xE4, 0xA3, 0x3E, 0x1D, true),  // Right Control
    r(0xE5, 0xA1, 0x3C, 0x36, false), // Right Shift
    r(0xE6, 0xA5, 0x3D, 0x38, true),  // Right Alt ↔ Option
    r(0xE7, 0x5C, 0x36, 0x5C, true),  // Right Windows ↔ Command
    // Generic modifier VKs (Windows reports these to applications) map to the left-hand keys.
    r(0x00, 0x10, 0x38, 0x2A, false), // VK_SHIFT
    r(0x00, 0x11, 0x3B, 0x1D, false), // VK_CONTROL
    r(0x00, 0x12, 0x3A, 0x38, false), // VK_MENU
];

const fn build_hid() -> [u16; 256] {
    // index = HID usage (only < 256 is used on the keyboard page), value = row index + 1 (0 = none).
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < KEYS.len() {
        let h = KEYS[i].hid as usize;
        if h != 0 && h < 256 && t[h] == 0 {
            t[h] = i as u16 + 1;
        }
        i += 1;
    }
    t
}

const fn build_vk() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < KEYS.len() {
        let v = KEYS[i].vk as usize;
        if v != 0 && v != 0xFF && t[v] == 0 {
            t[v] = i as u16 + 1;
        }
        i += 1;
    }
    t
}

const fn build_mac() -> [u16; 128] {
    let mut t = [0u16; 128];
    let mut i = 0;
    while i < KEYS.len() {
        let m = KEYS[i].mac as usize;
        if m < 128 && t[m] == 0 {
            t[m] = i as u16 + 1;
        }
        i += 1;
    }
    t
}

static BY_HID: [u16; 256] = build_hid();
static BY_VK: [u16; 256] = build_vk();
static BY_MAC: [u16; 128] = build_mac();

#[inline]
fn row(slot: u16) -> Option<&'static KeyRow> {
    (slot != 0).then(|| &KEYS[slot as usize - 1])
}

/// Row for a HID keyboard-page usage.
#[inline]
pub fn by_hid(usage: u16) -> Option<&'static KeyRow> {
    row(*BY_HID.get(usage as usize)?)
}

/// Canonical row for a Windows virtual-key code.
#[inline]
pub fn by_vk(vk: u8) -> Option<&'static KeyRow> {
    row(BY_VK[vk as usize])
}

/// Row for a macOS `kVK_*` code. Shared mac keys (F13 = Print Screen position) answer the first row.
#[inline]
pub fn by_mac(kvk: u16) -> Option<&'static KeyRow> {
    row(*BY_MAC.get(kvk as usize)?)
}

/// HID usage → Windows VK.
#[inline]
pub fn hid_to_vk(usage: u16) -> Option<u8> {
    by_hid(usage).map(|r| r.vk).filter(|&v| v != 0 && v != 0xFF)
}

/// HID usage → macOS key code.
#[inline]
pub fn hid_to_mac(usage: u16) -> Option<u16> {
    by_hid(usage).map(|r| r.mac).filter(|&m| m != NO_MAC)
}

/// HID usage → (set-1 make code, E0 prefix).
#[inline]
pub fn hid_to_scan(usage: u16) -> Option<(u16, bool)> {
    by_hid(usage)
        .filter(|r| r.scan != 0)
        .map(|r| (r.scan, r.e0))
}

/// Windows VK → macOS key code.
#[inline]
pub fn vk_to_mac(vk: u8) -> Option<u16> {
    by_vk(vk).map(|r| r.mac).filter(|&m| m != NO_MAC)
}

/// macOS key code → Windows VK. The mac F13–F15 keys report VK_F13–VK_F15 (what a Mac keyboard's legend
/// says), not the PC keys that share their positions.
#[inline]
pub fn mac_to_vk(kvk: u16) -> Option<u8> {
    match kvk {
        0x69 => Some(0x7C), // F13
        0x6B => Some(0x7D), // F14
        0x71 => Some(0x7E), // F15
        0x4C => Some(0x0D), // Keypad Enter
        _ => by_mac(kvk).map(|r| r.vk).filter(|&v| v != 0 && v != 0xFF),
    }
}

/// Windows VK → (set-1 make code, E0 prefix) for the canonical key.
#[inline]
pub fn vk_to_scan(vk: u8) -> Option<(u16, bool)> {
    by_vk(vk).filter(|r| r.scan != 0).map(|r| (r.scan, r.e0))
}

/// Whether a Windows VK is a modifier (Shift, Control, Alt, Windows; generic or sided).
#[inline]
pub fn is_modifier_vk(vk: u8) -> bool {
    matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// Whether a macOS key code is a modifier key (reported as `kCGEventFlagsChanged`).
#[inline]
pub fn is_modifier_mac(kvk: u16) -> bool {
    matches!(kvk, 0x36..=0x3F)
}

/// Device-independent modifier flags in the macOS `CGEventFlags` layout.
pub mod mac_flags {
    pub const ALPHA_SHIFT: u64 = 0x0001_0000;
    pub const SHIFT: u64 = 0x0002_0000;
    pub const CONTROL: u64 = 0x0004_0000;
    pub const ALTERNATE: u64 = 0x0008_0000;
    pub const COMMAND: u64 = 0x0010_0000;
    pub const NUMERIC_PAD: u64 = 0x0020_0000;
    pub const SECONDARY_FN: u64 = 0x0080_0000;
    /// Device-dependent side bits (IOLLEvent NX_DEVICE*KEYMASK).
    pub const LEFT_CONTROL: u64 = 0x0000_0001;
    pub const LEFT_SHIFT: u64 = 0x0000_0002;
    pub const RIGHT_SHIFT: u64 = 0x0000_0004;
    pub const LEFT_COMMAND: u64 = 0x0000_0008;
    pub const RIGHT_COMMAND: u64 = 0x0000_0010;
    pub const LEFT_ALTERNATE: u64 = 0x0000_0020;
    pub const RIGHT_ALTERNATE: u64 = 0x0000_0040;
    pub const RIGHT_CONTROL: u64 = 0x0000_2000;
    /// Every modifier bit KeyMate sets or clears.
    pub const ALL: u64 = SHIFT
        | CONTROL
        | ALTERNATE
        | COMMAND
        | LEFT_CONTROL
        | LEFT_SHIFT
        | RIGHT_SHIFT
        | LEFT_COMMAND
        | RIGHT_COMMAND
        | LEFT_ALTERNATE
        | RIGHT_ALTERNATE
        | RIGHT_CONTROL;
}

/// `CGEventFlags` for a set of held Windows VKs (sided VKs set the side bit too). Caps Lock is not a held
/// modifier and is left to the system.
pub fn mac_flags_for_vks(held: impl IntoIterator<Item = u8>) -> u64 {
    use mac_flags::*;
    let mut f = 0;
    for vk in held {
        f |= match vk {
            0x10 | 0xA0 => SHIFT | LEFT_SHIFT,
            0xA1 => SHIFT | RIGHT_SHIFT,
            0x11 | 0xA2 => CONTROL | LEFT_CONTROL,
            0xA3 => CONTROL | RIGHT_CONTROL,
            0x12 | 0xA4 => ALTERNATE | LEFT_ALTERNATE,
            0xA5 => ALTERNATE | RIGHT_ALTERNATE,
            0x5B => COMMAND | LEFT_COMMAND,
            0x5C => COMMAND | RIGHT_COMMAND,
            _ => 0,
        };
    }
    f
}

/// Key stroke typing `c` on a US layout: (Windows VK, shift held), or None for characters a US keyboard has no
/// key for. Used where real key strokes reach apps more reliably than synthetic text (macOS).
pub fn us_strokes(c: char) -> Option<(u8, bool)> {
    const SHIFTED_DIGITS: &[u8; 10] = b")!@#$%^&*(";
    const PUNCT: [(char, char, u8); 11] = [
        (';', ':', 0xBA),
        ('=', '+', 0xBB),
        (',', '<', 0xBC),
        ('-', '_', 0xBD),
        ('.', '>', 0xBE),
        ('/', '?', 0xBF),
        ('`', '~', 0xC0),
        ('[', '{', 0xDB),
        ('\\', '|', 0xDC),
        (']', '}', 0xDD),
        ('\'', '"', 0xDE),
    ];
    Some(match c {
        'a'..='z' => (c.to_ascii_uppercase() as u8, false),
        'A'..='Z' => (c as u8, true),
        '0'..='9' => (c as u8, false),
        ' ' => (0x20, false),
        '\n' | '\r' => (0x0D, false),
        '\t' => (0x09, false),
        _ => {
            if let Some(i) = SHIFTED_DIGITS.iter().position(|&b| b as char == c) {
                (b'0' + i as u8, true)
            } else {
                let (plain, _, vk) = PUNCT.iter().find(|(p, s, _)| *p == c || *s == c)?;
                (*vk, *plain != c)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn us_strokes_cover_ascii_text() {
        use super::us_strokes;
        assert_eq!(us_strokes('a'), Some((0x41, false)));
        assert_eq!(us_strokes('M'), Some((0x4D, true)));
        assert_eq!(us_strokes('!'), Some((0x31, true)));
        assert_eq!(us_strokes(')'), Some((0x30, true)));
        assert_eq!(us_strokes(':'), Some((0xBA, true)));
        assert_eq!(us_strokes(';'), Some((0xBA, false)));
        assert_eq!(us_strokes('"'), Some((0xDE, true)));
        assert_eq!(us_strokes('\n'), Some((0x0D, false)));
        assert_eq!(us_strokes('é'), None);
        for c in (0x20u8..0x7F).map(char::from) {
            assert!(us_strokes(c).is_some(), "{c:?}");
        }
    }

    use super::*;

    #[test]
    fn letters_and_digits_round_trip() {
        for vk in (0x41u8..=0x5A).chain(0x30..=0x39) {
            let mac = vk_to_mac(vk).unwrap();
            assert_eq!(mac_to_vk(mac), Some(vk), "vk {vk:#x}");
            let row = by_vk(vk).unwrap();
            assert_eq!(hid_to_vk(row.hid), Some(vk));
            assert_eq!(hid_to_mac(row.hid), Some(mac));
        }
        assert_eq!(vk_to_mac(0x41), Some(0x00)); // A is kVK 0
        assert_eq!(vk_to_mac(0x5A), Some(0x06)); // Z
        assert_eq!(hid_to_vk(0x04), Some(0x41));
    }

    #[test]
    fn well_known_keys() {
        assert_eq!(vk_to_mac(0x0D), Some(0x24)); // Return
        assert_eq!(vk_to_mac(0x08), Some(0x33)); // Backspace
        assert_eq!(vk_to_mac(0x2E), Some(0x75)); // forward delete
        assert_eq!(vk_to_mac(0x5B), Some(0x37)); // Win ↔ Command
        assert_eq!(vk_to_mac(0xA4), Some(0x3A)); // Alt ↔ Option
        assert_eq!(vk_to_mac(0x12), Some(0x3A)); // VK_MENU → left Option
        assert_eq!(vk_to_mac(0x7A), Some(0x67)); // F11
        assert_eq!(mac_to_vk(0x7B), Some(0x25)); // Left arrow
        assert_eq!(mac_to_vk(0x4C), Some(0x0D)); // Keypad Enter
        assert_eq!(mac_to_vk(0x69), Some(0x7C)); // mac F13 → VK_F13
        assert_eq!(vk_to_mac(0x2C), Some(0x69)); // Print Screen → F13 position
        assert_eq!(hid_to_scan(0x04), Some((0x1E, false)));
        assert_eq!(hid_to_scan(0x52), Some((0x48, true))); // Up arrow is E0 48
        assert_eq!(vk_to_scan(0xA3), Some((0x1D, true))); // Right Control
    }

    #[test]
    fn every_mac_code_is_unique_per_hid_usage_except_shared_positions() {
        // Each HID usage maps to at most one row; mac codes only repeat where two PC keys share a Mac position.
        let mut seen = std::collections::HashMap::new();
        for r in KEYS.iter().filter(|r| r.hid != 0) {
            if let Some(prev) = seen.insert(r.mac, r.hid) {
                let shared = [(0x31u16, 0x32u16), (0x46, 0x68), (0x47, 0x69), (0x48, 0x6A)];
                assert!(
                    shared.contains(&(prev, r.hid)),
                    "mac {:#x} repeated for hid {prev:#x} and {:#x}",
                    r.mac,
                    r.hid
                );
            }
        }
    }

    #[test]
    fn mac_codes_cover_a_full_ansi_keyboard() {
        // Every kVK on an ANSI Mac keyboard has a VK (Fn 0x3F and kVK 0x34 / 0x42 / 0x44 / 0x46 / 0x48+ are not keys).
        let ansi: Vec<u16> = (0x00..=0x33)
            .filter(|c| *c != 0x0A)
            .chain([0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E])
            .chain(0x60..=0x67)
            .chain([0x6D, 0x6F, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A])
            .chain(0x7B..=0x7E)
            .collect();
        for c in ansi {
            assert!(mac_to_vk(c).is_some(), "kVK {c:#x} has no VK");
        }
    }

    #[test]
    fn modifiers() {
        assert!(is_modifier_vk(0xA0) && is_modifier_vk(0x5C) && !is_modifier_vk(0x41));
        assert!(is_modifier_mac(0x37) && !is_modifier_mac(0x00));
        let f = mac_flags_for_vks([0xA1, 0x5B]);
        assert_eq!(
            f,
            mac_flags::SHIFT
                | mac_flags::RIGHT_SHIFT
                | mac_flags::COMMAND
                | mac_flags::LEFT_COMMAND
        );
        assert_eq!(mac_flags_for_vks([0x41]), 0);
    }
}
