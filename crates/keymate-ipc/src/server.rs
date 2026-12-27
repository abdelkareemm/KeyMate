//! App-side SDK server (`SdkServer.cs`): accepts KeyMate-aware apps on the per-session pipe and forwards each user's
//! pointer, buttons, wheel and keys to the app whose window is under that user's pointer or keyboard target.
//!
//! Security model (identical to C#): the pipe ACL allows only the current user and denies network logons; the client
//! identity is the OS-reported pipe client PID (the PID in `hello` is informational); clients from another Windows
//! session are refused; an [`SdkServerOptions::authorize`] hook can refuse apps; at most [`MAX_CLIENTS`] apps; an app
//! that stops reading is disconnected after [`QUEUE_LIMIT`] queued frames. Status lines never contain key content.
use crate::pipe::{self, Event, Listener, Pipe};
use crate::protocol::{
    self, normalize_virtual_key, Button, ButtonEvent, KeyEvent, Message, ProtocolError, SdkUser,
    WheelEvent, PROTOCOL_VERSION,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

/// Maximum simultaneously connected apps.
pub const MAX_CLIENTS: usize = 16;
/// Frames queued for one app before it is considered stalled and disconnected.
pub const QUEUE_LIMIT: usize = 4096;
/// Time a client has to send `hello`.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// `dwExtraInfo` of KeyMate's own injected input; such packets are never forwarded.
pub const INJECTED_MARKER: usize = 0x4B4D_5445;
const MAX_APP_NAME: usize = 128;

/// A connected, accepted app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdkClientInfo {
    pub client_id: i32,
    /// Sanitized app name from `hello`.
    pub app_name: String,
    /// OS-reported pipe client PID (never the PID claimed in `hello`).
    pub process_id: u32,
    pub process_name: String,
    /// The app handles KeyMate per-user input in its own windows (router should leave them alone).
    pub claimed: bool,
    pub connected_at: SystemTime,
}

/// Inputs for translating one key press to text.
#[derive(Debug, Clone, Copy)]
pub struct KeyTranslation<'a> {
    pub virtual_key: i32,
    pub scan_code: i32,
    /// The user's own 256-entry key state (`GetKeyboardState` layout).
    pub key_state: &'a [u8; 256],
    /// Window whose thread's keyboard layout is used (0 = current thread).
    pub target_window: isize,
}

/// Window-system seams (tests substitute fakes; [`NativeWindows`] is the real implementation).
pub trait WindowSystem: Send + Sync {
    /// Top-level-or-child window under a desktop point (0 = none).
    fn window_at(&self, x: f64, y: f64) -> isize;
    /// Owning process of a window (0 = unknown).
    fn process_of_window(&self, window: isize) -> u32;
    fn foreground_window(&self) -> isize;
    /// Text the key produces for the user's state, or `None`.
    fn translate_key(&self, key: &KeyTranslation<'_>) -> Option<String>;
}

/// Real Win32 implementation of [`WindowSystem`].
#[derive(Debug, Default, Clone, Copy)]
pub struct NativeWindows;

impl WindowSystem for NativeWindows {
    fn window_at(&self, x: f64, y: f64) -> isize {
        native::window_from_point(x, y)
    }
    fn process_of_window(&self, window: isize) -> u32 {
        native::process_of_window(window)
    }
    fn foreground_window(&self) -> isize {
        native::foreground_window()
    }
    fn translate_key(&self, key: &KeyTranslation<'_>) -> Option<String> {
        default_translate_key(key)
    }
}

/// `ToUnicodeEx` with flag 0x4 (do not change kernel keyboard state) on the target window thread's layout.
pub fn default_translate_key(key: &KeyTranslation<'_>) -> Option<String> {
    native::to_unicode(
        key.virtual_key,
        key.scan_code,
        key.key_state,
        key.target_window,
    )
}

/// Pointer position of one user (from the router's snapshot).
#[derive(Debug, Clone, PartialEq)]
pub struct PointerUpdate {
    pub user_id: String,
    pub x: f64,
    pub y: f64,
    /// The user's own keyboard target window (0 = follow the foreground window).
    pub keyboard_target: isize,
}

impl PointerUpdate {
    pub fn new(user_id: impl Into<String>, x: f64, y: f64, keyboard_target: isize) -> Self {
        PointerUpdate {
            user_id: user_id.into(),
            x,
            y,
            keyboard_target,
        }
    }
}

/// Raw input packet kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketKind {
    Mouse,
    Keyboard,
    Other,
}

/// One raw input packet (subset of the router's packet the server needs).
#[derive(Debug, Clone, PartialEq)]
pub struct InputPacket {
    pub device_id: String,
    /// `dwExtraInfo` of the event; [`INJECTED_MARKER`] packets are skipped.
    pub extra: usize,
    pub kind: PacketKind,
    /// `RAWMOUSE.usButtonFlags`.
    pub button_flags: u16,
    /// `RAWMOUSE.usButtonData` as signed wheel delta.
    pub wheel_delta: i16,
    pub virtual_key: u16,
    pub scan_code: u16,
    /// Bit 0 = key up (`RI_KEY_BREAK`), bit 1 = E0 prefix.
    pub key_flags: u16,
}

