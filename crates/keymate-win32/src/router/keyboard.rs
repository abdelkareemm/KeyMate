//! Keyboard routing: per-user key state from Raw Input, hook query decisions, posted / coordinated delivery, and
//! the foreground restore after coordinated keys.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use windows_sys::Win32::Foundation::LRESULT;

use super::engine::{
    Router, WinInfo, ROUTE_CLAIMED, ROUTE_COORDINATED, ROUTE_NATIVE, ROUTE_POSTED,
};
use super::{win, KeyboardDelivery, Shared, KM_POSTED_BIT};
use crate::rawinput::ServiceCore;
use crate::util::{class_name, process_name, qpc, tick_ms, window_pid, window_tid};

const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_CHAR: u32 = 0x0102;
const MODIFIER_VKS: [u32; 6] = [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5];

/// A keystroke seen by Raw Input, waiting for its hook query.
pub(super) struct PendingKey {
    pub user: Option<usize>,
    pub scan: u16,
    pub ext: bool,
    pub up: bool,
    pub vk: u8,
    pub qpc: i64,
    /// The user's modifier state right after this key, in input order. Hook queries (and queued actions) can run
    /// after later raw keys were already seen — e.g. the Shift release following "Shift+Left" — so decisions and
    /// injections use this snapshot rather than the newest state.
    pub mods: Mods,
}

/// Generic and sided Shift/Ctrl/Alt bytes of a 256-entry key state.
pub(super) type Mods = [u8; 9];
const MOD_INDEX: [usize; 9] = [0x10, 0x11, 0x12, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ActionKind {
    Posted,
    Injected,
    Coordinated,
}

/// Keys delivered after the hook was answered, in order.
pub(super) struct KeyAction {
    pub user: usize,
    pub kind: ActionKind,
    pub vk: u32,
    pub scan: u32,
    pub ext: bool,
    pub up: bool,
    pub repeat: bool,
    pub mods: Mods,
    /// Hold this key until the clipboard swap `ticket` is done or QPC `deadline` passes (paste shortcuts).
    pub gate: Option<(u64, i64)>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Phase {
    /// Waiting until the target processed the injected input (WM_KM_IDLE) or the deadline.
    WaitIdle,
    Delay,
    Attempt(u8),
}

/// Pending foreground restore after a coordinated key.
pub(super) struct Restore {
    pub user: usize,
    pub gen: u64,
    pub restore_to: isize,
    pub top: isize,
    pub target: isize,
    pub phase: Phase,
    pub due: i64,
    /// Times the hand-back was postponed because the user still had undecided keys in flight.
    pub waits: u8,
}

fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0xA0..=0xA5 | 0x14)
}

fn is_navigation(vk: u32) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2D | 0x2E)
}

fn is_locking_or_system(vk: u32) -> bool {
    matches!(vk, 0x5B | 0x5C | 0x2C | 0x90 | 0x91 | 0x13)
}

fn is_printable(c: u16) -> bool {
    c >= 0x20 && c != 0x7F
}

static TRACE: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
pub(super) fn trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KEYMATE_TRACE").is_some())
}
pub(super) fn trace(s: String) {
    if let Ok(mut t) = TRACE.lock() {
        t.push(format!(
            "{} {s}",
            crate::util::qpc_to_us(qpc()) as i64 / 1000
        ));
    }
}
pub(super) fn trace_dump() {
    if let (Some(p), Ok(t)) = (std::env::var_os("KEYMATE_TRACE"), TRACE.lock()) {
        let _ = std::fs::write(p, t.join("\n"));
    }
}

pub(super) fn key_lparam(scan: u32, ext: bool, up: bool, repeat: bool) -> isize {
    let mut l: u32 = 1 | (scan << 16) | KM_POSTED_BIT as u32;
    if ext {
        l |= 1 << 24;
    }
    if repeat || up {
        l |= 1 << 30;
    }
    if up {
        l |= 1 << 31;
    }
    l as i32 as isize
}

fn class_matches(pattern: &str, cls: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => cls.starts_with(prefix),
        None => pattern == cls,
    }
}

impl Router {
    // ------------------------------------------------------------------ raw keyboard

    pub(super) fn keyboard_raw(
        &mut self,
        core: &mut ServiceCore,
        device: &Arc<str>,
        scan: u16,
        flags: u16,
        vk: u16,
        at: i64,
    ) {
        let up = flags & 1 != 0;
        let e0 = flags & 2 != 0;
        let owner = self.track_owner(core, device);
        let user = if &*owner == "unassigned" {
            None
        } else {
            Some(self.user(&owner))
        };
        if let Some(i) = user {
            let u = &mut self.users[i];
            let vk = (vk & 0xFF) as usize;
            let side = match vk {
                0x10 => {
                    if scan == 0x36 {
                        0xA1
                    } else {
                        0xA0
                    }
                }
                0x11 => {
                    if e0 {
                        0xA3
                    } else {
                        0xA2
                    }
                }
                0x12 => {
                    if e0 {
                        0xA5
                    } else {
                        0xA4
                    }
                }
                _ => 0,
            };
            if vk == 0x14 && !up && u.keys[0x14] & 0x80 == 0 {
                u.caps = !u.caps;
            }
            let v = if up { 0 } else { 0x80 };
            u.keys[vk] = v;
            if side != 0 {
                u.keys[side] = v;
                let other = match side {
                    0xA0 => 0xA1,
                    0xA1 => 0xA0,
                    0xA2 => 0xA3,
                    0xA3 => 0xA2,
                    0xA4 => 0xA5,
                    _ => 0xA4,
                };
                if up && u.keys[other] & 0x80 != 0 {
                    u.keys[vk] = 0x80;
                }
            }
            u.last_activity_ms = tick_ms();
            u.last_key_qpc = at;
        }
        if self.pending.len() >= 256 {
            self.pending.pop_front();
        }
        let mods = user.map(|i| self.mods_of(i)).unwrap_or_default();
        self.pending.push_back(PendingKey {
            user,
            scan,
            ext: e0,
            up,
            vk: (vk & 0xFF) as u8,
            qpc: at,
            mods,
        });
    }

