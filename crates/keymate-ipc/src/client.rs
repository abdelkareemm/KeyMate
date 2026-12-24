//! SDK client for KeyMate-aware apps (`KeyMateClient.cs`): connects to the per-session pipe, keeps a snapshot of
//! users, pointers inside the app's windows and keyboard focus, reconnects automatically, and reports events to a
//! handler on the client's reader thread.
use crate::pipe::{self, ConnectError, Event, Pipe};
use crate::protocol::{
    self, ButtonEvent, KeyEvent, Message, Pointer, SdkUser, Welcome, WheelEvent, PROTOCOL_VERSION,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// Client options.
#[derive(Debug, Clone)]
pub struct KeyMateClientOptions {
    /// Shown in KeyMate's dashboard (max 128 characters; control characters are removed by KeyMate).
    pub app_name: String,
    /// The app handles KeyMate per-user input in its own windows (KeyMate stops routing into them).
    pub claim_input: bool,
    /// Pipe name without `\\.\pipe\`; default is the current session's KeyMate pipe.
    pub pipe_name: String,
    pub reconnect_delay: Duration,
    /// Delay before retrying after KeyMate refused the app.
    pub denied_retry_delay: Duration,
    pub connect_timeout: Duration,
}

impl Default for KeyMateClientOptions {
    fn default() -> Self {
        let name = pipe::process_name(pipe::current_process_id());
        KeyMateClientOptions {
            app_name: if name.is_empty() { "app".into() } else { name },
            claim_input: true,
            pipe_name: protocol::pipe_name_for_session(pipe::current_session_id()),
            reconnect_delay: Duration::from_secs(1),
            denied_retry_delay: Duration::from_secs(10),
            connect_timeout: Duration::from_millis(500),
        }
    }
}

/// Client notifications, delivered in order on the client thread. Every received message is reported as
/// [`ClientEvent::Message`] after its specific event.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    ConnectionChanged(bool),
    Denied(String),
    RoutingChanged(bool),
    UsersChanged(Vec<SdkUser>),
    /// A user's pointer moved inside one of the app's windows.
    PointerMoved(Pointer),
    /// A user's pointer left the app's windows (or the user was removed / the connection dropped).
    PointerLeft(String),
    Button(ButtonEvent),
    Wheel(WheelEvent),
    Key(KeyEvent),
    FocusChanged {
        user: String,
        has: bool,
    },
    Message(Message),
}

#[derive(Debug, Default, Clone)]
struct ClientState {
    connected: bool,
    session: Option<Welcome>,
    routing: bool,
    users: Vec<SdkUser>,
    pointers: BTreeMap<String, Pointer>,
    focused: BTreeSet<String>,
    last_denial: Option<String>,
}

type Handler = dyn Fn(&ClientEvent) + Send + Sync;

struct Inner {
    options: KeyMateClientOptions,
    claim: AtomicBool,
    state: Mutex<ClientState>,
    pipe: Mutex<Option<Arc<Pipe>>>,
    write: Mutex<()>,
    stop: Event,
    handler: Box<Handler>,
}

/// A KeyMate SDK client. Dropping it stops it.
pub struct KeyMateClient {
    inner: Arc<Inner>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Truncates to `max` UTF-16 units; empty → `"app"`.
fn truncate_name(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    for c in s.chars() {
        units += c.len_utf16();
        if units > max {
            break;
        }
        out.push(c);
    }
    if out.trim().is_empty() {
        "app".into()
    } else {
        out
    }
}

impl KeyMateClient {
    /// Creates a client that reports events to `handler` (called on the client thread; keep it short).
    pub fn new(
        options: KeyMateClientOptions,
        handler: impl Fn(&ClientEvent) + Send + Sync + 'static,
    ) -> std::io::Result<KeyMateClient> {
        let claim = options.claim_input;
        let inner = Inner {
            options,
            claim: AtomicBool::new(claim),
            state: Mutex::new(ClientState::default()),
            pipe: Mutex::new(None),
            write: Mutex::new(()),
            stop: Event::new()?,
            handler: Box::new(handler),
        };
        Ok(KeyMateClient {
            inner: Arc::new(inner),
            thread: Mutex::new(None),
        })
    }

    /// Creates a client whose events arrive on a channel.
    pub fn with_channel(
        options: KeyMateClientOptions,
    ) -> std::io::Result<(KeyMateClient, Receiver<ClientEvent>)> {
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let c = KeyMateClient::new(options, move |e| {
            let _ = lock(&tx).send(e.clone());
        })?;
        Ok((c, rx))
    }

    pub fn options(&self) -> &KeyMateClientOptions {
        &self.inner.options
    }

    /// Starts connecting in the background (idempotent). Connection is retried until [`KeyMateClient::stop`].
    pub fn start(&self) {
        let mut t = lock(&self.thread);
        if t.is_some() || self.inner.stop.is_set() {
            return;
        }
        let inner = self.inner.clone();
        *t = std::thread::Builder::new()
            .name("keymate-sdk-client".into())
            .spawn(move || inner.run())
            .ok();
    }