impl InputPacket {
    pub fn mouse(device_id: impl Into<String>, button_flags: u16, wheel_delta: i16) -> Self {
        InputPacket {
            device_id: device_id.into(),
            extra: 0,
            kind: PacketKind::Mouse,
            button_flags,
            wheel_delta,
            virtual_key: 0,
            scan_code: 0,
            key_flags: 0,
        }
    }
    pub fn key(
        device_id: impl Into<String>,
        virtual_key: u16,
        scan_code: u16,
        up: bool,
        e0: bool,
    ) -> Self {
        InputPacket {
            device_id: device_id.into(),
            extra: 0,
            kind: PacketKind::Keyboard,
            button_flags: 0,
            wheel_delta: 0,
            virtual_key,
            scan_code,
            key_flags: u16::from(up) | (u16::from(e0) << 1),
        }
    }
}

/// Server notifications (delivered on server threads, never while internal locks are held).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerEvent {
    /// Human-readable status line (never contains key content).
    Status(String),
    /// [`SdkServer::clients`] changed.
    ClientsChanged,
}

pub type AuthorizeFn = dyn Fn(&SdkClientInfo) -> bool + Send + Sync;
type EventFn = dyn Fn(&ServerEvent) + Send + Sync;

/// Construction options.
pub struct SdkServerOptions {
    /// Pipe name without `\\.\pipe\`; default [`protocol::pipe_name_for_session`] of the current session.
    pub pipe_name: String,
    pub windows: Arc<dyn WindowSystem>,
    /// Policy hook; `false` refuses the app with "KeyMate did not authorize this app.".
    pub authorize: Option<Box<AuthorizeFn>>,
    pub on_event: Option<Box<EventFn>>,
}

impl Default for SdkServerOptions {
    fn default() -> Self {
        SdkServerOptions {
            pipe_name: protocol::pipe_name_for_session(pipe::current_session_id()),
            windows: Arc::new(NativeWindows),
            authorize: None,
            on_event: None,
        }
    }
}

impl SdkServerOptions {
    pub fn with_pipe_name(pipe_name: impl Into<String>) -> Self {
        SdkServerOptions {
            pipe_name: pipe_name.into(),
            ..Default::default()
        }
    }
}

struct Session {
    pipe: Arc<Pipe>,
    tx: SyncSender<Vec<u8>>,
    ready: AtomicBool,
    info: Mutex<SdkClientInfo>,
}

impl Session {
    fn pid(&self) -> u32 {
        lock(&self.info).process_id
    }
}

struct UserState {
    x: f64,
    y: f64,
    known: bool,
    dirty: bool,
    buttons: i32,
    inside_pid: u32,
    capture_pid: u32,
    focus_pid: u32,
    key_target: isize,
    caps: bool,
    keys: [u8; 256],
    key_pid: [u32; 256],
}

impl UserState {
    fn new() -> Self {
        UserState {
            x: 0.0,
            y: 0.0,
            known: false,
            dirty: true,
            buttons: 0,
            inside_pid: 0,
            capture_pid: 0,
            focus_pid: 0,
            key_target: 0,
            caps: false,
            keys: [0; 256],
            key_pid: [0; 256],
        }
    }
}

#[derive(Default)]
struct State {
    sessions: Vec<Arc<Session>>,
    users: Vec<SdkUser>,
    user_states: HashMap<String, UserState>,
    routing: bool,
}

/// Status lines and change flags gathered under the lock and emitted after it is released.
#[derive(Default)]
struct Outbox {
    status: Vec<String>,
    clients_changed: bool,
}

struct Inner {
    pipe_name: String,
    windows: Arc<dyn WindowSystem>,
    authorize: Option<Box<AuthorizeFn>>,
    on_event: Option<Box<EventFn>>,
    state: Mutex<State>,
    stop: Event,
    stopping: AtomicBool,
    next_client_id: AtomicI32,
    session_threads: Mutex<Vec<JoinHandle<()>>>,
}

/// The SDK server. Dropping it stops it (disconnecting every app).
pub struct SdkServer {
    inner: Arc<Inner>,
    accept_thread: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Removes control characters and truncates to `max` UTF-16 units; empty → `"app"`.
pub fn clean_app_name(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    for c in s.chars().filter(|c| !c.is_control()) {
        units += c.len_utf16();
        if units > max {
            break;
        }
        out.push(c);
    }
    if out.is_empty() {
        "app".to_string()
    } else {
        out
    }
}

/// Keeps only printable text (`SdkServer.Printable`).
fn printable(s: Option<String>) -> Option<String> {
    let s: String = s?.chars().filter(|c| !c.is_control()).collect();
    (!s.is_empty()).then_some(s)
}

const BUTTON_BITS: [(u16, u16); 5] = [
    (0x0001, 0x0002),
    (0x0004, 0x0008),
    (0x0010, 0x0020),
    (0x0040, 0x0080),
    (0x0100, 0x0200),
];

impl SdkServer {
    pub fn new(options: SdkServerOptions) -> std::io::Result<SdkServer> {
        let inner = Inner {
            pipe_name: options.pipe_name,
            windows: options.windows,
            authorize: options.authorize,
            on_event: options.on_event,
            state: Mutex::new(State::default()),
            stop: Event::new()?,
            stopping: AtomicBool::new(false),
            next_client_id: AtomicI32::new(0),
            session_threads: Mutex::new(Vec::new()),
        };
        Ok(SdkServer {
            inner: Arc::new(inner),
            accept_thread: Mutex::new(None),
        })
    }

