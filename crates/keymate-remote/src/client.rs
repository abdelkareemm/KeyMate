//! Client side of a remote session (used by the Remote Desktop page of KeyMate.exe and the loopback tests).
//!
//! [`connect`] performs the pairing handshake and returns a [`Connection`]: a receiver of
//! [`ClientEvent`]s (status, decoded frames, latency) filled by a background thread, and a cloneable
//! [`InputSender`] for the remote person's input.

use std::net::{Shutdown, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::crypto::{self, Role, Sealer};
use crate::proto::{self, Input, Msg, Permission, Record};
use crate::{Error, Result};

/// What the viewer shows.
#[derive(Debug)]
pub enum ClientEvent {
    /// Paired; waiting for the host person to accept.
    Waiting,
    /// Accepted.
    Welcome {
        host: String,
        permission: Permission,
        color: Option<String>,
        /// Host OS (an empty name from version 1 hosts means Windows).
        os: crate::keys::Os,
    },
    /// Protocol version negotiated with the host (sent right after `Welcome`).
    Negotiated(u32),
    /// The host changed what this person may do.
    Permission(Permission),
    /// A decoded frame (RGBA).
    Frame {
        seq: u64,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
        bytes: usize,
    },
    /// Round-trip time to the host.
    Latency(u32),
    /// The session ended (reason for the person).
    Closed(String),
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Sends input to the host. Cheap to clone; errors mean the session is over.
#[derive(Clone)]
pub struct InputSender {
    inner: Arc<Mutex<Writer>>,
}

struct Writer {
    sealer: Sealer,
    stream: TcpStream,
    open: bool,
}

impl InputSender {
    fn send_msg(&self, m: &Msg) -> Result<()> {
        let mut w = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !w.open {
            return Err(Error::Protocol("disconnected".into()));
        }
        let Writer { sealer, stream, .. } = &mut *w;
        let r = sealer.send(stream, &proto::encode_msg(m));
        if r.is_err() {
            w.open = false;
        }
        r
    }

    pub fn send(&self, input: Input) -> Result<()> {
        self.send_msg(&Msg::Input(input))
    }

    /// Tells the host the size the picture is shown at (only for hosts that negotiated
    /// [`crate::VIEW_SIZE_VERSION`] or newer).
    pub fn send_view_size(&self, width: u16, height: u16) -> Result<()> {
        self.send_msg(&Msg::ViewSize { width, height })
    }

    /// Leaves the session politely.
    pub fn disconnect(&self) {
        let _ = self.send_msg(&Msg::Bye {
            reason: "left".into(),
        });
        let mut w = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        w.open = false;
        let _ = w.stream.shutdown(Shutdown::Write);
    }
}

/// A live connection.
pub struct Connection {
    pub events: Receiver<ClientEvent>,
    pub input: InputSender,
}

/// Connects to `addr` ("host:port" or "host", default port), pairs with `code` and introduces
/// itself as `name`. Returns once the key confirmation has been sent; the host's answer (waiting,
/// welcome, denied) arrives as events.
pub fn connect(addr: &str, code: &str, name: &str, timeout: Duration) -> Result<Connection> {
    connect_with_wake(addr, code, name, timeout, Arc::new(|| {}))
}

/// Called from the receive and decode threads whenever an event is waiting, so the UI repaints at once
/// instead of polling.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// [`connect`] with a `wake` callback.
pub fn connect_with_wake(
    addr: &str,
    code: &str,
    name: &str,
    timeout: Duration,
    wake: Wake,
) -> Result<Connection> {
    connect_impl(
        addr,
        code,
        name,
        timeout,
        (crate::MIN_PROTOCOL_VERSION, crate::PROTOCOL_VERSION),
        wake,
    )
}

/// Newest compressed picture waiting for the decoder (`.1` is set when the connection ended); a newer picture
/// replaces one that was never decoded, so a slow decoder skips frames instead of falling behind.
type JpegSlot = Arc<(Mutex<(Option<(u64, Vec<u8>)>, bool)>, Condvar)>;

/// [`connect`] announcing the protocol range `versions` (oldest, newest) instead of this build's; used
/// by tests that check how hosts handle older and newer viewers.
pub fn connect_speaking(
    addr: &str,
    code: &str,
    name: &str,
    timeout: Duration,
    versions: (u32, u32),
) -> Result<Connection> {
    connect_impl(addr, code, name, timeout, versions, Arc::new(|| {}))
}

fn connect_impl(
    addr: &str,
    code: &str,
    name: &str,
    timeout: Duration,
    versions: (u32, u32),
    wake: Wake,
) -> Result<Connection> {
    let mut stream = if addr.trim().starts_with("relay://") {
        crate::relay::connect_viewer(&crate::relay::RelayConfig::parse(addr.trim())?, timeout)?
    } else {
        crate::relay::connect_tcp(addr, crate::DEFAULT_PORT, timeout)?
    };
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(timeout.max(Duration::from_secs(5))))?;
    let (mut sealer, mut opener) = crypto::handshake(&mut stream, Role::Client, code)?;
    sealer.send(
        &mut stream,
        &proto::encode_msg(&Msg::Hello {
            name: name.to_string(),
            version: versions.1,
            min_version: versions.0,
            os: crate::keys::Os::current().name().into(),
            codecs: Vec::new(),
        }),
    )?;
    // The host's first record proves it derived the same key: a wrong code fails here.
    let first = match opener.recv(&mut stream) {
        Ok(r) => r,
        Err(Error::Crypto) | Err(Error::Io(_)) => {
            return Err(Error::Pairing("wrong code, or the invite has expired"))
        }
        Err(e) => return Err(e),
    };
    let first = match proto::decode(&first)? {
        Record::Msg(m) => m,
        Record::Frame(..) | Record::Video(..) => {
            return Err(Error::Protocol("unexpected frame".into()))
        }
    };
    if let Msg::Denied { reason } = &first {
        return Err(Error::Denied(reason.clone()));
    }
    stream.set_read_timeout(None)?;
    let (tx, rx) = mpsc::sync_channel(16);
    let input = InputSender {
        inner: Arc::new(Mutex::new(Writer {
            sealer,
            stream: stream.try_clone()?,
            open: true,
        })),
    };
    let ack = input.clone();
    let slot: JpegSlot = Arc::new((Mutex::new((None, false)), Condvar::new()));
    {
        let (slot, tx, wake) = (slot.clone(), tx.clone(), wake.clone());
        std::thread::Builder::new()
            .name("KeyMate Remote Decode".into())
            .spawn(move || loop {
                let (seq, jpeg) = {
                    let (m, cv) = &*slot;
                    let mut g = lock(m);
                    loop {
                        if let Some(f) = g.0.take() {
                            break f;
                        }
                        if g.1 {
                            return;
                        }
                        g = cv.wait(g).unwrap_or_else(|p| p.into_inner());
                    }
                };
                if let Ok((w, hgt, rgba)) = crate::capture::decode_jpeg(&jpeg) {
                    let ev = ClientEvent::Frame {
                        seq,
                        width: w,
                        height: hgt,
                        rgba,
                        bytes: jpeg.len(),
                    };
                    match tx.try_send(ev) {
                        Err(mpsc::TrySendError::Disconnected(_)) => return,
                        _ => wake(),
                    }
                }
            })?;
    }
    let rx_wake = wake.clone();
    std::thread::Builder::new()
        .name("KeyMate Remote Receive".into())
        .spawn(move || {
            let mut pending = Some(first);
            let reason = loop {
                let msg = match pending.take() {
                    Some(m) => Ok(m),
                    None => match opener.recv(&mut stream) {
                        Ok(rec) => match proto::decode(&rec) {
                            Ok(Record::Msg(m)) => Ok(m),
                            Ok(Record::Frame(h, jpeg)) => {
                                // acknowledge first so the host keeps streaming; decoding happens on its own
                                // thread and only ever on the newest picture
                                let _ = ack.send_msg(&Msg::Ack { seq: h.seq });
                                let (m, cv) = &*slot;
                                lock(m).0 = Some((h.seq, jpeg.to_vec()));
                                cv.notify_one();
                                continue;
                            }
                            Ok(Record::Video(..)) => continue,
                            Err(e) => Err(e),
                        },
                        Err(e) => Err(e),
                    },
                };
                let ev = match msg {
                    Ok(Msg::Waiting) => ClientEvent::Waiting,
                    Ok(Msg::Welcome {
                        host,
                        permission,
                        color,
                        os,
                        version,
                    }) => {
                        let _ = tx.try_send(ClientEvent::Welcome {
                            host,
                            permission,
                            color,
                            os: crate::keys::Os::from_name(&os),
                        });
                        ClientEvent::Negotiated(version)
                    }
                    Ok(Msg::Permission { permission }) => ClientEvent::Permission(permission),
                    Ok(Msg::Ping { t }) => {
                        let _ = ack.send_msg(&Msg::Pong {
                            t,
                            host_ms: crate::host::now_ms(),
                        });
                        continue;
                    }
                    Ok(Msg::Pong { t, .. }) => ClientEvent::Latency(
                        crate::host::now_ms().saturating_sub(t).min(60_000) as u32,
                    ),
                    Ok(Msg::Denied { reason }) | Ok(Msg::Bye { reason }) => break reason,
                    Ok(_) => continue,
                    Err(Error::Crypto) => break "a message failed authentication".into(),
                    Err(_) => break "the connection was lost".into(),
                };
                if matches!(tx.try_send(ev), Err(mpsc::TrySendError::Disconnected(_))) {
                    break "closed".into();
                }
                rx_wake();
            };
            {
                let (m, cv) = &*slot;
                lock(m).1 = true;
                cv.notify_one();
            }
            let _ = tx.send(ClientEvent::Closed(reason));
            rx_wake();
            let _ = stream.shutdown(Shutdown::Both);
        })?;
    // Measure latency from the client side too.
    let pinger = input.clone();
    let _ = std::thread::Builder::new()
        .name("KeyMate Remote Ping".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            if pinger
                .send_msg(&Msg::Ping {
                    t: crate::host::now_ms(),
                })
                .is_err()
            {
                break;
            }
        });
    Ok(Connection { events: rx, input })
}
