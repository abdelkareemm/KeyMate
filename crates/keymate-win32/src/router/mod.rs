//! Shared-desktop router: several people use one Windows desktop at the same time, each with their own pointer and
//! keyboard. Port of the C# `SharedDesktopRouter`, re-architected to run as a handler on the Raw Input thread.
//!
//! Mouse: a low-level mouse hook (process-wide, own thread, see `llmouse`) blocks physical movement of the shared
//! Windows pointer; each user's logical pointer is driven from Raw Input. The user who hovers or drags "holds" the
//! system pointer (SetCursorPos for hover, marked SendInput while a button is down). Everyone else's clicks, drags and
//! wheel go to the window under their pointer as posted messages.
//!
//! Keyboard: a global WH_KEYBOARD hook (`KeyMate.Hook64.dll`, plus `KeyMate.Hook32Host.exe` for 32-bit apps) asks
//! this thread about each key ([`WM_KM_KEY_QUERY`]); keys of a user whose target window is not foreground are swallowed
//! and posted to that user's window, or briefly delivered natively by switching the foreground ("coordinated", for
//! shortcuts and apps that ignore posted keys). The hook answers "native" after 35 ms, so a stalled router never
//! blocks typing.

mod engine;
mod hookdll;
mod keyboard;
mod latency;
mod mover;
pub mod seat;
mod win;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use windows_sys::Win32::UI::WindowsAndMessaging::WM_APP;

use crate::desktop::RectI;
use crate::rawinput::{RawInputService, Service, ServiceCore, ServiceRemote};
use crate::{Error, Result};

pub use hookdll::hook_dir;

/// Message the hook DLL sends to the router window for every key (wParam = query, lParam = key lParam).
pub const WM_KM_KEY_QUERY: u32 = WM_APP + 0x4B;
/// Bit set in the lParam of key messages KeyMate posts; the hook DLL lets them pass.
pub const KM_POSTED_BIT: isize = 1 << 25;
/// Posted by the TargetIdle callback (wParam = generation).
pub(crate) const WM_KM_IDLE: u32 = WM_APP + 0x50;

/// How a user's keys reach a background window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum KeyboardDelivery {
    /// Posted messages for text and simple keys, coordinated for shortcuts and apps that need it.
    #[default]
    Auto,
    /// Always posted (WM_CHAR / WM_KEYDOWN to the user's window).
    Posted,
    /// Always coordinated (foreground switch, native injection, switch back).
    Coordinated,
    /// Never routed: the key goes to the foreground window.
    Native,
}

/// Predicate deciding whether a top-level window is claimed by an SDK app (then the router leaves its input alone).
pub type ClaimedWindow = Arc<dyn Fn(isize) -> bool + Send + Sync>;
/// Device id → user id (None = unassigned).
pub type OwnerOf = Arc<dyn Fn(&str) -> Option<Arc<str>> + Send + Sync>;
/// Key under which [`SensitivityOf`] answers a user's wheel multiplier (missing → 1.0).
pub fn scroll_key(user: &str) -> String {
    // Same format as keymate_core::routing::scroll_key (checked by the app's tests).
    format!("\u{1}wheel:{user}")
}

/// Key under which [`SensitivityOf`] answers a user's double-click time in ms (missing or out of range →
/// the Windows setting).
pub fn double_click_key(user: &str) -> String {
    // Same format as keymate_core::routing::double_click_key (checked by the app's tests).
    format!("\u{1}dblclick:{user}")
}

/// Double-click time for a lookup answer: 100..=2000 ms, else the Windows setting.
pub fn double_click_ms(v: f64) -> u32 {
    if v.is_finite() && (100.0..=2000.0).contains(&v) {
        v.round() as u32
    } else {
        win::double_click_time()
    }
}

/// A posted button press remembered for double-click detection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PostDown {
    pub at_ms: u64,
    pub button: u8,
    pub target: isize,
    pub x: i32,
    pub y: i32,
}