    pub fn pipe_name(&self) -> &str {
        &self.inner.pipe_name
    }

    /// Starts listening (idempotent).
    pub fn start(&self) {
        let mut t = lock(&self.accept_thread);
        if t.is_some() || self.inner.stopping.load(Ordering::SeqCst) {
            return;
        }
        let inner = self.inner.clone();
        *t = std::thread::Builder::new()
            .name("keymate-sdk-accept".into())
            .spawn(move || inner.accept_loop())
            .ok();
        if t.is_some() {
            self.inner
                .emit_status("SDK server listening (local pipe, current user only).".into());
        }
    }

    /// Stops listening and disconnects every app (idempotent).
    pub fn stop(&self) {
        if self.inner.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        self.inner.stop.set();
        let sessions = std::mem::take(&mut lock(&self.inner.state).sessions);
        for s in &sessions {
            s.ready.store(false, Ordering::SeqCst);
            s.pipe.cancel();
        }
        drop(sessions);
        if let Some(t) = lock(&self.accept_thread).take() {
            let _ = t.join();
        }
        let threads = std::mem::take(&mut *lock(&self.inner.session_threads));
        for t in threads {
            let _ = t.join();
        }
        self.inner.emit_status("SDK server stopped.".into());
    }

    /// Ready (accepted) apps.
    pub fn clients(&self) -> Vec<SdkClientInfo> {
        let st = lock(&self.inner.state);
        st.sessions
            .iter()
            .filter(|s| s.ready.load(Ordering::SeqCst))
            .map(|s| lock(&s.info).clone())
            .collect()
    }

    /// True when a connected app that claimed input owns `window`.
    pub fn is_claimed(&self, window: isize) -> bool {
        if window == 0 {
            return false;
        }
        let pid = self.inner.windows.process_of_window(window);
        if pid == 0 {
            return false;
        }
        let st = lock(&self.inner.state);
        st.sessions.iter().any(|s| {
            let i = lock(&s.info);
            s.ready.load(Ordering::SeqCst) && i.claimed && i.process_id == pid
        })
    }

    /// Replaces the user list; removed users get releases and a leave.
    pub fn set_users(&self, users: &[SdkUser]) {
        let mut out = Outbox::default();
        {
            let mut st = lock(&self.inner.state);
            let mut list: Vec<SdkUser> = Vec::with_capacity(users.len());
            for u in users {
                if !u.id.is_empty() && !list.iter().any(|x| x.id == u.id) {
                    list.push(u.clone());
                }
            }
            let changed = list != st.users;
            let gone: Vec<String> = st
                .user_states
                .keys()
                .filter(|k| !list.iter().any(|u| &u.id == *k))
                .cloned()
                .collect();
            for id in gone {
                if let Some(mut u) = st.user_states.remove(&id) {
                    self.inner.leave(&mut st, &id, &mut u, &mut out);
                }
            }
            st.users = list;
            if changed {
                let frame = users_frame(&st.users);
                self.inner.broadcast(&mut st, &frame, &mut out);
            }
        }
        self.inner.flush(out);
    }

    /// Sets whether shared-desktop routing is active; inactive routing releases every user.
    pub fn set_routing(&self, active: bool) {
        let mut out = Outbox::default();
        {
            let mut st = lock(&self.inner.state);
            if st.routing != active {
                st.routing = active;
                if let Ok(f) = protocol::encode_frame(&Message::State { routing: active }) {
                    self.inner.broadcast(&mut st, &f, &mut out);
                }
            }
            if !active {
                let ids: Vec<String> = st.user_states.keys().cloned().collect();
                for id in ids {
                    if let Some(mut u) = st.user_states.remove(&id) {
                        self.inner.leave(&mut st, &id, &mut u, &mut out);
                        st.user_states.insert(id, u);
                    }
                }
            }
        }
        self.inner.flush(out);
    }

    pub fn routing(&self) -> bool {
        lock(&self.inner.state).routing
    }

