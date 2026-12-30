//! Optional self-hosted TCP rendezvous. Both desktops dial out; after pairing sockets,
//! this service forwards opaque bytes. Remote pairing, encryption and approval remain
//! end to end in the existing remote protocol. No key or desktop record is parsed here.
use crate::{Error, Result};
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

pub const DEFAULT_RELAY_PORT: u16 = 47412;
const MAGIC: &[u8; 8] = b"KMRLY001";
const ROOM_LEN: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayConfig {
    /// Reachable relay hostname/IP and TCP port, for example relay.example.net:47412.
    pub endpoint: String,
    /// Random rendezvous identifier. It is separate from the one-use pairing code.
    pub room: String,
}
impl RelayConfig {
    pub fn new(endpoint: impl Into<String>) -> Result<Self> {
        let endpoint = endpoint.into().trim().to_owned();
        if endpoint.is_empty() || endpoint.contains('/') || endpoint.contains(char::is_whitespace) {
            return Err(Error::Protocol(
                "provide a relay hostname or IP address".into(),
            ));
        }
        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes)
            .map_err(|_| Error::Protocol("cannot create relay room".into()))?;
        let room = bytes.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Self { endpoint, room })
    }
    pub fn address(&self) -> String {
        format!("relay://{}/{}", self.endpoint, self.room)
    }
    pub fn parse(address: &str) -> Result<Self> {
        let Some(address) = address.strip_prefix("relay://") else {
            return Err(Error::Protocol("expected relay://host:port/room".into()));
        };
        let Some((endpoint, room)) = address.split_once('/') else {
            return Err(Error::Protocol("relay address is missing its room".into()));
        };
        let config = Self {
            endpoint: endpoint.to_owned(),
            room: room.to_ascii_lowercase(),
        };
        config.validate()?;
        Ok(config)
    }
    fn validate(&self) -> Result<()> {
        if self.endpoint.is_empty()
            || self.endpoint.contains('/')
            || self.endpoint.contains(char::is_whitespace)
            || self.room.len() != ROOM_LEN
            || !self.room.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Protocol("invalid relay endpoint or room".into()));
        }
        Ok(())
    }
}

/// Resolves both IPv4 and IPv6 and tries every returned address within one deadline.
pub(crate) fn connect_tcp(
    address: &str,
    default_port: u16,
    timeout: Duration,
) -> Result<TcpStream> {
    let address = address.trim();
    let target = if address.starts_with('[') {
        if address.ends_with(']') {
            format!("{address}:{default_port}")
        } else {
            address.to_owned()
        }
    } else if address.matches(':').count() > 1 {
        format!("[{address}]:{default_port}")
    } else if address
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
    {
        address.to_owned()
    } else {
        format!("{address}:{default_port}")
    };
    let addresses: Vec<_> = target
        .to_socket_addrs()
        .map_err(|e| Error::Protocol(format!("cannot resolve {target}: {e}")))?
        .collect();
    let deadline = Instant::now() + timeout;
    let mut last = None;
    for (index, socket) in addresses.iter().enumerate() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        // A blackholed first address must not consume the entire dual-stack budget.
        let per_address = left / (addresses.len() - index) as u32;
        match TcpStream::connect_timeout(socket, per_address.max(Duration::from_millis(1))) {
            Ok(stream) => return Ok(stream),
            Err(error) => last = Some(error),
        }
    }
    Err(last
        .map(Error::Io)
        .unwrap_or_else(|| Error::Protocol(format!("no reachable address for {target}"))))
}

fn register(config: &RelayConfig, host: bool, timeout: Duration) -> Result<TcpStream> {
    config.validate()?;
    let mut stream = connect_tcp(&config.endpoint, DEFAULT_RELAY_PORT, timeout)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(MAGIC)?;
    stream.write_all(&[if host { b'H' } else { b'C' }])?;
    stream.write_all(config.room.to_ascii_lowercase().as_bytes())?;
    Ok(stream)
}

pub(crate) fn connect_viewer(config: &RelayConfig, timeout: Duration) -> Result<TcpStream> {
    let mut stream = register(config, false, timeout)?;
    let mut status = [0u8; 1];
    stream.read_exact(&mut status)?;
    if status != [2] {
        return Err(Error::Protocol(
            "the relay host is not ready; wait for its invite and retry".into(),
        ));
    }
    Ok(stream)
}