/// Same button, same window, within the time and the Windows double-click rectangle.
pub fn is_double_click(prev: &PostDown, now: &PostDown, ms: u32, (bw, bh): (i32, i32)) -> bool {
    prev.button == now.button
        && prev.target == now.target
        && now.at_ms.saturating_sub(prev.at_ms) <= ms as u64
        && (prev.x - now.x).abs() <= bw / 2
        && (prev.y - now.y).abs() <= bh / 2
}

/// Scales one wheel notch by a person's scroll speed (0 when it rounds away).
pub fn scale_wheel(delta: i16, speed: f64) -> i16 {
    let s = if speed.is_finite() {
        speed.clamp(0.1, 5.0)
    } else {
        1.0
    };
    (delta as f64 * s)
        .round()
        .clamp(i16::MIN as f64, i16::MAX as f64) as i16
}

/// User id → pointer sensitivity multiplier (clamped 0.1..=5); also answers [`scroll_key`] lookups.
pub type SensitivityOf = Arc<dyn Fn(&str) -> f64 + Send + Sync>;
/// (user id, top-level window) → may this user click, scroll or type there? Used for optional window ownership;
/// a panic counts as allowed (fail open).
pub type WindowAccess = Arc<dyn Fn(&str, isize) -> bool + Send + Sync>;

/// Router configuration; see [`RouterHandle::configure`].
#[derive(Clone)]
pub struct RouterOptions {
    pub route_mouse: bool,
    pub route_keyboard: bool,
    pub hide_system_cursor: bool,
    /// Clicks of users who do not hold the system pointer are posted to the window under their pointer.
    pub background_clicks_during_drag: bool,
    /// How long a hovering user keeps the system pointer after their last movement.
    pub hover_lease_ms: u32,
    /// Window classes that always get coordinated delivery (trailing `*` = prefix match).
    pub coordinated_keyboard_classes: Vec<String>,
    /// Accept tagged injected input as virtual devices (`virtual-<n>`); E2E tests only.
    pub virtual_test_devices: bool,
    /// Per-process delivery override; key = lowercase process name without `.exe`.
    pub keyboard_delivery_by_process: HashMap<String, KeyboardDelivery>,
    /// Per-window-class delivery override (focus or top-level class).
    pub keyboard_delivery_by_class: HashMap<String, KeyboardDelivery>,
    pub coordinated_restore_delay_ms: u32,
    /// Hook answer timeout, clamped to 6..=199.
    pub keyboard_hook_timeout_ms: u32,
    /// A foreground user's text is translated with their own modifier state while another user holds a modifier.
    pub isolate_foreground_modifiers: bool,
    /// Users whose pointer is logical only (presentation / annotation); nothing reaches applications.
    pub pointer_only_users: HashSet<Arc<str>>,
    pub claimed_window: Option<ClaimedWindow>,
    /// Optional window-ownership check; `None` = every user may use every window.
    pub window_access: Option<WindowAccess>,
    pub system_pointer_interval_ms: u32,
    pub drag_pointer_interval_ms: u32,
    /// Give each user their own clipboard (see [`crate::clipboard`]); needs keyboard routing.
    pub per_user_clipboard: bool,
}

impl Default for RouterOptions {
    fn default() -> Self {
        Self {
            route_mouse: true,
            route_keyboard: true,
            hide_system_cursor: true,
            background_clicks_during_drag: true,
            hover_lease_ms: 140,
            coordinated_keyboard_classes: [
                "Windows.UI.Core.CoreWindow",
                "ApplicationFrameWindow",
                "Microsoft.UI.Content.DesktopChildSiteBridge",
                "Chrome_WidgetWin_1",
                "Chrome_RenderWidgetHostHWND",
                "HwndWrapper[*",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            virtual_test_devices: false,
            keyboard_delivery_by_process: HashMap::new(),
            keyboard_delivery_by_class: HashMap::new(),
            coordinated_restore_delay_ms: 60,
            keyboard_hook_timeout_ms: 35,
            isolate_foreground_modifiers: true,
            pointer_only_users: HashSet::new(),
            claimed_window: None,
            window_access: None,
            system_pointer_interval_ms: 8,
            drag_pointer_interval_ms: 2,
            per_user_clipboard: false,
        }
    }
}

impl std::fmt::Debug for RouterOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouterOptions")
            .field("route_mouse", &self.route_mouse)
            .field("route_keyboard", &self.route_keyboard)
            .field("per_user_clipboard", &self.per_user_clipboard)
            .field("hide_system_cursor", &self.hide_system_cursor)
            .field("virtual_test_devices", &self.virtual_test_devices)
            .field(
                "keyboard_delivery_by_process",
                &self.keyboard_delivery_by_process,
            )
            .field(
                "keyboard_delivery_by_class",
                &self.keyboard_delivery_by_class,
            )
            .field("pointer_only_users", &self.pointer_only_users)
            .field("claimed_window", &self.claimed_window.is_some())
            .field("window_access", &self.window_access.is_some())
            .finish_non_exhaustive()
    }
}

