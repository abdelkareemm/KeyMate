//! The router state machine (input thread only): users, pointer routing, watchdog, timed jobs and publication.
//! Keyboard routing lives in `keyboard.rs` (same `Router` type).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SystemParametersInfoW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETMOUSE,
    SPI_GETMOUSESPEED,
};

use super::hookdll::{Hook32Host, KeyboardHookThread};
use super::keyboard::{KeyAction, PendingKey, Restore};
use super::mover::{CursorMover, MoveKind};
use super::{win, OwnerOf, RouterOptions, SensitivityOf, Shared, WM_KM_IDLE, WM_KM_KEY_QUERY};
use crate::desktop::{self, RectI};
use crate::rawinput::{InputHandler, RawPacket, RawPayload, ServiceCore};
use crate::util::{qpc, qpc_freq, tick_ms, window_pid, window_title};

pub(super) const ROUTE_NATIVE: u8 = 0;
pub(super) const ROUTE_POSTED: u8 = 1;
pub(super) const ROUTE_COORDINATED: u8 = 2;
pub(super) const ROUTE_CLAIMED: u8 = 3;

const BUTTON_DOWN_MSG: [u32; 5] = [0x0201, 0x0204, 0x0207, 0x020B, 0x020B];
const BUTTON_DBLCLK_MSG: [u32; 5] = [0x0203, 0x0206, 0x0209, 0x020D, 0x020D];
const BUTTON_UP_MSG: [u32; 5] = [0x0202, 0x0205, 0x0208, 0x020C, 0x020C];
const SPEED_TABLE: [f64; 20] = [
    0.03125, 0.0625, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875, 1.0, 1.25, 1.5, 1.75, 2.0, 2.25,
    2.5, 2.75, 3.0, 3.25, 3.5,
];
const WATCHDOG_MS: i64 = 300;
const CAPTURE_FOCUS_MS: i64 = 60;

pub(super) struct DeadKey {
    pub vk: u32,
    pub scan: u32,
    pub state: [u8; 256],
}

/// One person's pointer and keyboard state.
pub(super) struct User {
    deferred_click: Option<super::semantic::Click>,
    pub id: Arc<str>,
    pub x: f64,
    pub y: f64,
    /// Buttons pressed through the system pointer (SendInput).
    pub injected: u32,
    /// Buttons pressed as posted messages to `post_target`.
    pub posted: u32,
    /// Buttons of a pointer-only user (never delivered).
    pub logical: u32,
    pub post_target: isize,
    pub last_move_qpc: i64,
    pub last_activity_ms: u64,
    /// QPC of this user's latest raw key event.
    pub last_key_qpc: i64,
    pub key_target: isize,
    pub key_top: isize,
    pub title: Arc<str>,
    /// Logical key state (0x80 = down) incl. left/right modifiers; Caps Lock toggle in `caps`.
    pub keys: [u8; 256],
    /// Route chosen at key-down, by `scan | ext << 8`; 0 = not down, else route + 1.
    pub down_route: [u8; 512],
    pub caps: bool,
    pub dead: Option<Box<DeadKey>>,
    pub bounds: Option<RectI>,
    pub pointer_only: bool,
    pub sensitivity: f64,
    /// Wheel multiplier (profile "Scroll speed").
    pub scroll: f64,
    /// Double-click time for this person's posted clicks (ms; profile "Double-click speed").
    pub dbl_ms: u32,
    /// Last posted button press, to turn a quick second press into a double-click message.
    pub last_post_down: Option<super::PostDown>,
    /// Keys of this user waiting in the ordered action queue.
    pub queued: u32,
    /// Moved during the current batch (system move / posted move pending until the batch ends).
    pub moved: bool,
}

pub(super) struct WinInfo {
    pub class: Arc<str>,
    /// Lowercase process name without extension.
    pub process: Arc<str>,
}

pub(crate) struct Router {
    pub(super) id: u64,
    pub(super) shared: Arc<Shared>,
    pub(super) opts: RouterOptions,
    owner_of: OwnerOf,
    sensitivity_of: SensitivityOf,
    pub(super) freq: i64,
    pub(super) hwnd: isize,
    pub(super) pid: u32,
    pub(super) active: bool,
    pub(super) users: Vec<User>,
    index: HashMap<Arc<str>, usize>,
    device_owner: HashMap<Arc<str>, Arc<str>>,
    unassigned: Arc<str>,
    empty: Arc<str>,
    pub(super) hover: Option<usize>,
    pub(super) drag: Option<usize>,
    pointer_lease: keymate_core::drag::DragArbiter,
    virtual_targets: HashMap<u32, keymate_ipc::virtual_input::VirtualInputWriter>,
    semantic: super::semantic::Worker,
    semantic_epoch: u64,
    pending_move: Option<usize>,
    pending_due: i64,
    last_system_move: i64,
    /// Applies hover/drag moves off the router thread (see mover.rs).
    mover: CursorMover,
    pub(super) mouse_active: bool,
    cursor_hidden: bool,
    // system caches
    speed_gain: f64,
    enhance: bool,
    vscreen: RectI,
    primary: (i32, i32),
    monitors: Vec<RectI>,
    // window-from-point cache
    wfp: (i32, i32, i64, isize),
    // watchdog
    watchdog_due: i64,
    watchdog_ticks: u32,
    raw_mouse_window: u64,
    silent_windows: u32,
    capture: Vec<(usize, i64)>,
    dirty: bool,
    drain_buf: Vec<RawPacket>,
    // keyboard
    pub(super) keyboard: Option<KeyboardHookThread>,
    pub(super) host32: Option<Hook32Host>,
    hook32_restarts: u32,
    pub(super) pending: VecDeque<PendingKey>,
    pub(super) injected_keys: VecDeque<(u16, bool, bool, u64)>,
    pub(super) actions: VecDeque<KeyAction>,
    pub(super) coord_user: Option<usize>,
    pub(super) coord_restore_to: isize,
    pub(super) coord_gen: u64,
    pub(super) restore: Option<Restore>,
    pub(super) query_process: u32,
    pub(super) win_info: HashMap<isize, WinInfo>,
    pub(super) immersive: HashMap<u32, bool>,
    pub(super) clipboard: Option<Arc<crate::clipboard::ClipboardBroker>>,
}

