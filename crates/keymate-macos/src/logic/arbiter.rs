//! Single-system-pointer arbitration for several people (pure; driven by the macOS router).
//!
//! macOS has one system cursor, exactly like Windows. KeyMate swallows the physical mouse events, keeps one logical
//! pointer per person (updated from that person's IOHID deltas) and lends the system pointer to whoever is acting:
//!
//! * **Hover lease** — the person who moved last keeps the system pointer for `hover_lease_ms` after their last
//!   motion; others' pointers keep moving on the overlay meanwhile (same rule as the Windows router).
//! * **Drag lease** — while someone holds a button they own the system pointer until every button is released.
//! * **Deferred clicks** — macOS has no reliable way to post a click to a background window, so a click by someone
//!   else during a drag is queued and replayed at the place it was made as soon as the drag ends (or dropped after
//!   `max_defer_ms`). Windows posts these to the background window instead.
//! * **Per-person double-click** — click counts are tracked per person and stamped on the injected event
//!   (`kCGMouseEventClickState`), so two people clicking at once never form a double-click.
//!
//! The arbiter only decides; the router turns [`Action`]s into CGEvents.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use keymate_platform::geom::RectI;

pub type UserId = Arc<str>;

/// Tunables (from `RouterOptions` and the person's profile).
#[derive(Clone, Debug, PartialEq)]
pub struct ArbiterConfig {
    pub hover_lease_ms: u64,
    /// Max distance (physical px) between two clicks of a double-click.
    pub double_click_slop: f64,
    /// Queue other people's clicks during a drag (else they are dropped).
    pub defer_clicks: bool,
    pub max_defer_ms: u64,
}

impl Default for ArbiterConfig {
    fn default() -> Self {
        ArbiterConfig {
            hover_lease_ms: 140,
            double_click_slop: 4.0,
            defer_clicks: true,
            max_defer_ms: 1500,
        }
    }
}

/// What the router must do with the system pointer.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Warp the system pointer and post a move (a drag move when `dragging` names the held button).
    Move {
        x: f64,
        y: f64,
        dragging: Option<u8>,
    },
    /// Post a button transition at (x, y) with the person's click count.
    Button {
        user: UserId,
        button: u8,
        down: bool,
        x: f64,
        y: f64,
        clicks: u8,
    },
    /// Post a wheel turn (Windows units, 120 per detent) at (x, y).
    Wheel {
        user: UserId,
        x: f64,
        y: f64,
        delta: i32,
        horizontal: bool,
    },
}

/// One person's logical pointer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pointer {
    pub x: f64,
    pub y: f64,
    /// Buttons this person holds on the system pointer (bit n = button n).
    pub buttons: u32,
    /// Presentation pointer: moves on the overlay only, never clicks.
    pub pointer_only: bool,
    pub bounds: Option<RectI>,
    pub last_activity_ms: u64,
    last_click: Option<(u64, u8, f64, f64, u8)>,
    deferred_held: u32,
    denied_held: u32,
}

#[derive(Clone, Debug, PartialEq)]
struct Deferred {
    user: UserId,
    button: u8,
    down: bool,
    x: f64,
    y: f64,
    at_ms: u64,
    clicks: u8,
}

/// Counters for Diagnostics.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArbiterStats {
    pub system_moves: u64,
    pub held_back_moves: u64,
    pub deferred_clicks: u64,
    pub replayed_clicks: u64,
    pub dropped_clicks: u64,
    pub denied: u64,
    pub dropped_wheel: u64,
}

/// The arbiter.
#[derive(Debug)]
pub struct Arbiter {
    pub cfg: ArbiterConfig,
    pointers: HashMap<UserId, Pointer>,
    hover: Option<UserId>,
    hover_ms: u64,
    drag: Option<UserId>,
    system: (f64, f64),
    deferred: VecDeque<Deferred>,
    screens: Vec<RectI>,
    pub stats: ArbiterStats,
}

fn bit(b: u8) -> u32 {
    1u32 << (b.min(31))
}

fn clamp_rect(r: &RectI, x: f64, y: f64) -> (f64, f64) {
    let maxx = (r.right - 1).max(r.left) as f64;
    let maxy = (r.bottom - 1).max(r.top) as f64;
    (x.clamp(r.left as f64, maxx), y.clamp(r.top as f64, maxy))
}

