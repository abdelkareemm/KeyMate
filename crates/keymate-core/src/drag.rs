//! Primary OS pointer lease. Pending button presses reserve the pointer before the drag
//! threshold is crossed: moving the cursor between MouseDown and the threshold would break
//! the original press. Other users always receive Background while that reservation exists.
use super::backend::Point;
use std::collections::HashMap;

pub const HEARTBEAT_TIMEOUT_MS: u64 = 100;
pub fn heartbeat_fresh(now: u64, heartbeat: Option<u64>) -> bool {
    heartbeat.is_some_and(|h| now >= h && now - h <= HEARTBEAT_TIMEOUT_MS)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerRoute {
    Primary,
    Background,
}
#[derive(Debug)]
struct Press {
    origin: Point,
    buttons: u32,
}
#[derive(Debug)]
struct Lease {
    user: String,
    since: u64,
    dragging: bool,
}
#[derive(Debug)]
pub struct DragArbiter {
    presses: HashMap<String, Press>,
    lease: Option<Lease>,
    threshold: u32,
    timeout_ms: u64,
}
impl DragArbiter {
    pub fn new(threshold: u32, timeout_ms: u64) -> Self {
        Self {
            presses: HashMap::new(),
            lease: None,
            threshold,
            timeout_ms: timeout_ms.max(1),
        }
    }
    /// Returns the expired owner so the caller can synthesize releases before another owner
    /// is admitted. The hard timeout cannot be prolonged by a noisy/stuck device.
    pub fn expire(&mut self, now: u64) -> Option<String> {
        if self
            .lease
            .as_ref()
            .is_some_and(|l| now < l.since || now - l.since >= self.timeout_ms)
        {
            let owner = self.lease.take().unwrap().user;
            self.presses.remove(&owner);
            Some(owner)
        } else {
            None
        }
    }
    pub fn owner(&self) -> Option<&str> {
        self.lease.as_ref().map(|l| l.user.as_str())
    }
    pub fn dragging(&self) -> bool {
        self.lease.as_ref().is_some_and(|l| l.dragging)
    }
    pub fn route(&self, user: &str) -> PointerRoute {
        if self.owner().is_some_and(|o| o != user) {
            PointerRoute::Background
        } else {
            PointerRoute::Primary
        }
    }
    /// Call expire and release the returned owner's OS buttons before processing new input.
    /// Buttons are a bitmask, allowing chords to retain the lease until the final MouseUp.
    pub fn button(&mut self, user: &str, at: Point, buttons: u32, now: u64) -> PointerRoute {
        let route = self.route(user);
        if buttons == 0 {
            self.release_user(user);
        } else {
            self.presses
                .entry(user.into())
                .and_modify(|p| p.buttons = buttons)
                .or_insert(Press {
                    origin: at,
                    buttons,
                });
            if self.lease.is_none() && route == PointerRoute::Primary {
                self.lease = Some(Lease {
                    user: user.into(),
                    since: now,
                    dragging: false,
                });
            }
        }
        route
    }
    pub fn motion(&mut self, user: &str, at: Point) -> PointerRoute {
        if let (Some(l), Some(p)) = (&mut self.lease, self.presses.get(user)) {
            if l.user == user {
                let dx = (at.x as f64) - (p.origin.x as f64);
                let dy = (at.y as f64) - (p.origin.y as f64);
                l.dragging |= dx * dx + dy * dy > (self.threshold as f64).powi(2);
            }
        }
        self.route(user)
    }
    pub fn release_user(&mut self, user: &str) {
        self.presses.remove(user);
        if self.owner() == Some(user) {
            self.lease = None;
        }
    }
    pub fn emergency_stop(&mut self) {
        self.lease = None;
        self.presses.clear();
    }
}
impl Default for DragArbiter {
    fn default() -> Self {
        Self::new(4, 30_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: Point = Point { x: 0, y: 0 };
    #[test]
    fn threshold_and_secondary_actions_do_not_break_owner() {
        let mut a = DragArbiter::default();
        assert_eq!(a.button("a", P, 1, 0), PointerRoute::Primary);
        a.motion("a", Point { x: 4, y: 0 });
        assert!(!a.dragging());
        a.motion("a", Point { x: 5, y: 0 });
        assert!(a.dragging());
        assert_eq!(a.button("b", P, 1, 1), PointerRoute::Background);
        assert_eq!(
            a.motion("b", Point { x: 100, y: 100 }),
            PointerRoute::Background
        );
        a.button("b", P, 0, 2);
        assert_eq!(a.owner(), Some("a"));
        a.button("a", P, 3, 3);
        a.button("a", P, 2, 4);
        assert_eq!(a.owner(), Some("a"));
        a.button("a", P, 0, 5);
        assert_eq!(a.owner(), None);
    }
    #[test]
    fn hard_timeout_disconnect_emergency_and_clock_regression() {
        let mut a = DragArbiter::new(4, 10);
        a.button("a", P, 1, 100);
        assert_eq!(a.expire(109), None);
        assert_eq!(a.expire(110).as_deref(), Some("a"));
        a.button("b", P, 1, 111);
        assert_eq!(a.expire(0).as_deref(), Some("b"));
        a.button("a", P, 1, 200);
        a.release_user("a");
        assert_eq!(a.owner(), None);
        a.button("b", P, 1, 201);
        a.emergency_stop();
        assert_eq!(a.owner(), None);
    }
    #[test]
    fn heartbeat_boundary() {
        assert!(!heartbeat_fresh(100, None));
        assert!(heartbeat_fresh(200, Some(100)));
        assert!(!heartbeat_fresh(201, Some(100)));
        assert!(!heartbeat_fresh(99, Some(100)));
    }
}