impl Router {
    pub(super) fn new(
        id: u64,
        shared: Arc<Shared>,
        opts: RouterOptions,
        owner_of: OwnerOf,
        sensitivity_of: SensitivityOf,
        core: &ServiceCore,
    ) -> Self {
        shared.thread_id.store(win::current_thread_id(), Relaxed);
        let hwnd = core.hwnd as isize;
        win::set_router_hwnd(hwnd);
        let mut r = Self {
            id,
            shared: shared.clone(),
            opts,
            owner_of,
            sensitivity_of,
            freq: qpc_freq().max(1),
            hwnd,
            pid: core.pid,
            active: false,
            users: Vec::with_capacity(8),
            index: HashMap::new(),
            device_owner: HashMap::new(),
            unassigned: Arc::from("unassigned"),
            empty: Arc::from(""),
            hover: None,
            drag: None,
            pointer_lease: Default::default(),
            virtual_targets: HashMap::new(),
            semantic: super::semantic::Worker::start(),
            semantic_epoch: 0,
            pending_move: None,
            pending_due: 0,
            last_system_move: 0,
            mover: CursorMover::new(shared.clone()),
            mouse_active: false,
            cursor_hidden: false,
            speed_gain: 1.0,
            enhance: true,
            vscreen: RectI::new(0, 0, 1, 1),
            primary: (1, 1),
            monitors: Vec::new(),
            wfp: (i32::MIN, i32::MIN, 0, 0),
            watchdog_due: 0,
            watchdog_ticks: 0,
            raw_mouse_window: 0,
            silent_windows: 0,
            capture: Vec::with_capacity(8),
            dirty: false,
            drain_buf: Vec::with_capacity(256),
            keyboard: None,
            host32: None,
            hook32_restarts: 0,
            pending: VecDeque::with_capacity(260),
            injected_keys: VecDeque::with_capacity(80),
            actions: VecDeque::with_capacity(64),
            coord_user: None,
            coord_restore_to: 0,
            coord_gen: 0,
            restore: None,
            query_process: 0,
            win_info: HashMap::new(),
            immersive: HashMap::new(),
            clipboard: None,
        };
        r.refresh_system_caches();
        r
    }

    pub(super) fn id(&self) -> u64 {
        self.id
    }

    #[inline]
    pub(super) fn ms(&self, ms: i64) -> i64 {
        ms * self.freq / 1000
    }

    pub(super) fn status(&self, core: &ServiceCore, text: String) {
        if let Ok(mut s) = self.shared.status.lock() {
            *s = Some(text.clone());
        }
        core.status(text);
    }

    // ------------------------------------------------------------------ lifecycle

    /// Starts routing. Returns whether the keyboard hooks should be installed (by the caller thread).
    pub(super) fn start(&mut self, core: &mut ServiceCore, opts: RouterOptions) -> bool {
        self.opts = opts;
        self.active = true;
        self.shared.active.store(true, Relaxed);
        self.sync_clipboard(core);
        self.refresh_system_caches();
        self.refresh_user_flags();
        let (cx, cy) = cursor_pos();
        for u in &mut self.users {
            if u.x == 0.0 && u.y == 0.0 {
                u.x = cx;
                u.y = cy;
            }
        }
        self.apply_mouse(core);
        self.watchdog_due = qpc() + self.ms(WATCHDOG_MS);
        self.status(
            core,
            format!(
                "Shared desktop routing active (mouse {}, keyboard {}).",
                if self.mouse_active {
                    "independent"
                } else {
                    "native"
                },
                if self.opts.route_keyboard {
                    "independent"
                } else {
                    "native"
                }
            ),
        );
        self.publish();
        self.opts.route_keyboard && self.keyboard.is_none()
    }

    pub(super) fn stop(&mut self, core: &mut ServiceCore) {
        self.semantic_epoch = self.semantic_epoch.wrapping_add(1);
        self.virtual_targets.clear();
        self.pointer_lease.emergency_stop();
        if !self.active {
            return;
        }
        super::keyboard::trace_dump();
        self.actions.clear();
        self.release_all(core);
        self.virtual_targets.clear();
        self.remove_mouse();
        self.remove_keyboard();
        self.set_cursor_hidden(false);
        self.mover.cancel();
        self.drag = None;
        self.hover = None;
        self.pending_move = None;
        self.pending.clear();
        self.coord_user = None;
        self.coord_restore_to = 0;
        self.coord_gen += 1;
        self.restore = None;
        self.capture.clear();
        self.active = false;
        self.shared.active.store(false, Relaxed);
        self.sync_clipboard(core);
        self.publish();
        self.status(
            core,
            "Shared desktop routing stopped; normal Windows input restored.".into(),
        );
    }

    /// Applies options. Returns whether the keyboard hooks should be installed by the caller.
    pub(super) fn configure(&mut self, core: &mut ServiceCore, opts: RouterOptions) -> bool {
        self.semantic.cancel();
        self.semantic_epoch = self.semantic_epoch.wrapping_add(1);
        for user in &mut self.users {
            user.deferred_click = None;
        }
        self.opts = opts;
        self.refresh_user_flags();
        for i in 0..self.users.len() {
            if self.users[i].pointer_only && (self.users[i].injected | self.users[i].posted) != 0 {
                self.release_user_buttons(core, i);
            }
        }
        self.sync_clipboard(core);
        if !self.active {
            return false;
        }
        self.apply_mouse(core);
        if !self.opts.route_keyboard {
            self.remove_keyboard();
        }
        self.publish();
        self.opts.route_keyboard && self.keyboard.is_none()
    }

    /// Starts or stops the per-user clipboard broker to match the options.
    fn sync_clipboard(&mut self, core: &mut ServiceCore) {
        let want = self.active && self.opts.per_user_clipboard && self.opts.route_keyboard;
        if want == self.clipboard.is_some() {
            return;
        }
        let broker = if want {
            match crate::clipboard::ClipboardBroker::start() {
                Ok(b) => Some(Arc::new(b)),
                Err(e) => {
                    self.status(core, format!("Per-user clipboard unavailable ({e}); everyone shares the Windows clipboard."));
                    None
                }
            }
        } else {
            None
        };
        self.clipboard = broker.clone();
        if let Ok(mut c) = self.shared.clipboard.lock() {
            *c = broker;
        }
    }

    fn refresh_user_flags(&mut self) {
        for u in &mut self.users {
            u.pointer_only = self.opts.pointer_only_users.contains(&u.id);
            u.sensitivity = (self.sensitivity_of)(&u.id).clamp(0.1, 5.0);
            u.scroll = (self.sensitivity_of)(&super::scroll_key(&u.id)).clamp(0.1, 5.0);
            u.dbl_ms =
                super::double_click_ms((self.sensitivity_of)(&super::double_click_key(&u.id)));
        }
    }

