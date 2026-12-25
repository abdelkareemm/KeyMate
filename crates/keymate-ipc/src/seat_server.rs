//! App side of the seat pipe: accepts seat connections and hands each request to a [`SeatHandler`].
//!
//! Every connection is one seat. The first request must be `register`; the handler may block it while the person
//! at the PC approves or denies. When the connection ends for any reason the handler's `unregister` runs, so a
//! crashed agent never leaves a seat behind.
use crate::pipe::{self, Event, Listener, Pipe};
use crate::seat::{
    error_json, read_seat_frame, seat_frame_bytes, seat_pipe_name_for_session, SeatInfo, SeatKind,
    SeatReply, SeatRequest,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// Who is connecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatPeer {
    pub pid: u32,
    /// Executable name of the client process.
    pub process: String,
}

/// Implemented by the app.
pub trait SeatHandler: Send + Sync + 'static {
    /// Registers a seat (may block for approval). `Err` is sent back as the refusal reason.
    fn register(&self, peer: &SeatPeer, name: &str, kind: SeatKind) -> Result<SeatInfo, String>;
    /// Handles one request of a registered seat.
    fn request(&self, seat: u8, request: &SeatRequest) -> Result<SeatReply, String>;
    /// The connection of `seat` ended.
    fn unregister(&self, seat: u8);
}

struct Inner {
    name: String,
    handler: Arc<dyn SeatHandler>,
    stop: Event,
    stopping: AtomicBool,
    pipes: Mutex<Vec<Arc<Pipe>>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

/// The seat pipe server.
pub struct SeatServer {
    inner: Arc<Inner>,
    accept: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl SeatServer {
    /// Server on the current session's seat pipe.
    pub fn new(handler: Arc<dyn SeatHandler>) -> std::io::Result<SeatServer> {
        Self::with_pipe_name(
            seat_pipe_name_for_session(pipe::current_session_id()),
            handler,
        )
    }

    pub fn with_pipe_name(
        name: impl Into<String>,
        handler: Arc<dyn SeatHandler>,
    ) -> std::io::Result<SeatServer> {
        Ok(SeatServer {
            inner: Arc::new(Inner {
                name: name.into(),
                handler,
                stop: Event::new()?,
                stopping: AtomicBool::new(false),
                pipes: Mutex::new(Vec::new()),
                threads: Mutex::new(Vec::new()),
            }),
            accept: Mutex::new(None),
        })
    }

    pub fn pipe_name(&self) -> &str {
        &self.inner.name
    }

    /// Starts listening (idempotent).
    pub fn start(&self) -> std::io::Result<()> {
        let mut t = lock(&self.accept);
        if t.is_some() {
            return Ok(());
        }
        let sddl = pipe::pipe_sddl(&pipe::current_user_sid()?);
        let inner = self.inner.clone();
        *t = Some(
            std::thread::Builder::new()
                .name("keymate-seat-accept".into())
                .spawn(move || inner.accept_loop(sddl))?,
        );
        Ok(())
    }

    /// Disconnects every seat and stops listening (idempotent; each seat's `unregister` runs).
    pub fn stop(&self) {
        if self.inner.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        self.inner.stop.set();
        for p in lock(&self.inner.pipes).drain(..) {
            p.cancel();
        }
        if let Some(t) = lock(&self.accept).take() {
            let _ = t.join();
        }
        let threads = std::mem::take(&mut *lock(&self.inner.threads));
        for t in threads {
            let _ = t.join();
        }
    }

    /// Number of open seat connections.
    pub fn connections(&self) -> usize {
        lock(&self.inner.pipes).len()
    }
}

impl Drop for SeatServer {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Inner {
    fn accept_loop(self: Arc<Self>, sddl: String) {
        while !self.stopping.load(Ordering::SeqCst) {
            let listener = match Listener::create(&self.name, &sddl) {
                Ok(l) => l,
                Err(_) => {
                    if self.stop.wait(Duration::from_secs(2)) {
                        return;
                    }
                    continue;
                }
            };
            let Ok(p) = listener.accept(&self.stop) else {
                continue;
            };
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            let p = Arc::new(p);
            lock(&self.pipes).push(p.clone());
            let me = self.clone();
            if let Ok(h) = std::thread::Builder::new()
                .name("keymate-seat".into())
                .spawn(move || me.session(p))
            {
                let mut th = lock(&self.threads);
                th.retain(|t| !t.is_finished());
                th.push(h);
            }
        }
    }

    fn send(p: &Pipe, v: &serde_json::Value) -> bool {
        match seat_frame_bytes(v) {
            Ok(b) => p.write_all(&b, Some(Duration::from_secs(10))).is_ok(),
            Err(_) => false,
        }
    }

