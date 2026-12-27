//! Unix-domain-socket transport with the same API as the Windows named-pipe module (`pipe.rs`).
//!
//! Sockets live in a per-user directory (`$TMPDIR/keymate-<uid>/`, mode 0700), the equivalent of the Windows
//! pipes' current-user-only DACL: other accounts cannot reach them, and clients refuse a directory they do not
//! own or that others can enter. Blocking operations wake every 50 ms to honour cancellation and deadlines.

use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const SLICE: Duration = Duration::from_millis(50);

/// Manual-reset event (signalled until the owner drops it).
pub(crate) struct Event(Arc<(Mutex<bool>, Condvar)>);

impl Event {
    pub(crate) fn new() -> io::Result<Event> {
        Ok(Event(Arc::new((Mutex::new(false), Condvar::new()))))
    }

    pub(crate) fn set(&self) {
        let (m, c) = &*self.0;
        *m.lock().unwrap_or_else(|p| p.into_inner()) = true;
        c.notify_all();
    }

    /// Waits up to `timeout`; true when signalled.
    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        let (m, c) = &*self.0;
        let g = m.lock().unwrap_or_else(|p| p.into_inner());
        let (g, _) = c
            .wait_timeout_while(g, timeout, |set| !*set)
            .unwrap_or_else(|p| p.into_inner());
        *g
    }

    pub(crate) fn is_set(&self) -> bool {
        *self.0 .0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "pipe operation cancelled")
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "pipe operation timed out")
}

/// One connected socket end (server or client).
pub(crate) struct Pipe {
    stream: UnixStream,
    cancelled: AtomicBool,
}

impl Pipe {
    fn new(stream: UnixStream) -> io::Result<Pipe> {
        stream.set_read_timeout(Some(SLICE))?;
        stream.set_write_timeout(Some(SLICE))?;
        Ok(Pipe {
            stream,
            cancelled: AtomicBool::new(false),
        })
    }

    /// File descriptor (diagnostics only).
    pub(crate) fn raw(&self) -> i32 {
        self.stream.as_raw_fd()
    }