    fn apply_mouse(&mut self, core: &mut ServiceCore) {
        if self.opts.route_mouse {
            if !crate::llmouse::installed() {
                crate::llmouse::reinstall();
            }
            crate::llmouse::set_blocking(true, self.opts.virtual_test_devices);
            self.mouse_active = crate::llmouse::blocking();
            if !self.mouse_active {
                self.fail_open(core, "Mouse routing hook could not be installed; the normal Windows pointer stays active.".into());
            }
        } else {
            self.remove_mouse();
        }
        self.shared.mouse_routing.store(self.mouse_active, Relaxed);
        self.set_cursor_hidden(self.mouse_active && self.opts.hide_system_cursor);
    }

    fn remove_mouse(&mut self) {
        crate::llmouse::set_blocking(false, false);
        self.mouse_active = false;
        self.pending_move = None;
        self.shared.mouse_routing.store(false, Relaxed);
    }

    fn set_cursor_hidden(&mut self, hide: bool) {
        if hide && !self.cursor_hidden {
            self.cursor_hidden = crate::cursors::hide_system_cursor();
        } else if !hide && self.cursor_hidden {
            crate::cursors::restore_system_cursor();
            self.cursor_hidden = false;
        }
    }

    pub(super) fn attach_keyboard(
        &mut self,
        core: &mut ServiceCore,
        thread: KeyboardHookThread,
        host: Option<Hook32Host>,
    ) -> bool {
        if !self.active || !self.opts.route_keyboard || self.keyboard.is_some() {
            return false;
        }
        thread.dll().set_enabled(true);
        self.keyboard = Some(thread);
        self.shared
            .hook32
            .store(host.as_ref().is_some_and(|h| h.running()), Relaxed);
        if host.is_none() {
            self.status(core, "32-bit keyboard routing host is not available; 32-bit applications receive keys natively.".into());
        }
        self.host32 = host;
        self.hook32_restarts = 0;
        self.shared.keyboard_routing.store(true, Relaxed);
        true
    }

    pub(super) fn remove_keyboard(&mut self) {
        self.keyboard = None; // unhooks (thread exit)
        self.host32 = None; // terminates the 32-bit host
        self.pending.clear();
        self.shared.keyboard_routing.store(false, Relaxed);
        self.shared.hook32.store(false, Relaxed);
    }

    pub(super) fn fail_open(&mut self, core: &mut ServiceCore, msg: String) {
        if let Ok(mut l) = self.shared.last_fail_open.lock() {
            *l = Some(msg.clone());
        }
        if !self.mouse_active {
            self.set_cursor_hidden(false);
        }
        self.status(core, msg);
    }

    // ------------------------------------------------------------------ users

    pub(super) fn user(&mut self, id: &Arc<str>) -> usize {
        if let Some(&i) = self.index.get(id) {
            return i;
        }
        let (x, y) = cursor_pos();
        let i = self.users.len();
        self.users.push(User {
            deferred_click: None,
            id: id.clone(),
            x,
            y,
            injected: 0,
            posted: 0,
            logical: 0,
            post_target: 0,
            last_move_qpc: 0,
            last_activity_ms: 0,
            last_key_qpc: 0,
            key_target: 0,
            key_top: 0,
            title: self.empty.clone(),
            keys: [0; 256],
            down_route: [0; 512],
            caps: false,
            dead: None,
            bounds: None,
            pointer_only: self.opts.pointer_only_users.contains(id),
            sensitivity: (self.sensitivity_of)(id).clamp(0.1, 5.0),
            scroll: (self.sensitivity_of)(&super::scroll_key(id)).clamp(0.1, 5.0),
            dbl_ms: super::double_click_ms((self.sensitivity_of)(&super::double_click_key(id))),
            last_post_down: None,
            queued: 0,
            moved: false,
        });
        self.index.insert(id.clone(), i);
        self.dirty = true;
        i
    }

    fn find_user(&self, id: &str) -> Option<usize> {
        self.index.get(id).copied()
    }

    /// Owner of a device (per packet, so reassignment takes effect immediately). Releases the previous owner's held
    /// input when it changed.
    pub(super) fn track_owner(&mut self, core: &mut ServiceCore, device: &Arc<str>) -> Arc<str> {
        let owner = (self.owner_of)(device).unwrap_or_else(|| self.unassigned.clone());
        match self.device_owner.get_mut(device) {
            Some(prev) if **prev == *owner => {}
            Some(prev) => {
                let old = std::mem::replace(prev, owner.clone());
                self.owner_changed(core, &old, &owner);
            }
            None => {
                self.device_owner.insert(device.clone(), owner.clone());
            }
        }
        owner
    }

    fn owner_changed(&mut self, core: &mut ServiceCore, old: &Arc<str>, now: &Arc<str>) {
        if let Some(i) = self.find_user(old) {
            self.release_user_buttons(core, i);
            self.release_user_keys(i);
            if self.hover == Some(i) {
                self.hover = None;
            }
        }
        self.status(core, format!("Input device reassigned from {old} to {now}; {old}'s held keys and buttons were released."));
    }

    pub(super) fn refresh_owners(&mut self, core: &mut ServiceCore) {
        let mut changes = Vec::new();
        for (dev, prev) in &self.device_owner {
            let now = (self.owner_of)(dev).unwrap_or_else(|| self.unassigned.clone());
            if *now != **prev {
                changes.push((dev.clone(), prev.clone(), now));
            }
        }
        for (dev, old, now) in changes {
            self.device_owner.insert(dev, now.clone());
            self.owner_changed(core, &old, &now);
        }
        self.publish();
    }

    pub(super) fn release_user(&mut self, core: &mut ServiceCore, id: &Arc<str>) {
        if let Some(i) = self.find_user(id) {
            self.release_user_buttons(core, i);
            self.release_user_keys(i);
            if self.hover == Some(i) {
                self.hover = None;
            }
            self.publish();
        }
    }

    pub(super) fn place_user(&mut self, id: &Arc<str>, x: f64, y: f64) {
        let i = self.user(id);
        let (x, y) = self.clamp_for(i, x, y);
        self.users[i].x = x;
        self.users[i].y = y;
        self.publish();
    }

    pub(super) fn set_user_bounds(&mut self, id: &Arc<str>, bounds: Option<RectI>) {
        let i = self.user(id);
        self.users[i].bounds = bounds.filter(|b| !b.is_empty());
        let (x, y) = self.clamp_for(i, self.users[i].x, self.users[i].y);
        self.users[i].x = x;
        self.users[i].y = y;
        self.publish();
    }

    fn release_all(&mut self, core: &mut ServiceCore) {
        for i in 0..self.users.len() {
            self.release_user_buttons(core, i);
            self.release_user_keys(i);
            self.users[i].queued = 0;
        }
    }

