//! Optional window ownership (spec §14/§15), off unless "Enable optional ownership rules" is on.
//!
//! The router asks [`may_use`] before a person's click, wheel turn or key reaches a top-level window. The answer
//! comes from the saved application rules (per program), per-window claims (one instance, not the whole program;
//! kept only while KeyMate runs) and short-lived grants a window owner approves after a "request control"
//! notice. Anything unknown is allowed: KeyMate's own windows, windows whose program cannot be read, and any
//! error (the router also treats a panic as allowed).
use keymate_core::model::{ApplicationRule, ConflictPolicy};
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

/// How long an approved request lets another person use a window.
pub const GRANT: Duration = Duration::from_secs(120);
const EXE_TTL: Duration = Duration::from_secs(5);
const DENIAL_REPEAT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq)]
pub enum Access {
    Allowed,
    Denied { owner: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Grant {
    pub user: String,
    /// Process key (`notepad`) or 0-window for a program-wide grant.
    pub exe: String,
    pub window: isize,
    pub until: Instant,
}

/// Pure policy state (tested without Windows).
#[derive(Clone, Debug)]
pub struct Policy {
    pub enabled: bool,
    pub rules: Vec<ApplicationRule>,
    /// Per-window claims: top-level window → owner.
    pub windows: HashMap<isize, String>,
    pub grants: Vec<Grant>,
    /// What happens when someone else uses an owned window (Collaboration page).
    pub conflict: ConflictPolicy,
    /// "First interaction" control lasts this long after the holder's last action.
    pub timeout: Duration,
    /// Last person to act in each owned window.
    pub active: HashMap<isize, (String, Instant)>,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            enabled: false,
            rules: Vec::new(),
            windows: HashMap::new(),
            grants: Vec::new(),
            conflict: ConflictPolicy::OwnerPriority,
            timeout: Duration::from_millis(1500),
            active: HashMap::new(),
        }
    }
}

impl Policy {
    /// Who owns this window for input purposes (instance claim first, then a non-shared program rule).
    pub fn owner_of(&self, window: isize, exe: &str) -> Option<(&str, bool)> {
        if let Some(o) = self.windows.get(&window) {
            return Some((o.as_str(), false));
        }
        let r = crate::logic::match_rule(&self.rules, exe)?;
        let o = r.owner_id.as_deref().filter(|o| !o.is_empty())?;
        (!r.shared).then_some((o, r.restricted))
    }

    /// Decides one interaction and records who is active in the window (for "first interaction").
    pub fn decide(&mut self, user: &str, window: isize, exe: &str, now: Instant) -> Access {
        if !self.enabled {
            return Access::Allowed;
        }
        let Some((owner, restricted)) = self.owner_of(window, exe) else {
            return Access::Allowed;
        };
        let owner = owner.to_string();
        let key = crate::logic::process_key(exe);
        let granted = !restricted
            && self.grants.iter().any(|g| {
                g.user == user
                    && g.until > now
                    && (g.window == window || (g.window == 0 && !key.is_empty() && g.exe == key))
            });
        let allowed = match self.conflict {
            _ if restricted => owner == user,
            ConflictPolicy::Shared => true,
            ConflictPolicy::FirstInteraction => match self.active.get(&window) {
                // Whoever acted first keeps the window until they pause for the conflict timeout.
                Some((who, at)) if who != user && now.duration_since(*at) < self.timeout => {
                    return Access::Denied { owner: who.clone() };
                }
                _ => true,
            },
            ConflictPolicy::OwnerPriority => {
                if owner == user {
                    // The owner taking over again ends anyone's borrowed time in this window.
                    self.grants
                        .retain(|g| !(g.window == window || (g.window == 0 && g.exe == key)));
                }
                owner == user || granted
            }
            ConflictPolicy::ExplicitHandoff => owner == user || granted,
        };
        if !allowed {
            return Access::Denied { owner };
        }
        if self.active.len() > 256 {
            let t = self.timeout;
            self.active.retain(|_, (_, at)| now.duration_since(*at) < t);
        }
        self.active.insert(window, (user.to_string(), now));
        Access::Allowed
    }

    /// Owner colour target for the window frame: instance claim or a program rule with an owner (shared too).
    pub fn border_owner(&self, window: isize, exe: &str) -> Option<&str> {
        if !self.enabled {
            return None;
        }
        if let Some(o) = self.windows.get(&window) {
            return Some(o);
        }
        crate::logic::match_rule(&self.rules, exe)
            .and_then(|r| r.owner_id.as_deref())
            .filter(|o| !o.is_empty())
    }
}

