//! The input host: owns ROUTER's `RawInputService` + `SharedDesktopRouter` on a dedicated thread,
//! handles the global emergency stop there (so it works even if the UI hangs), identifies devices,
//! dispatches per-person shortcuts and feeds the cursor overlays straight from router snapshots.
//!
//! Everything the UI needs is in [`Host`]; it is cheap to call from the UI thread because the
//! router's own methods are thread-safe and reads come from published copies.

use crate::logic::{chord_from_keys, Chord};
#[cfg(target_os = "macos")]
use keymate_macos::overlay::{Handle as OverlayHandle, OverlayHost};
use keymate_overlay::{CursorStyle, PointerFrame, Tool};
#[cfg(not(target_os = "macos"))]
use keymate_overlay::{Handle as OverlayHandle, OverlayHost};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DevKind {
    Mouse,
    Keyboard,
    Touchpad,
    Touchscreen,
    Stylus,
    Other,
}

impl DevKind {
    pub fn label(self) -> &'static str {
        match self {
            DevKind::Mouse => "Mouse",
            DevKind::Keyboard => "Keyboard",
            DevKind::Touchpad => "Touchpad",
            DevKind::Touchscreen => "Touch screen",
            DevKind::Stylus => "Pen",
            DevKind::Other => "Input device",
        }
    }
    pub fn pointing(self) -> bool {
        matches!(
            self,
            DevKind::Mouse | DevKind::Touchpad | DevKind::Touchscreen | DevKind::Stylus
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub kind: DevKind,
    pub connection: String,
    pub manufacturer: String,
    pub hardware_id: String,
    pub path: String,
    pub capabilities: String,
    pub connected: bool,
    pub last_activity_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentifyKind {
    Any,
    Pointer,
    Keyboard,
}

impl IdentifyKind {
    pub const ALL: [IdentifyKind; 3] = [
        IdentifyKind::Any,
        IdentifyKind::Pointer,
        IdentifyKind::Keyboard,
    ];
    pub fn label(self) -> &'static str {
        match self {
            IdentifyKind::Any => "Any device",
            IdentifyKind::Pointer => "Mouse or touchpad",
            IdentifyKind::Keyboard => "Keyboard",
        }
    }
}

/// Per-app keyboard delivery, mapped onto ROUTER's `KeyboardDelivery`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Auto,
    Posted,
    Coordinated,
    Native,
}

/// Everything the app decides about routing; the adapter maps it onto `RouterOptions`.
#[derive(Clone, Debug, PartialEq)]
pub struct RouteConfig {
    #[cfg(target_os = "macos")]
    pub primary_user: Option<String>,
    pub route_mouse: bool,
    pub route_keyboard: bool,
    pub hide_system_cursor: bool,
    pub background_clicks_during_drag: bool,
    pub hover_lease_ms: u32,
    pub pointer_only_users: Vec<String>,
    pub delivery_by_process: Vec<(String, Delivery)>,
    pub virtual_test_devices: bool,
    /// Keep one clipboard per person (router swaps it in before their paste).
    pub per_user_clipboard: bool,
    /// Optional window ownership is on: the router asks `ownership::may_use` before delivering.
    pub window_ownership: bool,
}

impl Default for RouteConfig {
    fn default() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            primary_user: None,
            route_mouse: true,
            route_keyboard: true,
            hide_system_cursor: true,
            background_clicks_during_drag: true,
            hover_lease_ms: 140,
            pointer_only_users: Vec::new(),
            delivery_by_process: Vec::new(),
            virtual_test_devices: false,
            per_user_clipboard: false,
            window_ownership: false,
        }
    }
}

/// What the UI shows about one person's clipboard (never its contents).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipSlot {
    pub user_id: String,
    pub formats: usize,
    pub bytes: usize,
    pub age_ms: u64,
    pub on_system_clipboard: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pointer {
    pub user_id: String,
    pub x: f64,
    pub y: f64,
    pub buttons: u32,
    pub holds_system_pointer: bool,
    /// Window receiving this person's keys (0 = none yet).
    pub keyboard_target: isize,
    pub target_title: String,
    pub last_activity_ms: u64,
}

/// Router counters shown on Diagnostics (a stable subset of ROUTER's `RouterStats`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub rows: Vec<(&'static str, String)>,
    pub mouse_routing: bool,
    pub keyboard_routing: bool,
    pub last_fail_open: Option<String>,
    pub background_clicks: u64,
    pub injected_mouse: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UiEvent {
    /// Ctrl+Alt+F11 or a fail-open: routing already stopped on the input thread.
    Emergency(String),
    DevicesChanged,
    Status(String),
    Identified {
        device: String,
        user: String,
    },
    Shortcut {
        user: String,
        action: String,
    },
    HotkeyUnavailable,
    /// A key from a person's keyboard while the Collaboration surface has local input.
    CollabKey {
        user: String,
        vk: u32,
        ch: Option<char>,
    },
}

/// How a person's pointer is drawn; owned by the UI, read by the input thread.
#[derive(Clone, Debug)]
pub struct PointerLook {
    pub style: Arc<CursorStyle>,
    pub visible: bool,
}

#[derive(Default)]
struct Counters {
    packets: AtomicU64,
    batches: AtomicU64,
    keyboard: AtomicU64,
    pointer: AtomicU64,
    unattributed: AtomicU64,
}