    pub(super) fn release_user_buttons(&mut self, core: &mut ServiceCore, i: usize) {
        self.semantic.cancel();
        self.semantic_epoch = self.semantic_epoch.wrapping_add(1);
        for user in &mut self.users {
            user.deferred_click = None;
        }
        self.users[i].deferred_click = None;
        self.pointer_lease.release_user(&self.users[i].id);
        let (injected, posted, target) = (
            self.users[i].injected,
            self.users[i].posted,
            self.users[i].post_target,
        );
        for (b, &up_msg) in BUTTON_UP_MSG.iter().enumerate().take(5) {
            let bit = 1u32 << b;
            if injected & bit != 0 {
                send_button(b, true);
                Shared::inc(&self.shared.c.injected_mouse);
            }
            if posted & bit != 0 && target != 0 {
                self.post_mouse(core, i, target, up_msg, 0, xbutton(b));
            }
        }
        let u = &mut self.users[i];
        u.injected = 0;
        u.posted = 0;
        u.logical = 0;
        if self.drag == Some(i) {
            self.drag = None;
        }
        self.dirty = true;
    }

    // ------------------------------------------------------------------ geometry

    fn refresh_system_caches(&mut self) {
        let mut speed: i32 = 10;
        let mut accel = [0i32; 3];
        // SAFETY: SPI_GETMOUSESPEED writes one int; SPI_GETMOUSE writes three ints.
        let (ok_speed, ok_accel) = unsafe {
            (
                SystemParametersInfoW(SPI_GETMOUSESPEED, 0, (&mut speed as *mut i32).cast(), 0)
                    != 0,
                SystemParametersInfoW(SPI_GETMOUSE, 0, accel.as_mut_ptr().cast(), 0) != 0,
            )
        };
        let idx = if ok_speed {
            speed.clamp(1, 20) as usize - 1
        } else {
            9
        };
        self.speed_gain = SPEED_TABLE[idx];
        self.enhance = !ok_accel || accel[2] != 0;
        self.vscreen = desktop::virtual_screen();
        // SAFETY: plain metrics queries.
        self.primary = unsafe {
            (
                GetSystemMetrics(SM_CXSCREEN).max(1),
                GetSystemMetrics(SM_CYSCREEN).max(1),
            )
        };
        self.monitors.clear();
        self.monitors
            .extend(desktop::monitors().into_iter().map(|m| m.bounds));
    }

    fn ballistics(&self, speed: f64) -> f64 {
        let mut g = self.speed_gain;
        if self.enhance {
            g *= if speed < 1.5 {
                1.0
            } else if speed < 4.0 {
                1.35
            } else if speed < 10.0 {
                1.8
            } else if speed < 25.0 {
                2.3
            } else {
                2.7
            };
        }
        g
    }

    /// Clamps to the nearest monitor (union of monitors; gaps between monitors are not reachable).
    pub(super) fn clamp(&self, x: f64, y: f64) -> (f64, f64) {
        let mut best = (x, y);
        let mut best_d = f64::MAX;
        let one = |r: &RectI| {
            let cx = x.clamp(r.left as f64, (r.right - 1).max(r.left) as f64);
            let cy = y.clamp(r.top as f64, (r.bottom - 1).max(r.top) as f64);
            (cx, cy)
        };
        if self.monitors.is_empty() {
            return one(&self.vscreen);
        }
        for m in &self.monitors {
            let (cx, cy) = one(m);
            if cx == x && cy == y {
                return (x, y);
            }
            let d = (cx - x) * (cx - x) + (cy - y) * (cy - y);
            if d < best_d {
                best_d = d;
                best = (cx, cy);
            }
        }
        best
    }

    fn clamp_for(&self, i: usize, mut x: f64, mut y: f64) -> (f64, f64) {
        if let Some(b) = self.users[i].bounds {
            x = x.clamp(b.left as f64, (b.right - 1).max(b.left) as f64);
            y = y.clamp(b.top as f64, (b.bottom - 1).max(b.top) as f64);
        }
        self.clamp(x, y)
    }

    /// WindowFromPoint with a short cache (wheel bursts, repeated clicks at the same spot).
    fn window_at(&mut self, x: f64, y: f64) -> isize {
        let (xi, yi) = (x.round() as i32, y.round() as i32);
        let now = qpc();
        let (cx, cy, t, h) = self.wfp;
        if (xi - cx).abs() <= 1
            && (yi - cy).abs() <= 1
            && now - t < self.ms(50)
            && win::is_window(h)
        {
            return h;
        }
        let h = win::window_from_point(xi, yi);
        self.wfp = (xi, yi, now, h);
        h
    }

