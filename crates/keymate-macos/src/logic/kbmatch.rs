//! Attributes keyboard events seen by the event tap to the physical keyboard that produced them (pure).
//!
//! The event tap tells KeyMate *what* key was pressed but not *which keyboard* pressed it; IOHID tells which keyboard
//! but cannot stop the key. Both observe the same physical report, so the tap event is matched to the oldest pending
//! IOHID report for the same key and direction — the same "decide" approach the Windows keyboard hook uses with raw
//! input. Auto-repeat (tap-only, no new HID report) belongs to whoever holds that key down.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// One IOHID key report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidKey {
    pub device: Arc<str>,
    /// Windows virtual-key code (from the shared keymate-core table).
    pub vk: u16,
    pub down: bool,
    pub at_ms: u64,
}

/// Result of matching a tap event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Match {
    /// Produced by this keyboard.
    Device(Arc<str>),
    /// Auto-repeat of a key this keyboard holds.
    Repeat(Arc<str>),
    /// No HID report (yet): unknown source — the caller may wait briefly and retry, then pass natively.
    Unknown,
}

#[derive(Debug, Default)]
pub struct KeyMatcher {
    pending: VecDeque<HidKey>,
    /// vk → keyboard currently holding it.
    held: HashMap<u16, Arc<str>>,
    /// Reports older than this are discarded (the tap never saw them, e.g. secure input).
    pub max_age_ms: u64,
    pub matched: u64,
    pub repeats: u64,
    pub unknown: u64,
    pub expired: u64,
}

impl KeyMatcher {
    pub fn new() -> KeyMatcher {
        KeyMatcher {
            max_age_ms: 250,
            ..KeyMatcher::default()
        }
    }

    /// Records an IOHID report (input thread).
    pub fn hid(&mut self, key: HidKey) {
        self.pending.push_back(key);
        if self.pending.len() > 256 {
            self.pending.pop_front();
            self.expired += 1;
        }
    }

    fn expire(&mut self, now: u64) {
        let max = self.max_age_ms;
        let before = self.pending.len();
        self.pending.retain(|k| now.saturating_sub(k.at_ms) <= max);
        self.expired += (before - self.pending.len()) as u64;
    }

    /// Matches a tap event. `repeat` is the tap's kCGKeyboardEventAutorepeat flag.
    pub fn tap(&mut self, vk: u16, down: bool, repeat: bool, now: u64) -> Match {
        self.expire(now);
        if repeat && down {
            if let Some(dev) = self.held.get(&vk) {
                self.repeats += 1;
                return Match::Repeat(dev.clone());
            }
        }
        if let Some(i) = self
            .pending
            .iter()
            .position(|k| k.vk == vk && k.down == down)
        {
            let k = self.pending.remove(i).expect("index valid");
            if down {
                self.held.insert(vk, k.device.clone());
            } else if self.held.get(&vk) == Some(&k.device) {
                self.held.remove(&vk);
            }
            self.matched += 1;
            return Match::Device(k.device);
        }
        if !down {
            if let Some(dev) = self.held.remove(&vk) {
                self.matched += 1;
                return Match::Device(dev);
            }
        }
        self.unknown += 1;
        Match::Unknown
    }

    /// Whether an IOHID report for this key may still arrive (caller decides how long to wait).
    pub fn has_pending(&self, vk: u16, down: bool) -> bool {
        self.pending.iter().any(|k| k.vk == vk && k.down == down)
    }

    /// Keys a keyboard holds (to release them when it is unplugged).
    pub fn held_by(&self, device: &str) -> Vec<u16> {
        let mut v: Vec<u16> = self
            .held
            .iter()
            .filter(|(_, d)| &***d == device)
            .map(|(k, _)| *k)
            .collect();
        v.sort_unstable();
        v
    }

    pub fn forget_device(&mut self, device: &str) {
        self.held.retain(|_, d| &**d != device);
        self.pending.retain(|k| &*k.device != device);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(dev: &str, vk: u16, down: bool, at: u64) -> HidKey {
        HidKey {
            device: dev.into(),
            vk,
            down,
            at_ms: at,
        }
    }

    #[test]
    fn matches_interleaved_keyboards_in_order() {
        let mut m = KeyMatcher::new();
        m.hid(k("kb1", 0x41, true, 0));
        m.hid(k("kb2", 0x41, true, 1));
        m.hid(k("kb2", 0x42, true, 2));
        assert_eq!(m.tap(0x41, true, false, 3), Match::Device("kb1".into()));
        assert_eq!(m.tap(0x42, true, false, 3), Match::Device("kb2".into()));
        assert_eq!(m.tap(0x41, true, false, 4), Match::Device("kb2".into()));
        assert_eq!(m.tap(0x99, true, false, 4), Match::Unknown);
        assert_eq!((m.matched, m.unknown), (3, 1));
    }

    #[test]
    fn repeat_and_release_follow_holder() {
        let mut m = KeyMatcher::new();
        m.hid(k("kb1", 0x10, true, 0));
        assert_eq!(m.tap(0x10, true, false, 1), Match::Device("kb1".into()));
        assert_eq!(m.tap(0x10, true, true, 500), Match::Repeat("kb1".into()));
        assert_eq!(m.held_by("kb1"), vec![0x10]);
        // Release without a matching report (lost) still goes to the holder.
        assert_eq!(m.tap(0x10, false, false, 600), Match::Device("kb1".into()));
        assert!(m.held_by("kb1").is_empty());
    }

    #[test]
    fn stale_reports_expire_and_unplug_forgets() {
        let mut m = KeyMatcher::new();
        m.hid(k("kb1", 0x41, true, 0));
        assert!(m.has_pending(0x41, true));
        assert_eq!(m.tap(0x41, true, false, 1000), Match::Unknown);
        assert_eq!(m.expired, 1);
        m.hid(k("kb2", 0x42, true, 1000));
        m.tap(0x42, true, false, 1001);
        m.forget_device("kb2");
        assert!(m.held_by("kb2").is_empty());
    }
}