impl Arbiter {
    pub fn new(cfg: ArbiterConfig, screens: Vec<RectI>, system: (f64, f64)) -> Arbiter {
        Arbiter {
            cfg,
            pointers: HashMap::new(),
            hover: None,
            hover_ms: 0,
            drag: None,
            system,
            deferred: VecDeque::new(),
            screens,
            stats: ArbiterStats::default(),
        }
    }

    /// Display layout changed: keep every pointer on a screen.
    pub fn set_screens(&mut self, screens: Vec<RectI>) {
        self.screens = screens;
        let ids: Vec<UserId> = self.pointers.keys().cloned().collect();
        for id in ids {
            let (x, y) = {
                let p = &self.pointers[&id];
                (p.x, p.y)
            };
            let (cx, cy) = self.clamp_for(&id, x, y);
            if let Some(p) = self.pointers.get_mut(&id) {
                p.x = cx;
                p.y = cy;
            }
        }
        self.system = self.clamp_screens(self.system.0, self.system.1);
    }

    /// Nearest point on any screen (the union of displays may have gaps).
    pub fn clamp_screens(&self, x: f64, y: f64) -> (f64, f64) {
        let mut best = (x, y);
        let mut best_d = f64::INFINITY;
        for r in self.screens.iter().filter(|r| !r.is_empty()) {
            let (cx, cy) = clamp_rect(r, x, y);
            let d = (cx - x).powi(2) + (cy - y).powi(2);
            if d < best_d {
                best_d = d;
                best = (cx, cy);
                if d == 0.0 {
                    break;
                }
            }
        }
        best
    }

    fn clamp_for(&self, user: &str, x: f64, y: f64) -> (f64, f64) {
        let (x, y) = match self.pointers.get(user).and_then(|p| p.bounds) {
            Some(b) if !b.is_empty() => clamp_rect(&b, x, y),
            _ => (x, y),
        };
        self.clamp_screens(x, y)
    }

    fn ptr(&mut self, user: &UserId) -> &mut Pointer {
        let start = self.system;
        self.pointers
            .entry(user.clone())
            .or_insert_with(|| Pointer {
                x: start.0,
                y: start.1,
                ..Pointer::default()
            })
    }

    pub fn pointer(&self, user: &str) -> Option<&Pointer> {
        self.pointers.get(user)
    }

    pub fn pointers(&self) -> impl Iterator<Item = (&UserId, &Pointer)> {
        self.pointers.iter()
    }

    /// Who holds the system pointer now (drag owner, else hover owner).
    pub fn holder(&self) -> Option<&UserId> {
        self.drag.as_ref().or(self.hover.as_ref())
    }

    pub fn drag_owner(&self) -> Option<&UserId> {
        self.drag.as_ref()
    }

    pub fn system(&self) -> (f64, f64) {
        self.system
    }

    pub fn pending_deferred(&self) -> usize {
        self.deferred.len()
    }

    pub fn set_pointer_only(&mut self, user: &UserId, on: bool) {
        self.ptr(user).pointer_only = on;
    }

    pub fn set_bounds(&mut self, user: &UserId, bounds: Option<RectI>) {
        self.ptr(user).bounds = bounds;
        let (x, y) = {
            let p = &self.pointers[user];
            (p.x, p.y)
        };
        let (cx, cy) = self.clamp_for(user, x, y);
        let p = self.ptr(user);
        p.x = cx;
        p.y = cy;
    }

    /// Places a person's pointer (no system move unless they hold it).
    pub fn place(&mut self, user: &UserId, x: f64, y: f64) {
        self.ptr(user);
        let (cx, cy) = self.clamp_for(user, x, y);
        let p = self.ptr(user);
        p.x = cx;
        p.y = cy;
    }

    fn may_hold(&self, user: &UserId, now: u64) -> bool {
        match (&self.drag, &self.hover) {
            (Some(d), _) => d == user,
            (None, None) => true,
            (None, Some(h)) => {
                h == user || now.saturating_sub(self.hover_ms) > self.cfg.hover_lease_ms
            }
        }
    }

    fn lowest_button(buttons: u32) -> Option<u8> {
        (buttons != 0).then(|| buttons.trailing_zeros() as u8)
    }

    fn take_system(&mut self, user: &UserId, now: u64, out: &mut Vec<Action>) {
        let (x, y, dragging) = {
            let p = &self.pointers[user];
            (p.x, p.y, Self::lowest_button(p.buttons))
        };
        self.hover = Some(user.clone());
        self.hover_ms = now;
        if (x, y) != self.system || dragging.is_some() {
            self.system = (x, y);
            self.stats.system_moves += 1;
            out.push(Action::Move { x, y, dragging });
        }
    }