    fn claimed(&self, top: isize) -> bool {
        let Some(f) = &self.opts.claimed_window else {
            return false;
        };
        if top == 0 {
            return false;
        }
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(top))).unwrap_or(false)
    }

    pub(super) fn is_claimed(&self, top: isize) -> bool {
        self.claimed(top)
    }

    /// False when optional window ownership keeps user `u` out of top-level window `top`.
    pub(super) fn may_use(&self, u: usize, top: isize) -> bool {
        let Some(f) = &self.opts.window_access else {
            return true;
        };
        if top == 0 {
            return true;
        }
        let id = self.users[u].id.clone();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&id, top))).unwrap_or(true)
    }

    // ------------------------------------------------------------------ mouse

    fn handle_packets(&mut self, core: &mut ServiceCore, packets: &[RawPacket]) {
        if !self.active {
            return;
        }
        let mut mice = 0u64;
        for p in packets {
            if p.virtual_device.is_some() {
                if !self.opts.virtual_test_devices {
                    continue;
                }
            } else if !p.kind.attributable() {
                continue;
            }
            match p.payload {
                RawPayload::Mouse {
                    flags,
                    button_flags,
                    button_data,
                    dx,
                    dy,
                    ..
                } => {
                    self.raw_mouse_window += 1;
                    if self.mouse_active {
                        let owner = self.track_owner(core, &p.device_id);
                        let u = self.user(&owner);
                        self.mouse(core, u, flags, button_flags, button_data, dx, dy);
                        mice += 1;
                    }
                }
                RawPayload::Keyboard {
                    make_code,
                    flags,
                    vkey,
                    ..
                } => {
                    if self.keyboard.is_some() {
                        self.flush_moves(core);
                        self.flush_pending_move();
                        self.keyboard_raw(core, &p.device_id, make_code, flags, vkey, p.qpc);
                    }
                }
                RawPayload::Hid { .. } => {}
            }
        }
        if mice > 0 {
            self.flush_moves(core);
            let end = qpc();
            for p in packets {
                if matches!(p.payload, RawPayload::Mouse { .. }) {
                    self.shared.mouse_latency.add(end - p.qpc);
                }
            }
            self.shared.c.mouse_events.fetch_add(mice, Relaxed);
        }
        if self.dirty {
            self.publish();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mouse(
        &mut self,
        core: &mut ServiceCore,
        u: usize,
        flags: u16,
        bf: u16,
        data: i16,
        dx: i32,
        dy: i32,
    ) {
        let now = qpc();
        let (ox, oy) = (self.users[u].x, self.users[u].y);
        let (mut x, mut y) = (ox, oy);
        if flags & 1 != 0 {
            let (left, top, w, h) = if flags & 2 != 0 {
                (
                    self.vscreen.left,
                    self.vscreen.top,
                    self.vscreen.width(),
                    self.vscreen.height(),
                )
            } else {
                (0, 0, self.primary.0, self.primary.1)
            };
            x = left as f64 + dx as f64 * (w - 1).max(1) as f64 / 65535.0;
            y = top as f64 + dy as f64 * (h - 1).max(1) as f64 / 65535.0;
        } else if dx != 0 || dy != 0 {
            let speed = ((dx * dx + dy * dy) as f64).sqrt();
            let g = self.users[u].sensitivity * self.ballistics(speed);
            x += dx as f64 * g;
            y += dy as f64 * g;
        }
        if x != ox || y != oy {
            let (cx, cy) = self.clamp_for(u, x, y);
            let user = &mut self.users[u];
            if user.moved {
                Shared::inc(&self.shared.c.coalesced_pointer_moves);
            }
            user.x = cx;
            user.y = cy;
            user.moved = true;
            user.last_move_qpc = now;
            user.last_activity_ms = tick_ms();
            self.dirty = true;
        }
        if self.users[u].pointer_only {
            if self.hover == Some(u) {
                self.hover = None;
            }
            for i in 0..5 {
                if bf & (1 << (2 * i)) != 0 {
                    self.users[u].logical |= 1 << i;
                    self.dirty = true;
                }
                if bf & (2 << (2 * i)) != 0 {
                    self.users[u].logical &= !(1 << i);
                    self.dirty = true;
                }
            }
            return;
        }
        if bf == 0 {
            return;
        }
        if self.users[u].moved {
            self.apply_move(core, u);
        }
        self.users[u].last_activity_ms = tick_ms();
        for i in 0..5 {
            if bf & (1 << (2 * i)) != 0 {
                self.button(core, u, i, true);
            }
            if bf & (2 << (2 * i)) != 0 {
                self.button(core, u, i, false);
            }
        }
        if bf & 0x0400 != 0 {
            self.wheel(core, u, data, false);
        }
        if bf & 0x0800 != 0 {
            self.wheel(core, u, data, true);
        }
        self.dirty = true;
    }

    /// Ends the batch: one system move / posted move per moved user.
    fn flush_moves(&mut self, core: &mut ServiceCore) {
        for i in 0..self.users.len() {
            if self.users[i].moved {
                if self.users[i].pointer_only {
                    self.users[i].moved = false;
                } else {
                    self.apply_move(core, i);
                }
            }
        }
    }

    fn flush_pending_move(&mut self) {
        if let Some(u) = self.pending_move {
            self.move_system_to(u, false);
        }
    }

    fn apply_move(&mut self, core: &mut ServiceCore, u: usize) {
        if self.users[u].deferred_click.as_ref().is_some_and(|c| {
            (self.users[u].x - c.x as f64).hypot(self.users[u].y - c.y as f64) > 4.
        }) {
            self.flush_deferred_down(core, u);
        }
        self.pointer_lease.motion(
            &self.users[u].id,
            keymate_core::backend::Point {
                x: self.users[u].x as i32,
                y: self.users[u].y as i32,
            },
        );
        self.users[u].moved = false;
        let now = qpc();
        let may_hover = match self.drag {
            None => match self.hover {
                None => true,
                Some(h) if h == u => true,
                Some(h) => {
                    now - self.users[h].last_move_qpc > self.ms(self.opts.hover_lease_ms as i64)
                }
            },
            Some(d) => d == u,
        };
        if may_hover {
            self.hover = Some(u);
            self.request_system_move(u, now);
        } else if self.users[u].posted != 0 && self.users[u].post_target != 0 {
            let t = self.users[u].post_target;
            let mk = buttons_to_mk(self.users[u].posted);
            self.post_mouse(core, u, t, 0x0200, mk, 0);
        }
    }

    fn request_system_move(&mut self, u: usize, now: i64) {
        let interval_ms = if self.drag == Some(u) {
            self.opts.drag_pointer_interval_ms
        } else {
            self.opts.system_pointer_interval_ms
        };
        let interval = self.ms(interval_ms as i64);
        if interval == 0 || now >= self.last_system_move + interval {
            self.move_system_to(u, false);
        } else {
            if self.pending_move.is_some() {
                Shared::inc(&self.shared.c.coalesced_pointer_moves);
            }
            self.pending_move = Some(u);
            self.pending_due = self.last_system_move + interval;
        }
    }

    /// Moves the system pointer to user `u`. `sync`: inline (the caller injects something position-dependent
    /// next); otherwise handed to the mover thread so the router never blocks on win32k.
    fn move_system_to(&mut self, u: usize, sync: bool) {
        self.pending_move = None;
        Shared::inc(&self.shared.c.system_pointer_moves);
        self.last_system_move = qpc();
        let (x, y) = (self.users[u].x, self.users[u].y);
        let (kind, mx, my) = if self.users[u].injected == 0 {
            (MoveKind::SetPos, x.round() as i32, y.round() as i32)
        } else {
            let v = self.vscreen;
            let ax = ((x - v.left as f64) * 65535.0 / (v.width() - 1).max(1) as f64).round() as i32;
            let ay = ((y - v.top as f64) * 65535.0 / (v.height() - 1).max(1) as f64).round() as i32;
            (MoveKind::Absolute, ax, ay)
        };
        if sync {
            self.mover.move_now(kind, mx, my);
        } else {
            self.mover.move_async(kind, mx, my);
        }
    }

    fn move_system(&mut self, u: usize) {
        self.move_system_to(u, true);
    }

    fn flush_deferred_down(&mut self, core: &mut ServiceCore, u: usize) {
        if let Some(click) = self.users[u].deferred_click.take() {
            if window_pid(click.target) != click.pid || !self.may_use(u, win::root(click.target)) {
                return;
            }
            self.users[u].posted |= 1;
            self.users[u].post_target = click.target;
            let (x, y) = win::screen_to_client(click.target, click.x, click.y);
            let message = self.deferred_down_message(u, &click);
            self.publish_virtual(u, click.target, keymate_ipc::virtual_input::CURSOR);
            self.post_checked(core, click.target, message, 1, make_lparam(x, y));
            Shared::inc(&self.shared.c.background_clicks);
        }
    }
    fn replay_background_click(&mut self, core: &mut ServiceCore, click: super::semantic::Click) {
        if click.epoch != self.semantic_epoch || window_pid(click.target) != click.pid {
            return;
        }
        let Some(u) = self.find_user(&click.user) else {
            return;
        };
        if !self.may_use(u, win::root(click.target)) || self.claimed(win::root(click.target)) {
            return;
        }
        let (x, y) = win::screen_to_client(click.target, click.x, click.y);
        let message = self.deferred_down_message(u, &click);
        self.publish_virtual(u, click.target, keymate_ipc::virtual_input::CURSOR);
        let lp = make_lparam(x, y);
        self.post_checked(core, click.target, message, 1, lp);
        self.post_checked(core, click.target, BUTTON_UP_MSG[0], 0, lp);
        Shared::inc(&self.shared.c.background_clicks);
    }
    fn deferred_down_message(&mut self, u: usize, click: &super::semantic::Click) -> u32 {
        let here = super::PostDown {
            at_ms: click.at_ms,
            button: 0,
            target: click.target,
            x: click.x,
            y: click.y,
        };
        let dbl = self.users[u].last_post_down.is_some_and(|prev| {
            super::is_double_click(&prev, &here, self.users[u].dbl_ms, win::double_click_box())
        }) && win::wants_double_clicks(click.target);
        self.users[u].last_post_down = (!dbl).then_some(here);
        if dbl {
            BUTTON_DBLCLK_MSG[0]
        } else {
            BUTTON_DOWN_MSG[0]
        }
    }
    fn button(&mut self, core: &mut ServiceCore, u: usize, i: usize, down: bool) {
        if down && i != 0 {
            self.flush_deferred_down(core, u);
        }
        if i == 0 && !down {
            if let Some(click) = self.users[u].deferred_click.take() {
                if let Err(click) = self.semantic.submit(click) {
                    self.replay_background_click(core, click);
                }
                return;
            }
        }
        let bit = 1u32 << i;
        if down {
            if let Some(c) = &self.clipboard {
                c.note_click(&self.users[u].id);
            }
            if (self.users[u].injected | self.users[u].posted) & bit != 0 {
                return;
            }
            if self.opts.window_access.is_some()
                && self.users[u].injected | self.users[u].posted == 0
            {
                let target = self.window_at(self.users[u].x, self.users[u].y);
                if !self.may_use(u, win::root(target)) {
                    Shared::inc(&self.shared.c.mouse_denied);
                    return;
                }
            }
            if self.pointer_lease.route(&self.users[u].id)
                == keymate_core::drag::PointerRoute::Primary
            {
                self.move_system(u);
                self.hover = Some(u);
                send_button(i, false);
                Shared::inc(&self.shared.c.injected_mouse);
                self.users[u].injected |= bit;
                self.pointer_lease.button(
                    &self.users[u].id,
                    keymate_core::backend::Point {
                        x: self.users[u].x as i32,
                        y: self.users[u].y as i32,
                    },
                    self.users[u].injected,
                    tick_ms(),
                );
                self.drag = Some(u);
            } else if self.opts.background_clicks_during_drag {
                let target = self.window_at(self.users[u].x, self.users[u].y);
                if self.users[u].posted == 0 {
                    if self.claimed(win::root(target)) {
                        Shared::inc(&self.shared.c.mouse_claimed);
                        return;
                    }
                    self.users[u].post_target = target;
                }
                if i == 0
                    && self.users[u].posted == 0
                    && self.semantic.available()
                    && [0x10, 0x11, 0x12, 0x5b, 0x5c]
                        .iter()
                        .all(|&vk| self.users[u].keys[vk] & 0x80 == 0)
                {
                    self.users[u].deferred_click = Some(super::semantic::Click {
                        user: self.users[u].id.clone(),
                        target,
                        pid: window_pid(target),
                        x: self.users[u].x.round() as i32,
                        y: self.users[u].y.round() as i32,
                        epoch: self.semantic_epoch,
                        at_ms: tick_ms(),
                        cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    });
                    self.set_key_target(u, target);
                    return;
                }
                let t = self.users[u].post_target;
                self.users[u].posted |= bit;
                Shared::inc(&self.shared.c.background_clicks);
                let mk = buttons_to_mk(self.users[u].posted);
                // Each person's own quick second press is a double-click, whatever others clicked between.
                let here = super::PostDown {
                    at_ms: tick_ms(),
                    button: i as u8,
                    target: t,
                    x: self.users[u].x.round() as i32,
                    y: self.users[u].y.round() as i32,
                };
                let dbl = self.users[u].last_post_down.is_some_and(|prev| {
                    super::is_double_click(
                        &prev,
                        &here,
                        self.users[u].dbl_ms,
                        win::double_click_box(),
                    )
                }) && win::wants_double_clicks(t);
                self.users[u].last_post_down = (!dbl).then_some(here);
                let msg = if dbl {
                    BUTTON_DBLCLK_MSG[i]
                } else {
                    BUTTON_DOWN_MSG[i]
                };
                self.post_mouse(core, u, t, msg, mk, xbutton(i));
                self.set_key_target(u, t);
            }
        } else if self.users[u].injected & bit != 0 {
            if self.drag == Some(u) {
                self.move_system(u);
            }
            send_button(i, true);
            Shared::inc(&self.shared.c.injected_mouse);
            self.users[u].injected &= !bit;
            self.pointer_lease.button(
                &self.users[u].id,
                keymate_core::backend::Point {
                    x: self.users[u].x as i32,
                    y: self.users[u].y as i32,
                },
                self.users[u].injected,
                tick_ms(),
            );
            if self.users[u].injected == 0 && self.drag == Some(u) {
                self.drag = None;
            }
            self.capture_focus_soon(u);
        } else if self.users[u].posted & bit != 0 {
            self.users[u].posted &= !bit;
            let t = self.users[u].post_target;
            let mk = buttons_to_mk(self.users[u].posted);
            self.post_mouse(core, u, t, BUTTON_UP_MSG[i], mk, xbutton(i));
        }
    }

    fn wheel(&mut self, core: &mut ServiceCore, u: usize, delta: i16, horizontal: bool) {
        let delta = super::scale_wheel(delta, self.users[u].scroll);
        if delta == 0 {
            return;
        }
        if self.opts.window_access.is_some() {
            let target = self.window_at(self.users[u].x, self.users[u].y);
            if !self.may_use(u, win::root(target)) {
                Shared::inc(&self.shared.c.mouse_denied);
                return;
            }
        }
        if self.pointer_lease.route(&self.users[u].id) == keymate_core::drag::PointerRoute::Primary
        {
            self.move_system(u);
            self.hover = Some(u);
            if win::send_mouse(
                if horizontal { 0x1000 } else { 0x0800 },
                0,
                0,
                delta as i32 as u32,
            ) {
                Shared::inc(&self.shared.c.injected_mouse);
            }
        } else {
            let (x, y) = (self.users[u].x, self.users[u].y);
            let target = self.window_at(x, y);
            if self.claimed(win::root(target)) {
                Shared::inc(&self.shared.c.mouse_claimed);
                return;
            }
            let w = ((delta as i32 as u32) << 16) as usize;
            let l = make_lparam(x.round() as i32, y.round() as i32);
            self.post_checked(core, target, if horizontal { 0x020E } else { 0x020A }, w, l);
        }
    }

    fn post_mouse(
        &mut self,
        core: &mut ServiceCore,
        u: usize,
        target: isize,
        msg: u32,
        mk: u32,
        xb: u32,
    ) {
        self.publish_virtual(u, target, keymate_ipc::virtual_input::CURSOR);
        let (x, y) = (
            self.users[u].x.round() as i32,
            self.users[u].y.round() as i32,
        );
        let (cx, cy) = win::screen_to_client(target, x, y);
        self.post_checked(
            core,
            target,
            msg,
            (mk | (xb << 16)) as usize,
            make_lparam(cx, cy),
        );
    }

    /// Publish before PostMessage so a woken target sees its own per-thread state immediately.
    pub(super) fn publish_virtual(&mut self, u: usize, target: isize, flags: u32) {
        use keymate_ipc::virtual_input::{VirtualInput, VirtualInputWriter};
        let mut pid = 0;
        let thread = unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                target as _,
                &mut pid,
            )
        };
        if pid == 0 || pid == self.pid || thread == 0 {
            return;
        }
        if !self.virtual_targets.contains_key(&pid) {
            // Bound retained mappings even when routing across many short-lived processes.
            if self.virtual_targets.len() >= 128 {
                self.virtual_targets.clear();
            }
            let Some(writer) = VirtualInputWriter::create(pid) else {
                return;
            };
            self.virtual_targets.insert(pid, writer);
        }
        let user = &self.users[u];
        let keys = std::array::from_fn(|word| {
            (0..32).fold(0, |mask, b| {
                mask | if user.keys[word * 32 + b] & 0x80 != 0 {
                    1 << b
                } else {
                    0
                }
            })
        });
        self.virtual_targets
            .get_mut(&pid)
            .unwrap()
            .publish(VirtualInput {
                thread,
                window: target as u64,
                top: win::root(target) as u64,
                x: user.x.round() as i32,
                y: user.y.round() as i32,
                flags,
                keys,
            });
    }

    /// PostMessage with failure accounting (UIPI blocks posting to elevated windows).
    pub(super) fn post_checked(
        &mut self,
        core: &mut ServiceCore,
        target: isize,
        msg: u32,
        w: usize,
        l: isize,
    ) -> bool {
        match win::post(target, msg, w, l) {
            Ok(()) => true,
            Err(e) => {
                let n = self.shared.c.post_failures.fetch_add(1, Relaxed) + 1;
                if e == 5 && n < 4 {
                    self.status(
                        core,
                        "A target window runs elevated (administrator); Windows blocks KeyMate from delivering background input to it (UIPI).".into(),
                    );
                }
                false
            }
        }
    }

    fn capture_focus_soon(&mut self, u: usize) {
        let due = qpc() + self.ms(CAPTURE_FOCUS_MS);
        if let Some(e) = self.capture.iter_mut().find(|e| e.0 == u) {
            e.1 = due;
        } else {
            self.capture.push((u, due));
        }
    }

    fn capture_focus(&mut self, u: usize) {
        let fg = win::foreground();
        if fg == 0 {
            return;
        }
        let focus = match win::gui_focus(crate::util::window_tid(fg)) {
            0 => fg,
            f => f,
        };
        let (x, y) = (self.users[u].x, self.users[u].y);
        let point = win::window_from_point(x.round() as i32, y.round() as i32);
        let under = win::root(point);
        let fg_root = win::root(fg);
        if under == 0 || under == fg_root || win::root(win::owner(under)) == fg_root {
            self.set_key_target(u, focus);
        } else {
            self.set_key_target(u, point);
        }
    }

    pub(super) fn set_key_target(&mut self, u: usize, h: isize) {
        if h == 0 || window_pid(h) == self.pid {
            return;
        }
        let top = win::root(h);
        let user = &mut self.users[u];
        if user.key_target == h && user.key_top == top {
            return;
        }
        user.key_target = h;
        user.key_top = top;
        user.title = Arc::from(window_title(top).as_str());
        self.dirty = true;
    }

    // ------------------------------------------------------------------ watchdog / timers

    fn watchdog(&mut self, core: &mut ServiceCore) {
        self.flush_pending_move();
        let blocked = crate::llmouse::take_blocked_window();
        let raw = std::mem::take(&mut self.raw_mouse_window);
        if self.mouse_active {
            if blocked >= 4 && raw == 0 {
                self.silent_windows += 1;
                if self.silent_windows >= 3 {
                    self.silent_windows = 0;
                    self.remove_mouse();
                    self.set_cursor_hidden(false);
                    self.fail_open(
                        core,
                        "Mouse routing disabled: Raw Input stopped reporting suppressed mouse input. The normal Windows pointer is restored."
                            .into(),
                    );
                }
            } else {
                self.silent_windows = 0;
            }
            if raw > 20
                && blocked == 0
                && tick_ms().saturating_sub(crate::llmouse::last_block_ms()) > 1500
                && crate::llmouse::reinstall()
            {
                crate::llmouse::set_blocking(true, self.opts.virtual_test_devices);
                self.status(
                    core,
                    "Mouse hook was removed by Windows (timeout); reinstalled.".into(),
                );
            }
        }
        if self.keyboard.is_some() && self.opts.route_keyboard {
            let dead = self.host32.as_ref().is_some_and(|h| !h.running());
            self.shared
                .hook32
                .store(self.host32.as_ref().is_some_and(|h| h.running()), Relaxed);
            if dead {
                let since = self
                    .host32
                    .as_ref()
                    .map(|h| tick_ms().saturating_sub(h.started_ms))
                    .unwrap_or(0);
                if self.hook32_restarts < 5 && since > 5000 {
                    self.hook32_restarts += 1;
                    self.host32 = Hook32Host::start(self.hwnd, self.opts.hook_timeout());
                    if let (Some(k), Some(h)) = (&self.keyboard, &self.host32) {
                        k.reinstall(Some(h.ready.clone()));
                    }
                } else if self.hook32_restarts >= 5 {
                    self.host32 = None;
                    self.status(core, "32-bit keyboard routing host keeps exiting; 32-bit applications receive keys natively.".into());
                }
            }
        }
        self.expire_pending(core);
        self.watchdog_ticks += 1;
        if self.watchdog_ticks % 4 == 0 {
            self.refresh_system_caches();
            self.win_info.clear();
            self.refresh_user_flags();
            for u in &mut self.users {
                if u.key_top != 0 {
                    if win::is_window(u.key_top) {
                        let t = window_title(u.key_top);
                        if *u.title != *t {
                            u.title = Arc::from(t.as_str());
                        }
                    } else {
                        u.title = self.empty.clone();
                    }
                }
            }
            self.dirty = true;
        }
    }

    fn publish(&mut self) {
        self.dirty = false;
        let Ok(mut snap) = self.shared.snapshot.lock() else {
            return;
        };
        snap.truncate(self.users.len());
        for (i, u) in self.users.iter().enumerate() {
            let s = super::PointerSnapshot {
                user_id: u.id.clone(),
                x: u.x,
                y: u.y,
                buttons: u.injected | u.posted | u.logical,
                holds_system_pointer: self.hover == Some(i) || self.drag == Some(i),
                pointer_only: u.pointer_only,
                keyboard_target: u.key_target,
                target_title: u.title.clone(),
                last_activity_ms: u.last_activity_ms,
            };
            if i < snap.len() {
                snap[i] = s;
            } else {
                snap.push(s);
            }
        }
    }
}