/// Register a host socket without consuming its paired end-to-end protocol bytes.
pub(crate) fn register_host(config: &RelayConfig, timeout: Duration) -> Result<TcpStream> {
    let mut stream = register(config, true, timeout)?;
    let mut status = [0u8; 1];
    stream.read_exact(&mut status)?;
    if status != [1] {
        return Err(Error::Protocol(
            "relay room is busy or the relay is full".into(),
        ));
    }
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    Ok(stream)
}

pub(crate) fn wait_for_viewer(stream: &mut TcpStream) -> Result<bool> {
    let mut status = [0u8; 1];
    match stream.read_exact(&mut status) {
        Ok(()) if status == [2] => Ok(true),
        Ok(()) => Err(Error::Protocol("relay rejected the rendezvous".into())),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e.into()),
    }
}

#[derive(Clone, Debug)]
pub struct RelayServerConfig {
    pub bind: SocketAddr,
    pub max_connections: usize,
    pub max_waiting_rooms: usize,
    pub waiting_timeout: Duration,
    pub idle_timeout: Duration,
}
impl Default for RelayServerConfig {
    fn default() -> Self {
        Self {
            bind: ([127, 0, 0, 1], DEFAULT_RELAY_PORT).into(),
            max_connections: 128,
            max_waiting_rooms: 64,
            waiting_timeout: Duration::from_secs(60),
            idle_timeout: Duration::from_secs(60),
        }
    }
}
struct Waiting {
    id: u64,
    peer: mpsc::SyncSender<Peer>,
}
struct Shared {
    config: RelayServerConfig,
    stop: AtomicBool,
    next: AtomicU64,
    count: AtomicUsize,
    rooms: Mutex<HashMap<String, Waiting>>,
    sockets: Mutex<HashMap<u64, TcpStream>>,
}
/// Forwards bytes as they arrive: whatever one read returns is written at once (no waiting to fill a buffer, no
/// per-frame buffering); a 64 kB buffer keeps a 100 kB video frame to two reads.
fn pump(from: &mut TcpStream, to: &mut TcpStream) -> std::io::Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        to.write_all(&buf[..n])?;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}
struct Peer {
    id: u64,
    stream: TcpStream,
    shared: Arc<Shared>,
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
        lock(&self.shared.sockets).remove(&self.id);
        self.shared.count.fetch_sub(1, Ordering::AcqRel);
    }
}
/// An operator-controlled relay. Drop closes every socket, including active tunnels.
pub struct RelayServer {
    shared: Arc<Shared>,
    address: SocketAddr,
    listener: Option<thread::JoinHandle<()>>,
}
impl RelayServer {
    pub fn start(config: RelayServerConfig) -> Result<Self> {
        if config.max_connections == 0
            || config.max_waiting_rooms == 0
            || config.waiting_timeout.is_zero()
            || config.idle_timeout.is_zero()
        {
            return Err(Error::Protocol("relay limits must be positive".into()));
        }
        let listener = TcpListener::bind(config.bind)?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            config,
            stop: AtomicBool::new(false),
            next: AtomicU64::new(1),
            count: AtomicUsize::new(0),
            rooms: Mutex::new(HashMap::new()),
            sockets: Mutex::new(HashMap::new()),
        });
        let state = shared.clone();
        let listener = thread::Builder::new()
            .name("KeyMate relay listener".into())
            .spawn(move || {
                while !state.stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if state.count.load(Ordering::Acquire) >= state.config.max_connections {
                                continue;
                            }
                            let id = state.next.fetch_add(1, Ordering::AcqRel);
                            let Ok(copy) = stream.try_clone() else {
                                continue;
                            };
                            state.count.fetch_add(1, Ordering::AcqRel);
                            lock(&state.sockets).insert(id, copy);
                            let peer = Peer {
                                id,
                                stream,
                                shared: state.clone(),
                            };
                            let _ = thread::Builder::new()
                                .name("KeyMate relay connection".into())
                                .spawn(move || {
                                    if let Err(e) = handle(peer) {
                                        eprintln!("relay handler: {e}");
                                    }
                                });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10))
                        }
                        Err(_) => thread::sleep(Duration::from_millis(100)),
                    }
                }
            })?;
        Ok(Self {
            shared,
            address,
            listener: Some(listener),
        })
    }
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }
    pub fn connections(&self) -> usize {
        self.shared.count.load(Ordering::Acquire)
    }
}
impl Drop for RelayServer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
        for socket in lock(&self.shared.sockets).values() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        lock(&self.shared.rooms).clear();
    }
}