    /// Relative motion from one of the person's devices (already scaled by their sensitivity).
    pub fn motion(&mut self, user: &UserId, dx: f64, dy: f64, now: u64) -> Vec<Action> {
        let (x, y) = {
            let p = self.ptr(user);
            (p.x + dx, p.y + dy)
        };
        let (x, y) = self.clamp_for(user, x, y);
        let pointer_only = {
            let p = self.ptr(user);
            p.x = x;
            p.y = y;
            p.last_activity_ms = now;
            p.pointer_only
        };
        let mut out = Vec::new();
        if pointer_only {
            return out;
        }
        if self.may_hold(user, now) {
            self.take_system(user, now, &mut out);
        } else {
            self.stats.held_back_moves += 1;
        }
        out
    }

    /// Absolute position (touch, seats, remote participants).
    pub fn move_to(&mut self, user: &UserId, x: f64, y: f64, now: u64) -> Vec<Action> {
        let (px, py) = {
            let p = self.ptr(user);
            (p.x, p.y)
        };
        self.motion(user, x - px, y - py, now)
    }

    fn click_count(&mut self, user: &UserId, button: u8, now: u64, dc_ms: u32) -> u8 {
        let slop = self.cfg.double_click_slop;
        let p = self.ptr(user);
        let n = match p.last_click {
            Some((t, b, x, y, n))
                if b == button
                    && now.saturating_sub(t) <= dc_ms as u64
                    && (x - p.x).abs() <= slop
                    && (y - p.y).abs() <= slop =>
            {
                if n >= 3 {
                    1
                } else {
                    n + 1
                }
            }
            _ => 1,
        };
        p.last_click = Some((now, button, p.x, p.y, n));
        n
    }

    /// A button transition from one of the person's devices. `allowed` is false when window ownership refuses this
    /// person the window under their pointer (the down and its up are swallowed).
    pub fn button(
        &mut self,
        user: &UserId,
        button: u8,
        down: bool,
        now: u64,
        dc_ms: u32,
        allowed: bool,
    ) -> Vec<Action> {
        let b = bit(button);
        let mut out = Vec::new();
        self.ptr(user).last_activity_ms = now;
        if self.ptr(user).pointer_only {
            let p = self.ptr(user);
            if down {
                p.buttons |= b;
            } else {
                p.buttons &= !b;
            }
            return out;
        }
        if down {
            if !allowed {
                self.stats.denied += 1;
                self.ptr(user).denied_held |= b;
                return out;
            }
            let clicks = self.click_count(user, button, now, dc_ms);
            if self.drag.as_ref().is_none_or(|d| d == user) {
                self.ptr(user).buttons |= b;
                self.drag = Some(user.clone());
                self.take_system(user, now, &mut out);
                // A drag move is only wanted once the pointer moves; the press itself carries the position.
                if let Some(Action::Move { dragging, .. }) = out.last_mut() {
                    *dragging = None;
                }
                let (x, y) = self.system;
                out.push(Action::Button {
                    user: user.clone(),
                    button,
                    down: true,
                    x,
                    y,
                    clicks,
                });
            } else if self.cfg.defer_clicks {
                let (x, y) = {
                    let p = self.ptr(user);
                    p.deferred_held |= b;
                    (p.x, p.y)
                };
                self.stats.deferred_clicks += 1;
                self.deferred.push_back(Deferred {
                    user: user.clone(),
                    button,
                    down: true,
                    x,
                    y,
                    at_ms: now,
                    clicks,
                });
            } else {
                self.stats.dropped_clicks += 1;
                self.ptr(user).denied_held |= b;
            }
            return out;
        }
        // Release.
        let p = self.ptr(user);
        if p.denied_held & b != 0 {
            p.denied_held &= !b;
            return out;
        }
        if p.deferred_held & b != 0 {
            p.deferred_held &= !b;
            let (x, y) = (p.x, p.y);
            self.deferred.push_back(Deferred {
                user: user.clone(),
                button,
                down: false,
                x,
                y,
                at_ms: now,
                clicks: 1,
            });
            return out;
        }
        if p.buttons & b == 0 {
            return out; // stray release (button went down before KeyMate started)
        }
        p.buttons &= !b;
        let none_held = p.buttons == 0;
        let (x, y) = self.system;
        out.push(Action::Button {
            user: user.clone(),
            button,
            down: false,
            x,
            y,
            clicks: 1,
        });
        if none_held && self.drag.as_ref() == Some(user) {
            self.drag = None;
            self.flush_deferred(now, &mut out);
        }
        out
    }