impl InputHandler for Router {
    fn on_packets(&mut self, core: &mut ServiceCore, packets: &[RawPacket]) {
        self.handle_packets(core, packets);
    }

    fn on_message(
        &mut self,
        core: &mut ServiceCore,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        match msg {
            WM_KM_KEY_QUERY => {
                if !self.active || self.keyboard.is_none() {
                    return Some(0);
                }
                let t0 = qpc();
                // Raw input for this key may still be queued: drain and process it first.
                let mut buf = std::mem::take(&mut self.drain_buf);
                buf.clear();
                core.drain(&mut buf);
                if !buf.is_empty() {
                    self.handle_packets(core, &buf);
                    core.forward(&buf);
                }
                buf.clear();
                self.drain_buf = buf;
                let r = self.decide(core, wparam as u64, lparam as i64);
                self.shared.decide_latency.add(qpc() - t0);
                if self.dirty {
                    self.publish();
                }
                Some(r)
            }
            WM_KM_IDLE => {
                self.on_target_idle(wparam as u64);
                Some(0)
            }
            _ => None,
        }
    }

    fn on_timer(&mut self, core: &mut ServiceCore) {
        if !self.active {
            return;
        }
        let now = qpc();
        while let Ok(done) = self.semantic.completed.try_recv() {
            if done.click.epoch == self.semantic_epoch && !done.attempted {
                self.replay_background_click(core, done.click);
            }
        }
        if let Some(owner) = self.pointer_lease.expire(tick_ms()) {
            if let Some(i) = self.users.iter().position(|u| u.id.as_ref() == owner) {
                self.release_user_buttons(core, i);
            }
            self.pending_move = None;
        }
        if self.pending_move.is_some() && now >= self.pending_due {
            let t0 = qpc();
            self.flush_pending_move();
            self.shared.mouse_latency.add(qpc() - t0);
        }
        if now >= self.watchdog_due {
            self.watchdog_due = now + self.ms(WATCHDOG_MS);
            self.watchdog(core);
        }
        if !self.capture.is_empty() {
            let mut i = 0;
            while i < self.capture.len() {
                if now >= self.capture[i].1 {
                    let (u, _) = self.capture.swap_remove(i);
                    self.capture_focus(u);
                } else {
                    i += 1;
                }
            }
        }
        if !self.actions.is_empty() {
            self.pump(core);
        }
        self.restore_step(core);
        if self.dirty {
            self.publish();
        }
    }