    /// Publishes the latest pointer positions (call once per router snapshot).
    pub fn publish_pointers(&self, pointers: &[PointerUpdate]) {
        let mut out = Outbox::default();
        {
            let mut st = lock(&self.inner.state);
            let any = st.sessions.iter().any(|s| s.ready.load(Ordering::SeqCst));
            for p in pointers {
                if p.user_id.is_empty() || !p.x.is_finite() || !p.y.is_finite() {
                    continue;
                }
                let mut u = st
                    .user_states
                    .remove(&p.user_id)
                    .unwrap_or_else(UserState::new);
                let moved = !u.known || u.x != p.x || u.y != p.y || u.dirty;
                u.x = p.x;
                u.y = p.y;
                u.known = true;
                u.key_target = p.keyboard_target;
                if !any {
                    u.inside_pid = 0;
                    u.focus_pid = 0;
                    u.capture_pid = 0;
                    u.dirty = true;
                } else {
                    u.dirty = false;
                    self.inner
                        .update_pointer(&mut st, &p.user_id, &mut u, moved, &mut out);
                    let pid = self.inner.focus_pid_of(&u);
                    self.inner
                        .set_focus(&mut st, &p.user_id, &mut u, pid, &mut out);
                }
                st.user_states.insert(p.user_id.clone(), u);
            }
        }
        self.inner.flush(out);
    }

    /// Forwards raw input packets; `owner_of(device_id)` returns the device's user.
    pub fn publish_packets(
        &self,
        packets: &[InputPacket],
        owner_of: impl Fn(&str) -> Option<String>,
    ) {
        let mut out = Outbox::default();
        {
            let mut st = lock(&self.inner.state);
            for p in packets {
                if p.extra == INJECTED_MARKER {
                    continue;
                }
                let Some(user) = owner_of(&p.device_id).filter(|u| !u.is_empty()) else {
                    continue;
                };
                let mut u = st.user_states.remove(&user).unwrap_or_else(UserState::new);
                match p.kind {
                    PacketKind::Mouse => {
                        self.inner.handle_mouse(&mut st, &user, &mut u, p, &mut out)
                    }
                    PacketKind::Keyboard => {
                        self.inner.handle_key(&mut st, &user, &mut u, p, &mut out)
                    }
                    PacketKind::Other => {}
                }
                st.user_states.insert(user, u);
            }
        }
        self.inner.flush(out);
    }
}

impl Drop for SdkServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn users_frame(users: &[SdkUser]) -> Vec<u8> {
    let mut o = protocol::JsonOut::framed("users");
    o.users(users);
    o.finish_frame()
}

fn pointer_frame(user: &str, u: &UserState, inside: bool) -> Vec<u8> {
    let mut o = protocol::JsonOut::framed("pointer");
    o.str("user", user)
        .num("x", u.x)
        .num("y", u.y)
        .int("buttons", i64::from(u.buttons))
        .bool("inside", inside);
    o.finish_frame()
}

fn frame_of(m: &Message) -> Option<Vec<u8>> {
    protocol::encode_frame(m).ok()
}

fn error_type(e: &ProtocolError) -> &'static str {
    match e {
        ProtocolError::InvalidData(_) => "InvalidDataException",
        ProtocolError::EndOfStream(_) => "EndOfStreamException",
        ProtocolError::Io(_) => "IOException",
    }
}

impl Inner {
    fn emit(&self, e: ServerEvent) {
        if let Some(f) = &self.on_event {
            f(&e);
        }
    }

    fn emit_status(&self, s: String) {
        self.emit(ServerEvent::Status(s));
    }

    fn flush(&self, out: Outbox) {
        for s in out.status {
            self.emit_status(s);
        }
        if out.clients_changed {
            self.emit(ServerEvent::ClientsChanged);
        }
    }