    // ------------------------------------------------------------------ decision

    /// Answers a hook query: 0 = let the key through natively, 1 = swallow (KeyMate delivers it).
    pub(super) fn decide(&mut self, core: &mut ServiceCore, wparam: u64, lparam: i64) -> LRESULT {
        Shared::inc(&self.shared.c.key_queries);
        let vk = (wparam & 0xFF) as u32;
        self.query_process = (wparam >> 32) as u32;
        let scan = ((lparam >> 16) & 0xFF) as u32;
        let ext = (lparam >> 24) & 1 != 0;
        let up = (lparam >> 31) & 1 != 0;
        let repeat = !up && (lparam >> 30) & 1 != 0;
        let now = tick_ms();
        // KeyMate's own injected keys reach the hook too: they pass natively.
        self.injected_keys
            .retain(|k| now.saturating_sub(k.3) <= 2000);
        if let Some(i) = self
            .injected_keys
            .iter()
            .position(|k| k.0 as u32 == scan && k.1 == ext && k.2 == up)
        {
            self.injected_keys.remove(i);
            if trace_on() {
                trace(format!("query vk{vk:02X} up{} = own injection", up as u8));
            }
            return 0;
        }
        let idx = self
            .pending
            .iter()
            .position(|k| k.scan as u32 == scan && k.ext == ext && k.up == up);
        if wparam & 0x8000_0000 != 0 {
            // Stamped query: if the hook already gave up waiting, the key went native; consume the attribution.
            let stamp = ((wparam >> 8) & 0x7F_FFFF) as u32;
            let age = (now as u32).wrapping_sub(stamp) & 0x7F_FFFF;
            if age > self.opts.hook_timeout() as u32 + 40 {
                Shared::inc(&self.shared.c.stale_queries);
                if let Some(key) = idx.and_then(|i| self.pending.remove(i)) {
                    // A release that went native still has to end the keystroke where its press was routed:
                    // a coordinated press left the key down in the system (inject the release, hand the
                    // foreground back), a posted press left the target expecting WM_KEYUP. Without this the
                    // user's route table keeps the key "held" and the foreground is never returned.
                    if let (true, Some(u)) = (up, key.user) {
                        if trace_on() {
                            trace(format!("stale release vk{vk:02X} completed"));
                        }
                        let mut mods = key.mods;
                        self.swap_mods(u, &mut mods);
                        let _ = self.decide_for(core, u, vk, scan, ext, true, false);
                        self.swap_mods(u, &mut mods);
                    }
                }
                return 0;
            }
        }
        let Some(i) = idx else {
            if trace_on() {
                trace(format!(
                    "query vk{vk:02X} up{} unmatched (pending {})",
                    up as u8,
                    self.pending.len()
                ));
            }
            Shared::inc(&self.shared.c.keys_native);
            return 0;
        };
        let key = self.pending.remove(i).unwrap_or(PendingKey {
            user: None,
            scan: 0,
            ext: false,
            up: false,
            vk: 0,
            qpc: 0,
            mods: Mods::default(),
        });
        let Some(u) = key.user else {
            Shared::inc(&self.shared.c.keys_native);
            return 0;
        };
        let mut mods = key.mods;
        self.swap_mods(u, &mut mods);
        let r = self.decide_for(core, u, vk, scan, ext, up, repeat);
        self.swap_mods(u, &mut mods);
        r
    }

    /// Drops raw keys whose hook query never arrived. The hook's `SendMessageTimeout` discards the query when
    /// the router is busy past the timeout (e.g. inside a foreground switch), so the key went native. A release
    /// among them must still end the keystroke where its press was routed: a coordinated press left the key down
    /// in the system and the foreground with this user, a posted press left the target expecting WM_KEYUP.
    pub(super) fn expire_pending(&mut self, core: &mut ServiceCore) {
        let cutoff = qpc() - self.ms(self.opts.hook_timeout() as i64 + 250);
        while self.pending.front().is_some_and(|k| k.qpc < cutoff) {
            let Some(k) = self.pending.pop_front() else {
                break;
            };
            let Some(u) = k.user else { continue };
            if !k.up {
                continue;
            }
            let rk = (k.scan as usize & 0xFF) | if k.ext { 0x100 } else { 0 };
            let r = self.users[u].down_route[rk];
            if r == ROUTE_COORDINATED + 1 || r == ROUTE_POSTED + 1 {
                if trace_on() {
                    trace(format!(
                        "expired release vk{:02X} completed (route {})",
                        k.vk,
                        r - 1
                    ));
                }
                let mut mods = k.mods;
                self.swap_mods(u, &mut mods);
                let _ = self.decide_for(core, u, k.vk as u32, k.scan as u32, k.ext, true, false);
                self.swap_mods(u, &mut mods);
            }
        }
    }

