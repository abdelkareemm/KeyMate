//! Keys a remote person sends, and how shortcut modifiers cross between Windows and macOS.
//!
//! The protocol speaks Windows virtual-key codes on every OS (KeyMate's portable key vocabulary, see
//! `keymate_core::keycodes`): a Mac host turns them into `kVK_*` codes, a Windows host injects them as they
//! are. The only thing that differs between the two systems is which modifier makes a shortcut: Ctrl on
//! Windows, ⌘ Command (sent as VK_LWIN, the key in the same position) on a Mac. With shortcut matching
//! on (the default), the viewer's shortcut modifier becomes the host's, so ⌘C on a Mac viewer copies on
//! a Windows host and Ctrl+C on a Windows viewer copies on a Mac host.

use eframe::egui::{self, Key};

use crate::proto::vk;

/// Operating system of the viewer or the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    MacOs,
    Other,
}

impl Os {
    /// The OS this build runs on.
    pub const fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Other
        }
    }

    /// Name sent in the handshake.
    pub const fn name(self) -> &'static str {
        match self {
            Os::Windows => "Windows",
            Os::MacOs => "macOS",
            Os::Other => "Other",
        }
    }

    /// Parses a handshake name; an empty name (version 1 peers, which were all Windows) is Windows.
    pub fn from_name(name: &str) -> Os {
        match name {
            "" | "Windows" => Os::Windows,
            "macOS" => Os::MacOs,
            _ => Os::Other,
        }
    }

    /// Virtual key of the modifier that makes shortcuts (Copy, Paste, Save …) on this OS.
    pub const fn shortcut_vk(self) -> u16 {
        match self {
            Os::MacOs => vk::LWIN,
            _ => vk::CONTROL,
        }
    }
}

/// Modifier keys held on the viewer, by role rather than by legend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    /// The viewer OS's shortcut key: ⌘ on a Mac, Ctrl on Windows.
    pub shortcut: bool,
    /// The other one: Ctrl on a Mac (the Windows key never reaches the viewer window on Windows).
    pub other: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Mods {
    /// Reads egui modifiers on the viewer OS.
    pub fn from_egui(m: egui::Modifiers, viewer: Os) -> Mods {
        match viewer {
            Os::MacOs => Mods {
                shortcut: m.mac_cmd || m.command,
                other: m.ctrl,
                alt: m.alt,
                shift: m.shift,
            },
            _ => Mods {
                shortcut: m.ctrl || m.command,
                other: false,
                alt: m.alt,
                shift: m.shift,
            },
        }
    }

    pub fn any_shortcut(self) -> bool {
        self.shortcut || self.other
    }
}