    /// Queues a frame for one session; a full queue disconnects the stalled app.
    fn enqueue(s: &Session, frame: Vec<u8>, out: &mut Outbox) {
        if !s.ready.load(Ordering::SeqCst) {
            return;
        }
        match s.tx.try_send(frame) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                s.ready.store(false, Ordering::SeqCst);
                s.pipe.cancel();
                out.status.push(format!(
                    "SDK app {} is not reading events; disconnected.",
                    lock(&s.info).app_name
                ));
                out.clients_changed = true;
            }
            Err(TrySendError::Disconnected(_)) => {
                s.ready.store(false, Ordering::SeqCst);
            }
        }
    }

    fn broadcast(&self, st: &mut State, frame: &[u8], out: &mut Outbox) {
        for s in &st.sessions {
            Self::enqueue(s, frame.to_vec(), out);
        }
    }

    fn send_to(&self, st: &State, pid: u32, frame: Vec<u8>, out: &mut Outbox) {
        if pid == 0 {
            return;
        }
        let mut frame = Some(frame);
        for s in &st.sessions {
            if s.ready.load(Ordering::SeqCst) && s.pid() == pid {
                if let Some(f) = frame.take() {
                    Self::enqueue(s, f, out);
                }
                break;
            }
        }
    }

    fn has_client(&self, st: &State, pid: u32) -> bool {
        pid != 0
            && st
                .sessions
                .iter()
                .any(|s| s.ready.load(Ordering::SeqCst) && s.pid() == pid)
    }

    fn hit_pid(&self, x: f64, y: f64) -> u32 {
        let h = self.windows.window_at(x, y);
        if h == 0 {
            0
        } else {
            self.windows.process_of_window(h)
        }
    }

    fn effective_key_target(&self, u: &UserState) -> isize {
        if u.key_target != 0 {
            u.key_target
        } else {
            self.windows.foreground_window()
        }
    }

    fn focus_pid_of(&self, u: &UserState) -> u32 {
        let t = self.effective_key_target(u);
        if t == 0 {
            0
        } else {
            self.windows.process_of_window(t)
        }
    }

    fn update_pointer(
        &self,
        st: &mut State,
        user: &str,
        u: &mut UserState,
        mut moved: bool,
        out: &mut Outbox,
    ) {
        let target = if u.capture_pid != 0 {
            u.capture_pid
        } else {
            self.hit_pid(u.x, u.y)
        };
        if target != u.inside_pid {
            if u.inside_pid != 0 {
                self.send_to(st, u.inside_pid, pointer_frame(user, u, false), out);
            }
            u.inside_pid = target;
            moved = true;
        }
        if moved && target != 0 {
            self.send_to(st, target, pointer_frame(user, u, true), out);
        }
    }

    #[allow(clippy::too_many_arguments)] // mirrors the wire message fields one-to-one
    fn key_frame(
        user: &str,
        vk: i32,
        scan: i32,
        down: bool,
        repeat: bool,
        extended: bool,
        u: &UserState,
        text: Option<String>,
    ) -> Option<Vec<u8>> {
        frame_of(&Message::Key(KeyEvent {
            user: Some(user.to_string()),
            vk,
            scan,
            down,
            repeat,
            extended,
            mods: mods_of(u),
            text,
        }))
    }

    fn set_focus(&self, st: &mut State, user: &str, u: &mut UserState, pid: u32, out: &mut Outbox) {
        if u.focus_pid == pid {
            return;
        }
        let old = u.focus_pid;
        if old != 0 {
            for vk in 0..256usize {
                if u.key_pid[vk] == old {
                    u.key_pid[vk] = 0;
                    if let Some(f) =
                        Self::key_frame(user, vk as i32, 0, false, false, false, u, None)
                    {
                        self.send_to(st, old, f, out);
                    }
                }
            }
            if let Some(f) = frame_of(&Message::Focus {
                user: Some(user.to_string()),
                has: false,
            }) {
                self.send_to(st, old, f, out);
            }
        }
        u.focus_pid = pid;
        if pid != 0 {
            if let Some(f) = frame_of(&Message::Focus {
                user: Some(user.to_string()),
                has: true,
            }) {
                self.send_to(st, pid, f, out);
            }
        }
    }

    fn leave(&self, st: &mut State, user: &str, u: &mut UserState, out: &mut Outbox) {
        self.set_focus(st, user, u, 0, out);
        let target = if u.capture_pid != 0 {
            u.capture_pid
        } else {
            u.inside_pid
        };
        for b in Button::ALL {
            if u.buttons & b.bit() != 0 {
                u.buttons &= !b.bit();
                if let Some(f) = frame_of(&Message::Button(ButtonEvent {
                    user: Some(user.to_string()),
                    button: b,
                    down: false,
                    x: u.x,
                    y: u.y,
                })) {
                    self.send_to(st, target, f, out);
                }
            }
        }
        u.capture_pid = 0;
        if u.inside_pid != 0 {
            self.send_to(st, u.inside_pid, pointer_frame(user, u, false), out);
            u.inside_pid = 0;
        }
        u.known = false;
        u.dirty = true;
    }

    fn handle_mouse(
        &self,
        st: &mut State,
        user: &str,
        u: &mut UserState,
        p: &InputPacket,
        out: &mut Outbox,
    ) {
        let flags = p.button_flags;
        if flags == 0 {
            return;
        }
        let any = st.sessions.iter().any(|s| s.ready.load(Ordering::SeqCst));
        for (i, (down_bit, up_bit)) in BUTTON_BITS.iter().enumerate() {
            let Some(button) = Button::from_index(i) else {
                continue;
            };
            let bit = button.bit();
            if flags & down_bit != 0 && u.buttons & bit == 0 {
                if u.buttons == 0 {
                    u.capture_pid = if any && u.known {
                        self.hit_pid(u.x, u.y)
                    } else {
                        0
                    };
                    if u.capture_pid != 0 && u.capture_pid != u.inside_pid {
                        self.update_pointer(st, user, u, true, out);
                    }
                }
                u.buttons |= bit;
                if u.known {
                    if let Some(f) = frame_of(&Message::Button(ButtonEvent {
                        user: Some(user.to_string()),
                        button,
                        down: true,
                        x: u.x,
                        y: u.y,
                    })) {
                        self.send_to(st, u.capture_pid, f, out);
                    }
                }
            }
            if flags & up_bit != 0 && u.buttons & bit != 0 {
                u.buttons &= !bit;
                let target = if u.capture_pid != 0 {
                    u.capture_pid
                } else {
                    u.inside_pid
                };
                if let Some(f) = frame_of(&Message::Button(ButtonEvent {
                    user: Some(user.to_string()),
                    button,
                    down: false,
                    x: u.x,
                    y: u.y,
                })) {
                    self.send_to(st, target, f, out);
                }
                if u.buttons == 0 {
                    u.capture_pid = 0;
                    if any && u.known {
                        self.update_pointer(st, user, u, false, out);
                    }
                }
            }
        }
        if flags & 0x0C00 != 0 && any && u.known {
            let horizontal = flags & 0x0800 != 0;
            let target = if u.capture_pid != 0 {
                u.capture_pid
            } else {
                self.hit_pid(u.x, u.y)
            };
            if let Some(f) = frame_of(&Message::Wheel(WheelEvent {
                user: Some(user.to_string()),
                delta: i32::from(p.wheel_delta),
                horizontal,
                x: u.x,
                y: u.y,
            })) {
                self.send_to(st, target, f, out);
            }
        }
    }

    fn handle_key(
        &self,
        st: &mut State,
        user: &str,
        u: &mut UserState,
        p: &InputPacket,
        out: &mut Outbox,
    ) {
        let raw = i32::from(p.virtual_key);
        if raw <= 0 || raw >= 0xFF {
            return;
        }
        let up = p.key_flags & 1 != 0;
        let e0 = p.key_flags & 2 != 0;
        let scan = i32::from(p.scan_code);
        let vk = normalize_virtual_key(raw, scan, e0);
        let i = vk as usize & 0xFF;
        let repeat = !up && u.keys[i] & 0x80 != 0;
        u.keys[i] = if up { 0 } else { 0x80 };
        if !up && !repeat && vk == 0x14 {
            u.caps = !u.caps;
        }
        u.keys[0x14] = (u.keys[0x14] & 0x80) | u8::from(u.caps);
        u.keys[0x10] = (u.keys[0xA0] | u.keys[0xA1]) & 0x80;
        u.keys[0x11] = (u.keys[0xA2] | u.keys[0xA3]) & 0x80;
        u.keys[0x12] = (u.keys[0xA4] | u.keys[0xA5]) & 0x80;
        if !st.sessions.iter().any(|s| s.ready.load(Ordering::SeqCst)) {
            u.key_pid[i] = 0;
            return;
        }
        if up {
            let target = u.key_pid[i];
            u.key_pid[i] = 0;
            if target != 0 {
                if let Some(f) = Self::key_frame(user, vk, scan, false, false, e0, u, None) {
                    self.send_to(st, target, f, out);
                }
            }
            return;
        }
        let pid = self.focus_pid_of(u);
        self.set_focus(st, user, u, pid, out);
        let pid = u.focus_pid;
        if !self.has_client(st, pid) {
            return;
        }
        u.key_pid[i] = pid;
        let alt = u.keys[0x12] & 0x80 != 0;
        let ctrl = u.keys[0x11] & 0x80 != 0;
        let text = if !alt || ctrl {
            let state = u.keys;
            let target = self.effective_key_target(u);
            let windows = self.windows.clone();
            let t = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                windows.translate_key(&KeyTranslation {
                    virtual_key: vk,
                    scan_code: scan,
                    key_state: &state,
                    target_window: target,
                })
            }));
            printable(t.unwrap_or(None))
        } else {
            None
        };
        if let Some(f) = Self::key_frame(user, vk, scan, true, repeat, e0, u, text) {
            self.send_to(st, pid, f, out);
        }
    }

    // ------------------------------------------------------------------ connections

    fn accept_loop(self: Arc<Self>) {
        let sddl = match pipe::current_user_sid() {
            Ok(sid) => pipe::pipe_sddl(&sid),
            Err(e) => {
                self.emit_status(format!("SDK pipe unavailable ({}); retrying.", io_type(&e)));
                return;
            }
        };
        while !self.stopping.load(Ordering::SeqCst) {
            let listener = match Listener::create(&self.pipe_name, &sddl) {
                Ok(l) => l,
                Err(e) => {
                    self.emit_status(format!("SDK pipe unavailable ({}); retrying.", io_type(&e)));
                    if self.stop.wait(Duration::from_secs(2)) {
                        return;
                    }
                    continue;
                }
            };
            let pipe = match listener.accept(&self.stop) {
                Ok(p) => Arc::new(p),
                Err(_) => continue,
            };
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            let me = self.clone();
            let spawned = std::thread::Builder::new()
                .name("keymate-sdk-session".into())
                .spawn(move || me.run_session(pipe));
            if let Ok(h) = spawned {
                let mut threads = lock(&self.session_threads);
                threads.retain(|t| !t.is_finished());
                threads.push(h);
            }
        }
    }

    fn deny(&self, pipe: &Pipe, reason: &str) {
        if let Some(f) = frame_of(&Message::Denied {
            reason: Some(reason.to_string()),
        }) {
            let _ = pipe.write_all(&f, Some(Duration::from_secs(1)));
        }
        // Closing (not disconnecting) the server end keeps the written frame readable by the client.
    }

    fn run_session(self: Arc<Self>, pipe: Arc<Pipe>) {
        let Some(pid) = pipe.client_process_id() else {
            return self.deny(&pipe, "Client process could not be identified.");
        };
        if pipe::session_of_process(pid) != Some(pipe::current_session_id()) {
            return self.deny(&pipe, "Client is in another Windows session.");
        }
        let first = match protocol::read_frame(&mut pipe.reader(Some(HELLO_TIMEOUT))) {
            Ok(Some(f)) => f,
            _ => return self.deny(&pipe, "No hello received."),
        };
        let Ok(Message::Hello {
            protocol: version,
            app,
            claim,
            ..
        }) = protocol::parse(&first)
        else {
            return self.deny(&pipe, "First message must be hello.");
        };
        if version != PROTOCOL_VERSION {
            return self.deny(
                &pipe,
                &format!("Unsupported protocol {version}; KeyMate speaks {PROTOCOL_VERSION}."),
            );
        }
        let info = SdkClientInfo {
            client_id: self.next_client_id.fetch_add(1, Ordering::SeqCst) + 1,
            app_name: clean_app_name(app.as_deref().unwrap_or("app"), MAX_APP_NAME),
            process_id: pid,
            process_name: pipe::process_name(pid),
            claimed: claim,
            connected_at: SystemTime::now(),
        };
        if let Some(auth) = &self.authorize {
            let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| auth(&info)))
                .unwrap_or(false);
            if !ok {
                return self.deny(&pipe, "KeyMate did not authorize this app.");
            }
        }
        let name = info.app_name.clone();
        let (tx, rx) = sync_channel::<Vec<u8>>(QUEUE_LIMIT);
        let session = Arc::new(Session {
            pipe: pipe.clone(),
            tx,
            ready: AtomicBool::new(true),
            info: Mutex::new(info.clone()),
        });
        {
            let mut st = lock(&self.state);
            let ready = st
                .sessions
                .iter()
                .filter(|s| s.ready.load(Ordering::SeqCst))
                .count();
            if ready >= MAX_CLIENTS || self.stopping.load(Ordering::SeqCst) {
                drop(st);
                return self.deny(&pipe, "Too many KeyMate-aware apps connected.");
            }
            let welcome = Message::Welcome(protocol::Welcome {
                protocol: PROTOCOL_VERSION,
                server_pid: pipe::current_process_id() as i32,
                session: pipe::current_session_id() as i32,
                routing: st.routing,
                client_id: info.client_id,
                client_pid: pid as i32,
            });
            let mut out = Outbox::default();
            if let Some(f) = frame_of(&welcome) {
                Self::enqueue(&session, f, &mut out);
            }
            Self::enqueue(&session, users_frame(&st.users), &mut out);
            for u in st.user_states.values_mut() {
                u.dirty = true;
            }
            st.sessions.push(session.clone());
        }
        let writer_pipe = pipe.clone();
        let writer = std::thread::Builder::new()
            .name("keymate-sdk-writer".into())
            .spawn(move || writer_loop(&writer_pipe, rx))
            .ok();
        self.emit_status(format!("SDK app connected: {name} (pid {pid})."));
        self.emit(ServerEvent::ClientsChanged);

        let mut reader = pipe.reader(None);
        loop {
            match protocol::read_frame(&mut reader)
                .and_then(|f| f.map(|f| protocol::parse(&f)).transpose())
            {
                Ok(None) => break,
                Ok(Some(Message::Bye)) => break,
                Ok(Some(Message::Claim { enabled })) => {
                    lock(&session.info).claimed = enabled;
                    self.emit(ServerEvent::ClientsChanged);
                }
                Ok(Some(Message::Ping { id })) => {
                    let mut out = Outbox::default();
                    if let Some(f) = frame_of(&Message::Pong { id }) {
                        Self::enqueue(&session, f, &mut out);
                    }
                    self.flush(out);
                }
                Ok(Some(_)) => {}
                Err(e) => {
                    if !pipe.is_cancelled() {
                        self.emit_status(format!(
                            "SDK app {name} disconnected ({}).",
                            error_type(&e)
                        ));
                    }
                    break;
                }
            }
        }
        session.ready.store(false, Ordering::SeqCst);
        lock(&self.state)
            .sessions
            .retain(|s| !Arc::ptr_eq(s, &session));
        pipe.cancel();
        drop(session);
        if let Some(w) = writer {
            let _ = w.join();
        }
        self.emit_status(format!("SDK app disconnected: {name}."));
        self.emit(ServerEvent::ClientsChanged);
    }
}

