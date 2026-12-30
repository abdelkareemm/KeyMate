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
/// AX window, its origin at the press, pointer at the press.
type WindowDrag = (ffi::Cf, (f64, f64), (f64, f64));

struct User {
    text_target: Option<ffi::Cf>,
    mouse_pid: u32,
    /// The held buttons were pressed on KeyMate's own window (they go to [`own_input`], not to a process).
    own: bool,
    /// A left drag on another app's title bar: (AX window, its origin at the press, pointer at the press).
    window_drag: Option<WindowDrag>,
    semantic: u32,
    /// The app behind `p.keyboard_target`: keys keep going there when that window goes away (a closed Finder
    /// or browser tab is a window of its own on macOS) as long as the app runs.
    key_pid: u32,
    /// The last press posted to another app: (tick ms, x, y, button, click count), for double clicks.
    last_press: (u64, f64, f64, u8, u8),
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
    clipboard: Option<Arc<clipboard::ClipboardBroker>>,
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
    /// Starts or stops the per-person clipboard to match the options (same rule as Windows).
    fn sync_clipboard(&mut self) {
        let want = self.active && self.opts.per_user_clipboard && self.opts.route_keyboard;
        if want != self.clipboard.is_some() {
            self.clipboard = if want {
                clipboard::ClipboardBroker::start().ok().map(Arc::new)
            } else {
                None
            };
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
    snapshot_cache: Mutex<Vec<PointerSnapshot>>,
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
        if !permissions::accessibility() {
            mlog!(
                "router",
                "NOT started: Accessibility is not allowed, so KeyMate cannot post clicks or keys"
            );
            return Err(Error::Permission("Accessibility"));
        }
        mlog!(
            "router",
            "starting (mouse {}, keyboard {})",
            opts.route_mouse,
            opts.route_keyboard
        );
        let state = Arc::new(Mutex::new(State {
            opts,
            active: false,
            users: HashMap::new(),
            stats: RouterStats::default(),
            primary: None,
            pointer_lease: Default::default(),
            focus_fallbacks: HashSet::new(),
            focus_lease: None,
            clipboard: None,
        }));
        let st = state.clone();
        let own = owner.clone();
        let seat_owner = owner.clone();
        let hid_shared = service.shared.clone();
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
            let notable = packet.device_id.starts_with("seat-")
                || match packet.payload {
                    RawPayload::Mouse { button_flags, .. } => button_flags != 0,
                    RawPayload::Keyboard { .. } => true,
                    _ => false,
                };
            let Some(user) = own(&packet.device_id) else {
                if notable {
                    mlog!(
                        "router",
                        "dropped input from {}: the device has no owner",
                        packet.device_id
                    );
                }
                return;
            };
            let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
            if !s.active || super::hid::secure_input() {
                if notable {
                    mlog!(
                        "router",
                        "dropped input from {} ({user}): {}",
                        packet.device_id,
                        if s.active {
                            "Secure Keyboard Entry is on"
                        } else {
                            "routing is not active"
                        }
                    );
                }
                return;
            }
            if hid_shared
                .uncaptured
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(packet.device_id.as_ref())
            {
                // macOS would not let KeyMate take this device (built-in trackpad/keyboard): it keeps moving
                // the normal pointer, so its person gets no separate pointer (a stale one would only mislead).
                if s.users.get(&user).is_some_and(|u| u.p.buttons == 0) {
                    s.users.remove(&user);
                }
                if notable {
                    mlog!(
                        "router",
                        "{user}: {} could not be captured, so it stays the normal Mac pointer/keyboard",
                        packet.device_id
                    );
                }
                return;
            }
            if s.primary.as_deref() == Some(&user) {
                if notable {
                    mlog!(
                        "router",
                        "{user} is the Mac's own person: their input stays native"
                    );
                }
                return;
            }
            let opts = s.opts.clone();
            s.maintain();
            // A compatibility focus lease is only considered for keyboard events. Mouse
            // routing always stays semantic/PID-targeted and never moves the OS pointer.
            if matches!(packet.payload, RawPayload::Keyboard { .. }) {
                let pid = s.users.get(&user).map(key_pid).unwrap_or(0);
                s.begin_focus_fallback(&user, pid);
            }
            let clip = s.clipboard.clone();
            let State {
                users,
                pointer_lease,
                ..
            } = &mut *s;
            let u = users.entry(user.clone()).or_insert_with(|| User {
                text_target: None,
                mouse_pid: 0,
                semantic: 0,
                key_pid: 0,
                last_press: (0, 0., 0., 0, 0),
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
                own: false,
                window_drag: None,
            });
            u.p.last_activity_ms = packet.tick_ms;
            u.p.pointer_only = opts.pointer_only_users.contains(&user);
            match packet.payload {
                RawPayload::Mouse {
                    flags: move_flags,
                    dx,
                    dy,
                    button_flags,
                    button_data,
                    ..
                } if opts.route_mouse => {
                    let absolute = move_flags & 1 != 0;
                    let (dx, dy) = if absolute {
                        // Seat (remote / agent) packets carry global point coordinates.
                        let (ox, oy) = (u.p.x, u.p.y);
                        u.p.x = dx as f64;
                        u.p.y = dy as f64;
                        ((u.p.x - ox) as i32, (u.p.y - oy) as i32)
                    } else {
                        u.p.x += dx as f64 * sensitivity(&user).clamp(0.1, 5.);
                        u.p.y += dy as f64 * sensitivity(&user).clamp(0.1, 5.);
                        (dx, dy)
                    };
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
                    // Our own overlay windows are click-through; never hand a click to KeyMate unless its
                    // own window really is under the pointer.
                    let own_window = util::window_pid(target) == std::process::id();
                    // KeyMate's own window: hand the events to its UI directly (see `own_input`); a drag keeps
                    // going to whichever side it started on.
                    let to_own =
                        own_input::enabled() && if u.p.buttons != 0 { u.own } else { own_window };
                    if to_own {
                        let (x, y) = (u.p.x, u.p.y);
                        if own_window {
                            if let Some(w) = desktop::window_info(target) {
                                let b = w.bounds;
                                own_input::set_frame([
                                    b.left as f64,
                                    b.top as f64,
                                    b.right as f64,
                                    b.bottom as f64,
                                ]);
                            }
                        }
                        let flags = keymate_core::keycodes::mac_flags_for_vks(
                            (0..256).filter(|v| u.keys[*v]).map(|v| v as u8),
                        );
                        let point = keymate_core::backend::Point {
                            x: x as i32,
                            y: y as i32,
                        };
                        pointer_lease.motion(&user, point);
                        if dx != 0 || dy != 0 || button_flags == 0 {
                            own_input::push(own_input::OwnEvent::Move { x, y });
                        }
                        for (i, (down, up)) in [(1, 2), (4, 8), (16, 32), (64, 128), (256, 512)]
                            .into_iter()
                            .enumerate()
                        {
                            if button_flags & (down | up) == 0 {
                                continue;
                            }
                            let pressed = button_flags & down != 0;
                            if pressed {
                                if u.p.buttons == 0 {
                                    u.own = true;
                                    u.mouse_pid = std::process::id();
                                }
                                u.p.buttons |= 1 << i;
                                u.p.keyboard_target = target;
                                u.key_pid = std::process::id();
                                u.text_target = None;
                            } else if u.p.buttons & (1 << i) != 0 {
                                u.p.buttons &= !(1 << i);
                            } else {
                                continue; // never release what this user did not press here
                            }
                            pointer_lease.button(&user, point, u.p.buttons, packet.tick_ms);
                            // The close, minimise and zoom buttons belong to AppKit, not to the UI: press
                            // them through Accessibility (the release goes nowhere).
                            if i == 0 && pressed && own_window {
                                let in_title = desktop::window_info(target)
                                    .is_some_and(|w| y - (w.bounds.top as f64) < 28.);
                                if in_title
                                    && super::ax::element_at(x, y).is_some_and(|e| {
                                        super::ax::role(e.ptr()) == "AXButton"
                                            && super::ax::perform(e.ptr(), "AXPress")
                                    })
                                {
                                    u.semantic |= 1;
                                    mlog!("router", "{user} pressed a window button of KeyMate");
                                    continue;
                                }
                            }
                            if i == 0 && !pressed && u.semantic & 1 != 0 {
                                u.semantic &= !1;
                                continue;
                            }
                            own_input::push(own_input::OwnEvent::Button {
                                x,
                                y,
                                button: i as u8,
                                down: pressed,
                                flags,
                            });
                            mlog!(
                                "router",
                                "{user} button {i} {} at ({x:.0}, {y:.0}) -> KeyMate's own window",
                                if pressed { "down" } else { "up" }
                            );
                        }
                        if u.p.buttons == 0 {
                            u.own = false;
                        }
                        if button_flags & 0xc00 != 0 {
                            let d = button_data as f64;
                            let (wx, wy) = if button_flags & 0x800 != 0 {
                                (-d, 0.)
                            } else {
                                (0., d)
                            };
                            own_input::push(own_input::OwnEvent::Wheel {
                                x,
                                y,
                                dx: wx,
                                dy: wy,
                            });
                        }
                        return;
                    }
                    // Accessibility hit-testing is only needed for a press (and is slow): motion and wheel
                    // events go to the window's process.
                    let presses = button_flags & 0x155 != 0;
                    let element = if presses {
                        super::ax::element_at(u.p.x, u.p.y).filter(|e| {
                            own_window || super::ax::pid_of(e.ptr()) != std::process::id()
                        })
                    } else {
                        None
                    };
                    let hit_pid = element
                        .as_ref()
                        .map(|e| super::ax::pid_of(e.ptr()))
                        .filter(|p| *p != 0)
                        .unwrap_or_else(|| util::window_pid(target));
                    let pid = if u.p.buttons != 0 {
                        u.mouse_pid
                    } else {
                        hit_pid
                    };
                    // A press in the frontmost app is posted as a real click (focus, caret, selection and drags
                    // work: Chrome's web content accepts AXPress anywhere and then ignores the click). Background
                    // apps get AXPress, since posted presses don't reach them.
                    let front = presses
                        && u.p.buttons == 0
                        && hit_pid != 0
                        && if opts.seat_activate && packet.device_id.starts_with("seat-") {
                            seat_activate(&user, hit_pid)
                        } else {
                            super::ax::frontmost_pid() == hit_pid
                        };
                    // The window posted events name: only while it belongs to the process they go to
                    // (a drag keeps going to the app it started in).
                    let window = if pid == hit_pid { target } else { 0 };
                    let flags = keymate_core::keycodes::mac_flags_for_vks(
                        (0..256).filter(|v| u.keys[*v]).map(|v| v as u8),
                    );
                    let point = keymate_core::backend::Point {
                        x: u.p.x as i32,
                        y: u.p.y as i32,
                    };
                    pointer_lease.motion(&user, point);
                    // Title-bar drags move the window through Accessibility: posted drags never move
                    // another app's window, and this needs neither the system cursor nor activation.
                    if let Some((w, (ox, oy), (sx, sy))) = &u.window_drag {
                        if button_flags & 2 != 0 {
                            u.window_drag = None;
                            u.p.buttons &= !1;
                            pointer_lease.button(&user, point, u.p.buttons, packet.tick_ms);
                            mlog!(
                                "router",
                                "{user} window drag ends at ({:.0}, {:.0})",
                                u.p.x,
                                u.p.y
                            );
                        } else if dx != 0 || dy != 0 {
                            super::ax::set_window_position(
                                w.ptr(),
                                ox + (u.p.x - sx),
                                oy + (u.p.y - sy),
                            );
                        }
                        return;
                    }
                    if button_flags & 1 != 0 && u.p.buttons == 0 {
                        if let Some(drag) = title_drag(target, element.as_ref(), u.p.x, u.p.y) {
                            u.window_drag = Some(drag);
                            u.p.buttons |= 1;
                            u.p.keyboard_target = target;
                            u.key_pid = util::window_pid(target);
                            u.text_target = None;
                            pointer_lease.button(&user, point, u.p.buttons, packet.tick_ms);
                            mlog!(
                                "router",
                                "{user} window drag starts at ({:.0}, {:.0}) on {} ({})",
                                u.p.x,
                                u.p.y,
                                target,
                                util::process_name(hit_pid)
                            );
                            return;
                        }
                    }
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
                                u.key_pid = hit_pid;
                            } else {
                                u.p.buttons &= !(1 << i);
                            }
                            pointer_lease.button(&user, point, u.p.buttons, packet.tick_ms);
                            if pressed {
                                // AppKit counts double and triple clicks from the click state the event
                                // carries, not from timing (500 ms and 4 points, like the system defaults).
                                let (t, lx, ly, lb, n) = u.last_press;
                                let again = lb == i as u8
                                    && packet.tick_ms.saturating_sub(t) <= 500
                                    && (u.p.x - lx).abs() <= 4.
                                    && (u.p.y - ly).abs() <= 4.;
                                let n = if again { n.saturating_add(1).min(3) } else { 1 };
                                u.last_press = (packet.tick_ms, u.p.x, u.p.y, i as u8, n);
                            }
                            let clicks = if u.last_press.3 == i as u8 {
                                u.last_press.4
                            } else {
                                1
                            };
                            let semantic = if pressed {
                                // A single left press runs the element's action (AXPress) and a right press
                                // opens its menu (AXShowMenu): posted presses don't reach a background app.
                                let action = match (i, clicks) {
                                    _ if front => None,
                                    (0, 1) => Some("AXPress"),
                                    (1, _) => Some("AXShowMenu"),
                                    _ => None,
                                };
                                let consumed = action.is_some_and(|a| {
                                    element
                                        .as_ref()
                                        .is_some_and(|e| super::ax::perform(e.ptr(), a))
                                });
                                if consumed {
                                    u.semantic |= 1 << i;
                                }
                                consumed
                            } else {
                                let consumed = u.semantic & (1 << i) != 0;
                                u.semantic &= !(1 << i);
                                consumed
                            };
                            let posted = !semantic
                                && super::inject::mouse_clicks(
                                    pid,
                                    window,
                                    u.p.x,
                                    u.p.y,
                                    Some((i as u8, pressed)),
                                    flags,
                                    clicks,
                                );
                            mlog!(
                                "router",
                                "{user} button {i} {} at ({:.0}, {:.0}) -> pid {pid} ({}): {}",
                                if pressed { "down" } else { "up" },
                                u.p.x,
                                u.p.y,
                                util::process_name(pid),
                                if semantic {
                                    "pressed via Accessibility"
                                } else if posted {
                                    "posted"
                                } else {
                                    "NOT delivered (no app under the pointer)"
                                }
                            );
                        }
                    }
                    if button_flags & 0xc00 != 0 {
                        let horizontal = button_flags & 0x800 != 0;
                        // Only the session path really scrolls (see inject::wheel_at); a held system button
                        // (a person's drag) falls back to the per-process post.
                        let ok = pid != 0
                            && super::inject::wheel_at(u.p.x, u.p.y, button_data, horizontal);
                        if !ok {
                            super::inject::wheel(
                                pid,
                                window,
                                u.p.x,
                                u.p.y,
                                button_data,
                                horizontal,
                            );
                        }
                        mlog!(
                            "router",
                            "{user} {} wheel {button_data} at ({:.0}, {:.0}) -> pid {pid} {}",
                            if horizontal { "horizontal" } else { "vertical" },
                            u.p.x,
                            u.p.y,
                            if ok {
                                "via the session"
                            } else {
                                "posted to the app"
                            }
                        );
                    } else if dx != 0 || dy != 0 {
                        super::inject::motion(
                            pid,
                            window,
                            u.p.x,
                            u.p.y,
                            u.p.buttons & !u.semantic,
                            flags,
                        );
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
                    if let (Some(c), true) = (&clip, down) {
                        clipboard_key(c, &user, &u.keys, vkey);
                    }
                    let pid = key_pid(u);
                    if pid > 0 {
                        let ok = super::inject::key(pid, vkey as u8, down, f);
                        if down {
                            mlog!(
                                "router",
                                "{user} key 0x{vkey:02x} -> pid {pid} ({}){}",
                                util::process_name(pid),
                                if ok { "" } else { ": no Mac key code for it" }
                            );
                        }
                    } else if down {
                        mlog!("router", "{user} key 0x{vkey:02x} dropped: they have not clicked a window to type into yet");
                    }
                }
                _ => {}
            }
        }));
        if let Some(route) = service
            .shared
            .callback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            seat::register(route, Arc::downgrade(&state), seat_owner);
        }
        let handle = RouterHandle {
            state,
            snapshot_cache: Mutex::new(Vec::new()),
            shared: service.shared.clone(),
            commands: service.commands.clone(),
            owner,
        };
        // Same contract as the Windows router: starting it starts routing. (Without this the router stayed
        // inactive and dropped every packet, so shared pointers and remote input never worked on macOS.)
        handle.start_routing();
        if !handle.is_active() {
            return Err(Error::Permission(if permissions::accessibility() {
                "Input Monitoring"
            } else {
                "Accessibility"
            }));
        }
        Ok(handle)
    }
}
impl RouterHandle {
    /// The host's primary profile is never intercepted. No capture until explicitly configured.
    pub fn set_primary_user(&self, user: &str) {
        mlog!(
            "router",
            "the Mac's own person is {user} (their devices stay native)"
        );
        self.state.lock().unwrap_or_else(|e| e.into_inner()).primary = Some(Arc::from(user));
        self.refresh_owners();
    }
    pub fn configure(&self, o: RouterOptions) {
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.opts = o;
            s.sync_clipboard();
        }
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
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.active = true;
            s.sync_clipboard();
            drop(s);
            mlog!("router", "routing active");
            self.refresh_owners();
        } else {
            mlog!(
                "router",
                "routing NOT activated: {}",
                permissions::missing_summary()
            );
        }
    }
    pub fn stop_routing(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.active = false;
        s.sync_clipboard();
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
    /// Every person's pointer. Never blocks: while the router thread holds the state (it may be waiting on an
    /// Accessibility call that KeyMate's own UI thread has to answer), the last snapshot is returned instead.
    pub fn snapshot(&self) -> Vec<PointerSnapshot> {
        let mut cache = self
            .snapshot_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Ok(s) = self.state.try_lock() {
            let mut v: Vec<PointerSnapshot> = s.users.values().map(|u| u.p.clone()).collect();
            if let (true, Some(primary)) = (s.active, s.primary.clone()) {
                // The Mac's own person keeps the real pointer; show their colour on it like everyone else's.
                let (x, y) = super::util::cursor_pos();
                v.push(PointerSnapshot {
                    user_id: primary,
                    x,
                    y,
                    buttons: 0,
                    holds_system_pointer: false,
                    pointer_only: false,
                    keyboard_target: 0,
                    target_title: Arc::from(""),
                    last_activity_ms: primary_activity_ms(),
                });
            }
            *cache = v;
        }
        cache.clone()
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
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clipboard
            .clone()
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
            u.key_pid = util::window_pid(h);
        }
    }
    /// Windows-only fast path for seat typing; macOS types seat text with key events.
    pub fn coordinated_text_top(&self, _user: &str) -> isize {
        0
    }
    pub fn type_background(&self, _user: &str, _text: &str) -> bool {
        false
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
                    || inject::text(key_pid(u), text)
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
        mlog!(
            "router",
            "capturing {} assigned device(s) of other people{}",
            ids.len(),
            if primary.is_none() {
                " (no primary person set yet)"
            } else {
                ""
            }
        );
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
        seat::unregister(&self.state);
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
/// Remote people and AI agents ("seats"): their input arrives as packets from device `seat-<n>`, so it goes through
/// exactly the same per-person routing as a physical keyboard or mouse owned by that person.
pub mod seat {
    use super::*;
    pub use keymate_platform::markers::SeatMouseButton;
    use keymate_platform::{device::DeviceKind, markers::seat_device_id};
    use std::sync::Weak;

    struct Registry {
        route: super::super::hid::Route,
        state: Weak<Mutex<State>>,
        owner: OwnerOf,
    }
    static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

    pub(super) fn register(
        route: super::super::hid::Route,
        state: Weak<Mutex<State>>,
        owner: OwnerOf,
    ) {
        *REGISTRY.lock().unwrap_or_else(|e| e.into_inner()) = Some(Registry {
            route,
            state,
            owner,
        });
    }
    pub(super) fn unregister(state: &Arc<Mutex<State>>) {
        let mut r = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        if r.as_ref()
            .is_some_and(|r| r.state.as_ptr() == Arc::as_ptr(state))
        {
            *r = None;
        }
    }
    fn send(seat: u8, kind: DeviceKind, payload: RawPayload) -> bool {
        let route = match REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(r) => r.route.clone(),
            None => {
                mlog!(
                    "seat",
                    "seat {seat} input dropped: the router is not running"
                );
                return false;
            }
        };
        route(RawPacket {
            device_id: seat_device_id(seat).into(),
            kind,
            payload,
            tick_ms: util::tick_ms(),
            virtual_device: None,
            qpc: util::qpc(),
        });
        true
    }
    fn mouse(seat: u8, flags: u16, dx: i32, dy: i32, button_flags: u16, button_data: i16) -> bool {
        send(
            seat,
            DeviceKind::Mouse,
            RawPayload::Mouse {
                flags,
                button_flags,
                button_data,
                dx,
                dy,
                extra: 0,
            },
        )
    }

    /// Virtual desktop bounds in points: (left, top, width, height).
    pub fn virtual_screen() -> (i32, i32, i32, i32) {
        let r = desktop::virtual_screen();
        (r.left, r.top, r.width(), r.height())
    }
    pub fn move_to(seat: u8, x: i32, y: i32) -> bool {
        mouse(seat, 1, x, y, 0, 0)
    }
    pub fn button(seat: u8, b: SeatMouseButton, down: bool) -> bool {
        let bit = match b {
            SeatMouseButton::Left => 1,
            SeatMouseButton::Right => 4,
            SeatMouseButton::Middle => 16,
        };
        // Relative zero move: keeps the seat's current position.
        mouse(seat, 0, 0, 0, if down { bit } else { bit << 1 }, 0)
    }
    pub fn wheel(seat: u8, delta: i32, horizontal: bool) -> bool {
        let d = delta.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        mouse(seat, 0, 0, 0, if horizontal { 0x800 } else { 0x400 }, d)
    }
    pub fn key_event(seat: u8, vk: u16, up: bool) -> bool {
        send(
            seat,
            DeviceKind::Keyboard,
            RawPayload::Keyboard {
                make_code: 0,
                flags: up as u16,
                vkey: vk,
                message: if up { 0x101 } else { 0x100 },
                extra: 0,
            },
        )
    }
    /// Types one character into the seat owner's own text target (AX insert, else Unicode key event to its app).
    pub fn type_char(seat: u8, c: char) -> bool {
        let (state, owner) = match REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(r) => (r.state.clone(), r.owner.clone()),
            None => return false,
        };
        let (Some(state), Some(user)) = (state.upgrade(), owner(&seat_device_id(seat))) else {
            return false;
        };
        if hid::secure_input() {
            return false;
        }
        let c = if c == '\r' { '\n' } else { c };
        let mut buf = [0u8; 4];
        let text = c.encode_utf8(&mut buf);
        let s = state.lock().unwrap_or_else(|e| e.into_inner());
        if !s.active {
            return false;
        }
        s.users.get(&user).is_some_and(|u| {
            let pid = key_pid(u);
            // Real key strokes first: apps such as Terminal accept AXSelectedText writes (reporting success) and
            // ignore them, and some drop keycode-0 Unicode events. Strokes behave exactly like a key press.
            if let Some((vk, shift)) = keymate_core::keycodes::us_strokes(c) {
                if pid > 0 {
                    let flags = if shift {
                        keymate_core::keycodes::mac_flags_for_vks([0x10])
                    } else {
                        0
                    };
                    if inject::key_with_text(pid, vk, true, flags, text)
                        && inject::key_with_text(pid, vk, false, flags, text)
                    {
                        return true;
                    }
                }
            }
            inject::text(pid, text)
                || u.text_target
                    .as_ref()
                    .is_some_and(|e| ax::insert_text(e.ptr(), text))
        })
    }
}

