//! "Find my pointer": a person taps Ctrl twice on their own keyboard and only their pointer pulses.
//!
//! The detector is fed every key and mouse-button event already attributed to a person. A tap is a
//! Ctrl press and release with nothing else pressed in between; two taps close together fire. Held
//! keys, auto-repeat, Ctrl+anything shortcuts and Ctrl+click all cancel, so normal Ctrl use never
//! triggers it.
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Longest Ctrl press that still counts as a tap.
pub const TAP_MAX: Duration = Duration::from_millis(300);
/// Longest gap between the first tap's release and the second tap's release.
pub const DOUBLE_WINDOW: Duration = Duration::from_millis(450);

pub fn is_ctrl(vk: u32) -> bool {
    matches!(vk, 0x11 | 0xA2 | 0xA3)
}

#[derive(Default)]
struct Tap {
    /// When the current Ctrl press started, if it is still clean.
    down_at: Option<Instant>,
    /// Release time of the previous clean tap.
    last_tap: Option<Instant>,
}

#[derive(Default)]
pub struct DoubleTap {
    people: HashMap<String, Tap>,
}

impl DoubleTap {
    /// Feeds one key event for `user`. `repeat` is an auto-repeat of a held key and `others_held`
    /// says whether any other key on that person's keyboard is down. Returns true on a double tap.
    pub fn key(
        &mut self,
        user: &str,
        vk: u32,
        down: bool,
        repeat: bool,
        others_held: bool,
        now: Instant,
    ) -> bool {
        let t = self.people.entry(user.to_string()).or_default();
        if !is_ctrl(vk) {
            if down {
                *t = Tap::default();
            }
            return false;
        }
        if down {
            if repeat {
                return false; // held Ctrl: the press is too long anyway
            }
            if others_held {
                *t = Tap::default();
            } else {
                t.down_at = Some(now);
            }
            return false;
        }
        let Some(start) = t.down_at.take() else {
            return false;
        };
        if others_held || now.duration_since(start) > TAP_MAX {
            t.last_tap = None;
            return false;
        }
        match t.last_tap {
            Some(prev) if now.duration_since(prev) <= DOUBLE_WINDOW => {
                t.last_tap = None;
                true
            }
            _ => {
                t.last_tap = Some(now);
                false
            }
        }
    }

    /// A mouse button from `user` (Ctrl+click) cancels any tap in progress.
    pub fn cancel(&mut self, user: &str) {
        if let Some(t) = self.people.get_mut(user) {
            *t = Tap::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: u32 = 0xA2;

    fn ms(base: Instant, n: u64) -> Instant {
        base + Duration::from_millis(n)
    }

    /// Taps Ctrl from `at` for `hold` ms; returns whether the release fired.
    fn tap(d: &mut DoubleTap, user: &str, base: Instant, at: u64, hold: u64) -> bool {
        assert!(!d.key(user, CTRL, true, false, false, ms(base, at)));
        d.key(user, CTRL, false, false, false, ms(base, at + hold))
    }

    #[test]
    fn two_quick_taps_fire_once() {
        let (mut d, b) = (DoubleTap::default(), Instant::now());
        assert!(!tap(&mut d, "a", b, 0, 80));
        assert!(tap(&mut d, "a", b, 200, 80));
        // A third tap starts a new pair rather than firing again.
        assert!(!tap(&mut d, "a", b, 400, 80));
        assert!(tap(&mut d, "a", b, 600, 60));
    }

    #[test]
    fn left_and_right_ctrl_both_count() {
        let (mut d, b) = (DoubleTap::default(), Instant::now());
        assert!(!d.key("a", 0xA3, true, false, false, b));
        assert!(!d.key("a", 0xA3, false, false, false, ms(b, 50)));
        assert!(!d.key("a", 0x11, true, false, false, ms(b, 150)));
        assert!(d.key("a", 0x11, false, false, false, ms(b, 200)));
    }

    #[test]
    fn slow_taps_and_long_presses_do_not_fire() {
        let (mut d, b) = (DoubleTap::default(), Instant::now());
        assert!(!tap(&mut d, "a", b, 0, 80));
        assert!(!tap(&mut d, "a", b, 700, 80), "gap too long");
        assert!(!tap(&mut d, "a", b, 900, 400), "second press held too long");
        assert!(!tap(&mut d, "a", b, 1400, 50));
        assert!(tap(&mut d, "a", b, 1600, 50));
    }

    #[test]
    fn auto_repeat_is_ignored() {
        let (mut d, b) = (DoubleTap::default(), Instant::now());
        assert!(!tap(&mut d, "a", b, 0, 50));
        assert!(!d.key("a", CTRL, true, false, false, ms(b, 150)));
        assert!(!d.key("a", CTRL, true, true, false, ms(b, 180)));
        assert!(!d.key("a", CTRL, true, true, false, ms(b, 210)));
        assert!(d.key("a", CTRL, false, false, false, ms(b, 230)));
    }

    #[test]
    fn shortcuts_and_other_keys_cancel() {
        let (mut d, b) = (DoubleTap::default(), Instant::now());
        // Ctrl+C then Ctrl: the first press carried a key, so it is not a tap.
        assert!(!d.key("a", CTRL, true, false, false, b));
        assert!(!d.key("a", 0x43, true, false, true, ms(b, 30)));
        assert!(!d.key("a", 0x43, false, false, true, ms(b, 60)));
        assert!(!d.key("a", CTRL, false, false, false, ms(b, 90)));
        assert!(!tap(&mut d, "a", b, 200, 50));
        // A key typed between two taps resets the pair.
        assert!(!d.key("a", 0x41, true, false, false, ms(b, 300)));
        assert!(!d.key("a", 0x41, false, false, false, ms(b, 320)));
        assert!(!tap(&mut d, "a", b, 350, 50));
        assert!(tap(&mut d, "a", b, 500, 50));
        // Ctrl pressed while Shift is held does not count.
        assert!(!d.key("a", CTRL, true, false, true, ms(b, 1000)));
        assert!(!d.key("a", CTRL, false, false, true, ms(b, 1050)));
        assert!(!tap(&mut d, "a", b, 1100, 50));
    }

    #[test]
    fn ctrl_click_cancels() {
        let (mut d, b) = (DoubleTap::default(), Instant::now());
        assert!(!tap(&mut d, "a", b, 0, 50));
        assert!(!d.key("a", CTRL, true, false, false, ms(b, 150)));
        d.cancel("a");
        assert!(!d.key("a", CTRL, false, false, false, ms(b, 200)));
        assert!(!tap(&mut d, "a", b, 300, 50));
        assert!(tap(&mut d, "a", b, 450, 50));
    }

    #[test]
    fn people_are_independent() {
        let (mut d, b) = (DoubleTap::default(), Instant::now());
        assert!(!tap(&mut d, "a", b, 0, 50));
        // Bob typing does not disturb Alice's pair.
        assert!(!d.key("b", 0x41, true, false, false, ms(b, 100)));
        assert!(!tap(&mut d, "b", b, 120, 40));
        assert!(tap(&mut d, "a", b, 200, 50));
        assert!(tap(&mut d, "b", b, 260, 40));
    }
}