impl RouterOptions {
    pub(crate) fn hook_timeout(&self) -> i32 {
        self.keyboard_hook_timeout_ms.clamp(6, 199) as i32
    }
}

/// One user's pointer as drawn by the overlay.
#[derive(Clone, Debug)]
pub struct PointerSnapshot {
    pub user_id: Arc<str>,
    /// Physical pixels.
    pub x: f64,
    pub y: f64,
    /// Bit i = button i (left, right, middle, x1, x2) held.
    pub buttons: u32,
    pub holds_system_pointer: bool,
    pub pointer_only: bool,
    /// Window receiving this user's keys (0 = none yet).
    pub keyboard_target: isize,
    pub target_title: Arc<str>,
    pub last_activity_ms: u64,
}

/// Counters and latencies; cheap to read from any thread.
#[derive(Clone, Debug, Default)]
pub struct RouterStats {
    pub active: bool,
    pub mouse_routing: bool,
    pub keyboard_routing: bool,
    pub hook32: bool,
    pub last_fail_open: Option<String>,
    pub blocked_mouse: u64,
    pub injected_mouse: u64,
    pub background_clicks: u64,
    pub mouse_events: u64,
    pub system_pointer_moves: u64,
    pub coalesced_pointer_moves: u64,
    pub mouse_claimed: u64,
    /// Clicks and wheel turns refused because another person owns the window.
    pub mouse_denied: u64,
    pub post_failures: u64,
    pub key_queries: u64,
    pub keys_native: u64,
    pub keys_posted: u64,
    pub keys_coordinated: u64,
    pub keys_coordinated_immersive: u64,
    pub keys_modifier_isolated: u64,
    pub keys_claimed: u64,
    /// Keys refused because another person owns the window.
    pub keys_denied: u64,
    /// Paste shortcuts held until the user's clipboard was swapped in.
    pub paste_waits: u64,
    pub keys_redirected: u64,
    pub stale_queries: u64,
    pub coordinated_fallbacks: u64,
    pub foreground_restore_failures: u64,
    /// Queries / timeouts counted by all hook instances (shared DLL section).
    pub hook_queries: u64,
    pub hook_timeouts: u64,
    pub hook_rtt_avg_us: f64,
    pub hook_rtt_max_us: f64,
    pub mouse_avg_us: f64,
    pub mouse_p99_us: f64,
    pub decide_avg_us: f64,
    pub decide_p99_us: f64,
    /// CPU time of the input/router thread since it started.
    pub router_thread_cpu_ms: f64,
    /// CPU cycles of the input/router thread since it started (exact; `router_thread_cpu_ms` is tick-sampled).
    pub router_thread_cycles: u64,
}

#[derive(Default)]
pub(crate) struct Counters {
    pub injected_mouse: AtomicU64,
    pub background_clicks: AtomicU64,
    pub mouse_events: AtomicU64,
    pub system_pointer_moves: AtomicU64,
    pub coalesced_pointer_moves: AtomicU64,
    pub mouse_claimed: AtomicU64,
    pub mouse_denied: AtomicU64,
    pub post_failures: AtomicU64,
    pub key_queries: AtomicU64,
    pub keys_native: AtomicU64,
    pub keys_posted: AtomicU64,
    pub keys_coordinated: AtomicU64,
    pub keys_coordinated_immersive: AtomicU64,
    pub keys_modifier_isolated: AtomicU64,
    pub keys_claimed: AtomicU64,
    pub keys_denied: AtomicU64,
    pub paste_waits: AtomicU64,
    pub keys_redirected: AtomicU64,
    pub stale_queries: AtomicU64,
    pub coordinated_fallbacks: AtomicU64,
    pub foreground_restore_failures: AtomicU64,
}

