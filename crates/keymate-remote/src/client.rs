//! Client side of a remote session (used by the Remote Desktop page of KeyMate.exe and the loopback tests).
//!
//! [`connect`] performs the pairing handshake and returns a [`Connection`]: a receiver of
//! [`ClientEvent`]s (status, decoded frames, latency) filled by a background thread, and a cloneable
//! [`InputSender`] for the remote person's input.

use std::net::{Shutdown, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::crypto::{self, Role, Sealer};
use crate::proto::{self, Codec, Input, Msg, Permission, Record, Report, VideoHeader};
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
    /// A decoded frame, already in the form the viewer uploads (so the UI thread does no conversion).
    Frame {
        seq: u64,
        width: usize,
        height: usize,
        image: eframe::egui::ColorImage,
        bytes: usize,
        /// Host Unix milliseconds when the screen was captured (0 from protocol 1/2 hosts).
        capture_ms: u64,
    },
    /// An H.264 access unit for the viewer's decoder (only when `H.264` was offered in
    /// [`ConnectOptions::codecs`]). Deltas the viewer cannot keep up with are dropped, then everything until the
    /// next keyframe; the client has already asked the host for that keyframe.
    Video {
        id: u64,
        capture_ms: u64,
        keyframe: bool,
        width: usize,
        height: usize,
        /// Annex-B bytes, SPS/PPS in front of keyframes.
        data: Vec<u8>,
    },
    /// Round-trip time to the host.
    Latency(u32),
    /// The session ended (reason for the person).
    Closed(String),
}

/// Counts what arrives for the host's [`Report`]s.
#[derive(Default)]
struct VideoStats {
    bytes_total: u64,
    last_id: u64,
    frames: u32,
    lost: u32,
    trend_us: i64,
    abs_dev_us: u64,
    devs: u32,
    prev: Option<(Instant, u64)>,
    since: Option<Instant>,
    min_delay_us: Option<i64>,
}

impl VideoStats {
    fn note(&mut self, h: &VideoHeader, len: usize, now: Instant) {
        self.bytes_total += len as u64;
        if self.last_id != 0 && h.id > self.last_id + 1 {
            self.lost += (h.id - self.last_id - 1).min(u32::MAX as u64) as u32;
        }
        self.last_id = self.last_id.max(h.id);
        self.frames += 1;
        self.since.get_or_insert(now);
        if let Some((pt, ps)) = self.prev {
            // arrival gap minus send gap: positive when the path is queueing more and more
            let d = now.duration_since(pt).as_micros() as i64 - (h.sent_us as i64 - ps as i64);
            self.trend_us += d;
            self.abs_dev_us += d.unsigned_abs();
            self.devs += 1;
        }
        self.prev = Some((now, h.sent_us));
        if h.sent_us > 0 {
            let d = crate::host::now_us() as i64 - h.sent_us as i64;
            self.min_delay_us = Some(self.min_delay_us.map_or(d, |m| m.min(d)));
        }
    }

    fn due(&self, now: Instant) -> bool {
        self.since
            .is_some_and(|s| now.duration_since(s) >= Duration::from_millis(50))
    }