/// When the Mac's own person last typed, clicked or moved (their built-in keyboard and trackpad are never seized,
/// so the HID system's idle time is theirs; seats' input is posted to apps and does not reset it). 0 = unknown.
/// Height of a standard macOS title bar, in points.
const TITLE_BAR: f64 = 28.0;

/// A press on the bare title bar of window `target` (not on its buttons or a toolbar control) starts a window
/// drag: returns its AX window, origin and the press point.
fn title_drag(target: isize, element: Option<&ffi::Cf>, x: f64, y: f64) -> Option<WindowDrag> {
    let info = super::desktop::window_info(target)?;
    let b = info.bounds;
    if y < b.top as f64 || y >= b.top as f64 + TITLE_BAR || x < b.left as f64 || x >= b.right as f64
    {
        return None;
    }
    let role = element
        .map(|e| super::ax::role(e.ptr()))
        .unwrap_or_default();
    if !matches!(
        role.as_str(),
        "AXWindow" | "AXStaticText" | "AXToolbar" | ""
    ) {
        return None;
    }
    let w = super::ax::ax_window_of(&info)?;
    Some((w, (b.left as f64, b.top as f64), (x, y)))
}

fn primary_activity_ms() -> u64 {
    // SAFETY: plain query; 1 = kCGEventSourceStateHIDSystemState, u32::MAX = kCGAnyInputEventType.
    let idle = unsafe { ffi::CGEventSourceSecondsSinceLastEventType(1, u32::MAX) };
    if !idle.is_finite() || !(0.0..=86_400.0).contains(&idle) {
        return 0;
    }
    util::tick_ms()
        .saturating_sub((idle * 1000.0) as u64)
        .max(1)
}