pub struct Shared {
    owners: RwLock<HashMap<String, Arc<str>>>,
    sensitivity: RwLock<HashMap<String, f64>>,
    looks: RwLock<HashMap<String, PointerLook>>,
    unassigned_look: RwLock<Option<PointerLook>>,
    shortcuts: RwLock<HashMap<String, Vec<(Chord, String)>>>,
    identify: Mutex<Option<(String, IdentifyKind)>>,
    held_keys: Mutex<HashMap<String, HashSet<u32>>>,
    /// Find my pointer: double-Ctrl detector, on/off, display names and pulses played.
    find_tap: Mutex<crate::findpointer::DoubleTap>,
    find_enabled: AtomicBool,
    names: RwLock<HashMap<String, String>>,
    locates: AtomicU64,
    hide_system_cursor: AtomicBool,
    sharing: AtomicBool,
    collab: AtomicBool,
    hotkey_ready: AtomicBool,
    input_running: AtomicBool,
    counters: Counters,
    overlay: Option<OverlayHandle>,
    events: Mutex<Sender<UiEvent>>,
    repaint: Mutex<Option<Box<dyn Fn() + Send>>>,
    backend: adapter::Backend,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn read<T>(m: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    m.read().unwrap_or_else(|p| p.into_inner())
}

fn write<T>(m: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    m.write().unwrap_or_else(|p| p.into_inner())
}

impl Shared {
    fn send(&self, e: UiEvent) {
        let _ = lock(&self.events).send(e);
        if let Some(r) = lock(&self.repaint).as_ref() {
            r();
        }
    }

    /// Routing stops here, on the input thread, before the UI hears about it.
    fn emergency(&self, reason: &str) {
        self.backend.stop_router();
        self.sharing.store(false, Ordering::SeqCst);
        crate::sdk::set_routing(false);
        crate::seats::on_emergency();
        if let Some(o) = &self.overlay {
            #[cfg(target_os = "macos")]
            let _ = o.set_presentation(None);
            #[cfg(not(target_os = "macos"))]
            o.set_presentation(None);
            o.hide_all();
        }
        adapter::restore_cursor();
        self.send(UiEvent::Emergency(reason.to_string()));
    }

    /// Builds overlay frames from the latest router snapshot (latest-value; never blocks).
    pub fn feed_overlays(&self) {
        if !self.sharing.load(Ordering::Relaxed) {
            return;
        }
        let sdk_on = crate::sdk::active();
        if self.overlay.is_none() && !sdk_on {
            return;
        }
        let snapshot = self.backend.snapshot();
        if sdk_on {
            let list: Vec<(String, f64, f64, isize)> = snapshot
                .iter()
                .map(|p| (p.user_id.clone(), p.x, p.y, p.keyboard_target))
                .collect();
            crate::sdk::publish_pointers(&list);
        }
        let Some(o) = &self.overlay else { return };
        let looks = read(&self.looks);
        let unassigned = read(&self.unassigned_look);
        let hide = self.hide_system_cursor.load(Ordering::Relaxed);
        let omit_remote_pointers = keymate_remote::host::omit_viewer_pointers();
        let frames = snapshot
            .into_iter()
            .filter_map(|p| {
                let seat_look = crate::seats::look_for(&p.user_id);
                if crate::seats::is_seat_user(&p.user_id) && seat_look.is_none() {
                    return None; // a seat that has left
                }
                let look = seat_look
                    .as_ref()
                    .or_else(|| looks.get(&p.user_id))
                    .or(unassigned.as_ref())?;
                let exclude_from_capture =
                    omit_remote_pointers && crate::seats::is_remote_user(&p.user_id);
                Some(PointerFrame {
                    exclude_from_capture,
                    visible: look.visible && (hide || !p.holds_system_pointer),
                    id: p.user_id,
                    x: p.x,
                    y: p.y,
                    buttons: p.buttons,
                    style: look.style.clone(),
                })
            })
            .collect();
        o.update(frames);
    }

    fn on_key(&self, device: &str, vk: u32, down: bool) {
        let mut held = lock(&self.held_keys);
        let set = held.entry(device.to_string()).or_default();
        if !down {
            set.remove(&vk);
            let others = !set.is_empty();
            drop(held);
            self.find_key(device, vk, false, false, others);
            return;
        }
        if !set.insert(vk) {
            let others = set.len() > 1;
            drop(held);
            self.find_key(device, vk, true, true, others);
            return; // auto-repeat
        }
        let others: Vec<u32> = set.iter().copied().filter(|&k| k != vk).collect();
        drop(held);
        self.find_key(device, vk, true, false, !others.is_empty());
        let Some(user) = read(&self.owners)
            .get(&device.to_ascii_uppercase())
            .cloned()
        else {
            return;
        };
        if self.collab.load(Ordering::Relaxed) {
            let ctrl_or_alt = others
                .iter()
                .any(|k| matches!(k, 0x11 | 0x12 | 0xA2..=0xA5));
            let shift = others.iter().any(|k| matches!(k, 0x10 | 0xA0 | 0xA1));
            let ch = if ctrl_or_alt {
                None
            } else {
                key_char(vk, shift)
            };
            self.send(UiEvent::CollabKey {
                user: user.to_string(),
                vk,
                ch,
            });
        }
        let Some(chord) = chord_from_keys(vk, &others) else {
            return;
        };
        let action = read(&self.shortcuts)
            .get(user.as_ref())
            .and_then(|v| v.iter().find(|(c, _)| *c == chord).map(|(_, a)| a.clone()));
        if let Some(action) = action {
            self.send(UiEvent::Shortcut {
                user: user.to_string(),
                action,
            });
        }
    }

    fn owner(&self, device: &str) -> Option<Arc<str>> {
        read(&self.owners)
            .get(&device.to_ascii_uppercase())
            .cloned()
    }

    /// Feeds the find-my-pointer detector; a double Ctrl tap pulses that person's pointer.
    fn find_key(&self, device: &str, vk: u32, down: bool, repeat: bool, others: bool) {
        if !self.find_enabled.load(Ordering::Relaxed) {
            return;
        }
        let Some(user) = self.owner(device) else {
            return;
        };
        let fire = lock(&self.find_tap).key(&user, vk, down, repeat, others, Instant::now());
        if fire {
            self.locate(&user);
        }
    }

    /// A mouse button cancels a double tap in progress (Ctrl+click is not a tap).
    fn find_button(&self, device: &str) {
        if let Some(user) = self.owner(device) {
            lock(&self.find_tap).cancel(&user);
        }
    }