fn handle(mut peer: Peer) -> Result<()> {
    peer.stream.set_nonblocking(false)?;
    peer.stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    peer.stream
        .set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut request = [0u8; 8 + 1 + ROOM_LEN];
    peer.stream.read_exact(&mut request)?;
    if &request[..8] != MAGIC || !request[9..].iter().all(u8::is_ascii_hexdigit) {
        return Err(Error::Protocol("invalid relay registration".into()));
    }
    let room = String::from_utf8_lossy(&request[9..]).to_ascii_lowercase();
    match request[8] {
        b'C' => {
            let waiting = lock(&peer.shared.rooms).remove(&room);
            if let Some(waiting) = waiting {
                let _ = waiting.peer.try_send(peer);
            } else {
                peer.stream.write_all(&[0])?;
            }
            Ok(())
        }
        b'H' => {
            let (send, receive) = mpsc::sync_channel(1);
            {
                let mut rooms = lock(&peer.shared.rooms);
                if rooms.len() >= peer.shared.config.max_waiting_rooms || rooms.contains_key(&room)
                {
                    peer.stream.write_all(&[0])?;
                    return Ok(());
                }
                rooms.insert(
                    room.clone(),
                    Waiting {
                        id: peer.id,
                        peer: send,
                    },
                );
            }
            let result = (|| {
                peer.stream.write_all(&[1])?;
                peer.stream
                    .set_read_timeout(Some(Duration::from_millis(1)))?;
                let deadline = Instant::now() + peer.shared.config.waiting_timeout;
                let mut client = loop {
                    if peer.shared.stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                        return Ok(());
                    }
                    let mut probe = [0u8; 1];
                    match peer.stream.peek(&mut probe) {
                        Ok(0) => return Ok(()),
                        Ok(_) => {
                            return Err(Error::Protocol(
                                "unexpected data before relay pairing".into(),
                            ))
                        }
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        Err(error) => return Err(error.into()),
                    }
                    match receive.recv_timeout(Duration::from_millis(100)) {
                        Ok(client) => break client,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => return Ok(()),
                    }
                };
                peer.stream.write_all(&[2])?;
                client.stream.write_all(&[2])?;
                let timeout = peer.shared.config.idle_timeout;
                peer.stream.set_read_timeout(Some(timeout))?;
                client.stream.set_read_timeout(Some(timeout))?;
                peer.stream.set_write_timeout(Some(timeout))?;
                client.stream.set_write_timeout(Some(timeout))?;
                let _ = peer.stream.set_nodelay(true);
                let _ = client.stream.set_nodelay(true);
                let mut from_host = peer.stream.try_clone()?;
                let mut to_client = client.stream.try_clone()?;
                thread::scope(|scope| {
                    scope.spawn(|| {
                        let _ = pump(&mut from_host, &mut to_client);
                        let _ = to_client.shutdown(Shutdown::Both);
                    });
                    let _ = pump(&mut client.stream, &mut peer.stream);
                    let _ = peer.stream.shutdown(Shutdown::Both);
                    let _ = client.stream.shutdown(Shutdown::Both);
                });
                Ok(())
            })();
            let mut rooms = lock(&peer.shared.rooms);
            if rooms
                .get(&room)
                .is_some_and(|waiting| waiting.id == peer.id)
            {
                rooms.remove(&room);
            }
            result
        }
        _ => Err(Error::Protocol("invalid relay role".into())),
    }
}

/// `KeyMate.exe --relay [bind]`: runs a relay server in the foreground until Enter is pressed (or stdin closes).
/// `bind` defaults to `127.0.0.1:47412`; put a TLS-terminating proxy in front of it for Internet use.
pub fn cli_main(args: &[String]) -> std::process::ExitCode {
    let bind = args
        .first()
        .map(String::as_str)
        .unwrap_or("127.0.0.1:47412");
    let run = || -> std::result::Result<(), Box<dyn std::error::Error>> {
        let relay = RelayServer::start(RelayServerConfig {
            bind: bind.parse()?,
            ..Default::default()
        })?;
        println!(
            "KeyMate relay listening on {}. Press Enter to stop.",
            relay.local_addr()
        );
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok(())
    };
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("KeyMate relay: {e}");
            std::process::ExitCode::from(1)
        }
    }
}