    fn take_report(&mut self, now: Instant) -> Report {
        let r = Report {
            last_id: self.last_id,
            bytes_total: self.bytes_total,
            frames: self.frames,
            lost: self.lost,
            interval_ms: self
                .since
                .map(|s| now.duration_since(s).as_millis() as u32)
                .unwrap_or(0),
            delay_trend_us: self.trend_us.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
            jitter_us: (self.abs_dev_us / self.devs.max(1) as u64).min(u32::MAX as u64) as u32,
            min_delay_us: self.min_delay_us.take(),
        };
        self.frames = 0;
        self.lost = 0;
        self.trend_us = 0;
        self.abs_dev_us = 0;
        self.devs = 0;
        self.since = None;
        r
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Sends input to the host. Cheap to clone; errors mean the session is over.
#[derive(Clone)]
pub struct InputSender {
    inner: Arc<Mutex<Writer>>,
    /// Best (lowest round trip) host clock estimate so far: (round trip ms, host clock minus ours in ms).
    clock: Arc<Mutex<Option<(u32, i64)>>>,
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

    /// Asks the host for a keyframe (the decoder lost sync). Only for hosts that negotiated protocol 3.
    pub fn request_keyframe(&self) -> Result<()> {
        self.send_msg(&Msg::RequestKeyframe)
    }

    /// Host clock minus this computer's clock in milliseconds, from the ping with the shortest round trip so far
    /// (`None` until a protocol 3 host answered a ping). Lets the viewer turn the host's capture timestamps into a
    /// glass-to-glass latency even when the two clocks differ.
    pub fn clock_offset_ms(&self) -> Option<i64> {
        lock(&self.clock).map(|c| c.1)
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
    connect_with(addr, code, name, timeout, ConnectOptions::default())
}

/// What a viewer announces and wants.
#[derive(Clone)]
pub struct ConnectOptions {
    /// Protocol range (oldest, newest).
    pub versions: (u32, u32),
    /// Video codecs this viewer can decode, best first (`"h264"`, `"jpeg"`). JPEG is always decodable here.
    pub codecs: Vec<String>,
    pub wake: Wake,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        ConnectOptions {
            versions: (crate::MIN_PROTOCOL_VERSION, crate::PROTOCOL_VERSION),
            codecs: vec!["jpeg".into()],
            wake: Arc::new(|| {}),
        }
    }
}

impl ConnectOptions {
    pub fn with_codecs(codecs: &[String]) -> ConnectOptions {
        ConnectOptions {
            codecs: codecs.to_vec(),
            ..ConnectOptions::default()
        }
    }
}

/// [`connect`] with explicit [`ConnectOptions`].
pub fn connect_with(
    addr: &str,
    code: &str,
    name: &str,
    timeout: Duration,
    opts: ConnectOptions,
) -> Result<Connection> {
    connect_impl(addr, code, name, timeout, opts)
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
    connect_with(
        addr,
        code,
        name,
        timeout,
        ConnectOptions {
            wake,
            ..ConnectOptions::default()
        },
    )
}

/// Newest compressed picture waiting for the decoder (`.1` is set when the connection ended); a newer picture
/// replaces one that was never decoded, so a slow decoder skips frames instead of falling behind.
type JpegSlot = Arc<(Mutex<(Option<(u64, u64, Vec<u8>)>, bool)>, Condvar)>;

/// [`connect`] announcing the protocol range `versions` (oldest, newest) instead of this build's; used
/// by tests that check how hosts handle older and newer viewers.
pub fn connect_speaking(
    addr: &str,
    code: &str,
    name: &str,
    timeout: Duration,
    versions: (u32, u32),
) -> Result<Connection> {
    connect_with(
        addr,
        code,
        name,
        timeout,
        ConnectOptions {
            versions,
            ..ConnectOptions::default()
        },
    )
}

fn connect_impl(
    addr: &str,
    code: &str,
    name: &str,
    timeout: Duration,
    opts: ConnectOptions,
) -> Result<Connection> {
    let ConnectOptions {
        versions,
        codecs,
        wake,
    } = opts;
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
            codecs: codecs.clone(),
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
        clock: Arc::new(Mutex::new(None)),
    };
    let ack = input.clone();
    let slot: JpegSlot = Arc::new((Mutex::new((Default::default(), false)), Condvar::new()));
    {
        let (slot, tx, wake) = (slot.clone(), tx.clone(), wake.clone());
        std::thread::Builder::new()
            .name("KeyMate Remote Decode".into())
            .spawn(move || {
                let mut jpeg = crate::decode::JpegDecoder;
                loop {
                    let (seq, capture_ms, data) = {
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
                    let bytes = data.len();
                    let Ok(mut pics) = crate::decode::VideoDecoder::decode(&mut jpeg, &data) else {
                        continue;
                    };
                    let Some(p) = pics.pop() else { continue };
                    let ev = ClientEvent::Frame {
                        seq,
                        width: p.width,
                        height: p.height,
                        // converted here so the UI thread only hands the picture to the GPU
                        image: eframe::egui::ColorImage::from_rgba_premultiplied(
                            [p.width, p.height],
                            &p.rgba,
                        ),
                        bytes,
                        capture_ms,
                    };
                    match tx.try_send(ev) {
                        Err(mpsc::TrySendError::Disconnected(_)) => return,
                        _ => wake(),
                    }
                }
            })?;
    }
    let rx_wake = wake.clone();
    // The host stops sending while its bytes in flight are unreported, so a report is due 50 ms after the
    // first record of an interval even when no further record arrives (a lone keyframe on a still screen).
    let stats_rx = Arc::new(Mutex::new(VideoStats::default()));
    {
        let (stats, reporter) = (stats_rx.clone(), input.clone());
        let _ = std::thread::Builder::new()
            .name("KeyMate Remote Report".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_millis(20));
                let now = Instant::now();
                let report = {
                    let mut st = lock(&stats);
                    st.due(now).then(|| st.take_report(now))
                };
                if let Some(r) = report {
                    if reporter.send_msg(&Msg::Report(r)).is_err() {
                        return;
                    }
                }
            });
    }
    std::thread::Builder::new()
        .name("KeyMate Remote Receive".into())
        .spawn(move || {
            let mut pending = Some(first);
            let stats = stats_rx;
            let mut need_key = false;
            let reason = loop {
                let msg = match pending.take() {
                    Some(m) => Ok(m),
                    None => match opener.recv(&mut stream) {
                        Ok(rec) => match proto::decode(&rec) {
                            Ok(Record::Msg(m)) => Ok(m),
                            Ok(Record::Frame(h, jpeg)) => {
                                // protocol 1/2 host: acknowledge first so it keeps streaming; decoding happens on
                                // its own thread and only ever on the newest picture
                                let _ = ack.send_msg(&Msg::Ack { seq: h.seq });
                                let (m, cv) = &*slot;
                                lock(m).0 = Some((h.seq, 0, jpeg.to_vec()));
                                cv.notify_one();
                                continue;
                            }
                            Ok(Record::Video(h, data)) => {
                                let now = Instant::now();
                                {
                                    let mut st = lock(&stats);
                                    st.note(&h, data.len(), now);
                                    if st.due(now) {
                                        let _ = ack.send_msg(&Msg::Report(st.take_report(now)));
                                    }
                                }
                                match h.codec {
                                    Codec::Jpeg => {
                                        let (m, cv) = &*slot;
                                        lock(m).0 = Some((h.id, h.capture_ms, data.to_vec()));
                                        cv.notify_one();
                                    }
                                    Codec::H264 => {
                                        if need_key && !h.keyframe {
                                            continue;
                                        }
                                        let ev = ClientEvent::Video {
                                            id: h.id,
                                            capture_ms: h.capture_ms,
                                            keyframe: h.keyframe,
                                            width: h.width as usize,
                                            height: h.height as usize,
                                            data: data.to_vec(),
                                        };
                                        match tx.try_send(ev) {
                                            Ok(()) => {
                                                need_key = false;
                                                rx_wake();
                                            }
                                            Err(mpsc::TrySendError::Full(_)) => {
                                                // the viewer cannot keep up: skip to the next keyframe
                                                need_key = true;
                                                let _ = ack.send_msg(&Msg::RequestKeyframe);
                                            }
                                            Err(mpsc::TrySendError::Disconnected(_)) => {
                                                break "closed".to_string()
                                            }
                                        }
                                    }
                                }
                                continue;
                            }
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
                        ..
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
                    Ok(Msg::Pong { t, host_ms }) => {
                        let now = crate::host::now_ms();
                        let rtt = now.saturating_sub(t).min(60_000) as u32;
                        if host_ms > 0 {
                            // the host stamped its clock about half way through the round trip
                            let offset = host_ms as i64 - (t as i64 + now as i64) / 2;
                            let mut c = lock(&ack.clock);
                            if c.is_none_or(|(best, _)| rtt <= best) {
                                *c = Some((rtt, offset));
                            }
                        }
                        ClientEvent::Latency(rtt)
                    }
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