/// Brings the app a seat (remote person or AI agent) presses in to the front, so its keys reach it: macOS
/// drops key events posted to a background app. Like Windows' seat rule it never takes the front while the
/// Mac's own person is busy (HID input in the last 1.5 s or a button held) or during Secure Input.
/// Returns whether the app is frontmost now.
fn seat_activate(user: &str, pid: u32) -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if super::ax::frontmost_pid() == pid {
        return true;
    }
    if pid == 0
        || pid == std::process::id()
        || *OFF
            .get_or_init(|| std::env::var("KEYMATE_SEAT_ACTIVATE").is_ok_and(|v| v.trim() == "0"))
    {
        return false;
    }
    // SAFETY: plain state queries; 1 = kCGEventSourceStateHIDSystemState, u32::MAX = any input.
    let idle = unsafe { ffi::CGEventSourceSecondsSinceLastEventType(1, u32::MAX) };
    let held = (0..3).any(|b| unsafe { ffi::CGEventSourceButtonState(1, b) });
    let why = if !idle.is_finite() || idle < 1.5 {
        "the person at the Mac is active"
    } else if held {
        "the person at the Mac holds a button"
    } else if hid::secure_input() {
        "Secure Input is on"
    } else {
        // Activation is asynchronous; wait a moment (once per switch) so this press can go as a real click.
        let ok = super::ax::activate_pid(pid)
            && (0..15).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(10));
                super::ax::frontmost_pid() == pid
            });
        mlog!(
            "router",
            "seat activates {} ({user}){}",
            util::process_name(pid),
            if ok { "" } else { ": not frontmost yet" }
        );
        return ok;
    };
    mlog!(
        "router",
        "seat does not activate {} ({user}): {why}",
        util::process_name(pid)
    );
    false
}