    /// Stops the client without saying goodbye.
    pub fn stop(&self) {
        self.inner.stop.set();
        if let Some(p) = lock(&self.inner.pipe).clone() {
            p.cancel();
        }
        if let Some(t) = lock(&self.thread).take() {
            if t.thread().id() != std::thread::current().id() {
                let _ = t.join();
            }
        }
    }

    /// Sends `bye`, then stops.
    pub fn close(&self) {
        self.send(&Message::Bye);
        self.stop();
    }

    pub fn is_connected(&self) -> bool {
        lock(&self.inner.state).connected
    }

    /// The `welcome` of the current connection.
    pub fn session(&self) -> Option<Welcome> {
        lock(&self.inner.state).session
    }

    pub fn routing_active(&self) -> bool {
        lock(&self.inner.state).routing
    }

    pub fn users(&self) -> Vec<SdkUser> {
        lock(&self.inner.state).users.clone()
    }

    pub fn find_user(&self, id: &str) -> Option<SdkUser> {
        lock(&self.inner.state)
            .users
            .iter()
            .find(|u| u.id == id)
            .cloned()
    }

    /// Pointers currently inside the app's windows, by user id.
    pub fn pointers(&self) -> BTreeMap<String, Pointer> {
        lock(&self.inner.state).pointers.clone()
    }

    /// Users whose keyboard target is one of the app's windows.
    pub fn focused_users(&self) -> BTreeSet<String> {
        lock(&self.inner.state).focused.clone()
    }

    pub fn last_denial(&self) -> Option<String> {
        lock(&self.inner.state).last_denial.clone()
    }

    /// Changes the input claim (also used on reconnect). Returns whether it was sent now.
    pub fn set_claim(&self, enabled: bool) -> bool {
        self.inner.claim.store(enabled, Ordering::SeqCst);
        self.send(&Message::Claim { enabled })
    }

    /// Sends a message; false when not connected or the write failed.
    pub fn send(&self, m: &Message) -> bool {
        self.inner.send(m)
    }
}

impl Drop for KeyMateClient {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Inner {
    fn emit(&self, events: Vec<ClientEvent>) {
        for e in &events {
            // A panicking handler must not kill the connection thread.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.handler)(e)));
        }
    }

    fn send(&self, m: &Message) -> bool {
        let Some(p) = lock(&self.pipe).clone() else {
            return false;
        };
        let Ok(f) = protocol::encode_frame(m) else {
            return false;
        };
        let _w = lock(&self.write);
        p.write_all(&f, Some(Duration::from_secs(5))).is_ok()
    }

    fn run(self: Arc<Self>) {
        while !self.stop.is_set() {
            let mut delay = self.options.reconnect_delay;
            match pipe::connect(&self.options.pipe_name, self.options.connect_timeout) {
                Ok(p) => {
                    let p = Arc::new(p);
                    let hello = Message::Hello {
                        protocol: PROTOCOL_VERSION,
                        app: Some(truncate_name(&self.options.app_name, 128)),
                        pid: pipe::current_process_id() as i32,
                        claim: self.claim.load(Ordering::SeqCst),
                    };
                    let sent = protocol::encode_frame(&hello)
                        .map(|f| p.write_all(&f, Some(Duration::from_secs(5))).is_ok())
                        .unwrap_or(false);
                    if sent {
                        *lock(&self.pipe) = Some(p.clone());
                        if self.stop.is_set() {
                            p.cancel();
                        }
                        let mut reader =
                            std::io::BufReader::with_capacity(64 * 1024, p.reader(None));
                        while let Ok(Some(m)) = protocol::read_message(&mut reader) {
                            if matches!(m, Message::Denied { .. }) {
                                delay = self.options.denied_retry_delay;
                            }
                            self.apply(m);
                        }
                    }
                    *lock(&self.pipe) = None;
                    p.cancel();
                    drop(p);
                    self.disconnected();
                }
                Err(ConnectError::Unavailable | ConnectError::Untrusted | ConnectError::Io) => {}
            }
            if self.stop.wait(delay) {
                break;
            }
        }
    }