    fn mods_of(&self, u: usize) -> Mods {
        let k = &self.users[u].keys;
        MOD_INDEX.map(|i| k[i])
    }

    /// Exchanges the user's live modifier bytes with `m` (call twice to restore).
    fn swap_mods(&mut self, u: usize, m: &mut Mods) {
        let k = &mut self.users[u].keys;
        for (j, &i) in MOD_INDEX.iter().enumerate() {
            std::mem::swap(&mut k[i], &mut m[j]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn decide_for(
        &mut self,
        core: &mut ServiceCore,
        u: usize,
        vk: u32,
        scan: u32,
        ext: bool,
        up: bool,
        repeat: bool,
    ) -> LRESULT {
        let rk = (scan as usize & 0xFF) | if ext { 0x100 } else { 0 };
        let route = if up {
            match std::mem::take(&mut self.users[u].down_route[rk]) {
                0 => self.route(u, vk),
                r => r - 1,
            }
        } else {
            let stored = self.users[u].down_route[rk];
            if !repeat || stored == 0 {
                let r = self.route(u, vk);
                self.users[u].down_route[rk] = r + 1;
                r
            } else {
                stored - 1
            }
        };
        if trace_on() {
            let ph = self
                .restore
                .as_ref()
                .map(|r| format!("{:?}", r.phase))
                .unwrap_or_default();
            trace(format!(
                "decide u{u} vk{vk:02X} up{} route{route} fg{:X} coord{:?} restore[{ph}]",
                up as u8,
                win::root(win::foreground()),
                self.coord_user
            ));
        }
        self.deliver(core, u, route, vk, scan, ext, up, repeat)
    }

    fn route(&mut self, u: usize, vk: u32) -> u8 {
        let fg_top = win::root(win::foreground());
        if self.opts.window_access.is_some() && !is_locking_or_system(vk) {
            let t = self.users[u].key_target;
            let check = if t != 0 && win::is_window(t) {
                self.users[u].key_top
            } else {
                fg_top
            };
            if !self.may_use(u, check) {
                Shared::inc(&self.shared.c.keys_denied);
                return ROUTE_CLAIMED;
            }
        }
        if self.users[u].key_target == 0 || !win::is_window(self.users[u].key_target) {
            self.users[u].key_target = 0;
            return ROUTE_NATIVE;
        }
        let top = self.users[u].key_top;
        if top == fg_top {
            // Foreground only because of this user's own coordinated delivery: keep coordinating so the foreground is
            // not handed back while the app still processes this key (Chromium drops keys on blur).
            if self.coord_user == Some(u)
                && self.coord_restore_to != 0
                && win::root(self.coord_restore_to) != fg_top
                && !is_locking_or_system(vk)
            {
                return ROUTE_COORDINATED;
            }
            return ROUTE_NATIVE;
        }
        if is_locking_or_system(vk) {
            return ROUTE_NATIVE;
        }
        if self.is_claimed(top) {
            return ROUTE_CLAIMED;
        }
        let keys = &self.users[u].keys;
        if keys[0x5B] & 0x80 != 0 || keys[0x5C] & 0x80 != 0 {
            return ROUTE_NATIVE;
        }
        let target = self.users[u].key_target;
        match self.delivery_for(target, top) {
            KeyboardDelivery::Native => return ROUTE_NATIVE,
            KeyboardDelivery::Coordinated => return ROUTE_COORDINATED,
            KeyboardDelivery::Posted => return ROUTE_POSTED,
            KeyboardDelivery::Auto => {}
        }
        let keys = &self.users[u].keys;
        let ctrl = keys[0x11] & 0x80 != 0;
        let alt = keys[0x12] & 0x80 != 0;
        let alt_gr = ctrl && alt && keys[0xA5] & 0x80 != 0;
        if (ctrl || alt) && !alt_gr && !is_modifier(vk) {
            return ROUTE_COORDINATED;
        }
        if keys[0x10] & 0x80 != 0 && is_navigation(vk) {
            return ROUTE_COORDINATED;
        }
        ROUTE_POSTED
    }

    fn info(&mut self, h: isize) -> (Arc<str>, Arc<str>) {
        if h == 0 {
            return (self.empty_str(), self.empty_str());
        }
        if let Some(i) = self.win_info.get(&h) {
            return (i.class.clone(), i.process.clone());
        }
        if self.win_info.len() > 512 {
            self.win_info.clear();
        }
        let class: Arc<str> = Arc::from(class_name(h).as_str());
        let process: Arc<str> = Arc::from(process_name(window_pid(h)).to_lowercase().as_str());
        self.win_info.insert(
            h,
            WinInfo {
                class: class.clone(),
                process: process.clone(),
            },
        );
        (class, process)
    }

    fn empty_str(&self) -> Arc<str> {
        Arc::from("")
    }

    fn delivery_for(&mut self, target: isize, top: isize) -> KeyboardDelivery {
        let (cls, proc) = self.info(target);
        let top_cls = if top != target {
            self.info(top).0
        } else {
            cls.clone()
        };
        let by_class = &self.opts.keyboard_delivery_by_class;
        if let Some(d) = by_class.get(&*cls).or_else(|| by_class.get(&*top_cls)) {
            if *d != KeyboardDelivery::Auto {
                return *d;
            }
        }
        if !proc.is_empty() {
            let found = self
                .opts
                .keyboard_delivery_by_process
                .iter()
                .find(|(k, _)| k.trim_end_matches(".exe").eq_ignore_ascii_case(&proc))
                .map(|(_, d)| *d);
            if let Some(d) = found {
                if d != KeyboardDelivery::Auto {
                    return d;
                }
            }
        }
        if self
            .opts
            .coordinated_keyboard_classes
            .iter()
            .any(|c| class_matches(c, &cls) || class_matches(c, &top_cls))
        {
            return KeyboardDelivery::Coordinated;
        }
        KeyboardDelivery::Auto
    }

    fn is_hookless(&mut self, h: isize) -> bool {
        if h == 0 {
            return false;
        }
        let pid = window_pid(h);
        if let Some(v) = self.immersive.get(&pid) {
            return *v;
        }
        if self.immersive.len() > 256 {
            self.immersive.clear();
        }
        let v = win::is_immersive(pid);
        self.immersive.insert(pid, v);
        v
    }

    #[allow(clippy::too_many_arguments)]
    fn deliver(
        &mut self,
        core: &mut ServiceCore,
        u: usize,
        route: u8,
        vk: u32,
        scan: u32,
        ext: bool,
        up: bool,
        repeat: bool,
    ) -> LRESULT {
        if !up && !repeat && route != ROUTE_CLAIMED {
            if let Some(gate) = self.clipboard_key(u, vk) {
                let kind = match route {
                    ROUTE_NATIVE => ActionKind::Injected,
                    ROUTE_COORDINATED => ActionKind::Coordinated,
                    _ => ActionKind::Posted,
                };
                self.enqueue(KeyAction {
                    user: u,
                    kind,
                    vk,
                    scan,
                    ext,
                    up,
                    repeat,
                    mods: self.mods_of(u),
                    gate: Some(gate),
                });
                return 1;
            }
        }
        if route == ROUTE_NATIVE {
            return self.deliver_native(core, u, vk, scan, ext, up, repeat);
        }
        if route == ROUTE_CLAIMED {
            Shared::inc(&self.shared.c.keys_claimed);
            return 1;
        }
        if is_modifier(vk) {
            return 1; // background users' modifiers live in their own logical state only
        }
        if route == ROUTE_COORDINATED || self.users[u].queued > 0 {
            let kind = if route == ROUTE_COORDINATED {
                ActionKind::Coordinated
            } else {
                ActionKind::Posted
            };
            self.enqueue(KeyAction {
                user: u,
                kind,
                vk,
                scan,
                ext,
                up,
                repeat,
                mods: self.mods_of(u),
                gate: None,
            });
            return 1;
        }
        self.post_key(core, u, vk, scan, ext, up, repeat);
        1
    }

    /// Per-user clipboard bookkeeping for a key-down. Copy shortcuts attribute the next clipboard change to `u`;
    /// Ctrl starts swapping `u`'s clipboard in (so it is usually ready before V); a paste shortcut whose swap is still
    /// running returns the gate the key must wait for.
    fn clipboard_key(&mut self, u: usize, vk: u32) -> Option<(u64, i64)> {
        let c = self.clipboard.as_ref()?;
        let k = &self.users[u].keys;
        let ctrl = k[0x11] & 0x80 != 0;
        let shift = k[0x10] & 0x80 != 0;
        let alt = k[0x12] & 0x80 != 0;
        let id = &self.users[u].id;
        match vk {
            0x11 | 0xA2 | 0xA3 => {
                c.request(id);
                None
            }
            0x43 | 0x58 if ctrl && !alt => {
                c.note_copy(id);
                None
            }
            0x2D if ctrl && !shift => {
                c.note_copy(id);
                None
            }
            0x2E if shift && !ctrl => {
                c.note_copy(id);
                None
            }
            0x56 if ctrl && !alt => self.paste_gate(u),
            0x2D if shift && !ctrl => self.paste_gate(u),
            _ => None,
        }
    }

    fn paste_gate(&mut self, u: usize) -> Option<(u64, i64)> {
        let c = self.clipboard.as_ref()?;
        let t = c.request(&self.users[u].id)?;
        if c.is_done(t) {
            return None;
        }
        Shared::inc(&self.shared.c.paste_waits);
        Some((t, qpc() + self.ms(250)))
    }

    /// The front action is a paste still waiting for its clipboard swap.
    pub(super) fn gate_pending(&self, a: &KeyAction) -> bool {
        match (a.gate, &self.clipboard) {
            (Some((t, deadline)), Some(c)) => !c.is_done(t) && qpc() < deadline,
            _ => false,
        }
    }

    fn user_holds_ctrl_or_alt(&self, u: usize) -> bool {
        self.users[u].keys[0x11] & 0x80 != 0 || self.users[u].keys[0x12] & 0x80 != 0
    }

    fn others_hold_modifiers(&self, u: usize) -> bool {
        MODIFIER_VKS
            .iter()
            .any(|&m| self.users[u].keys[m as usize] & 0x80 == 0 && win::async_key_down(m as i32))
    }

    #[allow(clippy::too_many_arguments)]
    fn deliver_native(
        &mut self,
        core: &mut ServiceCore,
        u: usize,
        vk: u32,
        scan: u32,
        ext: bool,
        up: bool,
        repeat: bool,
    ) -> LRESULT {
        let top = self.users[u].key_top;
        if self.query_process != 0
            && top != 0
            && !is_modifier(vk)
            && win::root(win::foreground()) == top
        {
            let own = window_pid(top);
            if own != 0 && own != self.query_process {
                // Queued to another process while the foreground briefly belonged to a coordinated background user;
                // this user owns the foreground again, so deliver it there instead.
                Shared::inc(&self.shared.c.keys_redirected);
                let target = self.users[u].key_target;
                if self.delivery_for(target, top) == KeyboardDelivery::Auto
                    && !self.user_holds_ctrl_or_alt(u)
                {
                    self.post_key(core, u, vk, scan, ext, up, repeat);
                } else {
                    self.enqueue(KeyAction {
                        user: u,
                        kind: ActionKind::Injected,
                        vk,
                        scan,
                        ext,
                        up,
                        repeat,
                        mods: self.mods_of(u),
                        gate: None,
                    });
                }
                return 1;
            }
        }
        if self.users[u].queued > 0 && !is_modifier(vk) {
            self.enqueue(KeyAction {
                user: u,
                kind: ActionKind::Injected,
                vk,
                scan,
                ext,
                up,
                repeat,
                mods: self.mods_of(u),
                gate: None,
            });
            return 1;
        }
        let target = self.users[u].key_target;
        if self.opts.isolate_foreground_modifiers
            && !up
            && !is_modifier(vk)
            && target != 0
            && self.others_hold_modifiers(u)
        {
            // Another user's Shift/Ctrl/Alt is down in Windows' shared keyboard state: translate with this user's own
            // modifier state and post the text to the focused window.
            let focus = match win::gui_focus(window_tid(target)) {
                0 => target,
                f => f,
            };
            if !self.user_holds_ctrl_or_alt(u) {
                if let Some((n, chars)) = self.translate(u, vk, scan, focus) {
                    if n > 0 && is_printable(chars[0]) {
                        let lp = key_lparam(scan, ext, false, repeat);
                        for &c in &chars[..n] {
                            self.post_checked(core, focus, WM_CHAR, c as usize, lp);
                        }
                        Shared::inc(&self.shared.c.keys_modifier_isolated);
                        Shared::inc(&self.shared.c.keys_posted);
                        let rk = (scan as usize & 0xFF) | if ext { 0x100 } else { 0 };
                        self.users[u].down_route[rk] = ROUTE_POSTED + 1; // its release is swallowed too
                        return 1;
                    }
                }
            }
        }
        Shared::inc(&self.shared.c.keys_native);
        0
    }

    fn key_state(&self, u: usize, vk: u32) -> [u8; 256] {
        let mut s = self.users[u].keys;
        s[vk as usize & 0xFF] |= 0x80;
        s[0x14] = self.users[u].caps as u8;
        s
    }

    /// Translates a key with the user's own modifier / caps state and the target thread's layout. Dead keys are kept
    /// per user and composed with the next key. None = the key is a pending dead key.
    fn translate(
        &mut self,
        u: usize,
        vk: u32,
        scan: u32,
        target: isize,
    ) -> Option<(usize, [u16; 8])> {
        let state = self.key_state(u, vk);
        let layout = win::layout_of(target);
        match self.users[u].dead.take() {
            None => {
                let (n, chars) = win::to_unicode(vk, scan, &state, 4, layout);
                if n >= 0 {
                    return Some((n.min(8) as usize, chars));
                }
                self.users[u].dead = Some(Box::new(super::engine::DeadKey { vk, scan, state }));
                None
            }
            Some(dead) => {
                // Without flag 4 ToUnicodeEx keeps dead-key state per thread; both calls run back to back here.
                win::to_unicode(dead.vk, dead.scan, &dead.state, 0, layout);
                let (n, chars) = win::to_unicode(vk, scan, &state, 0, layout);
                if n < 0 {
                    win::to_unicode(0x20, 0x39, &[0u8; 256], 0, layout);
                    return Some((0, chars));
                }
                Some((n.min(8) as usize, chars))
            }
        }
    }

    fn is_text_key(&self, u: usize, vk: u32, scan: u32, target: isize) -> bool {
        let mut s = self.users[u].keys;
        s[vk as usize & 0xFF] = 0x80;
        s[0x14] = self.users[u].caps as u8;
        let (n, chars) = win::to_unicode(vk, scan, &s, 4, win::layout_of(target));
        n != 0 && (n < 0 || is_printable(chars[0]))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn post_key(
        &mut self,
        core: &mut ServiceCore,
        u: usize,
        vk: u32,
        scan: u32,
        ext: bool,
        up: bool,
        repeat: bool,
    ) {
        let target = self.users[u].key_target;
        if target == 0 {
            return;
        }
        self.publish_virtual(
            u,
            target,
            keymate_ipc::virtual_input::FOCUS | keymate_ipc::virtual_input::MODIFIERS,
        );
        let lp = key_lparam(scan, ext, up, repeat);
        if up {
            // Text keys only produced WM_CHAR: the target never saw a key-down, so no key-up either.
            if !self.is_text_key(u, vk, scan, target) {
                self.post_checked(core, target, WM_KEYUP, vk as usize, lp);
            }
            Shared::inc(&self.shared.c.keys_posted);
            return;
        }
        match self.translate(u, vk, scan, target) {
            None => {} // dead key pending
            Some((n, chars)) if n > 0 && is_printable(chars[0]) => {
                for &c in &chars[..n] {
                    self.post_checked(core, target, WM_CHAR, c as usize, lp);
                }
            }
            Some(_) => {
                // Non-character keys: post the key so the target's TranslateMessage makes control characters.
                self.post_checked(core, target, WM_KEYDOWN, vk as usize, lp);
            }
        }
        Shared::inc(&self.shared.c.keys_posted);
    }

    /// The background window seat text for `user` can be sent to directly as WM_CHAR, or 0. Seat keys sent through
    /// SendInput land in the shared system input queue: they reach the foreground thread first, and while a person
    /// types there they can be matched late (leaking into the person's window) and the seat's Shift changes the
    /// foreground thread's key state. Sending characters straight to the target avoids both. 0 (caller types key
    /// strokes) when the target is the foreground, the keys would be coordinated or claimed, or earlier keys of the
    /// user are still queued.
    pub(super) fn background_text_target(&mut self, user: &Arc<str>) -> isize {
        let u = self.user(user);
        if self.users[u].queued > 0 || self.route(u, 0x41) != ROUTE_POSTED {
            return 0;
        }
        Shared::inc(&self.shared.c.keys_posted);
        self.users[u].key_target
    }

    /// The top-level window whose foreground the user's typed text needs when its keys would be delivered by
    /// coordinated focus swaps (Chromium and friends), or 0 when they would not. Also 0 while earlier keys of the
    /// user are still queued.
    pub(super) fn coordinated_text_top(&mut self, user: &Arc<str>) -> isize {
        let u = self.user(user);
        if self.users[u].queued > 0 || self.route(u, 0x41) != ROUTE_COORDINATED {
            return 0;
        }
        self.users[u].key_top
    }

    /// Posts text as WM_CHAR to a user's keyboard target (seat text the layout cannot type).
    pub(super) fn post_text(
        &mut self,
        core: &mut ServiceCore,
        user: &Arc<str>,
        text: &str,
    ) -> bool {
        let u = self.user(user);
        let target = self.users[u].key_target;
        if target == 0 {
            return false;
        }
        let lp = key_lparam(0, false, false, false);
        let mut ok = true;
        for c in text.encode_utf16() {
            let c = if c == u16::from(b'\n') {
                u16::from(b'\r')
            } else {
                c
            };
            ok &= self.post_checked(core, target, WM_CHAR, c as usize, lp);
        }
        Shared::inc(&self.shared.c.keys_posted);
        ok
    }

    // ------------------------------------------------------------------ ordered delivery

    fn enqueue(&mut self, a: KeyAction) {
        self.users[a.user].queued += 1;
        if self.actions.len() >= 256 {
            if let Some(old) = self.actions.pop_front() {
                self.users[old.user].queued = self.users[old.user].queued.saturating_sub(1);
            }
        }
        self.actions.push_back(a);
    }

    /// Runs queued actions (from the timer, i.e. after the hook query was answered).
    pub(super) fn pump(&mut self, core: &mut ServiceCore) {
        while self.active {
            if self.actions.front().is_some_and(|a| self.gate_pending(a)) {
                break;
            }
            let Some(a) = self.actions.pop_front() else {
                break;
            };
            self.users[a.user].queued = self.users[a.user].queued.saturating_sub(1);
            let mut mods = a.mods;
            self.swap_mods(a.user, &mut mods);
            match a.kind {
                ActionKind::Posted => {
                    self.post_key(core, a.user, a.vk, a.scan, a.ext, a.up, a.repeat)
                }
                ActionKind::Injected => {
                    self.inject_key(a.user, a.vk, a.scan, a.ext, a.up, false);
                    Shared::inc(&self.shared.c.keys_native);
                }
                ActionKind::Coordinated => self.coordinated(core, &a),
            }
            self.swap_mods(a.user, &mut mods);
        }
    }

    fn coordinated(&mut self, core: &mut ServiceCore, a: &KeyAction) {
        if self.drag.is_some() {
            // A focus swap would cancel another person's physical drag. Keep this action
            // process-local, even when the target's compatibility rule prefers coordination.
            self.post_key(core, a.user, a.vk, a.scan, a.ext, a.up, a.repeat);
            return;
        }
        let u = a.user;
        if trace_on() {
            trace(format!(
                "coord vk{:02X} up{} fg{:X}",
                a.vk,
                a.up as u8,
                win::root(win::foreground())
            ));
        }
        if !a.up {
            let fg = win::foreground();
            let top = self.users[u].key_top;
            if win::root(fg) != top {
                if self.coord_user.is_none() || self.coord_restore_to == 0 {
                    self.coord_restore_to = fg;
                }
                if !(win::is_window(top) && win::force_foreground(top)) {
                    Shared::inc(&self.shared.c.coordinated_fallbacks);
                    self.post_key(core, u, a.vk, a.scan, a.ext, a.up, a.repeat);
                    return;
                }
            }
            self.coord_user = Some(u);
            self.coord_gen += 1;
            self.inject_key(u, a.vk, a.scan, a.ext, false, true);
            let target = self.users[u].key_target;
            if self.is_hookless(target) {
                // The physical release will not be routed while this immersive window is foreground: complete the
                // keystroke now and hand the foreground back right away.
                self.inject_key(u, a.vk, a.scan, a.ext, true, false);
                let rk = (a.scan as usize & 0xFF) | if a.ext { 0x100 } else { 0 };
                self.users[u].down_route[rk] = ROUTE_CLAIMED + 1;
                Shared::inc(&self.shared.c.keys_coordinated);
                Shared::inc(&self.shared.c.keys_coordinated_immersive);
                self.schedule_restore(u);
                return;
            }
        } else {
            self.inject_key(u, a.vk, a.scan, a.ext, true, false);
        }
        Shared::inc(&self.shared.c.keys_coordinated);
        if a.up {
            self.schedule_restore(u);
        }
    }

    /// Injects one keystroke (marked). With `with_modifiers`, the user's own modifiers are pressed around it and
    /// modifiers held only by other users are released around it.
    fn inject_key(
        &mut self,
        u: usize,
        vk: u32,
        scan: u32,
        ext: bool,
        up: bool,
        with_modifiers: bool,
    ) {
        let mut pressed = [0u32; 6];
        let mut lifted = [0u32; 6];
        let (mut np, mut nl) = (0, 0);
        let up_flag = win::key_up_flag();
        let now = tick_ms();
        let record = |rk: &mut std::collections::VecDeque<(u16, bool, bool, u64)>,
                      scan: u32,
                      ext: bool,
                      up: bool| {
            if rk.len() >= 64 {
                rk.pop_front();
            }
            rk.push_back(((scan & 0xFF) as u16, ext, up, now));
        };
        let modifier = |m: u32, keyup: bool| {
            let s = win::map_vk(m, 0);
            let ext = m == 0xA3 || m == 0xA5;
            (s, ext, (if keyup { up_flag } else { 0 }) | ext as u32)
        };
        if with_modifiers {
            for &m in &MODIFIER_VKS {
                let mine = self.users[u].keys[m as usize] & 0x80 != 0;
                let mut down = win::async_key_down(m as i32);
                if mine && down {
                    // The system marks the key down even when the hook swallowed the press (it was posted or
                    // claimed for this user): the target thread never saw it, so the modifier must be injected.
                    let (s, e, _) = modifier(m, false);
                    let r =
                        self.users[u].down_route[(s as usize & 0xFF) | if e { 0x100 } else { 0 }];
                    if r == ROUTE_POSTED + 1 || r == ROUTE_CLAIMED + 1 {
                        down = false;
                    }
                }
                if mine && !down {
                    let (s, e, f) = modifier(m, false);
                    record(&mut self.injected_keys, s, e, false);
                    win::send_key(m as u16, s as u16, f);
                    pressed[np] = m;
                    np += 1;
                } else if !mine && down {
                    let (s, e, f) = modifier(m, true);
                    record(&mut self.injected_keys, s, e, true);
                    win::send_key(m as u16, s as u16, f);
                    lifted[nl] = m;
                    nl += 1;
                }
            }
        }
        record(&mut self.injected_keys, scan, ext, up);
        win::send_key(
            vk as u16,
            scan as u16,
            (if up { up_flag } else { 0 }) | ext as u32,
        );
        for &m in &pressed[..np] {
            let (s, e, f) = modifier(m, true);
            record(&mut self.injected_keys, s, e, true);
            win::send_key(m as u16, s as u16, f);
        }
        for &m in &lifted[..nl] {
            let (s, e, f) = modifier(m, false);
            record(&mut self.injected_keys, s, e, false);
            win::send_key(m as u16, s as u16, f);
        }
    }

    /// Releases a user's held keys (posted key-ups to their window; injected key-ups for keys Windows holds down).
    pub(super) fn release_user_keys(&mut self, i: usize) {
        let target = self.users[i].key_target;
        for rk in 0..512usize {
            let r = self.users[i].down_route[rk];
            if r == 0 {
                continue;
            }
            let scan = (rk & 0xFF) as u32;
            let ext = rk & 0x100 != 0;
            let vk = win::map_vk(scan | if ext { 0xE000 } else { 0 }, 3);
            if r - 1 == ROUTE_POSTED && target != 0 && !is_modifier(vk) {
                let lp = (1u32
                    | (scan << 16)
                    | if ext { 1 << 24 } else { 0 }
                    | KM_POSTED_BIT as u32
                    | (3 << 30)) as i32 as isize;
                let _ = win::post(target, WM_KEYUP, vk as usize, lp);
            }
            if vk != 0 && win::async_key_down(vk as i32) {
                self.injected_keys
                    .push_back((scan as u16, ext, true, tick_ms()));
                win::send_key(vk as u16, scan as u16, win::key_up_flag() | ext as u32);
            }
            self.users[i].down_route[rk] = 0;
        }
        self.users[i].keys = [0; 256];
        self.users[i].dead = None;
    }

    // ------------------------------------------------------------------ foreground restore

    fn schedule_restore(&mut self, u: usize) {
        let target = self.users[u].key_target;
        let due = qpc() + self.ms(150);
        self.restore = Some(Restore {
            user: u,
            gen: self.coord_gen,
            restore_to: self.coord_restore_to,
            top: self.users[u].key_top,
            target,
            phase: Phase::WaitIdle,
            due,
            waits: 0,
        });
        if !win::target_idle(target, self.coord_gen as usize) {
            self.restore_idle_now();
        }
    }

    fn restore_idle_now(&mut self) {
        let delay = self.ms(self.opts.coordinated_restore_delay_ms.min(1000) as i64);
        if let Some(r) = &mut self.restore {
            if matches!(r.phase, Phase::WaitIdle) {
                r.phase = Phase::Delay;
                r.due = qpc() + delay;
            }
        }
    }

    pub(super) fn on_target_idle(&mut self, gen: u64) {
        if self
            .restore
            .as_ref()
            .is_some_and(|r| r.gen as usize == gen as usize)
        {
            self.restore_idle_now();
        }
    }

    pub(super) fn restore_deadline(&self) -> Option<i64> {
        self.restore.as_ref().map(|r| r.due)
    }

    pub(super) fn restore_step(&mut self, core: &mut ServiceCore) {
        if self.drag.is_some() {
            let due = qpc() + self.ms(50);
            if let Some(restore) = &mut self.restore {
                restore.due = due;
            }
            return;
        }
        let Some(r) = &self.restore else { return };
        if qpc() < r.due {
            return;
        }
        let (u, gen, restore_to, top, target, phase) =
            (r.user, r.gen, r.restore_to, r.top, r.target, r.phase);
        match phase {
            Phase::WaitIdle => self.restore_idle_now(),
            Phase::Delay => {
                if trace_on() {
                    trace(format!(
                        "restore delay gen{gen}/{} coord{:?} holds{}",
                        self.coord_gen,
                        self.coord_user,
                        self.users[u].down_route.contains(&(ROUTE_COORDINATED + 1))
                    ));
                }
                if gen != self.coord_gen || self.coord_user != Some(u) {
                    self.restore = None;
                    return;
                }
                let holds_coordinated = self.users[u].down_route.contains(&(ROUTE_COORDINATED + 1));
                if holds_coordinated && !self.is_hookless(target) {
                    self.restore = None;
                    return;
                }
                // Still typing: keep coordinating (later keys stay coordinated and re-schedule the hand-back).
                if self.restore_postponed(Phase::Delay) {
                    return;
                }
                self.coord_user = None;
                self.coord_restore_to = 0;
                if restore_to == 0 || !win::is_window(restore_to) {
                    self.restore = None;
                    return;
                }
                self.restore_attempt(core, 0, gen, restore_to, top);
            }
            Phase::Attempt(n) => self.restore_attempt(core, n, gen, restore_to, top),
        }
    }

    /// A key of the coordinating user that Raw Input already delivered but whose hook query has not arrived yet
    /// would go to whichever window is foreground when the hook sees it (or natively if the router is busy
    /// switching). Handing the foreground back now would send it to the other user's window, so wait for in-flight
    /// keys first (bounded: ~20 × 10 ms).
    fn restore_postponed(&mut self, phase: Phase) -> bool {
        let Some(r) = &self.restore else { return false };
        let fresh = qpc() - self.ms(self.opts.hook_timeout() as i64 + 40);
        let u = r.user;
        // Also wait for a short pause in this user's typing: a key whose query lands while the router is inside
        // the foreground switch is answered natively and could reach the other user's window.
        let typing = qpc() - self.users[u].last_key_qpc < self.ms(30);
        let in_flight = typing
            || self
                .pending
                .iter()
                .any(|k| k.user == Some(u) && k.qpc >= fresh);
        let due = qpc() + self.ms(10);
        match &mut self.restore {
            Some(r) if in_flight && r.waits < 20 => {
                r.waits += 1;
                r.phase = phase;
                r.due = due;
                true
            }
            _ => false,
        }
    }

    fn restore_attempt(
        &mut self,
        core: &mut ServiceCore,
        attempt: u8,
        gen: u64,
        restore_to: isize,
        top: isize,
    ) {
        let restore_top = win::root(restore_to);
        if gen != self.coord_gen {
            self.restore = None;
            return;
        }
        let fg_top = win::root(win::foreground());
        if fg_top == restore_top || (fg_top != top && attempt == 0) {
            self.restore = None;
            return;
        }
        if attempt == 0 && self.restore_postponed(Phase::Attempt(0)) {
            return;
        }
        if attempt >= 4 {
            self.restore = None;
            Shared::inc(&self.shared.c.foreground_restore_failures);
            self.status(
                core,
                "Could not return the foreground window after a coordinated shortcut.".into(),
            );
            return;
        }
        // The switch runs off the router thread: it can block for tens of milliseconds (AttachThreadInput,
        // SetForegroundWindow on a busy thread), longer than the hook's query timeout, and a key of the coordinating
        // user arriving meanwhile must still be decided by the router instead of timing out to native delivery.
        let ok = std::thread::Builder::new()
            .name("keymate-foreground".into())
            .spawn(move || {
                win::force_foreground(restore_top);
            })
            .is_ok()
            || win::force_foreground(restore_top);
        if trace_on() {
            trace(format!(
                "restore attempt{attempt} to{restore_top:X} ok{ok} fg{fg_top:X}"
            ));
        }
        let due = qpc() + self.ms(40);
        if let Some(r) = &mut self.restore {
            r.phase = Phase::Attempt(attempt + 1);
            r.due = due;
        }
        let _ = self.shared.c.foreground_restore_failures.load(Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posted_lparam_matches_csharp() {
        // down, no repeat
        assert_eq!(
            key_lparam(0x1E, false, false, false),
            (1 | (0x1E << 16) | (1 << 25)) as isize
        );
        // up: bits 30 and 31
        let up = key_lparam(0x1E, true, true, false) as u32;
        assert_eq!(up & 0xC100_0000, 0xC100_0000);
        assert!(up & (1 << 25) != 0);
    }

    #[test]
    fn class_patterns() {
        assert!(class_matches("HwndWrapper[*", "HwndWrapper[App;;abc]"));
        assert!(!class_matches("Chrome_WidgetWin_1", "Chrome_WidgetWin_0"));
    }

    #[test]
    fn key_classes() {
        assert!(is_modifier(0xA5) && is_modifier(0x14) && !is_modifier(0x41));
        assert!(is_navigation(0x25) && is_navigation(0x2E) && !is_navigation(0x29));
        assert!(is_locking_or_system(0x5B) && !is_locking_or_system(0x41));
    }
}