    /// Pulses one person's pointer. Only drawn while sharing, when overlays are running.
    fn locate(&self, user: &str) {
        self.locates.fetch_add(1, Ordering::Relaxed);
        if !self.sharing.load(Ordering::Relaxed) {
            return;
        }
        if let Some(o) = &self.overlay {
            let name = read(&self.names).get(user).cloned().unwrap_or_default();
            o.locate(user, &name);
        }
    }

    /// Identify mode: the first matching activity assigns the device. Typed keys are not kept.
    fn identify(&self, device: &str, kind: DevKind, significant: bool) -> bool {
        let mut g = lock(&self.identify);
        let Some((user, want)) = g.clone() else {
            return false;
        };
        let matches = match want {
            IdentifyKind::Any => true,
            IdentifyKind::Pointer => kind.pointing(),
            IdentifyKind::Keyboard => kind == DevKind::Keyboard,
        };
        if !matches || !significant || device == adapter::UNATTRIBUTED {
            return true;
        }
        *g = None;
        drop(g);
        self.send(UiEvent::Identified {
            device: device.to_string(),
            user,
        });
        true
    }
}

/// Character a key produces with the current keyboard layout (dead keys are ignored).
#[cfg(windows)]
fn key_char(vk: u32, shift: bool) -> Option<char> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MapVirtualKeyW, ToUnicode, MAPVK_VK_TO_VSC,
    };
    let mut state = [0u8; 256];
    if shift {
        state[0x10] = 0x80;
    }
    let mut buf = [0u16; 8];
    // SAFETY: valid 256-byte key state and output buffer; flag 4 keeps the kernel dead-key state intact.
    let n = unsafe {
        let sc = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
        ToUnicode(
            vk,
            sc,
            state.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as i32,
            4,
        )
    };
    if n != 1 {
        return None;
    }
    char::from_u32(buf[0] as u32).filter(|c| !c.is_control())
}

/// Character a key produces on a US layout (used only to label identify prompts).
#[cfg(not(windows))]
fn key_char(vk: u32, shift: bool) -> Option<char> {
    const SHIFTED_DIGITS: &[u8; 10] = b")!@#$%^&*(";
    let pair = |plain: char, shifted: char| Some(if shift { shifted } else { plain });
    match vk {
        0x41..=0x5A => {
            let c = vk as u8 as char;
            Some(if shift { c } else { c.to_ascii_lowercase() })
        }
        0x30..=0x39 if shift => Some(SHIFTED_DIGITS[(vk - 0x30) as usize] as char),
        0x30..=0x39 => Some(vk as u8 as char),
        0x20 => Some(' '),
        0xBA => pair(';', ':'),
        0xBB => pair('=', '+'),
        0xBC => pair(',', '<'),
        0xBD => pair('-', '_'),
        0xBE => pair('.', '>'),
        0xBF => pair('/', '?'),
        0xC0 => pair('`', '~'),
        0xDB => pair('[', '{'),
        0xDC => pair('\\', '|'),
        0xDD => pair(']', '}'),
        0xDE => pair('\'', '"'),
        _ => None,
    }
}

/// Handle used by the UI.
#[derive(Clone)]
pub struct Host {
    shared: Arc<Shared>,
}

pub struct HostStart {
    pub host: Host,
    pub events: Receiver<UiEvent>,
    pub problems: Vec<String>,
}

impl Host {
    pub fn start(with_overlays: bool) -> HostStart {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut problems = Vec::new();
        #[cfg(target_os = "macos")]
        dev!(
            "perm",
            "at launch: {}",
            if keymate_macos::permissions::sharing_ready() {
                "Accessibility and Input Monitoring allowed".to_string()
            } else {
                keymate_macos::permissions::missing_summary()
            }
        );
        let overlay = if with_overlays {
            match OverlayHost::start() {
                Ok(h) => Some(h),
                Err(e) => {
                    problems.push(format!("Pointer overlays are unavailable: {e}"));
                    None
                }
            }
        } else {
            None
        };
        let shared = Arc::new(Shared {
            owners: RwLock::default(),
            sensitivity: RwLock::default(),
            looks: RwLock::default(),
            unassigned_look: RwLock::default(),
            shortcuts: RwLock::default(),
            identify: Mutex::default(),
            held_keys: Mutex::default(),
            find_tap: Mutex::default(),
            find_enabled: AtomicBool::new(true),
            names: RwLock::default(),
            locates: AtomicU64::new(0),
            hide_system_cursor: AtomicBool::new(true),
            sharing: AtomicBool::new(false),
            collab: AtomicBool::new(false),
            hotkey_ready: AtomicBool::new(false),
            input_running: AtomicBool::new(false),
            counters: Counters::default(),
            overlay,
            events: Mutex::new(tx),
            repaint: Mutex::new(None),
            #[allow(clippy::default_constructed_unit_structs)]
            backend: adapter::Backend::default(),
        });
        if let Err(e) = adapter::start_input_thread(shared.clone()) {
            problems.push(e);
        }
        let _ = GLOBAL.set(Arc::downgrade(&shared));
        HostStart {
            host: Host { shared },
            events: rx,
            problems,
        }
    }

    pub fn set_repaint(&self, f: impl Fn() + Send + 'static) {
        *lock(&self.shared.repaint) = Some(Box::new(f));
    }

    /// Starts the input service again if it failed at launch (macOS: after Input Monitoring is allowed).
    #[cfg(target_os = "macos")]
    pub fn retry_input(&self) -> Result<(), String> {
        if self.input_running() {
            return Ok(());
        }
        adapter::start_input_thread(self.shared.clone())
    }