/// Per-person clipboard bookkeeping for a key-down (keys use Windows VK codes; Command = VK_LWIN/VK_RWIN).
/// Cmd/Ctrl starts swapping the person's text in (synchronous on macOS, so the paste that follows sees it);
/// Cmd+C / Cmd+X (and Ctrl+C / Ctrl+X for apps that use them) attribute the next pasteboard change to them.
fn clipboard_key(c: &clipboard::ClipboardBroker, user: &Arc<str>, keys: &[bool; 256], vk: u16) {
    let cmd = keys[0x5b] || keys[0x5c];
    let ctrl = keys[0x11] || keys[0xa2] || keys[0xa3];
    let alt = keys[0x12] || keys[0xa4] || keys[0xa5];
    match vk {
        0x5b | 0x5c | 0x11 | 0xa2 | 0xa3 => {
            c.request(user);
        }
        0x43 | 0x58 if (cmd || ctrl) && !alt => c.note_copy(user),
        0x56 if (cmd || ctrl) && !alt => {
            c.request(user);
        }
        _ => {}
    }
}

/// The app a user's keys go to: the keyboard target's owner, or the app that owned it while it still runs.
fn key_pid(u: &User) -> u32 {
    let pid = util::window_pid(u.p.keyboard_target);
    if pid > 0 || u.p.keyboard_target == 0 || u.key_pid == 0 {
        return pid;
    }
    // SAFETY: signal 0 only checks that the process exists.
    if unsafe { ffi::kill(u.key_pid as i32, 0) } == 0 {
        u.key_pid
    } else {
        0
    }
}

fn release(u: &mut User) {
    let pid = key_pid(u);
    for (vk, held) in u.keys.iter_mut().enumerate() {
        if *held {
            inject::key(pid, vk as u8, false, 0);
            *held = false;
        }
    }
    if u.window_drag.take().is_some() {
        u.p.buttons &= !1; // a window drag posted no press
    }
    for b in 0..5 {
        if u.own && u.p.buttons & (1 << b) != 0 {
            own_input::push(own_input::OwnEvent::Button {
                x: u.p.x,
                y: u.p.y,
                button: b,
                down: false,
                flags: 0,
            });
        } else if u.p.buttons & !u.semantic & (1 << b) != 0 {
            inject::mouse(u.mouse_pid, 0, u.p.x, u.p.y, Some((b, false)), 0);
        }
    }
    u.p.buttons = 0;
    u.semantic = 0;
    u.own = false;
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
