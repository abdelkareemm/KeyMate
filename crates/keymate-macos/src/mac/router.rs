//! Device-isolated background routing. CGEventPostToPid is conditional application compatibility,
//! not evidence that arbitrary applications expose independent carets or accept background events.
use super::{
    desktop::RectI,
    hid::{Command, Shared},
    *,
};
pub use keymate_platform::router::*;
use std::{
    collections::{HashMap, HashSet},
    sync::{mpsc, Arc, Mutex},
};
struct User {
    text_target: Option<ffi::Cf>,
    mouse_pid: u32,
    semantic: u32,
    p: PointerSnapshot,
    keys: [bool; 256],
    bounds: Option<RectI>,
}
struct State {
    opts: RouterOptions,
    active: bool,
    users: HashMap<Arc<str>, User>,
    stats: RouterStats,
    primary: Option<Arc<str>>,
    pointer_lease: keymate_core::drag::DragArbiter,
    focus_fallbacks: HashSet<u32>,
    focus_lease: Option<FocusLease>,
}
struct FocusLease {
    target: u32,
    previous: u32,
    expires: u64,
}
impl State {
    fn restore_focus(&mut self) {
        if let Some(lease) = self.focus_lease.take() {
            if lease.previous != 0 && ax::frontmost_pid() == lease.target {
                ax::activate_pid(lease.previous);
            }
        }
    }
    fn maintain(&mut self) {
        let now = util::tick_ms();
        if let Some(owner) = self.pointer_lease.expire(now) {
            if let Some(u) = self.users.get_mut(owner.as_str()) {
                release(u);
            }
        }
        if self.focus_lease.as_ref().is_some_and(|l| now >= l.expires) || hid::secure_input() {
            self.restore_focus();
        }
    }
    fn begin_focus_fallback(&mut self, user: &str, pid: u32) {
        // Background CGEvents have no acceptance acknowledgement. Only a caller's explicit
        // compatibility override enables activation; never infer rejection from elapsed time.
        if !self.focus_fallbacks.contains(&pid)
            || pid == 0
            || hid::secure_input()
            || self.pointer_lease.route(user) == keymate_core::drag::PointerRoute::Background
            || (0..5).any(|b| unsafe { ffi::CGEventSourceButtonState(1, b) })
        {
            return;
        }
        if self.focus_lease.is_some() {
            return;
        }
        let previous = ax::frontmost_pid();
        if previous != pid && ax::activate_pid(pid) {
            self.focus_lease = Some(FocusLease {
                target: pid,
                previous,
                expires: util::tick_ms().saturating_add(80),
            });
        }
    }
}
pub struct RouterHandle {
    state: Arc<Mutex<State>>,
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    owner: OwnerOf,
}
pub struct SharedDesktopRouter;
impl SharedDesktopRouter {
    pub fn start(
        service: &RawInputService,
        opts: RouterOptions,
        owner: OwnerOf,
        sensitivity: SensitivityOf,
    ) -> Result<RouterHandle> {
        let state = Arc::new(Mutex::new(State {
            opts,
            active: false,
            users: HashMap::new(),
            stats: RouterStats::default(),
            primary: None,
            pointer_lease: Default::default(),
            focus_fallbacks: HashSet::new(),
            focus_lease: None,
        }));
        let st = state.clone();
        let own = owner.clone();
        let commands = service.commands.clone();
        let pause_state = Arc::downgrade(&state);
        *service
            .shared
            .pause
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
            if let Some(s) = pause_state.upgrade() {
                let mut s = s.lock().unwrap_or_else(|e| e.into_inner());
                s.active = false;
                s.pointer_lease.emergency_stop();
                s.restore_focus();
                for u in s.users.values_mut() {
                    release(u);
                }
            }
        }));
        let tick_state = Arc::downgrade(&state);
        *service
            .shared
            .tick
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move || {
            if let Some(state) = tick_state.upgrade() {
                if let Ok(mut s) = state.try_lock() {
                    s.maintain();
                }
            }
        }));
        *service
            .shared
            .callback
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(move |packet| {
            let Some(user) = own(&packet.device_id) else {
                return;
            };
            let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
            if !s.active || super::hid::secure_input() {
                return;
            }
            if s.primary.as_deref() == Some(&user) {
                return;
            }
            let opts = s.opts.clone();
            s.maintain();
            // A compatibility focus lease is only considered for keyboard events. Mouse
            // routing always stays semantic/PID-targeted and never moves the OS pointer.
            if matches!(packet.payload, RawPayload::Keyboard { .. }) {
                let pid = s
                    .users
                    .get(&user)
                    .map(|u| util::window_pid(u.p.keyboard_target))
                    .unwrap_or(0);
                s.begin_focus_fallback(&user, pid);
            }
            let State {
                users,
                pointer_lease,
                ..
            } = &mut *s;
            let u = users.entry(user.clone()).or_insert_with(|| User {
                text_target: None,
                mouse_pid: 0,
                semantic: 0,
                p: PointerSnapshot {
                    user_id: user.clone(),
                    x: 0.,
                    y: 0.,
                    buttons: 0,
                    holds_system_pointer: false,
                    pointer_only: false,
                    keyboard_target: 0,
                    target_title: "".into(),
                    last_activity_ms: 0,
                },
                keys: [false; 256],
                bounds: None,
            });
            u.p.last_activity_ms = packet.tick_ms;
            u.p.pointer_only = opts.pointer_only_users.contains(&user);
            match packet.payload {
                RawPayload::Mouse {
                    dx,
                    dy,
                    button_flags,
                    button_data,
                    ..
                } if opts.route_mouse => {
                    u.p.x += dx as f64 * sensitivity(&user).clamp(0.1, 5.);
                    u.p.y += dy as f64 * sensitivity(&user).clamp(0.1, 5.);
                    let b = u.bounds.unwrap_or_else(desktop::virtual_screen);
                    u.p.x = u.p.x.clamp(b.left as f64, (b.right - 1).max(b.left) as f64);
                    u.p.y = u.p.y.clamp(b.top as f64, (b.bottom - 1).max(b.top) as f64);
                    let target = desktop::window_at(u.p.x as i32, u.p.y as i32);
                    if u.p.pointer_only
                        || opts
                            .window_access
                            .as_ref()
                            .is_some_and(|f| !f(&user, target))
                    {
                        return;
                    }
                    let element = super::ax::element_at(u.p.x, u.p.y);
                    let hit_pid = element
                        .as_ref()
                        .map(|e| super::ax::pid_of(e.ptr()))
                        .unwrap_or_else(|| util::window_pid(target));
                    let pid = if u.p.buttons != 0 {
                        u.mouse_pid
                    } else {
                        hit_pid
                    };
                    let flags = keymate_core::keycodes::mac_flags_for_vks(
                        (0..256).filter(|v| u.keys[*v]).map(|v| v as u8),
                    );
                    let point = keymate_core::backend::Point {
                        x: u.p.x as i32,
                        y: u.p.y as i32,
                    };
                    pointer_lease.motion(&user, point);
                    for (i, (down, up)) in [(1, 2), (4, 8), (16, 32), (64, 128), (256, 512)]
                        .into_iter()
                        .enumerate()
                    {
                        if button_flags & (down | up) != 0 {
                            let pressed = button_flags & down != 0;
                            if pressed {
                                u.text_target = element
                                    .as_ref()
                                    .and_then(|e| ffi::Cf::new(unsafe { ffi::CFRetain(e.ptr()) }));
                                if u.p.buttons == 0 {
                                    u.mouse_pid = hit_pid;
                                }
                                u.p.buttons |= 1 << i;
                                u.p.keyboard_target = target;
                            } else {
                                u.p.buttons &= !(1 << i);
                            }
                            pointer_lease.button(&user, point, u.p.buttons, packet.tick_ms);
                            let semantic = if pressed {
                                let consumed = i == 0
                                    && element
                                        .as_ref()
                                        .is_some_and(|e| super::ax::perform(e.ptr(), "AXPress"));
                                if consumed {
                                    u.semantic |= 1 << i;
                                }
                                consumed
                            } else {
                                let consumed = u.semantic & (1 << i) != 0;
                                u.semantic &= !(1 << i);
                                consumed
                            };
                            if !semantic {
                                super::inject::mouse(
                                    pid,
                                    u.p.x,
                                    u.p.y,
                                    Some((i as u8, pressed)),
                                    flags,
                                );
                            }
                        }
                    }
                    if button_flags & 0xc00 != 0 {
                        super::inject::wheel(
                            pid,
                            u.p.x,
                            u.p.y,
                            button_data,
                            button_flags & 0x800 != 0,
                        );
                    } else if dx != 0 || dy != 0 {
                        super::inject::motion(pid, u.p.x, u.p.y, u.p.buttons & !u.semantic, flags);
                    }
                }
                RawPayload::Keyboard { vkey, flags, .. } if opts.route_keyboard => {
                    if vkey > 255 {
                        return;
                    }
                    let down = flags & 1 == 0;
                    u.keys[vkey as usize] = down;
                    let emergency = vkey == 0x7a
                        && down
                        && (u.keys[0xa4] || u.keys[0xa5] || u.keys[0x12])
                        && (u.keys[0xa2]
                            || u.keys[0xa3]
                            || u.keys[0x11]
                            || u.keys[0x5b]
                            || u.keys[0x5c]);
                    if emergency {
                        s.active = false;
                        s.pointer_lease.emergency_stop();
                        s.restore_focus();
                        for u in s.users.values_mut() {
                            release(u);
                        }
                        let _ = commands.send(Command::Select(vec![]));
                        return;
                    }
                    let f = keymate_core::keycodes::mac_flags_for_vks(
                        (0..256).filter(|v| u.keys[*v]).map(|v| v as u8),
                    );
                    let pid = util::window_pid(u.p.keyboard_target);
                    if pid > 0 {
                        super::inject::key(pid, vkey as u8, down, f);
                    }
                }
                _ => {}
            }
        }));
        Ok(RouterHandle {
            state,
            shared: service.shared.clone(),
            commands: service.commands.clone(),
            owner,
        })
    }
}
impl RouterHandle {
    /// The host's primary profile is never intercepted. No capture until explicitly configured.
    pub fn set_primary_user(&self, user: &str) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).primary = Some(Arc::from(user));
        self.refresh_owners();
    }
    pub fn configure(&self, o: RouterOptions) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).opts = o;
        self.refresh_owners();
    }
    pub fn options(&self) -> RouterOptions {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .opts
            .clone()
    }
    pub fn start_routing(&self) {
        if permissions::sharing_ready() {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).active = true;
            self.refresh_owners();
        }
    }
    pub fn stop_routing(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.active = false;
        s.pointer_lease.emergency_stop();
        s.restore_focus();
        for u in s.users.values_mut() {
            release(u);
        }
        let _ = self.commands.send(Command::Select(vec![]));
    }
    pub fn is_active(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).active
    }
    pub fn mouse_routing_active(&self) -> bool {
        self.is_active() && self.options().route_mouse
    }
    pub fn keyboard_routing_active(&self) -> bool {
        self.is_active() && self.options().route_keyboard
    }
    pub fn snapshot(&self) -> Vec<PointerSnapshot> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .users
            .values()
            .map(|u| u.p.clone())
            .collect()
    }
    pub fn stats(&self) -> RouterStats {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut r = s.stats.clone();
        r.active = s.active;
        r.mouse_routing = s.active && s.opts.route_mouse;
        r.keyboard_routing = s.active && s.opts.route_keyboard;
        r
    }
    pub fn reset_latency_stats(&self) {}
    pub fn clipboard(&self) -> Option<Arc<clipboard::ClipboardBroker>> {
        None
    }
    pub fn release_user(&self, user: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.pointer_lease.release_user(user);
        state.restore_focus();
        if let Some(mut u) = state.users.remove(user) {
            release(&mut u);
        }
    }
    pub fn place_user(&self, user: &str, x: f64, y: f64) {
        if let Some(u) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .users
            .get_mut(user)
        {
            u.p.x = x;
            u.p.y = y;
        }
    }
    pub fn set_keyboard_target(&self, user: &str, h: isize) {
        if let Some(u) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .users
            .get_mut(user)
        {
            u.p.keyboard_target = h;
        }
    }
    pub fn post_text(&self, user: &str, text: &str) -> bool {
        if hid::secure_input() {
            return false;
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .users
            .get(user)
            .is_some_and(|u| {
                u.text_target
                    .as_ref()
                    .is_some_and(|e| ax::insert_text(e.ptr(), text))
                    || inject::text(util::window_pid(u.p.keyboard_target), text)
            })
    }
    pub fn set_user_bounds(&self, user: &str, b: Option<RectI>) {
        if let Some(u) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .users
            .get_mut(user)
        {
            u.bounds = b;
        }
    }
    pub fn refresh_owners(&self) {
        let active = self.is_active();
        let primary = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .primary
            .clone();
        let ids = if active && primary.is_some() {
            self.shared
                .devices
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|d| (self.owner)(&d.id).is_some_and(|u| Some(u) != primary))
                .map(|d| d.id.clone())
                .collect()
        } else {
            vec![]
        };
        let _ = self.commands.send(Command::Select(ids));
    }
    pub fn clamp_to_monitors(&self, x: f64, y: f64) -> (f64, f64) {
        let r = desktop::virtual_screen();
        (
            x.clamp(r.left as f64, (r.right - 1) as f64),
            y.clamp(r.top as f64, (r.bottom - 1) as f64),
        )
    }
    pub fn status(&self) -> Option<String> {
        Some("External assigned devices only; background events depend on target application; secure input releases capture".into())
    }
    /// Explicit compatibility override for apps observed to ignore background events.
    /// Empty by default. Leases expire after 80 ms, do not renew indefinitely, and never
    /// activate while another user's drag or a primary native mouse button is held.
    pub fn set_focus_fallback_processes(&self, pids: impl IntoIterator<Item = u32>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.restore_focus();
        state.focus_fallbacks = pids.into_iter().filter(|pid| *pid != 0).collect();
    }
    pub fn run_on_input_thread(&self, f: impl FnOnce() + Send + 'static) {
        let _ = self.commands.send(Command::Run(Box::new(f)));
    }
    pub fn router_hwnd(&self) -> isize {
        0
    }
    pub fn stop(self) {}
}
impl Drop for RouterHandle {
    fn drop(&mut self) {
        self.stop_routing();
        *self
            .shared
            .callback
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
}
pub fn double_click_ms(v: f64) -> u32 {
    if v.is_finite() && v > 0. {
        v as u32
    } else {
        500
    }
}
pub use keymate_platform::stub::router::seat;

fn release(u: &mut User) {
    let pid = util::window_pid(u.p.keyboard_target);
    for (vk, held) in u.keys.iter_mut().enumerate() {
        if *held {
            inject::key(pid, vk as u8, false, 0);
            *held = false;
        }
    }
    for b in 0..5 {
        if u.p.buttons & !u.semantic & (1 << b) != 0 {
            inject::mouse(u.mouse_pid, u.p.x, u.p.y, Some((b, false)), 0);
        }
    }
    u.p.buttons = 0;
    u.semantic = 0;
}

impl keymate_platform::RouterApi for RouterHandle {
    fn configure(&self, o: RouterOptions) {
        RouterHandle::configure(self, o)
    }
    fn options(&self) -> RouterOptions {
        RouterHandle::options(self)
    }
    fn start_routing(&self) {
        RouterHandle::start_routing(self)
    }
    fn stop_routing(&self) {
        RouterHandle::stop_routing(self)
    }
    fn is_active(&self) -> bool {
        RouterHandle::is_active(self)
    }
    fn mouse_routing_active(&self) -> bool {
        RouterHandle::mouse_routing_active(self)
    }
    fn keyboard_routing_active(&self) -> bool {
        RouterHandle::keyboard_routing_active(self)
    }
    fn snapshot(&self) -> Vec<PointerSnapshot> {
        RouterHandle::snapshot(self)
    }
    fn stats(&self) -> RouterStats {
        RouterHandle::stats(self)
    }
    fn reset_latency_stats(&self) {
        RouterHandle::reset_latency_stats(self)
    }
    fn release_user(&self, u: &str) {
        RouterHandle::release_user(self, u)
    }
    fn place_user(&self, u: &str, x: f64, y: f64) {
        RouterHandle::place_user(self, u, x, y)
    }
    fn set_keyboard_target(&self, u: &str, h: isize) {
        RouterHandle::set_keyboard_target(self, u, h)
    }
    fn post_text(&self, u: &str, t: &str) -> bool {
        RouterHandle::post_text(self, u, t)
    }
    fn set_user_bounds(&self, u: &str, b: Option<RectI>) {
        RouterHandle::set_user_bounds(self, u, b)
    }
    fn refresh_owners(&self) {
        RouterHandle::refresh_owners(self)
    }
    fn clamp_to_monitors(&self, x: f64, y: f64) -> (f64, f64) {
        RouterHandle::clamp_to_monitors(self, x, y)
    }
    fn status(&self) -> Option<String> {
        RouterHandle::status(self)
    }
}