    pub fn input_running(&self) -> bool {
        self.shared.input_running.load(Ordering::SeqCst)
    }
    pub fn hotkey_ready(&self) -> bool {
        self.shared.hotkey_ready.load(Ordering::SeqCst)
    }
    pub fn router_available(&self) -> bool {
        adapter::ROUTER_AVAILABLE
    }
    pub fn sharing(&self) -> bool {
        self.shared.sharing.load(Ordering::SeqCst)
    }
    pub fn devices(&self) -> Vec<DeviceInfo> {
        self.shared.backend.devices()
    }
    pub fn refresh_devices(&self) {
        self.shared.backend.refresh_devices();
    }
    /// Collaboration surface: local keyboards stop typing into Windows and come to the app instead.
    pub fn set_collaboration(&self, on: bool) {
        self.shared.collab.store(on, Ordering::SeqCst);
        self.shared.backend.set_suppress_local(on);
    }

    /// Replaces the device→person and person→speed maps (live; the router re-reads them).
    pub fn set_maps(&self, owners: HashMap<String, String>, sensitivity: HashMap<String, f64>) {
        *write(&self.shared.owners) = owners
            .into_iter()
            .map(|(d, u)| (d.to_ascii_uppercase(), Arc::<str>::from(u)))
            .collect();
        *write(&self.shared.sensitivity) = sensitivity;
        self.shared.backend.refresh_owners();
    }

    pub fn set_looks(
        &self,
        looks: HashMap<String, PointerLook>,
        unassigned: Option<PointerLook>,
        hide_system_cursor: bool,
    ) {
        *write(&self.shared.looks) = looks;
        *write(&self.shared.unassigned_look) = unassigned;
        self.shared
            .hide_system_cursor
            .store(hide_system_cursor, Ordering::Relaxed);
        self.shared.feed_overlays();
    }

    pub fn set_shortcuts(&self, map: HashMap<String, Vec<(Chord, String)>>) {
        *write(&self.shared.shortcuts) = map;
    }

    /// Turns the double-Ctrl gesture on or off and sets the names shown by the pulse.
    pub fn set_find_pointer(&self, double_ctrl: bool, names: HashMap<String, String>) {
        self.shared
            .find_enabled
            .store(double_ctrl, Ordering::Relaxed);
        *write(&self.shared.names) = names;
    }

    /// Pulses one person's pointer (Find buttons, shortcut action, SDK).
    pub fn locate(&self, user: &str) {
        self.shared.locate(user);
    }

    /// Pulses everyone's pointer.
    pub fn locate_all(&self) {
        let users: Vec<String> = self
            .shared
            .backend
            .snapshot()
            .into_iter()
            .map(|p| p.user_id)
            .collect();
        for u in users {
            self.shared.locate(&u);
        }
    }

    /// Pulses requested so far (gesture, buttons and shortcut), for the self-test and diagnostics.
    #[cfg_attr(not(windows), allow(dead_code))] // used by the Windows self-tests
    pub fn locate_count(&self) -> u64 {
        self.shared.locates.load(Ordering::Relaxed)
    }

    pub fn identify(&self, target: Option<(String, IdentifyKind)>) {
        *lock(&self.shared.identify) = target;
    }
    pub fn identifying(&self) -> Option<(String, IdentifyKind)> {
        lock(&self.shared.identify).clone()
    }