fn writer_loop(pipe: &Pipe, rx: Receiver<Vec<u8>>) {
    // Ends when the session (sole sender) is dropped or the pipe is cancelled.
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(mut frame) => {
                // Coalesce whatever is already queued into one pipe write (frames stay in order).
                while frame.len() < 64 * 1024 {
                    match rx.try_recv() {
                        Ok(next) => frame.extend_from_slice(&next),
                        Err(_) => break,
                    }
                }
                if pipe.write_all(&frame, None).is_err() {
                    pipe.cancel();
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) if !pipe.is_cancelled() => {}
            Err(_) => break,
        }
    }
}

fn io_type(_e: &std::io::Error) -> &'static str {
    "IOException"
}

fn mods_of(u: &UserState) -> i32 {
    let mut m = 0;
    if u.keys[0x10] & 0x80 != 0 {
        m |= 1;
    }
    if u.keys[0x11] & 0x80 != 0 {
        m |= 2;
    }
    if u.keys[0x12] & 0x80 != 0 {
        m |= 4;
    }
    if (u.keys[0x5B] | u.keys[0x5C]) & 0x80 != 0 {
        m |= 8;
    }
    if u.caps {
        m |= 16;
    }
    m
}

#[cfg(windows)]
mod native {
    use windows_sys::Win32::Foundation::{HWND, POINT};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, ToUnicodeEx};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, WindowFromPoint,
    };

    pub(super) fn window_from_point(x: f64, y: f64) -> isize {
        let p = POINT {
            x: clamp_i32(x.floor()),
            y: clamp_i32(y.floor()),
        };
        // SAFETY: plain value call.
        unsafe { WindowFromPoint(p) as isize }
    }

    fn clamp_i32(v: f64) -> i32 {
        if v.is_nan() {
            0
        } else {
            v.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
        }
    }

    pub(super) fn process_of_window(h: isize) -> u32 {
        if h == 0 {
            return 0;
        }
        let mut pid = 0u32;
        // SAFETY: any HWND value is accepted (invalid ones return 0); valid out pointer.
        unsafe { GetWindowThreadProcessId(h as HWND, &mut pid) };
        pid
    }

    pub(super) fn foreground_window() -> isize {
        // SAFETY: no arguments.
        unsafe { GetForegroundWindow() as isize }
    }

    pub(super) fn to_unicode(
        vk: i32,
        scan: i32,
        state: &[u8; 256],
        target: isize,
    ) -> Option<String> {
        let thread = if target == 0 {
            0
        } else {
            // SAFETY: invalid HWNDs return 0; null pid pointer is allowed.
            unsafe { GetWindowThreadProcessId(target as HWND, std::ptr::null_mut()) }
        };
        // SAFETY: plain value call.
        let layout = unsafe { GetKeyboardLayout(thread) };
        let mut buf = [0u16; 8];
        // SAFETY: 256-byte state, 8-unit buffer; flag 0x4 leaves the kernel keyboard state untouched.
        let n = unsafe {
            ToUnicodeEx(
                vk as u32,
                scan as u32,
                state.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as i32,
                0x4,
                layout,
            )
        };
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// Non-Windows: window queries go through the app's platform backend (it registers a [`WindowSystem`]);
/// these defaults only map plain US keys so typed text still reaches KeyMate-aware apps.
#[cfg(not(windows))]
mod native {
    pub(super) fn window_from_point(_x: f64, _y: f64) -> isize {
        0
    }

    pub(super) fn process_of_window(_h: isize) -> u32 {
        0
    }

    pub(super) fn foreground_window() -> isize {
        0
    }

    pub(super) fn to_unicode(
        vk: i32,
        _scan: i32,
        state: &[u8; 256],
        _target: isize,
    ) -> Option<String> {
        let shift = (state[0x10] | state[0xA0] | state[0xA1]) & 0x80 != 0;
        let caps = state[0x14] & 1 != 0;
        let ctrl = (state[0x11] | state[0xA2] | state[0xA3]) & 0x80 != 0;
        if ctrl {
            return None;
        }
        let c = match vk {
            0x41..=0x5A => {
                let c = vk as u8 as char;
                if shift ^ caps {
                    c
                } else {
                    c.to_ascii_lowercase()
                }
            }
            0x30..=0x39 if shift => b")!@#$%^&*("[(vk - 0x30) as usize] as char,
            0x30..=0x39 => vk as u8 as char,
            0x20 => ' ',
            0x0D => '\r',
            0x09 => '\t',
            0x08 => '\u{8}',
            0xBA => {
                if shift {
                    ':'
                } else {
                    ';'
                }
            }
            0xBB => {
                if shift {
                    '+'
                } else {
                    '='
                }
            }
            0xBC => {
                if shift {
                    '<'
                } else {
                    ','
                }
            }
            0xBD => {
                if shift {
                    '_'
                } else {
                    '-'
                }
            }
            0xBE => {
                if shift {
                    '>'
                } else {
                    '.'
                }
            }
            0xBF => {
                if shift {
                    '?'
                } else {
                    '/'
                }
            }
            0xC0 => {
                if shift {
                    '~'
                } else {
                    '`'
                }
            }
            0xDB => {
                if shift {
                    '{'
                } else {
                    '['
                }
            }
            0xDC => {
                if shift {
                    '|'
                } else {
                    '\\'
                }
            }
            0xDD => {
                if shift {
                    '}'
                } else {
                    ']'
                }
            }
            0xDE => {
                if shift {
                    '"'
                } else {
                    '\''
                }
            }
            _ => return None,
        };
        Some(c.to_string())
    }
}