/// State shared by the router (input thread) and its handles.
pub(crate) struct Shared {
    pub c: Counters,
    pub mouse_latency: latency::LatencyRecorder,
    pub decide_latency: latency::LatencyRecorder,
    pub snapshot: Mutex<Vec<PointerSnapshot>>,
    pub status: Mutex<Option<String>>,
    pub last_fail_open: Mutex<Option<String>>,
    pub options: Mutex<RouterOptions>,
    pub active: AtomicBool,
    pub mouse_routing: AtomicBool,
    pub keyboard_routing: AtomicBool,
    pub hook32: AtomicBool,
    pub dll: OnceLock<hookdll::HookDll>,
    pub thread_id: AtomicU32,
    pub clipboard: Mutex<Option<Arc<crate::clipboard::ClipboardBroker>>>,
}

impl Shared {
    #[inline]
    pub fn inc(c: &AtomicU64) {
        c.fetch_add(1, Relaxed);
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Entry point; see [`SharedDesktopRouter::start`].
pub struct SharedDesktopRouter;

impl SharedDesktopRouter {
    /// Attaches a router to the Raw Input service thread and starts routing with `opts`. Only one router can be
    /// attached to a service; starting another replaces (and stops) the previous one.
    pub fn start(
        service: &RawInputService,
        opts: RouterOptions,
        owner_of: OwnerOf,
        sensitivity_of: SensitivityOf,
    ) -> Result<RouterHandle> {
        let shared = Arc::new(Shared {
            c: Counters::default(),
            mouse_latency: latency::LatencyRecorder::new(),
            decide_latency: latency::LatencyRecorder::new(),
            snapshot: Mutex::new(Vec::new()),
            status: Mutex::new(None),
            last_fail_open: Mutex::new(None),
            options: Mutex::new(opts.clone()),
            active: AtomicBool::new(false),
            mouse_routing: AtomicBool::new(false),
            keyboard_routing: AtomicBool::new(false),
            hook32: AtomicBool::new(false),
            dll: OnceLock::new(),
            thread_id: AtomicU32::new(0),
            clipboard: Mutex::new(None),
        });
        let id = NEXT_ID.fetch_add(1, Relaxed);
        let remote = service.remote();
        let s2 = shared.clone();
        let attached = remote.call(Duration::from_secs(5), move |svc: &mut Service| {
            let r = engine::Router::new(id, s2, opts, owner_of, sensitivity_of, &svc.core);
            svc.attach(Box::new(r));
        });
        if attached.is_none() {
            return Err(Error::Thread("router attach (input thread not responding)"));
        }
        let handle = RouterHandle {
            remote,
            shared,
            id,
            detached: false,
        };
        handle.start_routing();
        Ok(handle)
    }
}

/// Control handle for an attached router. Dropping it stops routing, restores the cursor and releases every held
/// key and button.
pub struct RouterHandle {
    remote: ServiceRemote,
    shared: Arc<Shared>,
    id: u64,
    detached: bool,
}

impl RouterHandle {
    /// Runs `f` on the input thread with the router; None if the router is gone or the thread did not answer.
    fn with<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut engine::Router, &mut ServiceCore) -> R + Send + 'static,
    ) -> Option<R> {
        let id = self.id;
        self.remote
            .call(Duration::from_secs(5), move |svc: &mut Service| {
                let mut h = svc.handler.take()?;
                let r = match h.as_any_mut().downcast_mut::<engine::Router>() {
                    Some(router) if router.id() == id => Some(f(router, &mut svc.core)),
                    _ => None,
                };
                if svc.handler.is_none() {
                    svc.handler = Some(h);
                }
                r
            })
            .flatten()
    }