    pub fn start_routing(&self, cfg: &RouteConfig) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        if !keymate_macos::permissions::sharing_ready() {
            return Err(keymate_macos::permissions::missing_summary());
        }
        let s = &self.shared;
        let owners = s.clone();
        let speeds = s.clone();
        s.backend.start_router(
            cfg,
            Arc::new(move |d: &str| {
                read(&owners.owners)
                    .get(&d.to_ascii_uppercase())
                    .cloned()
                    .or_else(|| crate::seats::owner_of(d))
            }),
            Arc::new(move |u: &str| read(&speeds.sensitivity).get(u).copied().unwrap_or(1.0)),
        )?;
        s.hide_system_cursor
            .store(cfg.hide_system_cursor, Ordering::Relaxed);
        s.sharing.store(true, Ordering::SeqCst);
        crate::sdk::set_routing(true);
        s.feed_overlays();
        Ok(())
    }

    pub fn configure(&self, cfg: &RouteConfig) {
        self.shared
            .hide_system_cursor
            .store(cfg.hide_system_cursor, Ordering::Relaxed);
        self.shared.backend.configure(cfg);
    }

    pub fn stop_routing(&self) {
        self.shared.backend.stop_router();
        self.shared.sharing.store(false, Ordering::SeqCst);
        crate::sdk::set_routing(false);
        lock(&self.shared.held_keys).clear();
        if let Some(o) = &self.shared.overlay {
            o.hide_all();
        }
    }

    pub fn snapshot(&self) -> Vec<Pointer> {
        self.shared.backend.snapshot()
    }
    pub fn stats(&self) -> Option<Stats> {
        self.shared.backend.stats()
    }
    pub fn place_user(&self, user: &str, x: f64, y: f64) {
        self.shared.backend.place_user(user, x, y);
        self.shared.feed_overlays();
    }
    pub fn set_user_bounds(&self, user: &str, r: Option<crate::config::RectD>) {
        self.shared.backend.set_user_bounds(user, r);
    }
    pub fn release_user(&self, user: &str) {
        self.shared.backend.release_user(user);
    }
    /// Makes `hwnd` the keyboard target of `user` (external seats).
    pub fn set_keyboard_target(&self, user: &str, hwnd: isize) {
        self.shared.backend.set_keyboard_target(user, hwnd);
    }
    /// True while the Collaboration page captures every keyboard (keys then go to the shared note).
    pub fn collab_active(&self) -> bool {
        self.shared.collab.load(Ordering::Relaxed)
    }
    /// True when a seat's keys belong in the shared note: the Collaboration page is open and KeyMate is in front.
    /// A seat typing into another app (KeyMate behind it) keeps its keys there.
    pub fn collab_takes_seat_keys(&self) -> bool {
        self.collab_active() && crate::platform::self_is_foreground()
    }
    /// Sends a seat's key to the shared note (seat keys never pass the physical-device observer).
    pub fn collab_key(&self, user: &str, vk: u32, shift: bool, ctrl_or_alt: bool) {
        let ch = if ctrl_or_alt {
            None
        } else {
            key_char(vk, shift)
        };
        self.shared.send(UiEvent::CollabKey {
            user: user.to_string(),
            vk,
            ch,
        });
    }
    /// Sends a seat's text to the shared note, one character at a time.
    pub fn collab_text(&self, user: &str, text: &str) {
        for c in text.chars() {
            let (vk, ch) = match c {
                '\n' | '\r' => (0x0D, None),
                '\t' => (0x09, None),
                c => (0, Some(c)),
            };
            self.shared.send(UiEvent::CollabKey {
                user: user.to_string(),
                vk,
                ch,
            });
        }
    }
    /// Types seat text into `user`'s background keyboard target directly (Windows); false = type key strokes.
    /// The window typing for `user` must bring forward first (coordinated delivery), or 0 (Windows only).
    pub fn coordinated_text_top(&self, user: &str) -> isize {
        self.shared.backend.coordinated_text_top(user)
    }
    pub fn type_background(&self, user: &str, text: &str) -> bool {
        self.shared.backend.type_background(user, text)
    }
    /// Posts text to `user`'s keyboard target (characters the layout cannot type); false without a target.
    pub fn post_text(&self, user: &str, text: &str) -> bool {
        self.shared.backend.post_text(user, text)
    }
    /// Per-person clipboards while sharing with a per-person clipboard mode (empty otherwise).
    pub fn clipboard_slots(&self) -> Vec<ClipSlot> {
        self.shared.backend.clipboard_slots()
    }
    /// Gives `to` a copy of `from`'s clipboard; false if `from` has none.
    pub fn clipboard_transfer(&self, from: &str, to: &str) -> bool {
        self.shared.backend.clipboard_transfer(from, to)
    }

    pub fn set_presentation(&self, tool: Option<Tool>) {
        if let Some(o) = &self.shared.overlay {
            #[cfg(not(target_os = "macos"))]
            o.set_presentation(tool);
            #[cfg(target_os = "macos")]
            if let Err(e) = o.set_presentation(tool) {
                self.shared.send(UiEvent::Status(e.to_string()));
            }
        }
    }
    pub fn clear_ink(&self) {
        if let Some(o) = &self.shared.overlay {
            #[cfg(not(target_os = "macos"))]
            o.clear_ink();
            #[cfg(target_os = "macos")]
            if let Err(e) = o.clear_ink() {
                self.shared.send(UiEvent::Status(e.to_string()));
            }
        }
    }
    pub fn overlay_stats(&self) -> Option<keymate_overlay::OverlayStats> {
        self.shared.overlay.as_ref().map(|o| o.stats())
    }

    #[cfg(target_os = "macos")]
    pub fn pump_overlay(&self) {
        if let Some(overlay) = &self.shared.overlay {
            overlay.pump();
        }
    }

    /// (packets, batches, keyboard, pointer, unattributed, dropped)
    pub fn counters(&self) -> [u64; 6] {
        let c = &self.shared.counters;
        [
            c.packets.load(Ordering::Relaxed),
            c.batches.load(Ordering::Relaxed),
            c.keyboard.load(Ordering::Relaxed),
            c.pointer.load(Ordering::Relaxed),
            c.unattributed.load(Ordering::Relaxed),
            self.shared.backend.dropped(),
        ]
    }

    /// Emergency restore requested from the UI or tray (same path as the hotkey).
    pub fn emergency(&self, reason: &str) {
        self.shared.emergency(reason);
    }

    /// Text for the Settings page: whether KeyMate-aware apps can connect.
    pub fn sdk_status(&self, enabled: bool) -> String {
        crate::sdk::status(enabled)
    }

    /// Last-resort cleanup used on exit and from the panic hook.
    pub fn shutdown(&self) {
        self.stop_routing();
        adapter::restore_cursor();
    }
}

static GLOBAL: std::sync::OnceLock<std::sync::Weak<Shared>> = std::sync::OnceLock::new();

/// Stops routing and restores the Windows pointer from anywhere (panic hook, exit path).
pub fn emergency_restore() {
    match GLOBAL.get().and_then(|w| w.upgrade()) {
        Some(s) => {
            s.backend.stop_router();
            s.sharing.store(false, Ordering::SeqCst);
            crate::sdk::set_routing(false);
            if let Some(o) = &s.overlay {
                o.hide_all();
            }
            adapter::restore_cursor();
        }
        None => adapter::restore_cursor(),
    }
}

// =====================================================================================
// Backend adapters. `router` maps onto keymate-win32 (ROUTER); without it the host still
// owns the emergency hotkey but reports that routing is unavailable.
// =====================================================================================

#[cfg(feature = "router")]
mod adapter {
    use super::*;
    use crate::os as kw;

    pub const ROUTER_AVAILABLE: bool = true;
    pub const UNATTRIBUTED: &str = kw::UNATTRIBUTED_POINTER_ID;

    /// Forwards a routed batch to KeyMate-aware apps (only assigned devices; owner from the live map).
    fn publish_sdk(shared: &Shared, batch: &[kw::RawPacket]) {
        let packets: Vec<crate::sdk::Packet<'_>> = batch
            .iter()
            .filter_map(|p| match p.payload {
                kw::RawPayload::Keyboard {
                    vkey,
                    make_code,
                    flags,
                    ..
                } => Some(crate::sdk::Packet::Key(
                    &p.device_id,
                    vkey,
                    make_code,
                    flags & 1 != 0,
                    flags & 2 != 0,
                )),
                kw::RawPayload::Mouse {
                    button_flags,
                    button_data,
                    ..
                } if button_flags != 0 => Some(crate::sdk::Packet::Mouse(
                    &p.device_id,
                    button_flags,
                    button_data,
                )),
                _ => None,
            })
            .collect();
        if packets.is_empty() {
            return;
        }
        let owners = read(&shared.owners);
        crate::sdk::publish_packets(&packets, |d| {
            owners.get(&d.to_ascii_uppercase()).map(|u| u.to_string())
        });
    }