    fn flush_deferred(&mut self, now: u64, out: &mut Vec<Action>) {
        let mut skip: Vec<(UserId, u8)> = Vec::new();
        while self.drag.is_none() {
            let Some(d) = self.deferred.pop_front() else {
                break;
            };
            if let Some(i) = skip
                .iter()
                .position(|(u, b)| *u == d.user && *b == d.button)
            {
                if !d.down {
                    skip.swap_remove(i);
                }
                continue;
            }
            if d.down && now.saturating_sub(d.at_ms) > self.cfg.max_defer_ms {
                self.stats.dropped_clicks += 1;
                skip.push((d.user.clone(), d.button));
                // If the release has not been queued yet, swallow it when it comes.
                if let Some(p) = self.pointers.get_mut(&d.user) {
                    if p.deferred_held & bit(d.button) != 0 {
                        p.deferred_held &= !bit(d.button);
                        p.denied_held |= bit(d.button);
                    }
                }
                continue;
            }
            if self.system != (d.x, d.y) {
                self.system = (d.x, d.y);
                self.stats.system_moves += 1;
                out.push(Action::Move {
                    x: d.x,
                    y: d.y,
                    dragging: None,
                });
            }
            self.hover = Some(d.user.clone());
            self.hover_ms = now;
            let p = self.ptr(&d.user);
            let mut still_held = false;
            if d.down {
                p.buttons |= bit(d.button);
                // Still physically held: the release arrives live and ends this drag normally.
                still_held = p.deferred_held & bit(d.button) != 0;
                p.deferred_held &= !bit(d.button);
                self.stats.replayed_clicks += 1;
            } else {
                p.buttons &= !bit(d.button);
                if p.buttons == 0 {
                    self.drag = None;
                }
            }
            out.push(Action::Button {
                user: d.user.clone(),
                button: d.button,
                down: d.down,
                x: d.x,
                y: d.y,
                clicks: d.clicks,
            });
            if still_held {
                self.drag = Some(d.user.clone());
            }
        }
    }

    /// A wheel turn (Windows units) from one of the person's devices.
    pub fn wheel(
        &mut self,
        user: &UserId,
        delta: i32,
        horizontal: bool,
        now: u64,
        allowed: bool,
    ) -> Vec<Action> {
        let mut out = Vec::new();
        self.ptr(user).last_activity_ms = now;
        if self.ptr(user).pointer_only || delta == 0 {
            return out;
        }
        if !allowed {
            self.stats.denied += 1;
            return out;
        }
        if self.drag.as_ref().is_some_and(|d| d != user) {
            self.stats.dropped_wheel += 1;
            return out;
        }
        self.take_system(user, now, &mut out);
        let (x, y) = self.system;
        out.push(Action::Wheel {
            user: user.clone(),
            x,
            y,
            delta,
            horizontal,
        });
        out
    }

    /// Releases everything the person holds (device unplugged, person removed, routing stopped).
    pub fn release_user(&mut self, user: &str, now: u64) -> Vec<Action> {
        let mut out = Vec::new();
        self.deferred.retain(|d| &*d.user != user);
        let Some(p) = self.pointers.get_mut(user) else {
            return out;
        };
        let held = p.buttons;
        p.buttons = 0;
        p.deferred_held = 0;
        p.denied_held = 0;
        let id: UserId = self
            .pointers
            .get_key_value(user)
            .map(|(k, _)| k.clone())
            .unwrap_or_else(|| user.into());
        let (x, y) = self.system;
        for b in 0..32u8 {
            if held & bit(b) != 0 {
                out.push(Action::Button {
                    user: id.clone(),
                    button: b,
                    down: false,
                    x,
                    y,
                    clicks: 1,
                });
            }
        }
        if self.drag.as_deref() == Some(user) {
            self.drag = None;
            self.flush_deferred(now, &mut out);
        }
        if self.hover.as_deref() == Some(user) {
            self.hover = None;
        }
        out
    }

    /// Releases everyone (routing stops).
    pub fn release_all(&mut self, now: u64) -> Vec<Action> {
        let ids: Vec<UserId> = self.pointers.keys().cloned().collect();
        let mut out = Vec::new();
        for id in ids {
            out.extend(self.release_user(&id, now));
        }
        self.deferred.clear();
        out
    }

