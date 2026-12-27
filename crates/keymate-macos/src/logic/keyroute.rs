//! Keyboard delivery decisions and per-person modifier state on macOS (pure).
//!
//! Every person has their own modifier state: the tap rewrites the modifier flags of each delivered event to the
//! typist's own modifiers, so Alice holding Shift never capitalises Bob's letters.
//!
//! Delivery to a person's keyboard target:
//! * **Native** — the target is the frontmost app: let the (re-flagged) event continue.
//! * **Posted** — the target app is in the background: `CGEventPostToPid` delivers it without stealing focus (works for
//!   most Cocoa text views; some apps ignore events while inactive).
//! * **Coordinated** — shortcuts (Command/Control combos) and apps on the coordinated list: briefly activate the
//!   target app, post, then restore the previous frontmost app.

use keymate_core::keycodes::{is_modifier_vk, mac_flags};
use keymate_platform::router::KeyboardDelivery;

/// Mode chosen for one key event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Native,
    Posted,
    Coordinated,
}

/// Per-person modifier state (Windows VK codes for the left/right keys).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    held: u32,
    pub caps_lock: bool,
}

const VKS: [(u16, u64, u64); 8] = [
    (0xA0, mac_flags::SHIFT, mac_flags::LEFT_SHIFT),
    (0xA1, mac_flags::SHIFT, mac_flags::RIGHT_SHIFT),
    (0xA2, mac_flags::CONTROL, mac_flags::LEFT_CONTROL),
    (0xA3, mac_flags::CONTROL, mac_flags::RIGHT_CONTROL),
    (0xA4, mac_flags::ALTERNATE, mac_flags::LEFT_ALTERNATE),
    (0xA5, mac_flags::ALTERNATE, mac_flags::RIGHT_ALTERNATE),
    (0x5B, mac_flags::COMMAND, mac_flags::LEFT_COMMAND),
    (0x5C, mac_flags::COMMAND, mac_flags::RIGHT_COMMAND),
];

fn side_vk(vk: u16) -> u16 {
    match vk {
        0x10 => 0xA0,
        0x11 => 0xA2,
        0x12 => 0xA4,
        v => v,
    }
}

impl Modifiers {
    /// Applies a key transition; returns true when it was a modifier.
    pub fn apply(&mut self, vk: u16, down: bool) -> bool {
        if vk == 0x14 {
            if down {
                self.caps_lock = !self.caps_lock;
            }
            return true;
        }
        let vk = side_vk(vk);
        if let Some(i) = VKS.iter().position(|(v, _, _)| *v == vk) {
            if down {
                self.held |= 1 << i;
            } else {
                self.held &= !(1 << i);
            }
            return true;
        }
        vk <= 0xFF && is_modifier_vk(vk as u8)
    }

    pub fn shift(&self) -> bool {
        self.held & 0b11 != 0
    }
    pub fn control(&self) -> bool {
        self.held & 0b1100 != 0
    }
    pub fn option(&self) -> bool {
        self.held & 0b11_0000 != 0
    }
    pub fn command(&self) -> bool {
        self.held & 0b1100_0000 != 0
    }
    pub fn any(&self) -> bool {
        self.held != 0
    }

    /// CGEventFlags for this person (device-independent + side bits), merged into `base` with the modifier bits
    /// replaced.
    pub fn flags(&self, base: u64) -> u64 {
        let mut f = base & !(mac_flags::ALL | mac_flags::ALPHA_SHIFT);
        for (i, (_, generic, side)) in VKS.iter().enumerate() {
            if self.held & (1 << i) != 0 {
                f |= generic | side;
            }
        }
        if self.caps_lock {
            f |= mac_flags::ALPHA_SHIFT;
        }
        f
    }

    /// Held modifier VKs (to release when the person goes away).
    pub fn held_vks(&self) -> Vec<u16> {
        VKS.iter()
            .enumerate()
            .filter(|(i, _)| self.held & (1 << i) != 0)
            .map(|(_, (v, _, _))| *v)
            .collect()
    }

    pub fn clear(&mut self) {
        self.held = 0;
    }
}

/// Inputs to the route decision.
#[derive(Clone, Copy, Debug)]
pub struct RouteInput {
    pub delivery: KeyboardDelivery,
    /// The person's target app is frontmost (or they have no target).
    pub target_is_front: bool,
    /// The target's app is on the coordinated list.
    pub coordinated_app: bool,
    pub is_modifier: bool,
}

/// Chooses how one key event of a person reaches their target.
pub fn decide(i: RouteInput, m: &Modifiers) -> Route {
    if i.target_is_front || i.delivery == KeyboardDelivery::Native {
        return Route::Native;
    }
    if i.is_modifier {
        // Modifiers only change the person's state; their effect is carried in the flags of later keys.
        return Route::Posted;
    }
    match i.delivery {
        KeyboardDelivery::Posted => Route::Posted,
        KeyboardDelivery::Coordinated => Route::Coordinated,
        _ if i.coordinated_app || m.command() || m.control() => Route::Coordinated,
        _ => Route::Posted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inp(front: bool, delivery: KeyboardDelivery) -> RouteInput {
        RouteInput {
            delivery,
            target_is_front: front,
            coordinated_app: false,
            is_modifier: false,
        }
    }

    #[test]
    fn modifiers_are_per_person_flags() {
        let mut a = Modifiers::default();
        assert!(a.apply(0x10, true));
        assert!(a.shift());
        let f = a.flags(mac_flags::COMMAND | 0x100);
        assert_eq!(f & mac_flags::COMMAND, 0, "other person's Command stripped");
        assert_ne!(f & mac_flags::SHIFT, 0);
        assert_ne!(f & 0x100, 0, "non-modifier bits kept");
        assert!(!a.apply(0x41, true));
        a.apply(0xA0, false);
        assert!(!a.any());
        a.apply(0x14, true);
        assert_ne!(a.flags(0) & mac_flags::ALPHA_SHIFT, 0);
        a.apply(0x5C, true);
        assert_eq!(a.held_vks(), vec![0x5C]);
    }

    #[test]
    fn route_decisions() {
        let none = Modifiers::default();
        assert_eq!(
            decide(inp(true, KeyboardDelivery::Auto), &none),
            Route::Native
        );
        assert_eq!(
            decide(inp(false, KeyboardDelivery::Auto), &none),
            Route::Posted
        );
        assert_eq!(
            decide(inp(false, KeyboardDelivery::Native), &none),
            Route::Native
        );
        assert_eq!(
            decide(inp(false, KeyboardDelivery::Coordinated), &none),
            Route::Coordinated
        );
        let mut cmd = Modifiers::default();
        cmd.apply(0x5B, true);
        assert_eq!(
            decide(inp(false, KeyboardDelivery::Auto), &cmd),
            Route::Coordinated
        );
        let mut i = inp(false, KeyboardDelivery::Auto);
        i.coordinated_app = true;
        assert_eq!(decide(i, &none), Route::Coordinated);
        i.is_modifier = true;
        assert_eq!(decide(i, &none), Route::Posted);
    }
}