    #[derive(Default)]
    pub struct Backend {
        service: Mutex<Option<Arc<kw::RawInputService>>>,
        router: Mutex<Option<kw::router::RouterHandle>>,
    }

    fn kind(k: kw::DeviceKind) -> DevKind {
        match k {
            kw::DeviceKind::Mouse => DevKind::Mouse,
            kw::DeviceKind::Keyboard => DevKind::Keyboard,
            kw::DeviceKind::Touchpad => DevKind::Touchpad,
            kw::DeviceKind::Touchscreen => DevKind::Touchscreen,
            kw::DeviceKind::Stylus | kw::DeviceKind::Digitizer => DevKind::Stylus,
            _ => DevKind::Other,
        }
    }

    fn options(cfg: &RouteConfig) -> kw::router::RouterOptions {
        let mut o = kw::router::RouterOptions {
            route_mouse: cfg.route_mouse,
            route_keyboard: cfg.route_keyboard,
            hide_system_cursor: cfg.hide_system_cursor,
            background_clicks_during_drag: cfg.background_clicks_during_drag,
            hover_lease_ms: cfg.hover_lease_ms.clamp(40, 1000),
            virtual_test_devices: cfg.virtual_test_devices,
            per_user_clipboard: cfg.per_user_clipboard,
            claimed_window: Some(Arc::new(crate::sdk::is_claimed)),
            window_access: cfg
                .window_ownership
                .then(|| Arc::new(crate::ownership::may_use) as kw::router::WindowAccess),
            pointer_only_users: cfg
                .pointer_only_users
                .iter()
                .map(|u| Arc::<str>::from(u.as_str()))
                .collect(),
            ..Default::default()
        };
        for (p, d) in &cfg.delivery_by_process {
            let d = match d {
                Delivery::Auto => kw::router::KeyboardDelivery::Auto,
                Delivery::Posted => kw::router::KeyboardDelivery::Posted,
                Delivery::Coordinated => kw::router::KeyboardDelivery::Coordinated,
                Delivery::Native => kw::router::KeyboardDelivery::Native,
            };
            o.keyboard_delivery_by_process.insert(p.clone(), d);
        }
        o
    }

