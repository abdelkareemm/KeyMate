//! The remote host: runs inside KeyMate, listens on the LAN, hands out pairing codes, asks the person
//! at the computer to approve each connection, streams the screen and feeds the remote person's input
//! into their own KeyMate seat.
//!
//! Threads: one listener thread; per connection one writer thread (handshake, approval wait, screen
//! stream, pings) and one reader thread (input). Everything stops when [`Host`] is dropped or
//! [`Host::stop_all`] is called (KeyMate calls it on stop and on the emergency hotkey).

use std::io::{Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::capture::ScreenRect;
use crate::crypto::{self, Opener, Role, Sealer};
use crate::proto::{self, Button, Codec, Input, Msg, Permission, Record};
use crate::transport::{Congestion, OutQueue, Pop, VideoItem};
use crate::video::{VideoHook, VideoSettings, VideoSource};
use crate::{Error, Result};

/// Where a remote person's input goes. KeyMate implements this with the seat API (one seat per
/// remote person); tests use a recorder. Dropping the sink must remove the seat.
pub trait SeatSink: Send {
    /// Applies one input event. Pointer positions are already in screen pixels.
    fn apply(&mut self, input: &SeatInput) -> std::result::Result<(), String>;
    /// The seat's cursor colour, shown to the remote person.
    fn color(&self) -> Option<String> {
        None
    }
}

/// Input in host coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum SeatInput {
    Move { x: i32, y: i32 },
    Button { button: Button, down: bool },
    Wheel { delta: i32, horizontal: bool },
    Key { vk: u16, down: bool },
    Text(String),
}

/// Creates a seat for a remote person (`name`).
pub type SeatFactory =
    Arc<dyn Fn(&str) -> std::result::Result<Box<dyn SeatSink>, String> + Send + Sync>;

/// Host settings.
#[derive(Debug, Clone)]
pub struct HostConfig {
    pub port: u16,
    /// Address to listen on: every interface by default (remote people join over the LAN); tests use loopback
    /// so no firewall prompt appears.
    pub bind: std::net::IpAddr,
    /// Accept only private, link-local and loopback addresses.
    pub lan_only: bool,
    pub relay: Option<crate::relay::RelayConfig>,
    /// Stream width in pixels (aspect kept).
    pub max_width: i32,
    pub fps: u32,
    pub jpeg_quality: u8,
    /// Bitrate a stream starts at; congestion control moves it between 800 kbit/s and `max_bitrate_kbps`.
    pub start_bitrate_kbps: u32,
    pub max_bitrate_kbps: u32,
    /// Replaces the screen capture + encoder (tests, benchmarks). `None` = [`crate::video::default_source`].
    pub video: Option<VideoHook>,
    /// Shown to the remote person.
    pub host_name: String,
    /// How long an invite stays valid.
    pub invite_ttl: Duration,
    /// How long a connection waits for approval.
    pub approval_timeout: Duration,
}

impl Default for HostConfig {
    fn default() -> Self {
        HostConfig {
            port: crate::DEFAULT_PORT,
            bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            lan_only: true,
            relay: None,
            max_width: 1600,
            // H.264 sources pace themselves to this; JPEG caps itself lower (CPU)
            fps: 60,
            jpeg_quality: 70,
            start_bitrate_kbps: 6000,
            max_bitrate_kbps: 25_000,
            video: None,
            host_name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "KeyMate".into()),
            invite_ttl: Duration::from_secs(600),
            approval_timeout: Duration::from_secs(120),
        }
    }
}

/// Wrong codes allowed per invite before it is revoked (an attacker gets this many guesses out of a
/// million).
pub const MAX_FAILED_ATTEMPTS: u32 = 5;

/// The current invite as shown in the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteInfo {
    pub code: String,
    pub permission: Permission,
    pub expires_in: Duration,
    pub failed_attempts: u32,
}

/// A connection waiting for the host person's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingInfo {
    pub id: u64,
    pub name: String,
    pub addr: SocketAddr,
    /// Level offered by the invite (the host person can change it when approving).
    pub permission: Permission,
}

/// A connected remote person.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub id: u64,
    pub name: String,
    pub addr: SocketAddr,
    pub permission: Permission,
    pub frames_sent: u64,
    pub fps: f32,
    pub latency_ms: Option<u32>,
    pub has_seat: bool,
    pub seat_error: Option<String>,
    pub color: Option<String>,
}

/// Something the UI should show once.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    Pending(PendingInfo),
    Connected {
        id: u64,
        name: String,
    },
    Disconnected {
        id: u64,
        name: String,
        reason: String,
    },
    FailedAttempt {
        addr: SocketAddr,
        revoked: bool,
    },
    Refused {
        addr: SocketAddr,
        reason: String,
    },
}

struct Invite {
    code: String,
    permission: Permission,
    created: Instant,
    failures: u32,
}

enum Decision {
    Waiting,
    Approved(Permission),
    Denied,
}

struct Pending {
    id: u64,
    name: String,
    addr: SocketAddr,
    permission: Permission,
    decision: Decision,
}

struct Session {
    id: u64,
    name: String,
    addr: SocketAddr,
    permission: Permission,
    kick: Option<String>,
    frames_sent: u64,
    fps: f32,
    latency_ms: Option<u32>,
    has_seat: bool,
    seat_error: Option<String>,
    color: Option<String>,
    stream: Option<TcpStream>,
}