/// Virtual keys to hold on the host for `mods`, in press order (release in reverse).
///
/// `match_shortcuts` maps the viewer's shortcut key onto the host's (⌘ ↔ Ctrl) and the viewer's other
/// key onto Ctrl; off, every modifier is sent as the key in the same physical position.
pub fn modifier_vks(viewer: Os, host: Os, match_shortcuts: bool, mods: Mods) -> Vec<u16> {
    let (shortcut, other) = if match_shortcuts {
        (host.shortcut_vk(), vk::CONTROL)
    } else {
        // same position: the viewer's shortcut key is Ctrl on Windows and ⌘ (VK_LWIN) on a Mac
        let s = viewer.shortcut_vk();
        let o = if s == vk::LWIN { vk::CONTROL } else { vk::LWIN };
        (s, o)
    };
    let mut out = Vec::with_capacity(4);
    for (on, v) in [
        (mods.shortcut, shortcut),
        (mods.other, other),
        (mods.alt, vk::MENU),
        (mods.shift, vk::SHIFT),
    ] {
        if on && !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

/// Windows virtual-key code for an egui key, and whether the key normally types a character (then it
/// is sent as text unless a shortcut modifier is held).
pub fn vk_of(key: Key) -> Option<(u16, bool)> {
    use Key::*;
    let k = key as u32;
    Some(match key {
        A | B | C | D | E | F | G | H | I | J | K | L | M | N | O | P | Q | R | S | T | U | V
        | W | X | Y | Z => (0x41 + (k - A as u32) as u16, true),
        Num0 | Num1 | Num2 | Num3 | Num4 | Num5 | Num6 | Num7 | Num8 | Num9 => {
            (0x30 + (k - Num0 as u32) as u16, true)
        }
        F1 | F2 | F3 | F4 | F5 | F6 | F7 | F8 | F9 | F10 | F11 | F12 => {
            (0x70 + (k - F1 as u32) as u16, false)
        }
        Space => (0x20, true),
        Enter => (0x0D, false),
        Tab => (0x09, false),
        Backspace => (0x08, false),
        Escape => (0x1B, false),
        Insert => (0x2D, false),
        Delete => (vk::DELETE, false),
        Home => (0x24, false),
        End => (0x23, false),
        PageUp => (0x21, false),
        PageDown => (0x22, false),
        ArrowLeft => (0x25, false),
        ArrowUp => (0x26, false),
        ArrowRight => (0x27, false),
        ArrowDown => (0x28, false),
        Minus => (0xBD, true),
        Equals | Plus => (0xBB, true),
        Comma => (0xBC, true),
        Period => (0xBE, true),
        Semicolon | Colon => (0xBA, true),
        Slash | Questionmark => (0xBF, true),
        Backslash | Pipe => (0xDC, true),
        OpenBracket => (0xDB, true),
        CloseBracket => (0xDD, true),
        Backtick => (0xC0, true),
        Quote => (0xDE, true),
        _ => return None,
    })
}

/// Every egui key the viewer can send (for tests and diagnostics).
pub fn sendable_keys() -> impl Iterator<Item = (Key, u16)> {
    Key::ALL
        .iter()
        .filter_map(|k| vk_of(*k).map(|(v, _)| (*k, v)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Mods = Mods {
        shortcut: true,
        other: true,
        alt: true,
        shift: true,
    };
    const CMD: Mods = Mods {
        shortcut: true,
        other: false,
        alt: false,
        shift: false,
    };

    #[test]
    fn os_names_round_trip() {
        for os in [Os::Windows, Os::MacOs, Os::Other] {
            assert_eq!(Os::from_name(os.name()), os);
        }
        assert_eq!(
            Os::from_name(""),
            Os::Windows,
            "version 1 peers were Windows"
        );
    }

    #[test]
    fn shortcut_matching() {
        // ⌘C on a Mac viewer → Ctrl+C on a Windows host
        assert_eq!(
            modifier_vks(Os::MacOs, Os::Windows, true, CMD),
            [vk::CONTROL]
        );
        // Ctrl+C on a Windows viewer → ⌘C on a Mac host
        assert_eq!(modifier_vks(Os::Windows, Os::MacOs, true, CMD), [vk::LWIN]);
        // same OS: unchanged
        assert_eq!(
            modifier_vks(Os::Windows, Os::Windows, true, CMD),
            [vk::CONTROL]
        );
        assert_eq!(modifier_vks(Os::MacOs, Os::MacOs, true, CMD), [vk::LWIN]);
        // a Mac's Ctrl stays Ctrl on a Mac host (Terminal's Ctrl+C) and is not doubled on Windows
        let mac_ctrl = Mods {
            other: true,
            ..Mods::default()
        };
        assert_eq!(
            modifier_vks(Os::MacOs, Os::MacOs, true, mac_ctrl),
            [vk::CONTROL]
        );
        assert_eq!(
            modifier_vks(Os::MacOs, Os::Windows, true, ALL),
            [vk::CONTROL, vk::MENU, vk::SHIFT]
        );
    }

    #[test]
    fn physical_positions_without_matching() {
        assert_eq!(modifier_vks(Os::MacOs, Os::Windows, false, CMD), [vk::LWIN]);
        assert_eq!(
            modifier_vks(Os::Windows, Os::MacOs, false, CMD),
            [vk::CONTROL]
        );
        assert_eq!(
            modifier_vks(Os::MacOs, Os::Windows, false, ALL),
            [vk::LWIN, vk::CONTROL, vk::MENU, vk::SHIFT]
        );
        // the Windows host still drops the Win key (proto::vk::is_blocked_on)
        assert!(vk::is_blocked_on(Os::Windows, vk::LWIN));
    }

    #[test]
    fn egui_modifiers_by_role() {
        let mac = egui::Modifiers {
            mac_cmd: true,
            command: true,
            ..Default::default()
        };
        assert_eq!(Mods::from_egui(mac, Os::MacOs), CMD);
        let mac_ctrl = egui::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert!(Mods::from_egui(mac_ctrl, Os::MacOs).other);
        assert_eq!(Mods::from_egui(egui::Modifiers::CTRL, Os::Windows), CMD);
    }

    #[test]
    fn every_sendable_key_exists_on_both_keyboards() {
        // Each key the viewer can send must map VK → macOS kVK → VK and VK → scan code, so a Windows
        // viewer can drive a Mac host and the other way round.
        let mut n = 0;
        for (key, v) in sendable_keys() {
            let v8 = u8::try_from(v).expect("vk fits a byte");
            let mac = keymate_core::keycodes::vk_to_mac(v8)
                .unwrap_or_else(|| panic!("{key:?} (VK {v:#04x}) has no macOS key code"));
            assert_eq!(
                keymate_core::keycodes::mac_to_vk(mac),
                Some(v8),
                "{key:?} round trip through kVK {mac:#04x}"
            );
            assert!(
                keymate_core::keycodes::vk_to_scan(v8).is_some(),
                "{key:?} has no scan code"
            );
            n += 1;
        }
        assert!(n >= 70, "only {n} sendable keys");
        for m in [vk::SHIFT, vk::CONTROL, vk::MENU, vk::LWIN] {
            let mac = keymate_core::keycodes::vk_to_mac(m as u8).expect("modifier on a Mac");
            assert!(keymate_core::keycodes::is_modifier_mac(mac));
        }
    }
}