    impl Backend {
        fn service(&self) -> Option<Arc<kw::RawInputService>> {
            lock(&self.service).clone()
        }
        pub fn devices(&self) -> Vec<DeviceInfo> {
            let Some(s) = self.service() else {
                return Vec::new();
            };
            s.devices()
                .into_iter()
                .map(|d| DeviceInfo {
                    id: d.id.to_string(),
                    name: d.name,
                    kind: kind(d.kind),
                    connection: d.connection,
                    manufacturer: d.manufacturer,
                    hardware_id: d.hardware_id,
                    path: d.device_path,
                    capabilities: d.capabilities,
                    connected: d.connected,
                    last_activity_ms: d.last_activity_ms,
                })
                .collect()
        }
        pub fn refresh_devices(&self) {
            if let Some(s) = self.service() {
                s.refresh_devices();
            }
        }
        pub fn set_suppress_local(&self, on: bool) {
            if let Some(s) = self.service() {
                s.set_suppress_local(on);
            }
        }
        pub fn dropped(&self) -> u64 {
            self.service().map(|s| s.dropped_packets()).unwrap_or(0)
        }
        pub fn start_router(
            &self,
            cfg: &RouteConfig,
            owner_of: kw::router::OwnerOf,
            sensitivity_of: kw::router::SensitivityOf,
        ) -> Result<(), String> {
            let Some(s) = self.service() else {
                return Err("The input service is not running.".into());
            };
            let mut g = lock(&self.router);
            if let Some(r) = g.as_ref() {
                r.configure(options(cfg));
                #[cfg(target_os = "macos")]
                if let Some(primary) = &cfg.primary_user {
                    r.set_primary_user(primary);
                }
                return Ok(());
            }
            let r =
                kw::router::SharedDesktopRouter::start(&s, options(cfg), owner_of, sensitivity_of)
                    .map_err(|e| format!("Routing could not start: {e}"))?;
            #[cfg(target_os = "macos")]
            if let Some(primary) = &cfg.primary_user {
                r.set_primary_user(primary);
            }
            *g = Some(r);
            Ok(())
        }
        pub fn configure(&self, cfg: &RouteConfig) {
            if let Some(r) = lock(&self.router).as_ref() {
                r.configure(options(cfg));
                #[cfg(target_os = "macos")]
                if let Some(primary) = &cfg.primary_user {
                    r.set_primary_user(primary);
                }
            }
        }
        pub fn stop_router(&self) {
            let r = lock(&self.router).take();
            if let Some(r) = r {
                r.stop();
            }
        }
        pub fn refresh_owners(&self) {
            if let Some(r) = lock(&self.router).as_ref() {
                r.refresh_owners();
            }
        }
        pub fn snapshot(&self) -> Vec<Pointer> {
            let g = lock(&self.router);
            let Some(r) = g.as_ref() else {
                return Vec::new();
            };
            r.snapshot()
                .into_iter()
                .map(|p| Pointer {
                    user_id: p.user_id.to_string(),
                    x: p.x,
                    y: p.y,
                    buttons: p.buttons,
                    holds_system_pointer: p.holds_system_pointer,
                    keyboard_target: p.keyboard_target,
                    target_title: p.target_title.to_string(),
                    last_activity_ms: p.last_activity_ms,
                })
                .collect()
        }
        pub fn stats(&self) -> Option<Stats> {
            let g = lock(&self.router);
            let s = g.as_ref()?.stats();
            let rows = vec![
                ("Mouse events", s.mouse_events.to_string()),
                ("Blocked mouse input", s.blocked_mouse.to_string()),
                ("Injected mouse input", s.injected_mouse.to_string()),
                ("Background clicks", s.background_clicks.to_string()),
                (
                    "Coalesced pointer moves",
                    s.coalesced_pointer_moves.to_string(),
                ),
                ("System pointer moves", s.system_pointer_moves.to_string()),
                (
                    "Mouse latency avg / p99",
                    format!("{} / {} µs", s.mouse_avg_us, s.mouse_p99_us),
                ),
                ("Keys queried", s.key_queries.to_string()),
                (
                    "Keys native / posted / coordinated",
                    format!(
                        "{} / {} / {}",
                        s.keys_native, s.keys_posted, s.keys_coordinated
                    ),
                ),
                (
                    "Keyboard decision avg / p99",
                    format!("{} / {} µs", s.decide_avg_us, s.decide_p99_us),
                ),
                (
                    "Hook round trip avg / max",
                    format!("{} / {} µs", s.hook_rtt_avg_us, s.hook_rtt_max_us),
                ),
                ("Hook timeouts", s.hook_timeouts.to_string()),
                (
                    "32-bit applications",
                    if s.hook32 {
                        "Covered".to_string()
                    } else {
                        "Not covered".to_string()
                    },
                ),
                (
                    if cfg!(target_os = "macos") {
                        "Post failures"
                    } else {
                        "Post failures (elevated windows)"
                    },
                    s.post_failures.to_string(),
                ),
                (
                    "Refused by window ownership (clicks / keys)",
                    format!("{} / {}", s.mouse_denied, s.keys_denied),
                ),
                (
                    "Router thread CPU",
                    format!("{} ms", s.router_thread_cpu_ms),
                ),
                ("Pastes held for clipboard swap", s.paste_waits.to_string()),
            ];
            Some(Stats {
                rows,
                mouse_routing: s.mouse_routing,
                keyboard_routing: s.keyboard_routing,
                last_fail_open: s.last_fail_open.clone(),
                background_clicks: s.background_clicks,
                injected_mouse: s.injected_mouse,
            })
        }
        pub fn clipboard_slots(&self) -> Vec<ClipSlot> {
            let Some(b) = lock(&self.router).as_ref().and_then(|r| r.clipboard()) else {
                return Vec::new();
            };
            b.slots()
                .into_iter()
                .map(|s| ClipSlot {
                    user_id: s.user_id.to_string(),
                    formats: s.formats,
                    bytes: s.bytes,
                    age_ms: s.age_ms,
                    on_system_clipboard: s.on_system_clipboard,
                })
                .collect()
        }
        pub fn clipboard_transfer(&self, from: &str, to: &str) -> bool {
            lock(&self.router)
                .as_ref()
                .and_then(|r| r.clipboard())
                .is_some_and(|b| b.transfer(from, &Arc::from(to)))
        }
        pub fn place_user(&self, user: &str, x: f64, y: f64) {
            if let Some(r) = lock(&self.router).as_ref() {
                r.place_user(user, x, y);
            }
        }
        pub fn set_user_bounds(&self, user: &str, b: Option<crate::config::RectD>) {
            if let Some(r) = lock(&self.router).as_ref() {
                r.set_user_bounds(
                    user,
                    b.map(|b| kw::desktop::RectI {
                        left: b.x as i32,
                        top: b.y as i32,
                        right: (b.x + b.width) as i32,
                        bottom: (b.y + b.height) as i32,
                    }),
                );
            }
        }
        pub fn release_user(&self, user: &str) {
            if let Some(r) = lock(&self.router).as_ref() {
                r.release_user(user);
            }
        }
        pub fn set_keyboard_target(&self, user: &str, hwnd: isize) {
            if let Some(r) = lock(&self.router).as_ref() {
                r.set_keyboard_target(user, hwnd);
            }
        }
        pub fn post_text(&self, user: &str, text: &str) -> bool {
            lock(&self.router)
                .as_ref()
                .is_some_and(|r| r.post_text(user, text))
        }
        pub fn coordinated_text_top(&self, user: &str) -> isize {
            lock(&self.router)
                .as_ref()
                .map_or(0, |r| r.coordinated_text_top(user))
        }
        pub fn type_background(&self, user: &str, text: &str) -> bool {
            lock(&self.router)
                .as_ref()
                .is_some_and(|r| r.type_background(user, text))
        }
    }

    pub fn restore_cursor() {
        kw::cursors::restore_system_cursor();
    }