    pub fn remove_user(&mut self, user: &str, now: u64) -> Vec<Action> {
        let out = self.release_user(user, now);
        self.pointers.remove(user);
        out
    }

    /// Someone moved the system pointer outside KeyMate (another app warped it, or routing just started).
    pub fn sync_system(&mut self, x: f64, y: f64) {
        self.system = (x, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screens() -> Vec<RectI> {
        vec![
            RectI {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            RectI {
                left: 1920,
                top: 0,
                right: 3200,
                bottom: 800,
            },
        ]
    }

    fn arb() -> Arbiter {
        Arbiter::new(ArbiterConfig::default(), screens(), (100.0, 100.0))
    }

    fn u(s: &str) -> UserId {
        s.into()
    }

    #[test]
    fn hover_lease_and_independent_pointers() {
        let mut a = arb();
        let (al, bo) = (u("a"), u("b"));
        let out = a.motion(&al, 10.0, 0.0, 1000);
        assert_eq!(
            out,
            vec![Action::Move {
                x: 110.0,
                y: 100.0,
                dragging: None
            }]
        );
        // Bob moves within Alice's lease: his pointer moves, the system pointer does not.
        assert!(a.motion(&bo, 0.0, 50.0, 1050).is_empty());
        assert_eq!(a.pointer("b").unwrap().y, 150.0);
        assert_eq!(a.system(), (110.0, 100.0));
        // Lease expired: Bob takes the system pointer at his own position (he started where the system pointer was).
        let out = a.motion(&bo, 1.0, 0.0, 1200);
        assert_eq!(
            out,
            vec![Action::Move {
                x: 111.0,
                y: 150.0,
                dragging: None
            }]
        );
        assert_eq!(a.holder().map(|s| &**s), Some("b"));
        assert_eq!(a.stats.held_back_moves, 1);
    }

    #[test]
    fn clamps_to_screens_and_bounds() {
        let mut a = arb();
        let al = u("a");
        a.motion(&al, 5000.0, 5000.0, 0);
        assert_eq!(a.pointer("a").map(|p| (p.x, p.y)), Some((3199.0, 799.0)));
        a.set_bounds(
            &al,
            Some(RectI {
                left: 0,
                top: 0,
                right: 960,
                bottom: 1080,
            }),
        );
        assert_eq!(a.pointer("a").map(|p| (p.x, p.y)), Some((959.0, 799.0)));
        // Gap below the second, shorter display: nearest point on a screen.
        let mut b = arb();
        b.place(&u("z"), 2500.0, 1000.0);
        assert_eq!(b.pointer("z").map(|p| (p.x, p.y)), Some((2500.0, 799.0)));
        b.set_screens(vec![RectI {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 720,
        }]);
        assert_eq!(b.pointer("z").map(|p| (p.x, p.y)), Some((1279.0, 719.0)));
    }

    #[test]
    fn drag_lease_defers_other_clicks_and_replays_them() {
        let mut a = arb();
        let (al, bo) = (u("a"), u("b"));
        a.place(&bo, 500.0, 500.0);
        let out = a.button(&al, 0, true, 0, 500, true);
        assert!(matches!(
            out.last(),
            Some(Action::Button {
                down: true,
                clicks: 1,
                ..
            })
        ));
        assert_eq!(a.drag_owner().map(|s| &**s), Some("a"));
        // Alice drags.
        let out = a.motion(&al, 20.0, 0.0, 10);
        assert_eq!(
            out,
            vec![Action::Move {
                x: 120.0,
                y: 100.0,
                dragging: Some(0)
            }]
        );
        // Bob clicks during the drag: queued, nothing posted, his motion does not steal the pointer.
        assert!(a.button(&bo, 0, true, 20, 500, true).is_empty());
        assert!(a.button(&bo, 0, false, 30, 500, true).is_empty());
        assert!(a.motion(&bo, 5.0, 5.0, 40).is_empty());
        assert_eq!(a.pending_deferred(), 2);
        // Alice releases: her up, then Bob's click replayed where he made it.
        let out = a.button(&al, 0, false, 50, 500, true);
        assert_eq!(
            out,
            vec![
                Action::Button {
                    user: al.clone(),
                    button: 0,
                    down: false,
                    x: 120.0,
                    y: 100.0,
                    clicks: 1
                },
                Action::Move {
                    x: 500.0,
                    y: 500.0,
                    dragging: None
                },
                Action::Button {
                    user: bo.clone(),
                    button: 0,
                    down: true,
                    x: 500.0,
                    y: 500.0,
                    clicks: 1
                },
                Action::Button {
                    user: bo.clone(),
                    button: 0,
                    down: false,
                    x: 500.0,
                    y: 500.0,
                    clicks: 1
                },
            ]
        );
        assert!(a.drag_owner().is_none());
        assert_eq!(a.stats.replayed_clicks, 1);
    }

    #[test]
    fn deferred_press_still_held_becomes_live_drag() {
        let mut a = arb();
        let (al, bo) = (u("a"), u("b"));
        a.button(&al, 0, true, 0, 500, true);
        a.button(&bo, 0, true, 10, 500, true); // Bob presses and keeps holding
        let out = a.button(&al, 0, false, 20, 500, true);
        assert!(matches!(
            out.last(),
            Some(Action::Button { down: true, .. })
        ));
        assert_eq!(a.drag_owner().map(|s| &**s), Some("b"));
        // Bob's live release ends his drag normally.
        let out = a.button(&bo, 0, false, 30, 500, true);
        assert!(matches!(
            out.as_slice(),
            [Action::Button { down: false, .. }]
        ));
        assert!(a.drag_owner().is_none());
    }

    #[test]
    fn stale_deferred_clicks_are_dropped_with_their_release() {
        let mut a = arb();
        let (al, bo) = (u("a"), u("b"));
        a.button(&al, 0, true, 0, 500, true);
        a.button(&bo, 0, true, 10, 500, true);
        let out = a.button(&al, 0, false, 5000, 500, true); // drag lasted 5 s
        assert_eq!(out.len(), 1);
        assert!(a.button(&bo, 0, false, 5010, 500, true).is_empty());
        assert_eq!(a.stats.dropped_clicks, 1);
        assert!(a.pointer("b").unwrap().buttons == 0);
    }

    #[test]
    fn per_person_double_click() {
        let mut a = arb();
        let (al, bo) = (u("a"), u("b"));
        let clicks = |out: Vec<Action>| match out.last() {
            Some(Action::Button { clicks, .. }) => *clicks,
            _ => 0,
        };
        assert_eq!(clicks(a.button(&al, 0, true, 0, 500, true)), 1);
        a.button(&al, 0, false, 50, 500, true);
        // Bob clicks in between at another place: does not break Alice's double-click, and is a single for him.
        a.place(&bo, 900.0, 900.0);
        assert_eq!(clicks(a.button(&bo, 0, true, 100, 500, true)), 1);
        a.button(&bo, 0, false, 120, 500, true);
        assert_eq!(clicks(a.button(&al, 0, true, 200, 500, true)), 2);
        a.button(&al, 0, false, 220, 500, true);
        // Too slow for this person's double-click time.
        assert_eq!(clicks(a.button(&al, 0, true, 900, 500, true)), 1);
    }

    #[test]
    fn denied_and_pointer_only() {
        let mut a = arb();
        let (al, pr) = (u("a"), u("presenter"));
        assert!(a.button(&al, 0, true, 0, 500, false).is_empty());
        assert!(a.button(&al, 0, false, 10, 500, true).is_empty());
        assert_eq!(a.stats.denied, 1);
        assert!(a.wheel(&al, 120, false, 20, false).is_empty());
        a.set_pointer_only(&pr, true);
        assert!(a.motion(&pr, 10.0, 10.0, 30).is_empty());
        assert!(a.button(&pr, 0, true, 40, 500, true).is_empty());
        assert_eq!(a.pointer("presenter").unwrap().buttons, 1);
        assert!(a.wheel(&pr, 120, false, 50, true).is_empty());
        assert_eq!(a.system(), (100.0, 100.0));
    }

    #[test]
    fn wheel_during_other_drag_is_dropped_and_release_user_frees_drag() {
        let mut a = arb();
        let (al, bo) = (u("a"), u("b"));
        a.button(&al, 1, true, 0, 500, true);
        assert!(a.wheel(&bo, -120, false, 10, true).is_empty());
        assert_eq!(a.stats.dropped_wheel, 1);
        let out = a.release_user("a", 20);
        assert!(matches!(
            out.as_slice(),
            [Action::Button {
                button: 1,
                down: false,
                ..
            }]
        ));
        assert!(a.drag_owner().is_none());
        let out = a.wheel(&bo, -120, true, 30, true);
        assert!(matches!(
            out.last(),
            Some(Action::Wheel {
                delta: -120,
                horizontal: true,
                ..
            })
        ));
        assert!(a.release_all(40).is_empty());
    }
}