    /// Fire-and-forget variant of [`Self::with`].
    fn post(&self, f: impl FnOnce(&mut engine::Router, &mut ServiceCore) + Send + 'static) {
        let id = self.id;
        self.remote.execute(move |svc: &mut Service| {
            let Some(mut h) = svc.handler.take() else {
                return;
            };
            if let Some(router) = h.as_any_mut().downcast_mut::<engine::Router>() {
                if router.id() == id {
                    f(router, &mut svc.core);
                }
            }
            if svc.handler.is_none() {
                svc.handler = Some(h);
            }
        });
    }

    /// Applies new options (install / remove the mouse and keyboard hooks as needed). Blocks while the keyboard hooks
    /// are installed (up to a few seconds), but never blocks the input thread for that.
    pub fn configure(&self, opts: RouterOptions) {
        if let Ok(mut o) = self.shared.options.lock() {
            *o = opts.clone();
        }
        let want_keyboard = self
            .with(move |r, core| r.configure(core, opts))
            .unwrap_or(false);
        if want_keyboard {
            self.install_keyboard();
        }
    }

    /// Current options.
    pub fn options(&self) -> RouterOptions {
        self.shared
            .options
            .lock()
            .map(|o| o.clone())
            .unwrap_or_default()
    }

    /// Installs the keyboard hooks from this (caller) thread, then hands them to the router.
    fn install_keyboard(&self) {
        let hwnd = self.remote.hwnd();
        let timeout = self.options().hook_timeout();
        let dll = match self.shared.dll.get() {
            Some(d) => Ok(*d),
            None => hookdll::HookDll::load().inspect(|d| {
                let _ = self.shared.dll.set(*d);
            }),
        };
        let dll = match dll {
            Ok(d) => d,
            Err(e) => {
                let msg = format!("KeyMate.Hook64.dll is missing; keyboards stay native ({e}).");
                self.post(move |r, core| r.fail_open(core, msg));
                return;
            }
        };
        let host = hookdll::Hook32Host::start(hwnd, timeout);
        let thread = hookdll::KeyboardHookThread::start(
            dll,
            hwnd,
            timeout,
            host.as_ref().map(|h| h.ready.clone()),
        );
        match thread {
            Some(t) => {
                let attached = self
                    .with(move |r, core| r.attach_keyboard(core, t, host))
                    .unwrap_or(false);
                if !attached {
                    // The router went away or no longer wants keys; the hook thread and host were dropped there.
                }
            }
            None => {
                drop(host);
                self.post(|r, core| {
                    r.fail_open(
                        core,
                        "Keyboard routing hook could not be installed; keyboards stay native."
                            .into(),
                    )
                });
            }
        }
    }

    /// (Re)starts routing after [`Self::stop_routing`] (the router keeps users and positions).
    pub fn start_routing(&self) {
        let opts = self.options();
        let want_keyboard = self
            .with(move |r, core| r.start(core, opts))
            .unwrap_or(false);
        if want_keyboard {
            self.install_keyboard();
        }
    }

    /// Stops routing: releases everything, removes hooks, restores the cursor. The router stays attached.
    pub fn stop_routing(&self) {
        self.with(|r, core| r.stop(core));
    }

    pub fn is_active(&self) -> bool {
        self.shared.active.load(Relaxed)
    }

    pub fn mouse_routing_active(&self) -> bool {
        self.shared.mouse_routing.load(Relaxed)
    }

    pub fn keyboard_routing_active(&self) -> bool {
        self.shared.keyboard_routing.load(Relaxed)
    }

    /// The per-user clipboard broker while [`RouterOptions::per_user_clipboard`] is on and routing is active.
    pub fn clipboard(&self) -> Option<Arc<crate::clipboard::ClipboardBroker>> {
        self.shared.clipboard.lock().ok().and_then(|c| c.clone())
    }