    /// Aborts pending and future operations (any thread).
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub(crate) fn read(&self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<usize> {
        let deadline = timeout.map(|t| Instant::now() + t);
        loop {
            if self.is_cancelled() {
                return Err(cancelled());
            }
            match (&self.stream).read(buf) {
                Ok(n) => return Ok(n),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        return Err(timed_out());
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub(crate) fn write_all(&self, mut buf: &[u8], timeout: Option<Duration>) -> io::Result<()> {
        let deadline = timeout.map(|t| Instant::now() + t);
        while !buf.is_empty() {
            if self.is_cancelled() {
                return Err(cancelled());
            }
            match (&self.stream).write(buf) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "pipe closed")),
                Ok(n) => buf = &buf[n..],
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        return Err(timed_out());
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// A blocking `Read` adaptor with an optional overall deadline.
    pub(crate) fn reader(&self, timeout: Option<Duration>) -> PipeReader<'_> {
        PipeReader {
            pipe: self,
            deadline: timeout.map(|t| Instant::now() + t),
        }
    }

    /// OS-reported client process id of a server socket end.
    pub(crate) fn client_process_id(&self) -> Option<u32> {
        peer_pid(&self.stream)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

pub(crate) struct PipeReader<'a> {
    pipe: &'a Pipe,
    deadline: Option<Instant>,
}

impl io::Read for PipeReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = match self.deadline {
            None => None,
            Some(d) => {
                let now = Instant::now();
                if now >= d {
                    return Err(timed_out());
                }
                Some(d - now)
            }
        };
        self.pipe.read(buf, left)
    }
}

#[cfg(target_os = "macos")]
fn peer_pid(s: &UnixStream) -> Option<u32> {
    const SOL_LOCAL: i32 = 0;
    const LOCAL_PEERPID: i32 = 2;
    let mut pid: i32 = 0;
    let mut len = std::mem::size_of::<i32>() as u32;
    // SAFETY: valid fd, out pointer and length for an int-sized option.
    let r = unsafe {
        getsockopt(
            s.as_raw_fd(),
            SOL_LOCAL,
            LOCAL_PEERPID,
            (&mut pid as *mut i32).cast(),
            &mut len,
        )
    };
    (r == 0 && pid > 0).then_some(pid as u32)
}

#[cfg(target_os = "linux")]
fn peer_pid(s: &UnixStream) -> Option<u32> {
    const SOL_SOCKET: i32 = 1;
    const SO_PEERCRED: i32 = 17;
    let mut cred = [0i32; 3]; // pid, uid, gid
    let mut len = std::mem::size_of_val(&cred) as u32;
    // SAFETY: valid fd, out pointer and length for struct ucred.
    let r = unsafe {
        getsockopt(
            s.as_raw_fd(),
            SOL_SOCKET,
            SO_PEERCRED,
            cred.as_mut_ptr().cast(),
            &mut len,
        )
    };
    (r == 0 && cred[0] > 0).then_some(cred[0] as u32)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn peer_pid(_s: &UnixStream) -> Option<u32> {
    None
}

extern "C" {
    fn getuid() -> u32;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn getsockopt(
        fd: i32,
        level: i32,
        name: i32,
        value: *mut std::ffi::c_void,
        len: *mut u32,
    ) -> i32;
}

fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { getuid() }
}

/// Current user identity, used where Windows uses the SID.
pub fn current_user_sid() -> io::Result<String> {
    Ok(format!("uid-{}", uid()))
}

/// Access description of the socket directory (Windows: a DACL in SDDL).
pub(crate) fn pipe_sddl(user_sid: &str) -> String {
    format!("owner:{user_sid};mode:0700")
}

fn socket_dir() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join(format!("keymate-{}", uid()))
}

fn socket_path(name: &str) -> PathBuf {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    socket_dir().join(format!("{safe}.sock"))
}

/// The directory must be ours and closed to everyone else.
fn trusted_dir() -> io::Result<bool> {
    let m = std::fs::metadata(socket_dir())?;
    Ok(m.is_dir() && m.uid() == uid() && m.mode() & 0o077 == 0)
}

pub(crate) struct Listener {
    listener: UnixListener,
    path: PathBuf,
}

impl Listener {
    pub(crate) fn create(name: &str, _sddl: &str) -> io::Result<Listener> {
        let dir = socket_dir();
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        if !trusted_dir()? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the KeyMate socket folder is not private to this user",
            ));
        }
        let path = socket_path(name);
        // A stale socket from a crashed run: remove it unless something still answers.
        if path.exists() {
            if UnixStream::connect(&path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "another KeyMate is already listening",
                ));
            }
            let _ = std::fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        Ok(Listener { listener, path })
    }

    /// Waits for a client; `stop` aborts the wait.
    pub(crate) fn accept(self, stop: &Event) -> io::Result<Pipe> {
        loop {
            if stop.is_set() {
                return Err(cancelled());
            }
            match self.listener.accept() {
                Ok((s, _)) => {
                    s.set_nonblocking(false)?;
                    return Pipe::new(s);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    stop.wait(SLICE);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Outcome of a client connection attempt.
pub(crate) enum ConnectError {
    /// No server is listening (KeyMate not running) or it stayed busy past the timeout.
    Unavailable,
    /// The socket exists but is not private to the current user.
    Untrusted,
    Io,
}

/// Connects to the named socket (client side), refusing sockets not private to this user.
pub(crate) fn connect(name: &str, timeout: Duration) -> Result<Pipe, ConnectError> {
    let deadline = Instant::now() + timeout;
    let path = socket_path(name);
    loop {
        if path.exists() {
            match trusted_dir() {
                Ok(true) => {}
                Ok(false) => return Err(ConnectError::Untrusted),
                Err(_) => return Err(ConnectError::Io),
            }
            if let Ok(m) = std::fs::symlink_metadata(&path) {
                if m.uid() != uid() {
                    return Err(ConnectError::Untrusted);
                }
            }
            if let Ok(s) = UnixStream::connect(&path) {
                return Pipe::new(s).map_err(|_| ConnectError::Io);
            }
        }
        if Instant::now() >= deadline {
            return Err(ConnectError::Unavailable);
        }
        std::thread::sleep(SLICE.min(deadline.saturating_duration_since(Instant::now())));
    }
}

/// Access description of a connected socket (diagnostics).
pub(crate) fn dacl_sddl(_fd: i32) -> io::Result<String> {
    let m = std::fs::metadata(socket_dir())?;
    Ok(format!(
        "owner:uid-{};mode:{:04o}",
        m.uid(),
        m.mode() & 0o7777
    ))
}

pub(crate) fn current_process_id() -> u32 {
    std::process::id()
}

/// Unix has no Windows-style sessions here: every process of this user counts as the current session
/// (the private socket folder already keeps other accounts out).
pub fn session_of_process(_pid: u32) -> Option<u32> {
    Some(current_session_id())
}

pub fn current_session_id() -> u32 {
    0
}

pub(crate) fn process_name(pid: u32) -> String {
    std::process::Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()
        .map(|o| {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            s.rsplit('/').next().unwrap_or("").to_string()
        })
        .unwrap_or_default()
}