    pub fn start_input_thread(shared: Arc<Shared>) -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<kw::ServiceEvent>(64);
        let service = kw::RawInputService::start(tx)
            .map_err(|e| format!("The input service could not start: {e}"))?;
        *lock(&shared.backend.service) = Some(Arc::new(service));
        shared.input_running.store(true, Ordering::SeqCst);
        shared.hotkey_ready.store(true, Ordering::SeqCst);
        std::thread::Builder::new()
            .name("keymate-input-host".into())
            .spawn(move || {
                loop {
                    // macOS: remote and agent seats feed the router directly (no packet event here), so refresh
                    // the pointer overlays on a short timer as well, or their pointers never appear.
                    #[cfg(target_os = "macos")]
                    let ev = match rx.recv_timeout(std::time::Duration::from_millis(33)) {
                        Ok(ev) => ev,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            shared.feed_overlays();
                            continue;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    #[cfg(not(target_os = "macos"))]
                    let Ok(ev) = rx.recv() else {
                        break;
                    };
                    match ev {
                        kw::ServiceEvent::EmergencyStop => {
                            shared.emergency("Emergency stop. Ordinary system input is restored.")
                        }
                        kw::ServiceEvent::DevicesChanged => shared.send(UiEvent::DevicesChanged),
                        kw::ServiceEvent::Status(s) => {
                            if s.to_ascii_lowercase().contains("hotkey") {
                                shared.hotkey_ready.store(false, Ordering::SeqCst);
                                shared.send(UiEvent::HotkeyUnavailable);
                            } else {
                                shared.send(UiEvent::Status(s));
                            }
                        }
                        kw::ServiceEvent::Packets(batch) => {
                            let c = &shared.counters;
                            c.batches.fetch_add(1, Ordering::Relaxed);
                            c.packets.fetch_add(batch.len() as u64, Ordering::Relaxed);
                            let watching = lock(&shared.identify).is_some();
                            if crate::sdk::active() && shared.sharing.load(Ordering::Relaxed) {
                                publish_sdk(&shared, &batch);
                            }
                            for p in &batch {
                                let k = kind(p.kind);
                                if &*p.device_id == UNATTRIBUTED {
                                    c.unattributed.fetch_add(1, Ordering::Relaxed);
                                }
                                match p.payload {
                                    kw::RawPayload::Keyboard { vkey, flags, .. } => {
                                        c.keyboard.fetch_add(1, Ordering::Relaxed);
                                        let down = flags & 1 == 0;
                                        if watching
                                            && shared.identify(
                                                &p.device_id,
                                                DevKind::Keyboard,
                                                down,
                                            )
                                        {
                                            continue;
                                        }
                                        shared.on_key(&p.device_id, vkey as u32, down);
                                    }
                                    kw::RawPayload::Mouse {
                                        flags,
                                        button_flags,
                                        dx,
                                        dy,
                                        ..
                                    } => {
                                        c.pointer.fetch_add(1, Ordering::Relaxed);
                                        if button_flags & 0x3FF != 0 {
                                            shared.find_button(&p.device_id);
                                        }
                                        if watching {
                                            let significant = button_flags != 0
                                                || dx.unsigned_abs() + dy.unsigned_abs() > 2
                                                || flags & 1 != 0;
                                            shared.identify(&p.device_id, k, significant);
                                        }
                                    }
                                    kw::RawPayload::Hid { .. } => {}
                                }
                            }
                            shared.feed_overlays();
                        }
                    }
                }
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

#[cfg(not(feature = "router"))]
mod adapter {
    use super::*;
    #[cfg(windows)]
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, VK_F11,
    };
    #[cfg(windows)]
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

    pub const ROUTER_AVAILABLE: bool = false;
    pub const UNATTRIBUTED: &str = "BUILTIN-HANDLELESS-POINTER";
    const UNAVAILABLE: &str = "This build of KeyMate does not include the input router.";

    #[derive(Default)]
    pub struct Backend;

    impl Backend {
        pub fn devices(&self) -> Vec<DeviceInfo> {
            Vec::new()
        }
        pub fn refresh_devices(&self) {}
        pub fn set_suppress_local(&self, _on: bool) {}
        pub fn dropped(&self) -> u64 {
            0
        }
        #[allow(clippy::type_complexity)]
        pub fn start_router(
            &self,
            _cfg: &RouteConfig,
            _o: Arc<dyn Fn(&str) -> Option<Arc<str>> + Send + Sync>,
            _s: Arc<dyn Fn(&str) -> f64 + Send + Sync>,
        ) -> Result<(), String> {
            Err(UNAVAILABLE.into())
        }
        pub fn configure(&self, _cfg: &RouteConfig) {}
        pub fn stop_router(&self) {}
        pub fn refresh_owners(&self) {}
        pub fn snapshot(&self) -> Vec<Pointer> {
            Vec::new()
        }
        pub fn stats(&self) -> Option<Stats> {
            None
        }
        pub fn place_user(&self, _u: &str, _x: f64, _y: f64) {}
        pub fn set_user_bounds(&self, _u: &str, _b: Option<crate::config::RectD>) {}
        pub fn release_user(&self, _u: &str) {}
        pub fn set_keyboard_target(&self, _u: &str, _h: isize) {}
        pub fn coordinated_text_top(&self, _u: &str) -> isize {
            0
        }
        pub fn type_background(&self, _u: &str, _t: &str) -> bool {
            false
        }
        pub fn post_text(&self, _u: &str, _t: &str) -> bool {
            false
        }
        pub fn clipboard_slots(&self) -> Vec<ClipSlot> {
            Vec::new()
        }
        pub fn clipboard_transfer(&self, _f: &str, _t: &str) -> bool {
            false
        }
    }

    pub fn restore_cursor() {
        crate::platform::restore_cursor_if_marker();
    }

    /// Without the router the host thread still owns Ctrl+Alt+F11 so emergency restore works.
    #[cfg(windows)]
    pub fn start_input_thread(shared: Arc<Shared>) -> Result<(), String> {
        std::thread::Builder::new()
            .name("keymate-input-host".into())
            .spawn(move || {
                // SAFETY: thread-level hotkey (null HWND) posts WM_HOTKEY to this thread's queue.
                let ok = unsafe {
                    RegisterHotKey(
                        std::ptr::null_mut(),
                        0x4B4D,
                        MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                        VK_F11 as u32,
                    )
                } != 0;
                shared.hotkey_ready.store(ok, Ordering::SeqCst);
                if !ok {
                    shared.send(UiEvent::HotkeyUnavailable);
                    return;
                }
                // SAFETY: standard blocking message loop for this thread.
                unsafe {
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                        if msg.message == WM_HOTKEY {
                            shared.emergency(&format!(
                                "Emergency stop ({}). Normal {} input is restored.",
                                crate::platform_text::emergency_combo(),
                                crate::platform_text::os_name()
                            ));
                        }
                    }
                }
            })
            .map(|_| ())
            .map_err(|e| e.to_string())?;
        Err(UNAVAILABLE.into())
    }

    #[cfg(not(windows))]
    pub fn start_input_thread(_shared: Arc<Shared>) -> Result<(), String> {
        Err(UNAVAILABLE.into())
    }
}