    /// Pointers of all users seen so far.
    pub fn snapshot(&self) -> Vec<PointerSnapshot> {
        self.shared
            .snapshot
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn stats(&self) -> RouterStats {
        let s = &self.shared;
        let c = &s.c;
        let (mouse_avg_us, mouse_p99_us) = s.mouse_latency.summary();
        let (decide_avg_us, decide_p99_us) = s.decide_latency.summary();
        let mut st = RouterStats {
            active: s.active.load(Relaxed),
            mouse_routing: s.mouse_routing.load(Relaxed),
            keyboard_routing: s.keyboard_routing.load(Relaxed),
            hook32: s.hook32.load(Relaxed),
            last_fail_open: s.last_fail_open.lock().ok().and_then(|g| g.clone()),
            blocked_mouse: crate::llmouse::blocked_total(),
            injected_mouse: c.injected_mouse.load(Relaxed),
            background_clicks: c.background_clicks.load(Relaxed),
            mouse_events: c.mouse_events.load(Relaxed),
            system_pointer_moves: c.system_pointer_moves.load(Relaxed),
            coalesced_pointer_moves: c.coalesced_pointer_moves.load(Relaxed),
            mouse_claimed: c.mouse_claimed.load(Relaxed),
            mouse_denied: c.mouse_denied.load(Relaxed),
            post_failures: c.post_failures.load(Relaxed),
            key_queries: c.key_queries.load(Relaxed),
            keys_native: c.keys_native.load(Relaxed),
            keys_posted: c.keys_posted.load(Relaxed),
            keys_coordinated: c.keys_coordinated.load(Relaxed),
            keys_coordinated_immersive: c.keys_coordinated_immersive.load(Relaxed),
            keys_modifier_isolated: c.keys_modifier_isolated.load(Relaxed),
            keys_claimed: c.keys_claimed.load(Relaxed),
            keys_denied: c.keys_denied.load(Relaxed),
            paste_waits: c.paste_waits.load(Relaxed),
            keys_redirected: c.keys_redirected.load(Relaxed),
            stale_queries: c.stale_queries.load(Relaxed),
            coordinated_fallbacks: c.coordinated_fallbacks.load(Relaxed),
            foreground_restore_failures: c.foreground_restore_failures.load(Relaxed),
            mouse_avg_us,
            mouse_p99_us,
            decide_avg_us,
            decide_p99_us,
            router_thread_cpu_ms: win::thread_cpu_ms(s.thread_id.load(Relaxed)),
            router_thread_cycles: win::thread_cycles(s.thread_id.load(Relaxed)),
            ..Default::default()
        };
        if let Some(dll) = s.dll.get() {
            let (q, t) = dll.stats();
            st.hook_queries = q.max(0) as u64;
            st.hook_timeouts = t.max(0) as u64;
            let (answered, total, max, freq) = dll.timing();
            let freq = freq.max(1) as f64;
            if answered > 0 {
                st.hook_rtt_avg_us = total as f64 * 1e6 / freq / answered as f64;
            }
            st.hook_rtt_max_us = max as f64 * 1e6 / freq;
        }
        st
    }

    /// Clears latency samples and the hook DLL's counters (perf measurements).
    pub fn reset_latency_stats(&self) {
        self.shared.mouse_latency.reset();
        self.shared.decide_latency.reset();
        if let Some(d) = self.shared.dll.get() {
            d.reset_stats();
        }
    }

    /// Releases every key and button held for `user`.
    pub fn release_user(&self, user: &str) {
        let user: Arc<str> = Arc::from(user);
        self.with(move |r, core| r.release_user(core, &user));
    }

    /// Moves a user's logical pointer (physical pixels).
    pub fn place_user(&self, user: &str, x: f64, y: f64) {
        let user: Arc<str> = Arc::from(user);
        self.with(move |r, _| r.place_user(&user, x, y));
    }

    /// Makes `hwnd` the keyboard target of `user` (external seats claiming a window). Windows of KeyMate itself are
    /// ignored.
    pub fn set_keyboard_target(&self, user: &str, hwnd: isize) {
        let user: Arc<str> = Arc::from(user);
        self.post(move |r, _| {
            let u = r.user(&user);
            r.set_key_target(u, hwnd);
        });
    }

    /// Posts `text` as WM_CHAR messages to the keyboard target of `user` (characters the keyboard layout cannot
    /// type). Returns false when the user has no target or the router is gone.
    pub fn post_text(&self, user: &str, text: &str) -> bool {
        let user: Arc<str> = Arc::from(user);
        let text = text.to_string();
        self.with(move |r, core| r.post_text(core, &user, &text))
            .unwrap_or(false)
    }

    /// Confines a user's pointer to `bounds` (None or an empty rectangle = whole desktop).
    pub fn set_user_bounds(&self, user: &str, bounds: Option<RectI>) {
        let user: Arc<str> = Arc::from(user);
        self.with(move |r, _| r.set_user_bounds(&user, bounds));
    }

    /// Re-evaluates device owners now; for each reassigned device the previous owner's keys and buttons are released.
    pub fn refresh_owners(&self) {
        self.with(|r, core| r.refresh_owners(core));
    }

    /// The clamping applied to logical pointers (union of monitors).
    pub fn clamp_to_monitors(&self, x: f64, y: f64) -> (f64, f64) {
        self.with(move |r, _| r.clamp(x, y)).unwrap_or((x, y))
    }

    /// Latest status line.
    pub fn status(&self) -> Option<String> {
        self.shared.status.lock().ok().and_then(|s| s.clone())
    }

    /// Runs `f` on the input thread (asynchronously). Tests use it to simulate a stalled router.
    pub fn run_on_input_thread(&self, f: impl FnOnce() + Send + 'static) {
        self.remote.execute(move |_| f());
    }

    /// Window that receives hook queries (the Raw Input window).
    pub fn router_hwnd(&self) -> isize {
        self.remote.hwnd()
    }

    /// Stops routing and detaches the router (same as dropping the handle).
    pub fn stop(mut self) {
        self.detach();
    }

    fn detach(&mut self) {
        if self.detached {
            return;
        }
        self.detached = true;
        let id = self.id;
        let done = self
            .remote
            .call(Duration::from_secs(5), move |svc: &mut Service| {
                let ours = svc
                    .handler
                    .as_mut()
                    .and_then(|h| h.as_any_mut().downcast_mut::<engine::Router>())
                    .is_some_and(|r| r.id() == id);
                if ours {
                    svc.detach_handler();
                }
            });
        if done.is_none() {
            // Input thread gone or hung: at least restore the cursor and stop blocking the mouse.
            crate::llmouse::set_blocking(false, false);
            if crate::cursors::is_hidden() {
                crate::cursors::restore_system_cursor();
            }
        }
    }
}

impl Drop for RouterHandle {
    fn drop(&mut self) {
        self.detach();
    }
}

#[cfg(test)]
mod wheel_tests {
    use super::*;