struct Shared {
    cfg: HostConfig,
    factory: SeatFactory,
    stop: AtomicBool,
    next_id: AtomicU64,
    invite: Mutex<Option<Invite>>,
    pending: Mutex<Vec<Pending>>,
    sessions: Mutex<Vec<Session>>,
    events: Mutex<Vec<HostEvent>>,
    threads: AtomicU64,
    relay_status: Mutex<Option<String>>,
    relay_socket: Mutex<Option<TcpStream>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Shared {
    fn event(&self, e: HostEvent) {
        let mut ev = lock(&self.events);
        if ev.len() < 256 {
            ev.push(e);
        }
    }
}

/// The running host.
pub struct Host {
    shared: Arc<Shared>,
    addr: SocketAddr,
    listener: Option<std::thread::JoinHandle<()>>,
}

/// Whether `ip` is on the local network (private, link-local, loopback, IPv6 ULA/link-local).
pub fn is_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_lan(IpAddr::V4(v4));
            }
            let s = v6.segments()[0];
            v6.is_loopback() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80
        }
    }
}

/// This computer's primary LAN IPv4 address (the one used for outgoing traffic; no packet is sent).
pub fn primary_lan_ip() -> Option<IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?; // TEST-NET-1: only selects the interface
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

impl Host {
    /// Binds the port (all interfaces; non-LAN peers are refused when `lan_only`) and starts
    /// listening.
    pub fn start(cfg: HostConfig, factory: SeatFactory) -> Result<Host> {
        let listener = TcpListener::bind((cfg.bind, cfg.port))?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let shared = Arc::new(Shared {
            cfg,
            factory,
            stop: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            invite: Mutex::new(None),
            pending: Mutex::new(Vec::new()),
            sessions: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
            threads: AtomicU64::new(0),
            relay_status: Mutex::new(None),
            relay_socket: Mutex::new(None),
        });
        let sh = shared.clone();
        if let Some(config) = shared.cfg.relay.clone() {
            let relay_shared = shared.clone();
            std::thread::Builder::new()
                .name("KeyMate outbound relay".into())
                .spawn(move || {
                    while !relay_shared.stop.load(Relaxed) {
                        if lock(&relay_shared.invite).is_none() {
                            std::thread::sleep(Duration::from_millis(100));
                            continue;
                        }
                        let result = (|| -> Result<()> {
                            let mut stream =
                                crate::relay::register_host(&config, Duration::from_secs(3))?;
                            *lock(&relay_shared.relay_socket) = Some(stream.try_clone()?);
                            *lock(&relay_shared.relay_status) =
                                Some("Relay ready; waiting for viewer".into());
                            loop {
                                if relay_shared.stop.load(Relaxed)
                                    || lock(&relay_shared.invite).is_none()
                                {
                                    return Ok(());
                                }
                                if crate::relay::wait_for_viewer(&mut stream)? {
                                    break;
                                }
                            }
                            let addr = stream.peer_addr()?;
                            *lock(&relay_shared.relay_status) = Some("Relay connected".into());
                            relay_shared.threads.fetch_add(1, Relaxed);
                            connection(&relay_shared, stream, addr);
                            relay_shared.threads.fetch_sub(1, Relaxed);
                            Ok(())
                        })();
                        *lock(&relay_shared.relay_socket) = None;
                        if let Err(error) = result {
                            *lock(&relay_shared.relay_status) =
                                Some(format!("Relay reconnecting: {error}"));
                        }
                        for _ in 0..10 {
                            if relay_shared.stop.load(Relaxed) {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                })?;
        }
        let t = std::thread::Builder::new()
            .name("KeyMate Remote Listener".into())
            .spawn(move || listen(sh, listener))?;
        Ok(Host {
            shared,
            addr,
            listener: Some(t),
        })
    }

    /// The bound port (useful when started with port 0).
    pub fn port(&self) -> u16 {
        self.addr.port()
    }
    pub fn relay_status(&self) -> Option<String> {
        lock(&self.shared.relay_status).clone()
    }

    /// Creates a new pairing code, replacing any previous one.
    pub fn invite(&self, permission: Permission) -> InviteInfo {
        let inv = Invite {
            code: crypto::new_code(),
            permission,
            created: Instant::now(),
            failures: 0,
        };
        let info = InviteInfo {
            code: inv.code.clone(),
            permission,
            expires_in: self.shared.cfg.invite_ttl,
            failed_attempts: 0,
        };
        *lock(&self.shared.invite) = Some(inv);
        info
    }

    /// The current invite, if still valid.
    pub fn current_invite(&self) -> Option<InviteInfo> {
        let mut g = lock(&self.shared.invite);
        let ttl = self.shared.cfg.invite_ttl;
        if g.as_ref().is_some_and(|i| i.created.elapsed() >= ttl) {
            *g = None;
        }
        g.as_ref().map(|i| InviteInfo {
            code: i.code.clone(),
            permission: i.permission,
            expires_in: ttl.saturating_sub(i.created.elapsed()),
            failed_attempts: i.failures,
        })
    }

    pub fn cancel_invite(&self) {
        *lock(&self.shared.invite) = None;
    }

    pub fn pending(&self) -> Vec<PendingInfo> {
        lock(&self.shared.pending)
            .iter()
            .filter(|p| matches!(p.decision, Decision::Waiting))
            .map(|p| PendingInfo {
                id: p.id,
                name: p.name.clone(),
                addr: p.addr,
                permission: p.permission,
            })
            .collect()
    }

    pub fn approve(&self, id: u64, permission: Permission) {
        if let Some(p) = lock(&self.shared.pending).iter_mut().find(|p| p.id == id) {
            p.decision = Decision::Approved(permission);
        }
    }

    pub fn deny(&self, id: u64) {
        if let Some(p) = lock(&self.shared.pending).iter_mut().find(|p| p.id == id) {
            p.decision = Decision::Denied;
        }
    }

    pub fn sessions(&self) -> Vec<SessionInfo> {
        lock(&self.shared.sessions)
            .iter()
            .map(|s| SessionInfo {
                id: s.id,
                name: s.name.clone(),
                addr: s.addr,
                permission: s.permission,
                frames_sent: s.frames_sent,
                fps: s.fps,
                latency_ms: s.latency_ms,
                has_seat: s.has_seat,
                seat_error: s.seat_error.clone(),
                color: s.color.clone(),
            })
            .collect()
    }

    pub fn set_permission(&self, id: u64, permission: Permission) {
        if let Some(s) = lock(&self.shared.sessions).iter_mut().find(|s| s.id == id) {
            s.permission = permission;
        }
    }

    /// Disconnects one remote person.
    pub fn kick(&self, id: u64, reason: &str) {
        if let Some(s) = lock(&self.shared.sessions).iter_mut().find(|s| s.id == id) {
            s.kick = Some(reason.to_string());
        }
    }

    /// Disconnects everybody, refuses waiting connections and cancels the invite (stop / emergency
    /// hotkey).
    pub fn stop_all(&self, reason: &str) {
        if let Some(socket) = lock(&self.shared.relay_socket).as_ref() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.cancel_invite();
        for s in lock(&self.shared.sessions).iter_mut() {
            s.kick = Some(reason.to_string());
        }
        for p in lock(&self.shared.pending).iter_mut() {
            p.decision = Decision::Denied;
        }
    }

    /// Whether anybody is connected or waiting.
    pub fn is_busy(&self) -> bool {
        !lock(&self.shared.sessions).is_empty() || !lock(&self.shared.pending).is_empty()
    }

    /// Events since the last call.
    pub fn take_events(&self) -> Vec<HostEvent> {
        std::mem::take(&mut *lock(&self.shared.events))
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop_all("The host stopped sharing");
        self.shared.stop.store(true, Relaxed);
        if let Some(t) = self.listener.take() {
            let _ = t.join();
        }
        // let sessions say goodbye and release their seats; then cut what is left
        let until = Instant::now() + Duration::from_millis(1500);
        while self.shared.threads.load(Relaxed) > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        for s in lock(&self.shared.sessions).iter() {
            if let Some(st) = &s.stream {
                let _ = st.shutdown(Shutdown::Both);
            }
        }
    }
}

fn listen(sh: Arc<Shared>, listener: TcpListener) {
    while !sh.stop.load(Relaxed) {
        match listener.accept() {
            Ok((stream, addr)) => {
                if sh.cfg.lan_only && !is_lan(addr.ip()) {
                    sh.event(HostEvent::Refused {
                        addr,
                        reason: "not on the local network".into(),
                    });
                    continue;
                }
                if sh.threads.load(Relaxed) >= 8 {
                    sh.event(HostEvent::Refused {
                        addr,
                        reason: "too many connections".into(),
                    });
                    continue;
                }
                let _ = stream.set_nonblocking(false);
                let sh2 = sh.clone();
                sh.threads.fetch_add(1, Relaxed);
                let spawned = std::thread::Builder::new()
                    .name("KeyMate Remote Session".into())
                    .spawn(move || {
                        connection(&sh2, stream, addr);
                        sh2.threads.fetch_sub(1, Relaxed);
                    });
                if spawned.is_err() {
                    sh.threads.fetch_sub(1, Relaxed);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

fn send_msg<W: Write>(sealer: &mut Sealer, w: &mut W, m: &Msg) -> Result<()> {
    sealer.send(w, &proto::encode_msg(m))
}

struct Admitted {
    sealer: Sealer,
    opener: Opener,
    name: String,
    permission: Permission,
    id: u64,
    /// Negotiated protocol version.
    version: u32,
    /// Codecs the viewer can decode, best first (empty for protocol 1/2 viewers: JPEG).
    codecs: Vec<String>,
}

/// Handshake, key confirmation and approval.
fn admit(sh: &Shared, stream: &mut TcpStream, addr: SocketAddr) -> Result<Admitted> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_nodelay(true)?;
    let code = {
        let mut g = lock(&sh.invite);
        if g.as_ref()
            .is_some_and(|i| i.created.elapsed() >= sh.cfg.invite_ttl)
        {
            *g = None;
        }
        g.as_ref().map(|i| i.code.clone())
    };
    // With no invite, still run the handshake with a random code so a probe learns nothing.
    let has_invite = code.is_some();
    let code = code.unwrap_or_else(crypto::new_code);
    let (mut sealer, mut opener) = crypto::handshake(stream, Role::Host, &code)?;
    let first = match opener.recv(stream) {
        Ok(r) => r,
        Err(Error::Crypto) => {
            let mut revoked = false;
            if has_invite {
                let mut g = lock(&sh.invite);
                if let Some(i) = g.as_mut().filter(|i| i.code == code) {
                    i.failures += 1;
                    if i.failures >= MAX_FAILED_ATTEMPTS {
                        *g = None;
                        revoked = true;
                    }
                }
            }
            sh.event(HostEvent::FailedAttempt { addr, revoked });
            return Err(Error::Pairing("wrong code"));
        }
        Err(e) => return Err(e),
    };
    let negotiated;
    let viewer_codecs;
    let name =
        match proto::decode(&first)? {
            Record::Msg(Msg::Hello {
                name,
                version,
                min_version,
                codecs,
                ..
            }) => {
                viewer_codecs = codecs;
                if crate::negotiate(version, min_version).is_none() {
                    let which = if version < crate::MIN_PROTOCOL_VERSION {
                        "update KeyMate Remote on your computer"
                    } else {
                        "update KeyMate on the host computer"
                    };
                    let _ =
                        send_msg(
                            &mut sealer,
                            stream,
                            &Msg::Denied {
                                reason: format!(
                            "this host speaks remote protocol {}–{}, you have {}–{}; {which}",
                            crate::MIN_PROTOCOL_VERSION,
                            crate::PROTOCOL_VERSION,
                            if min_version == 0 { version } else { min_version },
                            version
                        ),
                            },
                        );
                    return Err(Error::Protocol("version mismatch".into()));
                }
                negotiated = crate::negotiate(version, min_version).unwrap_or(1);
                sanitize_name(&name)
            }
            _ => return Err(Error::Protocol("expected hello".into())),
        };
    // The code is single-use: the first person who proves they know it consumes it.
    let offered = {
        let mut g = lock(&sh.invite);
        match g.take() {
            Some(i) if i.code == code => i.permission,
            other => {
                *g = other;
                let _ = send_msg(
                    &mut sealer,
                    stream,
                    &Msg::Denied {
                        reason: "the invite is no longer valid".into(),
                    },
                );
                return Err(Error::Denied("invite expired".into()));
            }
        }
    };
    let id = sh.next_id.fetch_add(1, Relaxed);
    lock(&sh.pending).push(Pending {
        id,
        name: name.clone(),
        addr,
        permission: offered,
        decision: Decision::Waiting,
    });
    sh.event(HostEvent::Pending(PendingInfo {
        id,
        name: name.clone(),
        addr,
        permission: offered,
    }));
    send_msg(&mut sealer, stream, &Msg::Waiting)?;
    let started = Instant::now();
    let decision = loop {
        let d = {
            let g = lock(&sh.pending);
            match g.iter().find(|p| p.id == id).map(|p| &p.decision) {
                Some(Decision::Approved(p)) => Some(Some(*p)),
                Some(Decision::Denied) | None => Some(None),
                Some(Decision::Waiting) => None,
            }
        };
        if let Some(d) = d {
            break d;
        }
        if started.elapsed() >= sh.cfg.approval_timeout || sh.stop.load(Relaxed) {
            break None;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    lock(&sh.pending).retain(|p| p.id != id);
    match decision {
        Some(permission) => Ok(Admitted {
            version: negotiated,
            codecs: viewer_codecs,
            sealer,
            opener,
            name,
            permission,
            id,
        }),
        None => {
            let _ = send_msg(
                &mut sealer,
                stream,
                &Msg::Denied {
                    reason: "the host did not accept the connection".into(),
                },
            );
            Err(Error::Denied("not approved".into()))
        }
    }
}

/// Names are shown in the UI and on the seat's cursor label: printable, trimmed, at most 32 chars.
pub fn sanitize_name(name: &str) -> String {
    let s: String = name.chars().filter(|c| !c.is_control()).take(32).collect();
    let s = s.trim();
    if s.is_empty() {
        "Remote person".to_string()
    } else {
        s.to_string()
    }
}

/// Tracks held keys/buttons so they can be released when a session ends or loses input permission.
#[derive(Default)]
struct Held {
    keys: Vec<u16>,
    buttons: Vec<Button>,
}

impl Held {
    fn note(&mut self, i: &SeatInput) {
        match *i {
            SeatInput::Key { vk, down: true } if !self.keys.contains(&vk) => self.keys.push(vk),
            SeatInput::Key { vk, down: false } => self.keys.retain(|k| *k != vk),
            SeatInput::Button { button, down: true } if !self.buttons.contains(&button) => {
                self.buttons.push(button)
            }
            SeatInput::Button {
                button,
                down: false,
            } => self.buttons.retain(|b| *b != button),
            _ => {}
        }
    }

    fn release(&mut self, sink: &mut dyn SeatSink, keys: bool, buttons: bool) {
        if keys {
            for vk in std::mem::take(&mut self.keys).into_iter().rev() {
                let _ = sink.apply(&SeatInput::Key { vk, down: false });
            }
        }
        if buttons {
            for b in std::mem::take(&mut self.buttons) {
                let _ = sink.apply(&SeatInput::Button {
                    button: b,
                    down: false,
                });
            }
        }
    }
}

struct SeatSlot {
    sink: Option<Box<dyn SeatSink>>,
    held: Held,
    perm: Permission,
}

/// Converts an input message to host coordinates and checks the permission. `None` = dropped.
pub fn translate(input: &Input, perm: Permission, screen: ScreenRect) -> Option<SeatInput> {
    match input {
        Input::Move { x, y } if perm.allows_pointer() => {
            let (x, y) = screen.denormalize(*x, *y);
            Some(SeatInput::Move { x, y })
        }
        Input::Button { button, down } if perm.allows_pointer() => Some(SeatInput::Button {
            button: *button,
            down: *down,
        }),
        Input::Wheel { delta, horizontal } if perm.allows_pointer() => Some(SeatInput::Wheel {
            delta: (*delta).clamp(-1200, 1200),
            horizontal: *horizontal,
        }),
        Input::Key { vk, down }
            if perm.allows_keyboard() && !proto::vk::is_blocked(*vk) && *vk != 0 && *vk < 0xFF =>
        {
            Some(SeatInput::Key {
                vk: *vk,
                down: *down,
            })
        }
        Input::Text { text } if perm.allows_keyboard() => {
            let t: String = text
                .chars()
                .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                .take(4096)
                .collect();
            (!t.is_empty()).then_some(SeatInput::Text(t))
        }
        _ => None,
    }
}

fn update_session(sh: &Shared, id: u64, f: impl FnOnce(&mut Session)) {
    if let Some(s) = lock(&sh.sessions).iter_mut().find(|s| s.id == id) {
        f(s);
    }
}

fn connection(sh: &Arc<Shared>, mut stream: TcpStream, addr: SocketAddr) {
    let Admitted {
        mut sealer,
        opener,
        name,
        permission,
        id,
        version,
        codecs,
    } = match admit(sh, &mut stream, addr) {
        Ok(v) => v,
        Err(_) => {
            close_gracefully(&mut stream);
            return;
        }
    };
    if sh.stop.load(Relaxed) {
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    lock(&sh.sessions).push(Session {
        id,
        name: name.clone(),
        addr,
        permission,
        kick: None,
        frames_sent: 0,
        fps: 0.0,
        latency_ms: None,
        has_seat: false,
        seat_error: None,
        color: None,
        stream: stream.try_clone().ok(),
    });
    let slot = Arc::new(Mutex::new(SeatSlot {
        sink: None,
        held: Held::default(),
        perm: Permission::ViewOnly,
    }));
    sync_seat(sh, id, &name, &slot, permission);
    let color = lock(&slot).sink.as_ref().and_then(|s| s.color());
    // what the viewer can decode (protocol 1/2: JPEG only), and the source that makes it
    let offered: Vec<Codec> = if version >= 3 {
        codecs.iter().filter_map(|n| Codec::from_name(n)).collect()
    } else {
        Vec::new()
    };
    let offered = if offered.is_empty() {
        vec![Codec::Jpeg]
    } else {
        offered
    };
    let source = {
        let settings = VideoSettings {
            max_width: sh.cfg.max_width,
            fps: sh.cfg.fps,
            jpeg_quality: sh.cfg.jpeg_quality,
            bitrate_kbps: sh.cfg.start_bitrate_kbps,
        };
        match &sh.cfg.video {
            Some(h) => (h.0)(&offered, &settings),
            None => crate::video::default_source(&offered, &settings),
        }
    };
    let codec = if version >= 3 {
        source.codec().name().to_string()
    } else {
        String::new()
    };
    sh.event(HostEvent::Connected {
        id,
        name: name.clone(),
    });
    let reason = match send_msg(
        &mut sealer,
        &mut stream,
        &Msg::Welcome {
            host: sh.cfg.host_name.clone(),
            permission,
            color,
            os: crate::keys::Os::current().name().into(),
            version,
            codec,
        },
    ) {
        Ok(()) => run_session(
            sh,
            &mut stream,
            sealer,
            opener,
            id,
            &name,
            &slot,
            version,
            source,
        ),
        Err(e) => e.to_string(),
    };
    // release everything and remove the seat
    {
        let mut g = lock(&slot);
        let SeatSlot { sink, held, .. } = &mut *g;
        if let Some(s) = sink.as_mut() {
            held.release(s.as_mut(), true, true);
        }
        g.sink = None;
    }
    close_gracefully(&mut stream);
    lock(&sh.sessions).retain(|s| s.id != id);
    sh.event(HostEvent::Disconnected { id, name, reason });
}

/// Ends a connection so the last message (Bye/Denied) arrives: closing a socket that still has unread
/// input makes Windows reset it, and the peer then loses what was sent last. So: stop sending, read
/// what the peer still sends until it closes (at most half a second), then close.
fn close_gracefully(stream: &mut TcpStream) {
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let until = Instant::now() + Duration::from_millis(500);
    let mut buf = [0u8; 4096];
    while Instant::now() < until {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// Creates/removes the seat and releases held input when the permission changes.
fn sync_seat(sh: &Shared, id: u64, name: &str, slot: &Mutex<SeatSlot>, perm: Permission) {
    let mut g = lock(slot);
    let old = g.perm;
    g.perm = perm;
    {
        let SeatSlot { sink, held, .. } = &mut *g;
        if let Some(s) = sink.as_mut() {
            held.release(
                s.as_mut(),
                old.allows_keyboard() && !perm.allows_keyboard(),
                !perm.allows_pointer(),
            );
        }
    }
    if !perm.allows_pointer() {
        let had = g.sink.take().is_some();
        drop(g);
        if had {
            update_session(sh, id, |s| s.has_seat = false);
        }
        return;
    }
    if g.sink.is_some() {
        return;
    }
    match (sh.factory)(name) {
        Ok(s) => {
            let color = s.color();
            g.sink = Some(s);
            drop(g);
            update_session(sh, id, |s| {
                s.has_seat = true;
                s.seat_error = None;
                s.color = color;
            });
        }
        Err(e) => {
            drop(g);
            update_session(sh, id, |s| {
                s.has_seat = false;
                s.seat_error = Some(e);
            });
        }
    }
}

/// Events for the session thread from the reader.
enum ToWriter {
    Ack(u64),
    Rtt(u32),
    KeyFrame,
    ViewSize(u16, u16),
    Closed(String),
}

/// Milliseconds since the Unix epoch (ping timestamps).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Microseconds since the Unix epoch.
pub fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// Writes queued records to the socket in order, control first, and counts the video payload bytes written.
fn write_loop(
    mut sealer: Sealer,
    mut stream: TcpStream,
    out: Arc<OutQueue>,
    sent_payload: Arc<AtomicU64>,
    dead: Arc<AtomicBool>,
) {
    loop {
        let r = match out.pop(Duration::from_millis(200)) {
            Pop::Control(rec) => sealer.send(&mut stream, &rec),
            Pop::Video(mut v) => {
                proto::stamp_sent_us(&mut v.record, now_us());
                let r = sealer.send(&mut stream, &v.record);
                sent_payload.fetch_add(v.payload as u64, Relaxed);
                r
            }
            Pop::Idle => continue,
            Pop::Closed => break,
        };
        if r.is_err() {
            dead.store(true, Relaxed);
            out.close();
            break;
        }
    }
}

static STREAMS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static V3_STREAMS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Counts a session that is streaming video, for [`omit_viewer_pointers`].
struct StreamGuard(bool);

impl StreamGuard {
    fn new(v3: bool) -> StreamGuard {
        STREAMS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if v3 {
            V3_STREAMS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        StreamGuard(v3)
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        STREAMS.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        if self.0 {
            V3_STREAMS.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        }
    }
}

/// True while exactly one viewer is streaming and it speaks protocol 3: that viewer draws its own predicted
/// pointer, so the host should leave the viewer's seat pointer out of the captured picture (the person at this
/// computer still sees it: the overlay window is excluded from capture, not hidden). With several viewers one
/// capture serves all of them and cannot omit each viewer's own pointer only, so the pointers stay in the picture
/// (a viewer then sees its own pointer twice, cosmetic); protocol 2 viewers always get the pointer in the picture.
pub fn omit_viewer_pointers() -> bool {
    STREAMS.load(std::sync::atomic::Ordering::Acquire) == 1
        && V3_STREAMS.load(std::sync::atomic::Ordering::Acquire) == 1
}

#[allow(clippy::too_many_arguments)]
fn run_session(
    sh: &Arc<Shared>,
    stream: &mut TcpStream,
    sealer: Sealer,
    opener: Opener,
    id: u64,
    name: &str,
    slot: &Arc<Mutex<SeatSlot>>,
    version: u32,
    mut source: Box<dyn VideoSource>,
) -> String {
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let (tx, rx): (Sender<ToWriter>, Receiver<ToWriter>) = mpsc::channel();
    let (reader, writer_stream) = match (stream.try_clone(), stream.try_clone()) {
        (Ok(r), Ok(w)) => (r, w),
        (Err(e), _) | (_, Err(e)) => return e.to_string(),
    };
    let out = Arc::new(OutQueue::default());
    let sent_payload = Arc::new(AtomicU64::new(0));
    let acked_payload = Arc::new(AtomicU64::new(0));
    let dead = Arc::new(AtomicBool::new(false));
    let cc = Arc::new(Mutex::new(Congestion::new(
        sh.cfg.start_bitrate_kbps,
        800,
        sh.cfg.max_bitrate_kbps.max(sh.cfg.start_bitrate_kbps),
    )));
    let screen = Arc::new(Mutex::new(source.screen()));
    let writer = {
        let (out, sent, dead) = (out.clone(), sent_payload.clone(), dead.clone());
        std::thread::Builder::new()
            .name("KeyMate Remote Send".into())
            .spawn(move || write_loop(sealer, writer_stream, out, sent, dead))
    };
    let writer = match writer {
        Ok(w) => w,
        Err(e) => return e.to_string(),
    };
    {
        let (slot, screen, out, cc, acked) = (
            slot.clone(),
            screen.clone(),
            out.clone(),
            cc.clone(),
            acked_payload.clone(),
        );
        let _ = std::thread::Builder::new()
            .name("KeyMate Remote Input".into())
            .spawn(move || read_loop(reader, opener, tx, slot, screen, out, cc, acked));
    }
    let reason = produce(
        sh,
        id,
        name,
        slot,
        version,
        source.as_mut(),
        &out,
        &sent_payload,
        &acked_payload,
        &dead,
        &cc,
        &rx,
        &screen,
    );
    // let the last control record (Bye) leave, then stop the writer
    out.close();
    let _ = writer.join();
    reason
}

/// The session loop: control from the UI, then frames from the source into the send queue while the congestion
/// window has room.
#[allow(clippy::too_many_arguments)]
fn produce(
    sh: &Arc<Shared>,
    id: u64,
    name: &str,
    slot: &Arc<Mutex<SeatSlot>>,
    version: u32,
    source: &mut dyn VideoSource,
    out: &OutQueue,
    sent_payload: &AtomicU64,
    acked_payload: &AtomicU64,
    dead: &AtomicBool,
    cc: &Mutex<Congestion>,
    rx: &Receiver<ToWriter>,
    screen: &Mutex<ScreenRect>,
) -> String {
    let v3 = version >= 3;
    let mut seq: u64 = 0;
    let mut acked: u64 = 0;
    let mut last_ping = Instant::now() - Duration::from_secs(10);
    let mut fps_window = (Instant::now(), 0u32);
    let mut perm = lock(slot).perm;
    let mut perm_sent = perm;
    let mut set_kbps = sh.cfg.start_bitrate_kbps;
    source.set_bitrate_kbps(set_kbps);
    source.set_fps(sh.cfg.fps);
    // v3 viewers draw their own pointer locally
    source.set_omit_viewer_pointer(v3);
    let _stream = StreamGuard::new(v3);
    let lost = || "connection lost".to_string();
    loop {
        // control from the UI
        let (kick, want_perm) = {
            let g = lock(&sh.sessions);
            match g.iter().find(|s| s.id == id) {
                Some(s) => (s.kick.clone(), s.permission),
                None => (Some("removed".into()), perm),
            }
        };
        if let Some(reason) = kick {
            out.push_control(proto::encode_msg(&Msg::Bye {
                reason: reason.clone(),
            }));
            return reason;
        }
        if want_perm != perm {
            perm = want_perm;
            sync_seat(sh, id, name, slot, perm);
        }
        if perm != perm_sent {
            out.push_control(proto::encode_msg(&Msg::Permission { permission: perm }));
            perm_sent = perm;
        }
        if dead.load(Relaxed) {
            return lost();
        }
        // messages from the reader
        loop {
            match rx.try_recv() {
                Ok(ToWriter::Ack(s)) => acked = acked.max(s.min(seq)),
                Ok(ToWriter::Rtt(ms)) => {
                    lock(cc).note_rtt(ms);
                    update_session(sh, id, |s| s.latency_ms = Some(ms));
                }
                Ok(ToWriter::KeyFrame) => source.request_keyframe(),
                Ok(ToWriter::ViewSize(w, h)) => source.set_view_size(w as u32, h as u32),
                Ok(ToWriter::Closed(reason)) => return reason,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return lost(),
            }
        }
        if last_ping.elapsed() >= Duration::from_secs(1) {
            last_ping = Instant::now();
            out.push_control(proto::encode_msg(&Msg::Ping { t: now_ms() }));
        }
        if fps_window.0.elapsed() >= Duration::from_secs(1) {
            let fps = fps_window.1 as f32 / fps_window.0.elapsed().as_secs_f32();
            update_session(sh, id, |s| s.fps = fps);
            fps_window = (Instant::now(), 0);
        }
        // room for another frame? v3: bytes in flight below the congestion window; older viewers: 3 unacked frames
        let blocked = if v3 {
            let inflight = sent_payload
                .load(Relaxed)
                .saturating_sub(acked_payload.load(Relaxed))
                + out.queued_frames() as u64 * 20_000;
            inflight >= lock(cc).window_bytes() || out.queued_frames() >= 2
        } else {
            seq.saturating_sub(acked) >= 3 || out.queued_frames() >= 2
        };
        if blocked {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        if v3 {
            if out.take_need_key() {
                source.request_keyframe();
            }
            let target = lock(cc).target_kbps();
            if target.abs_diff(set_kbps) * 100 > set_kbps * 3 {
                set_kbps = target;
                source.set_bitrate_kbps(target);
            }
        }
        match source.next_frame(Duration::from_millis(8)) {
            Ok(Some(f)) => {
                *lock(screen) = source.screen();
                seq += 1;
                let payload = f.data.len();
                let record = if v3 {
                    proto::encode_video(
                        &proto::VideoHeader {
                            id: seq,
                            capture_ms: f.capture_ms,
                            sent_us: 0,
                            width: f.width,
                            height: f.height,
                            codec: f.codec,
                            keyframe: f.keyframe,
                        },
                        &f.data,
                    )
                } else {
                    proto::encode_frame(
                        proto::FrameHeader {
                            seq,
                            width: f.width,
                            height: f.height,
                        },
                        &f.data,
                    )
                };
                if out.push_video(VideoItem {
                    record,
                    keyframe: f.keyframe,
                    payload,
                }) {
                    fps_window.1 += 1;
                    update_session(sh, id, |s| s.frames_sent = seq);
                }
            }
            Ok(None) => {}
            Err(e) => return format!("screen capture failed: {e}"),
        }
    }
}

/// Applies a session's input in order; consecutive pointer moves are coalesced into the newest one.
fn apply_loop(rx: Receiver<SeatInput>, slot: Arc<Mutex<SeatSlot>>) {
    let mut next = None;
    loop {
        let si = match next.take() {
            Some(si) => si,
            None => match rx.recv() {
                Ok(si) => si,
                Err(_) => return,
            },
        };
        let si = if matches!(si, SeatInput::Move { .. }) {
            let mut last = si;
            while let Ok(more) = rx.try_recv() {
                if matches!(more, SeatInput::Move { .. }) {
                    last = more;
                } else {
                    next = Some(more);
                    break;
                }
            }
            last
        } else {
            si
        };
        let start = Instant::now();
        let mut g = lock(&slot);
        let SeatSlot { sink, held, .. } = &mut *g;
        if let Some(s) = sink.as_mut() {
            match s.apply(&si) {
                Ok(()) => held.note(&si),
                Err(e) => eprintln!("keymate-remote: input refused: {e}"),
            }
        }
        drop(g);
        let took = start.elapsed();
        if took > Duration::from_millis(500) {
            eprintln!(
                "keymate-remote: delivering one input took {} ms",
                took.as_millis()
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn read_loop(
    mut stream: TcpStream,
    mut opener: Opener,
    tx: Sender<ToWriter>,
    slot: Arc<Mutex<SeatSlot>>,
    screen: Arc<Mutex<ScreenRect>>,
    out: Arc<OutQueue>,
    cc: Arc<Mutex<Congestion>>,
    acked_payload: Arc<AtomicU64>,
) {
    // Input is applied on its own thread so one slow or stuck delivery (an app that does not answer, a person
    // the seat must wait for) never freezes the session: reading, pings and acks keep flowing, and queued pointer
    // moves collapse into the latest one.
    let (apply_tx, apply_rx) = mpsc::sync_channel::<SeatInput>(512);
    let apply_slot = slot.clone();
    let _ = std::thread::Builder::new()
        .name("keymate-remote-apply".into())
        .spawn(move || apply_loop(apply_rx, apply_slot));
    let reason = loop {
        let rec = match opener.recv(&mut stream) {
            Ok(r) => r,
            Err(Error::Crypto) => break "a message failed authentication".to_string(),
            Err(_) => break "connection lost".to_string(),
        };
        let msg = match proto::decode(&rec) {
            Ok(Record::Msg(m)) => m,
            _ => break "protocol error".to_string(),
        };
        match msg {
            Msg::Input(input) => {
                let scr = *lock(&screen);
                let perm = lock(&slot).perm;
                if let Some(si) = translate(&input, perm, scr) {
                    if let Err(mpsc::TrySendError::Full(_)) = apply_tx.try_send(si) {
                        eprintln!("keymate-remote: input dropped, the desktop is not keeping up");
                    }
                }
            }
            Msg::Ack { seq } => {
                let _ = tx.send(ToWriter::Ack(seq));
            }
            Msg::Report(r) => {
                acked_payload.fetch_max(r.bytes_total, Relaxed);
                lock(&cc).on_report(&r, out.dropped(), Instant::now());
            }
            Msg::RequestKeyframe => {
                let _ = tx.send(ToWriter::KeyFrame);
            }
            Msg::ViewSize { width, height } => {
                let _ = tx.send(ToWriter::ViewSize(width, height));
            }
            Msg::Ping { t } => out.push_control(proto::encode_msg(&Msg::Pong {
                t,
                host_ms: now_ms(),
            })),
            Msg::Pong { t, .. } => {
                let rtt = now_ms().saturating_sub(t).min(60_000) as u32;
                let _ = tx.send(ToWriter::Rtt(rtt));
            }
            Msg::Bye { .. } => break "left".to_string(),
            _ => {}
        }
    };
    let _ = tx.send(ToWriter::Closed(reason));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_filter() {
        for ip in [
            "192.168.1.5",
            "10.0.0.1",
            "172.16.4.4",
            "127.0.0.1",
            "169.254.1.1",
            "::1",
            "fe80::1",
            "fd00::5",
            "::ffff:192.168.0.2",
        ] {
            assert!(is_lan(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "172.32.0.1", "2001:4860::8888", "::ffff:8.8.8.8"] {
            assert!(!is_lan(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn translate_respects_permission() {
        let scr = ScreenRect {
            x: 0,
            y: 0,
            width: 1001,
            height: 501,
        };
        let mv = Input::Move { x: 0.5, y: 0.5 };
        assert_eq!(translate(&mv, Permission::ViewOnly, scr), None);
        assert_eq!(
            translate(&mv, Permission::PointerOnly, scr),
            Some(SeatInput::Move { x: 500, y: 250 })
        );
        let k = Input::Key {
            vk: 0x41,
            down: true,
        };
        assert_eq!(translate(&k, Permission::PointerOnly, scr), None);
        assert!(translate(&k, Permission::FullInput, scr).is_some());
        // The Windows key is dropped on a Windows host; on a Mac host VK_LWIN is ⌘ and is allowed.
        let win = translate(
            &Input::Key {
                vk: 0x5B,
                down: true,
            },
            Permission::FullInput,
            scr,
        );
        if cfg!(windows) {
            assert_eq!(win, None);
        } else {
            assert!(win.is_some());
        }
        assert_eq!(
            translate(
                &Input::Text {
                    text: "a\u{7}b".into()
                },
                Permission::FullInput,
                scr
            ),
            Some(SeatInput::Text("ab".into()))
        );
    }

    #[test]
    fn names_are_sanitized() {
        assert_eq!(sanitize_name("  Sam\n "), "Sam");
        assert_eq!(sanitize_name("\u{1b}"), "Remote person");
        assert_eq!(sanitize_name(&"x".repeat(100)).len(), 32);
    }
}