/// A refused interaction the UI turns into a "request control" prompt.
#[derive(Clone, Debug, PartialEq)]
pub struct Denial {
    pub user: String,
    pub owner: String,
    pub window: isize,
    pub exe: String,
    pub at: Instant,
}

static POLICY: RwLock<Option<Policy>> = RwLock::new(None);
static EXES: Mutex<Option<HashMap<isize, (String, Instant)>>> = Mutex::new(None);
/// (recent refusals for rate limiting, refusals not yet shown).
static DENIALS: Mutex<(VecDeque<Denial>, VecDeque<Denial>)> =
    Mutex::new((VecDeque::new(), VecDeque::new()));

fn read() -> std::sync::RwLockReadGuard<'static, Option<Policy>> {
    POLICY.read().unwrap_or_else(|e| e.into_inner())
}

fn write() -> std::sync::RwLockWriteGuard<'static, Option<Policy>> {
    POLICY.write().unwrap_or_else(|e| e.into_inner())
}

/// Replaces rules and the on/off switch, keeping window claims and grants.
pub fn set_rules(
    enabled: bool,
    rules: Vec<ApplicationRule>,
    conflict: ConflictPolicy,
    timeout: Duration,
) {
    let mut g = write();
    let p = g.get_or_insert_with(Policy::default);
    p.enabled = enabled;
    p.conflict = conflict;
    p.timeout = timeout;
    p.rules = rules;
}

pub fn enabled() -> bool {
    read().as_ref().is_some_and(|p| p.enabled)
}

pub fn snapshot() -> Policy {
    read().clone().unwrap_or_default()
}

pub fn claim_window(window: isize, owner: Option<&str>) {
    let mut g = write();
    let p = g.get_or_insert_with(Policy::default);
    match owner {
        Some(o) => {
            p.windows.insert(window, o.to_string());
        }
        None => {
            p.windows.remove(&window);
        }
    }
}

/// Drops claims on windows that no longer exist and expired grants.
pub fn prune(alive: impl Fn(isize) -> bool) {
    let now = Instant::now();
    let mut g = write();
    if let Some(p) = g.as_mut() {
        p.windows.retain(|w, _| alive(*w));
        p.grants.retain(|x| x.until > now);
    }
}

pub fn grant(user: &str, window: isize, exe: &str) {
    let mut g = write();
    let p = g.get_or_insert_with(Policy::default);
    let key = crate::logic::process_key(exe);
    p.grants
        .retain(|x| !(x.user == user && x.window == window && x.exe == key));
    p.grants.push(Grant {
        user: user.to_string(),
        exe: key,
        window,
        until: Instant::now() + GRANT,
    });
}

pub fn clear_grants() {
    if let Some(p) = write().as_mut() {
        p.grants.clear();
    }
}

fn exe_for(window: isize) -> String {
    let now = Instant::now();
    let mut g = EXES.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    if let Some((exe, at)) = map.get(&window) {
        if now.duration_since(*at) < EXE_TTL {
            return exe.clone();
        }
    }
    let exe = crate::platform::exe_of(crate::platform::window_pid(window));
    if map.len() > 512 {
        map.retain(|_, (_, at)| now.duration_since(*at) < EXE_TTL);
    }
    map.insert(window, (exe.clone(), now));
    exe
}

/// Router callback: may `user` click, scroll or type in top-level `window`?
pub fn may_use(user: &str, window: isize) -> bool {
    if window == 0 || !enabled() {
        return true;
    }
    if crate::platform::window_pid(window) == std::process::id() {
        return true;
    }
    let exe = exe_for(window);
    let decision = match write().as_mut() {
        Some(p) => p.decide(user, window, &exe, Instant::now()),
        None => Access::Allowed,
    };
    match decision {
        Access::Allowed => true,
        Access::Denied { owner } => {
            note_denial(Denial {
                user: user.to_string(),
                owner,
                window,
                exe,
                at: Instant::now(),
            });
            false
        }
    }
}