    #[test]
    fn scroll_speed_scales_notches() {
        assert_eq!(scale_wheel(120, 1.0), 120);
        assert_eq!(scale_wheel(-120, 2.0), -240);
        assert_eq!(scale_wheel(120, 0.25), 30);
        assert_eq!(scale_wheel(120, 99.0), 600);
        assert_eq!(scale_wheel(120, f64::NAN), 120);
        assert_eq!(scale_wheel(30000, 5.0), i16::MAX);
        assert_ne!(scroll_key("u1"), "u1");
        assert_ne!(double_click_key("u1"), scroll_key("u1"));
    }

    #[test]
    fn posted_double_clicks_are_per_person() {
        let a = PostDown {
            at_ms: 1000,
            button: 0,
            target: 7,
            x: 10,
            y: 10,
        };
        let quick = PostDown { at_ms: 1300, ..a };
        assert!(is_double_click(&a, &quick, 500, (4, 4)));
        assert!(!is_double_click(
            &a,
            &PostDown { at_ms: 1600, ..a },
            500,
            (4, 4)
        ));
        assert!(!is_double_click(
            &a,
            &PostDown { button: 1, ..quick },
            500,
            (4, 4)
        ));
        assert!(!is_double_click(
            &a,
            &PostDown { target: 8, ..quick },
            500,
            (4, 4)
        ));
        assert!(!is_double_click(
            &a,
            &PostDown { x: 14, ..quick },
            500,
            (4, 4)
        ));
        assert!(is_double_click(
            &a,
            &PostDown { x: 12, ..quick },
            500,
            (4, 4)
        ));
        assert_eq!(double_click_ms(700.0), 700);
        assert!(double_click_ms(f64::NAN) >= 100);
    }
}