    fn apply(&self, m: Message) {
        let mut ev = Vec::new();
        {
            let mut st = lock(&self.state);
            match &m {
                Message::Welcome(w) => {
                    let was = st.connected;
                    st.session = Some(*w);
                    st.connected = true;
                    st.last_denial = None;
                    if !was {
                        ev.push(ClientEvent::ConnectionChanged(true));
                    }
                    if st.routing != w.routing {
                        st.routing = w.routing;
                        ev.push(ClientEvent::RoutingChanged(w.routing));
                    }
                }
                Message::Denied { reason } => {
                    let r = reason.clone().unwrap_or_default();
                    st.last_denial = Some(r.clone());
                    ev.push(ClientEvent::Denied(r));
                }
                Message::State { routing } => {
                    if st.routing != *routing {
                        st.routing = *routing;
                        ev.push(ClientEvent::RoutingChanged(*routing));
                    }
                }
                Message::Users { users } => {
                    st.users = users.iter().filter(|u| !u.id.is_empty()).cloned().collect();
                    let ids: BTreeSet<String> = st.users.iter().map(|u| u.id.clone()).collect();
                    let gone: Vec<String> = st
                        .pointers
                        .keys()
                        .filter(|k| !ids.contains(*k))
                        .cloned()
                        .collect();
                    for g in gone {
                        st.pointers.remove(&g);
                        ev.push(ClientEvent::PointerLeft(g));
                    }
                    let unfocused: Vec<String> = st
                        .focused
                        .iter()
                        .filter(|k| !ids.contains(*k))
                        .cloned()
                        .collect();
                    for g in unfocused {
                        st.focused.remove(&g);
                        ev.push(ClientEvent::FocusChanged {
                            user: g,
                            has: false,
                        });
                    }
                    ev.push(ClientEvent::UsersChanged(st.users.clone()));
                }
                Message::Pointer(p) => {
                    if let Some(user) = &p.user {
                        if p.inside {
                            st.pointers.insert(user.clone(), p.clone());
                            ev.push(ClientEvent::PointerMoved(p.clone()));
                        } else if st.pointers.remove(user).is_some() {
                            ev.push(ClientEvent::PointerLeft(user.clone()));
                        }
                    }
                }
                Message::Button(b) => {
                    if let Some(user) = &b.user {
                        if let Some(p) = st.pointers.get_mut(user) {
                            p.x = b.x;
                            p.y = b.y;
                            if b.down {
                                p.buttons |= b.button.bit();
                            } else {
                                p.buttons &= !b.button.bit();
                            }
                        }
                    }
                    ev.push(ClientEvent::Button(b.clone()));
                }
                Message::Wheel(w) => ev.push(ClientEvent::Wheel(w.clone())),
                Message::Key(k) => ev.push(ClientEvent::Key(k.clone())),
                Message::Focus {
                    user: Some(user),
                    has,
                } => {
                    let changed = if *has {
                        st.focused.insert(user.clone())
                    } else {
                        st.focused.remove(user)
                    };
                    if changed {
                        ev.push(ClientEvent::FocusChanged {
                            user: user.clone(),
                            has: *has,
                        });
                    }
                }
                _ => {}
            }
        }
        ev.push(ClientEvent::Message(m));
        self.emit(ev);
    }

    fn disconnected(&self) {
        let mut ev = Vec::new();
        {
            let mut st = lock(&self.state);
            for (u, _) in std::mem::take(&mut st.pointers) {
                ev.push(ClientEvent::PointerLeft(u));
            }
            for u in std::mem::take(&mut st.focused) {
                ev.push(ClientEvent::FocusChanged {
                    user: u,
                    has: false,
                });
            }
            if !st.users.is_empty() {
                st.users.clear();
                ev.push(ClientEvent::UsersChanged(Vec::new()));
            }
            if st.routing {
                st.routing = false;
                ev.push(ClientEvent::RoutingChanged(false));
            }
            let was = st.connected;
            st.connected = false;
            st.session = None;
            if was {
                ev.push(ClientEvent::ConnectionChanged(false));
            }
        }
        self.emit(ev);
    }
}

/// A low-level, unmanaged connection to a KeyMate SDK pipe: no hello, no state, no reconnect. For tools, diagnostics
/// and protocol tests; apps should use [`KeyMateClient`].
pub struct RawConnection {
    pipe: Pipe,
}

impl RawConnection {
    /// Connects to `pipe_name` (without `\\.\pipe\`). Fails if no server answers within `timeout` or the pipe is not
    /// owned by the current user.
    pub fn connect(pipe_name: &str, timeout: Duration) -> std::io::Result<RawConnection> {
        match pipe::connect(pipe_name, timeout) {
            Ok(pipe) => Ok(RawConnection { pipe }),
            Err(ConnectError::Unavailable) => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "KeyMate SDK pipe not available",
            )),
            Err(ConnectError::Untrusted) => Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "KeyMate SDK pipe is not owned by the current user",
            )),
            Err(ConnectError::Io) => Err(std::io::Error::other(
                "KeyMate SDK pipe could not be opened",
            )),
        }
    }

    /// Sends one message as a frame.
    pub fn send(&self, message: &Message) -> Result<(), protocol::ProtocolError> {
        let f = protocol::encode_frame(message)?;
        self.pipe.write_all(&f, Some(Duration::from_secs(5)))?;
        Ok(())
    }

    /// Writes raw bytes (e.g. a hand-made frame).
    pub fn send_bytes(&self, bytes: &[u8]) -> std::io::Result<()> {
        self.pipe.write_all(bytes, Some(Duration::from_secs(5)))
    }

    /// Reads the next message; `Ok(None)` at a clean end of stream.
    pub fn read_message(
        &self,
        timeout: Option<Duration>,
    ) -> Result<Option<Message>, protocol::ProtocolError> {
        protocol::read_message(&mut self.pipe.reader(timeout))
    }

    /// DACL of the pipe as SDDL (e.g. `D:P(D;;GA;;;NU)(A;;...;;;S-1-5-21-...)`).
    pub fn dacl_sddl(&self) -> std::io::Result<String> {
        pipe::dacl_sddl(self.pipe.raw())
    }
}