    fn next_deadline(&self) -> Option<i64> {
        if !self.active {
            return None;
        }
        let mut d = self.watchdog_due;
        if self.pending_move.is_some() {
            d = d.min(self.pending_due);
        }
        for c in &self.capture {
            d = d.min(c.1);
        }
        if let Some(a) = self.actions.front() {
            // A paste waiting for its clipboard swap is polled every 2 ms instead of spinning.
            d = d.min(if self.gate_pending(a) {
                qpc() + self.ms(2)
            } else {
                qpc()
            });
        }
        if let Some(r) = self.restore_deadline() {
            d = d.min(r);
        }
        Some(d)
    }

    fn on_emergency(&mut self, core: &mut ServiceCore) {
        if self.active {
            self.stop(core);
            self.fail_open(
                core,
                "Emergency stop (Ctrl+Alt+F11): all input is native again.".into(),
            );
        }
    }

    fn on_detach(&mut self, core: &mut ServiceCore) {
        self.stop(core);
        self.set_cursor_hidden(false);
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn cursor_pos() -> (f64, f64) {
    let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    // SAFETY: valid out pointer.
    unsafe { GetCursorPos(&mut p) };
    (p.x as f64, p.y as f64)
}

/// SendInput flags of button `i` (left, right, middle, x1, x2).
fn send_button(i: usize, up: bool) {
    let (down_f, up_f) = match i {
        0 => (0x0002, 0x0004),
        1 => (0x0008, 0x0010),
        2 => (0x0020, 0x0040),
        _ => (0x0080, 0x0100),
    };
    let data = if i >= 3 { (i - 2) as u32 } else { 0 };
    win::send_mouse(if up { up_f } else { down_f }, 0, 0, data);
}

fn xbutton(i: usize) -> u32 {
    if i >= 3 {
        (i - 2) as u32
    } else {
        0
    }
}

pub(super) fn buttons_to_mk(b: u32) -> u32 {
    let mut mk = 0;
    if b & 1 != 0 {
        mk |= 0x0001;
    }
    if b & 2 != 0 {
        mk |= 0x0002;
    }
    if b & 4 != 0 {
        mk |= 0x0010;
    }
    if b & 8 != 0 {
        mk |= 0x0020;
    }
    if b & 16 != 0 {
        mk |= 0x0040;
    }
    mk
}

pub(super) fn make_lparam(lo: i32, hi: i32) -> isize {
    (((hi as u32 & 0xFFFF) << 16) | (lo as u32 & 0xFFFF)) as i32 as isize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mk_flags() {
        assert_eq!(buttons_to_mk(0b11111), 0x73);
        assert_eq!(buttons_to_mk(4), 0x10);
    }

    #[test]
    fn lparam_packs_signed_coordinates() {
        assert_eq!(make_lparam(10, 20), (20 << 16) | 10);
        assert_eq!(make_lparam(-1, 0) & 0xFFFF, 0xFFFF);
    }
}