fn note_denial(d: Denial) {
    let mut g = DENIALS.lock().unwrap_or_else(|e| e.into_inner());
    let (recent, fresh) = &mut *g;
    recent.retain(|x| d.at.duration_since(x.at) < DENIAL_REPEAT);
    if recent
        .iter()
        .any(|x| x.user == d.user && x.window == d.window)
    {
        return;
    }
    recent.push_back(d.clone());
    fresh.push_back(d);
    while fresh.len() > 16 {
        fresh.pop_front();
    }
}

/// Refusals since the last call (newest last); repeats within a few seconds are folded.
pub fn take_denials() -> Vec<Denial> {
    let mut g = DENIALS.lock().unwrap_or_else(|e| e.into_inner());
    g.1.drain(..).collect()
}

/// Window-frame colours KeyMate set, so they can be restored.
type Rgb = (u8, u8, u8);
static BORDERS: Mutex<Option<HashMap<isize, Rgb>>> = Mutex::new(None);

/// Applies owner colours to the given windows (hwnd, exe) and restores frames that are no longer owned.
pub fn paint_borders(
    windows: &[(isize, String)],
    color_of: impl Fn(&str) -> Option<(u8, u8, u8)>,
    on: bool,
) {
    let policy = snapshot();
    let mut g = BORDERS.lock().unwrap_or_else(|e| e.into_inner());
    let painted = g.get_or_insert_with(HashMap::new);
    let mut want: HashMap<isize, (u8, u8, u8)> = HashMap::new();
    if on {
        for (w, exe) in windows {
            if let Some(c) = policy.border_owner(*w, exe).and_then(&color_of) {
                want.insert(*w, c);
            }
        }
    }
    for (w, _) in painted.iter().filter(|(w, _)| !want.contains_key(w)) {
        crate::platform::set_border_color(*w, None);
    }
    for (w, c) in &want {
        if painted.get(w) != Some(c) {
            crate::platform::set_border_color(*w, Some(*c));
        }
    }
    *painted = want;
}