    fn session(self: Arc<Self>, p: Arc<Pipe>) {
        let seat = self.session_inner(&p);
        if let Some(s) = seat {
            self.handler.unregister(s);
        }
        p.cancel();
        lock(&self.pipes).retain(|x| !Arc::ptr_eq(x, &p));
    }

    fn session_inner(&self, p: &Pipe) -> Option<u8> {
        let pid = p.client_process_id().unwrap_or(0);
        let peer = SeatPeer {
            pid,
            process: if pid != 0 {
                pipe::process_name(pid)
            } else {
                String::new()
            },
        };
        // registration: first frame within 30 s
        let first = read_seat_frame(&mut p.reader(Some(Duration::from_secs(30)))).ok()??;
        let (id, req) = SeatRequest::from_json(&first);
        let seat = match req {
            Ok(SeatRequest::Register { name, kind }) => {
                match self.handler.register(&peer, &name, kind) {
                    Ok(info) => {
                        let s = info.seat;
                        if !Self::send(p, &SeatReply::Registered(info).to_json(id)) {
                            return Some(s);
                        }
                        s
                    }
                    Err(e) => {
                        Self::send(p, &error_json(id, &e));
                        return None;
                    }
                }
            }
            Ok(_) => {
                Self::send(p, &error_json(id, "register first"));
                return None;
            }
            Err(e) => {
                Self::send(p, &error_json(id, &e));
                return None;
            }
        };
        loop {
            if self.stopping.load(Ordering::SeqCst) {
                return Some(seat);
            }
            let frame = match read_seat_frame(&mut p.reader(None)) {
                Ok(Some(f)) => f,
                _ => return Some(seat),
            };
            let (id, req) = SeatRequest::from_json(&frame);
            let reply = match req {
                Ok(SeatRequest::Unregister) => {
                    Self::send(p, &SeatReply::Done.to_json(id));
                    return Some(seat);
                }
                Ok(SeatRequest::Register { .. }) => error_json(id, "already registered"),
                Ok(r) => match self.handler.request(seat, &r) {
                    Ok(rep) => rep.to_json(id),
                    Err(e) => error_json(id, &e),
                },
                Err(e) => error_json(id, &e),
            };
            if !Self::send(p, &reply) {
                return Some(seat);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seat::{SeatInfo, SeatKind, SeatReply, SeatRequest};
    use crate::{SeatClient, SeatError};
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct Fake {
        requests: AtomicUsize,
        unregistered: AtomicUsize,
    }

    impl SeatHandler for Fake {
        fn register(&self, _: &SeatPeer, name: &str, kind: SeatKind) -> Result<SeatInfo, String> {
            if name == "nope" {
                return Err("denied by the person at the PC".into());
            }
            Ok(SeatInfo {
                seat: 3,
                user_id: "seat-3".into(),
                name: name.into(),
                kind,
                color: "#FF8A00".into(),
            })
        }
        fn request(&self, seat: u8, req: &SeatRequest) -> Result<SeatReply, String> {
            assert_eq!(seat, 3);
            self.requests.fetch_add(1, Ordering::SeqCst);
            match req {
                SeatRequest::Key { vk: 0x2E, .. } => Err("refused".into()),
                _ => Ok(SeatReply::Done),
            }
        }
        fn unregister(&self, seat: u8) {
            assert_eq!(seat, 3);
            self.unregistered.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn roundtrip_over_a_real_pipe() {
        let fake = Arc::new(Fake::default());
        let name = format!("KeyMate.Seats.test-{}", std::process::id());
        let server = SeatServer::with_pipe_name(name.clone(), fake.clone()).unwrap();
        server.start().unwrap();
        let mut c = SeatClient::connect_to(&name, Duration::from_secs(3)).unwrap();
        let info = c
            .register("Test agent", SeatKind::Agent, Duration::from_secs(3))
            .unwrap();
        assert_eq!(info.user_id, "seat-3");
        c.move_to(10, 20).unwrap();
        c.type_text("hi").unwrap();
        assert!(matches!(c.key(0x2E, true), Err(SeatError::Refused(_))));
        assert_eq!(fake.requests.load(Ordering::SeqCst), 3);
        drop(c); // connection drop = unregister
        let end = std::time::Instant::now() + Duration::from_secs(2);
        while fake.unregistered.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fake.unregistered.load(Ordering::SeqCst), 1);
        let mut c = SeatClient::connect_to(&name, Duration::from_secs(3)).unwrap();
        assert!(matches!(
            c.register("nope", SeatKind::Remote, Duration::from_secs(3)),
            Err(SeatError::Refused(_))
        ));
        server.stop();
        assert!(matches!(
            SeatClient::connect_to(&name, Duration::from_millis(200)),
            Err(SeatError::Unavailable)
        ));
    }
}