/// Restores every frame KeyMate tinted (exit, disable, emergency).
pub fn clear_borders() {
    let mut g = BORDERS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = g.as_mut() {
        for w in m.keys() {
            crate::platform::set_border_color(*w, None);
        }
        m.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(exe: &str, owner: Option<&str>, shared: bool, restricted: bool) -> ApplicationRule {
        ApplicationRule {
            executable: exe.into(),
            owner_id: owner.map(str::to_string),
            shared,
            restricted,
            ..ApplicationRule::default()
        }
    }

    fn policy(rules: Vec<ApplicationRule>) -> Policy {
        Policy {
            enabled: true,
            rules,
            ..Policy::default()
        }
    }

    const NOTEPAD: &str = r"C:\Windows\System32\notepad.exe";

    #[test]
    fn disabled_or_unowned_allows_everyone() {
        let mut p = policy(vec![rule("notepad.exe", Some("u1"), false, false)]);
        p.enabled = false;
        assert_eq!(p.decide("u2", 5, NOTEPAD, Instant::now()), Access::Allowed);
        let mut p = policy(vec![rule("notepad.exe", None, false, false)]);
        assert_eq!(p.decide("u2", 5, NOTEPAD, Instant::now()), Access::Allowed);
        let mut p = policy(vec![]);
        assert_eq!(p.decide("u2", 5, NOTEPAD, Instant::now()), Access::Allowed);
    }

    #[test]
    fn program_owner_keeps_others_out_unless_shared() {
        let mut p = policy(vec![rule("notepad.exe", Some("u1"), false, false)]);
        let now = Instant::now();
        assert_eq!(p.decide("u1", 5, NOTEPAD, now), Access::Allowed);
        assert_eq!(
            p.decide("u2", 5, NOTEPAD, now),
            Access::Denied { owner: "u1".into() }
        );
        assert_eq!(p.decide("u2", 5, r"C:\x\calc.exe", now), Access::Allowed);
        let mut p = policy(vec![rule("notepad.exe", Some("u1"), true, false)]);
        assert_eq!(p.decide("u2", 5, NOTEPAD, now), Access::Allowed);
        assert_eq!(p.border_owner(5, NOTEPAD), Some("u1"));
    }

    #[test]
    fn window_claims_are_per_instance() {
        let mut p = policy(vec![]);
        p.windows.insert(7, "u2".into());
        let now = Instant::now();
        assert_eq!(
            p.decide("u1", 7, NOTEPAD, now),
            Access::Denied { owner: "u2".into() }
        );
        assert_eq!(p.decide("u1", 8, NOTEPAD, now), Access::Allowed);
        // An instance claim wins over the program rule.
        p.rules = vec![rule("notepad.exe", Some("u1"), false, false)];
        assert_eq!(p.decide("u2", 7, NOTEPAD, now), Access::Allowed);
        assert!(matches!(
            p.decide("u2", 8, NOTEPAD, now),
            Access::Denied { .. }
        ));
    }

    #[test]
    fn grants_expire_and_restricted_refuses_them() {
        let now = Instant::now();
        let mut p = policy(vec![rule("notepad.exe", Some("u1"), false, false)]);
        p.grants.push(Grant {
            user: "u2".into(),
            exe: "notepad".into(),
            window: 0,
            until: now + Duration::from_secs(10),
        });
        assert_eq!(p.decide("u2", 5, NOTEPAD, now), Access::Allowed);
        assert!(matches!(
            p.decide("u2", 5, NOTEPAD, now + Duration::from_secs(11)),
            Access::Denied { .. }
        ));
        assert!(matches!(
            p.decide("u3", 5, NOTEPAD, now),
            Access::Denied { .. }
        ));
        p.rules[0].restricted = true;
        assert!(matches!(
            p.decide("u2", 5, NOTEPAD, now),
            Access::Denied { .. }
        ));
    }

    #[test]
    fn window_grant_covers_only_that_window() {
        let now = Instant::now();
        let mut p = policy(vec![rule("notepad.exe", Some("u1"), false, false)]);
        p.grants.push(Grant {
            user: "u2".into(),
            exe: "notepad".into(),
            window: 9,
            until: now + Duration::from_secs(10),
        });
        assert_eq!(p.decide("u2", 9, NOTEPAD, now), Access::Allowed);
        assert!(matches!(
            p.decide("u2", 10, NOTEPAD, now),
            Access::Denied { .. }
        ));
    }

    #[cfg(feature = "router")]
    #[test]
    fn scroll_key_matches_router() {
        assert_eq!(
            keymate_core::routing::scroll_key("u1"),
            keymate_win32::router::scroll_key("u1")
        );
        assert_eq!(
            keymate_core::routing::double_click_key("u1"),
            keymate_win32::router::double_click_key("u1")
        );
    }

    #[test]
    fn first_interaction_holds_until_idle() {
        let now = Instant::now();
        let mut p = policy(vec![rule("notepad.exe", Some("u1"), false, false)]);
        p.conflict = ConflictPolicy::FirstInteraction;
        p.timeout = Duration::from_millis(1000);
        assert_eq!(p.decide("u2", 5, NOTEPAD, now), Access::Allowed);
        // The owner waits while u2 is active, then gets it back after u2 pauses.
        assert_eq!(
            p.decide("u1", 5, NOTEPAD, now + Duration::from_millis(500)),
            Access::Denied { owner: "u2".into() }
        );
        assert_eq!(
            p.decide("u1", 5, NOTEPAD, now + Duration::from_millis(1600)),
            Access::Allowed
        );
        assert!(matches!(
            p.decide("u2", 5, NOTEPAD, now + Duration::from_millis(1700)),
            Access::Denied { .. }
        ));
        // Restricted programs never change hands.
        p.rules[0].restricted = true;
        p.active.clear();
        assert!(matches!(
            p.decide("u2", 5, NOTEPAD, now),
            Access::Denied { .. }
        ));
    }

    #[test]
    fn shared_policy_and_owner_priority() {
        let now = Instant::now();
        let mut p = policy(vec![rule("notepad.exe", Some("u1"), false, false)]);
        p.conflict = ConflictPolicy::Shared;
        assert_eq!(p.decide("u2", 5, NOTEPAD, now), Access::Allowed);
        p.conflict = ConflictPolicy::OwnerPriority;
        p.grants.push(Grant {
            user: "u2".into(),
            exe: "notepad".into(),
            window: 0,
            until: now + Duration::from_secs(60),
        });
        assert_eq!(p.decide("u2", 5, NOTEPAD, now), Access::Allowed);
        assert_eq!(p.decide("u1", 5, NOTEPAD, now), Access::Allowed);
        assert!(
            p.grants.is_empty(),
            "owner activity revokes borrowed access"
        );
        assert!(matches!(
            p.decide("u2", 5, NOTEPAD, now),
            Access::Denied { .. }
        ));
    }
}
