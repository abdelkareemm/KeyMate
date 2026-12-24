//! Overlapped named-pipe I/O on raw `windows-sys` handles (no async runtime).
//!
//! Every handle is opened with `FILE_FLAG_OVERLAPPED` so one thread can block in a read while another writes on the
//! same pipe (synchronous handles serialize all I/O on a file object). Each operation waits on its own event plus the
//! pipe's cancel event; [`Pipe::cancel`] aborts pending and future operations from any thread.
#![allow(clippy::upper_case_acronyms)]
use std::ffi::c_void;
use std::io;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND,
    ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, TokenUser, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, WaitNamedPipeW,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
/// ReadWrite | CreateNewInstance | Synchronize, the rights the C# server grants the current user.
const PIPE_USER_RIGHTS: u32 = 0x0012_019F;

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Full `\\.\pipe\<name>` path.
pub(crate) fn pipe_path(name: &str) -> Vec<u16> {
    wide(&format!(r"\\.\pipe\{name}"))
}

/// An owned kernel handle closed on drop.
pub(crate) struct Handle(pub(crate) HANDLE);

// SAFETY: kernel handles may be used and closed from any thread.
unsafe impl Send for Handle {}
// SAFETY: as above; all operations used on shared handles are thread-safe kernel calls.
unsafe impl Sync for Handle {}

impl Handle {
    fn valid(h: HANDLE) -> Option<Handle> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Handle(h))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: we own the handle and close it exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

/// A manual-reset event.
pub(crate) struct Event(Handle);

impl Event {
    pub(crate) fn new() -> io::Result<Event> {
        // SAFETY: no security attributes, manual reset, initially non-signalled, unnamed.
        let h = unsafe { CreateEventW(null(), 1, 0, null()) };
        Handle::valid(h)
            .map(Event)
            .ok_or_else(io::Error::last_os_error)
    }

    pub(crate) fn set(&self) {
        // SAFETY: valid event handle.
        unsafe { SetEvent(self.0 .0) };
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0 .0
    }

    /// Waits up to `timeout`; true when signalled.
    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        // SAFETY: valid event handle.
        unsafe { WaitForSingleObject(self.0 .0, millis(Some(timeout))) == WAIT_OBJECT_0 }
    }

    pub(crate) fn is_set(&self) -> bool {
        self.wait(Duration::ZERO)
    }
}

fn millis(t: Option<Duration>) -> u32 {
    match t {
        None => INFINITE,
        Some(d) => d.as_millis().min(u128::from(INFINITE - 1)) as u32,
    }
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "pipe operation cancelled")
}

/// One connected pipe end (server or client).
pub(crate) struct Pipe {
    handle: Handle,
    cancel: Event,
    is_cancelled: AtomicBool,
}

enum Op<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

impl Pipe {
    fn from_handle(handle: Handle) -> io::Result<Pipe> {
        Ok(Pipe {
            handle,
            cancel: Event::new()?,
            is_cancelled: AtomicBool::new(false),
        })
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.handle.0
    }

    /// Aborts pending and future operations (any thread).
    pub(crate) fn cancel(&self) {
        self.is_cancelled.store(true, Ordering::SeqCst);
        self.cancel.set();
        // SAFETY: valid handle; a null OVERLAPPED cancels every pending operation on it.
        unsafe { CancelIoEx(self.handle.0, null()) };
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.is_cancelled.load(Ordering::SeqCst)
    }

    /// Runs one overlapped operation to completion, cancellation or timeout. Returns bytes transferred.
    fn run(&self, op: Op<'_>, timeout: Option<Duration>) -> io::Result<usize> {
        if self.is_cancelled() {
            return Err(cancelled());
        }
        let done = Event::new()?;
        // SAFETY: OVERLAPPED is plain data; all-zero is its documented initial state.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = done.raw();
        let h = self.handle.0;
        let is_read = matches!(op, Op::Read(_));
        // SAFETY: buffers and `ov` outlive the operation: this function always waits for completion (below) before
        // returning, including after cancellation.
        let ok = unsafe {
            match op {
                Op::Read(buf) => ReadFile(
                    h,
                    buf.as_mut_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    null_mut(),
                    &mut ov,
                ),
                Op::Write(buf) => WriteFile(
                    h,
                    buf.as_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    null_mut(),
                    &mut ov,
                ),
            }
        };
        if ok == 0 {
            // SAFETY: trivially safe.
            let e = unsafe { GetLastError() };
            match e {
                ERROR_IO_PENDING => {
                    let handles = [done.raw(), self.cancel.raw()];
                    // SAFETY: both handles are valid for the duration of the wait.
                    let w =
                        unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, millis(timeout)) };
                    if w != WAIT_OBJECT_0 {
                        // Cancelled or timed out: abort this operation and wait until the kernel lets go of `ov`.
                        // SAFETY: `ov` is the pending operation's OVERLAPPED.
                        unsafe { CancelIoEx(h, &ov) };
                        let mut n = 0u32;
                        // SAFETY: waits (bWait = TRUE) for the cancelled operation to finish.
                        let finished = unsafe { GetOverlappedResult(h, &ov, &mut n, 1) };
                        if finished != 0 {
                            // Completed in the race window: report the real result.
                            return Ok(n as usize);
                        }
                        return Err(if w == WAIT_TIMEOUT {
                            io::Error::new(io::ErrorKind::TimedOut, "pipe operation timed out")
                        } else {
                            cancelled()
                        });
                    }
                }
                ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA if is_read => {
                    return Ok(0)
                }
                _ => return Err(io::Error::from_raw_os_error(e as i32)),
            }
        }
        let mut n = 0u32;
        // SAFETY: the operation has completed (or completed synchronously); this only collects its result.
        if unsafe { GetOverlappedResult(h, &ov, &mut n, 1) } == 0 {
            // SAFETY: trivially safe.
            let e = unsafe { GetLastError() };
            return match e {
                ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA if is_read => Ok(0),
                ERROR_OPERATION_ABORTED => Err(cancelled()),
                _ => Err(io::Error::from_raw_os_error(e as i32)),
            };
        }
        Ok(n as usize)
    }

    pub(crate) fn read(&self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.run(Op::Read(buf), timeout)
    }

    pub(crate) fn write_all(&self, mut buf: &[u8], timeout: Option<Duration>) -> io::Result<()> {
        let deadline = timeout.map(|t| Instant::now() + t);
        while !buf.is_empty() {
            let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            let n = self.run(Op::Write(buf), left)?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "pipe closed"));
            }
            buf = &buf[n..];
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

    /// OS-reported client process id of a server pipe end.
    pub(crate) fn client_process_id(&self) -> Option<u32> {
        let mut pid = 0u32;
        // SAFETY: valid server pipe handle and out pointer.
        let ok = unsafe { GetNamedPipeClientProcessId(self.handle.0, &mut pid) };
        (ok != 0 && pid != 0).then_some(pid)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        // SAFETY: valid handle; no operation can be pending because every `run` waits for completion.
        unsafe { CancelIoEx(self.handle.0, null()) };
    }
}

pub(crate) struct PipeReader<'a> {
    pipe: &'a Pipe,
    deadline: Option<Instant>,
}

impl io::Read for PipeReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self
            .deadline
            .map(|d| d.saturating_duration_since(Instant::now()));
        if left == Some(Duration::ZERO) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "pipe operation timed out",
            ));
        }
        self.pipe.read(buf, left)
    }
}

// ------------------------------------------------------------------ security

/// The current user's SID as an SDDL string (`S-1-5-21-...`).
pub fn current_user_sid() -> io::Result<String> {
    with_current_user_sid(|sid| {
        let mut text: *mut u16 = null_mut();
        // SAFETY: `sid` is a valid SID; the output string is LocalAlloc'ed and freed below.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(take_wide(text))
    })
}

fn with_current_user_sid<T>(f: impl FnOnce(*mut c_void) -> io::Result<T>) -> io::Result<T> {
    let mut token: HANDLE = null_mut();
    // SAFETY: pseudo handle of the current process; token handle is owned below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = Handle(token);
    let mut needed = 0u32;
    // SAFETY: size query with a null buffer.
    unsafe { GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    // u64 storage keeps the TOKEN_USER suitably aligned.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: buffer is at least `needed` bytes.
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the buffer now holds a TOKEN_USER whose SID points into the same buffer.
    let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
    f(sid)
}

/// SDDL of the server pipe: owner = the current user (explicit, because an elevated administrator's default owner is
/// BUILTIN\\Administrators, which clients would reject as "not owned by the current user"); deny NETWORK (`NU`)
/// everything; allow the current user read/write/create-instance.
pub(crate) fn pipe_sddl(user_sid: &str) -> String {
    format!("O:{user_sid}D:P(D;;GA;;;NU)(A;;0x{PIPE_USER_RIGHTS:08x};;;{user_sid})")
}

struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    fn from_sddl(sddl: &str) -> io::Result<SecurityDescriptor> {
        let w = wide(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: valid NUL-terminated SDDL; the descriptor is LocalFree'd on drop.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(SecurityDescriptor(sd))
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(self.0) };
    }
}

/// A listening (not yet connected) server pipe instance.
pub(crate) struct Listener {
    pipe: Pipe,
}

impl Listener {
    #[cfg(test)]
    pub(crate) fn raw(&self) -> HANDLE {
        self.pipe.raw()
    }

    pub(crate) fn create(name: &str, sddl: &str) -> io::Result<Listener> {
        let sd = SecurityDescriptor::from_sddl(sddl)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        let path = pipe_path(name);
        // SAFETY: valid path, attributes and descriptor for the duration of the call.
        let h = unsafe {
            CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                &sa,
            )
        };
        let handle = Handle::valid(h).ok_or_else(io::Error::last_os_error)?;
        Ok(Listener {
            pipe: Pipe::from_handle(handle)?,
        })
    }

    /// Waits for a client; `stop` aborts the wait.
    pub(crate) fn accept(self, stop: &Event) -> io::Result<Pipe> {
        let done = Event::new()?;
        // SAFETY: zeroed OVERLAPPED is the documented initial state.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = done.raw();
        let h = self.pipe.raw();
        // SAFETY: `ov` stays alive until the operation completes (we always wait below).
        let ok = unsafe { ConnectNamedPipe(h, &mut ov) };
        if ok == 0 {
            // SAFETY: trivially safe.
            match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => return Ok(self.pipe),
                ERROR_IO_PENDING => {
                    let handles = [done.raw(), stop.raw()];
                    // SAFETY: valid handles.
                    let w = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                    let mut n = 0u32;
                    if w != WAIT_OBJECT_0 {
                        // SAFETY: cancel the pending connect and wait for the kernel to release `ov`.
                        unsafe {
                            CancelIoEx(h, &ov);
                            GetOverlappedResult(h, &ov, &mut n, 1);
                        }
                        return Err(cancelled());
                    }
                    // SAFETY: completed operation.
                    if unsafe { GetOverlappedResult(h, &ov, &mut n, 1) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                e => return Err(io::Error::from_raw_os_error(e as i32)),
            }
        }
        Ok(self.pipe)
    }
}

/// Outcome of a client connection attempt.
pub(crate) enum ConnectError {
    /// No server is listening (KeyMate not running) or it stayed busy past the timeout.
    Unavailable,
    /// The pipe exists but is not owned by the current user.
    Untrusted,
    Io,
}

/// Connects to `\\.\pipe\<name>` (client side), like `NamedPipeClientStream` with `PipeOptions.CurrentUserOnly`.
pub(crate) fn connect(name: &str, timeout: Duration) -> Result<Pipe, ConnectError> {
    let path = pipe_path(name);
    let deadline = Instant::now() + timeout;
    loop {
        // SAFETY: valid path; identification-level impersonation only.
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                null_mut(),
            )
        };
        if let Some(handle) = Handle::valid(h) {
            if !owned_by_current_user(handle.0) {
                return Err(ConnectError::Untrusted);
            }
            return Pipe::from_handle(handle).map_err(|_| ConnectError::Io);
        }
        // SAFETY: trivially safe.
        let e = unsafe { GetLastError() };
        let left = deadline.saturating_duration_since(Instant::now());
        match e {
            ERROR_PIPE_BUSY if !left.is_zero() => {
                // SAFETY: valid path.
                unsafe { WaitNamedPipeW(path.as_ptr(), millis(Some(left)).max(1)) };
            }
            ERROR_FILE_NOT_FOUND | ERROR_PIPE_BUSY => return Err(ConnectError::Unavailable),
            _ => return Err(ConnectError::Io),
        }
    }
}

fn owned_by_current_user(h: HANDLE) -> bool {
    let mut owner: *mut c_void = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: valid handle; `sd` is LocalFree'd below and `owner` points into it.
    let rc = unsafe {
        GetSecurityInfo(
            h,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        )
    };
    if rc != 0 {
        return false;
    }
    let _free = SecurityDescriptor(sd);
    // SAFETY: both SIDs are valid for the duration of the comparison.
    with_current_user_sid(|me| Ok(unsafe { EqualSid(owner, me) } != 0)).unwrap_or(false)
}

/// DACL of a pipe handle as SDDL.
pub(crate) fn dacl_sddl(h: HANDLE) -> io::Result<String> {
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: valid handle; descriptor freed by the guard.
    let rc = unsafe {
        GetSecurityInfo(
            h,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        )
    };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let sd = SecurityDescriptor(sd);
    let mut text: *mut u16 = null_mut();
    // SAFETY: valid descriptor; output string freed below.
    if unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd.0,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let s = take_wide(text);
    Ok(s)
}

/// Copies and frees a LocalAlloc'ed NUL-terminated UTF-16 string.
fn take_wide(text: *mut u16) -> String {
    // SAFETY: `text` is a NUL-terminated UTF-16 string allocated with LocalAlloc by the API that returned it.
    unsafe {
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text as *mut c_void);
        s
    }
}

// ------------------------------------------------------------------ processes

pub(crate) fn current_process_id() -> u32 {
    // SAFETY: trivially safe.
    unsafe { GetCurrentProcessId() }
}

/// Windows session of a process.
pub fn session_of_process(pid: u32) -> Option<u32> {
    let mut s = 0u32;
    // SAFETY: valid out pointer.
    (unsafe { ProcessIdToSessionId(pid, &mut s) } != 0).then_some(s)
}

/// Windows session of the current process.
pub fn current_session_id() -> u32 {
    session_of_process(current_process_id()).unwrap_or(0)
}

/// Process name without extension (`Process.ProcessName`), or empty when it cannot be queried.
pub(crate) fn process_name(pid: u32) -> String {
    // SAFETY: limited query right only; handle owned below.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let Some(h) = Handle::valid(h) else {
        return String::new();
    };
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: buffer and length are valid.
    if unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) }
        == 0
    {
        return String::new();
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
    match file.rfind('.') {
        Some(i) if i > 0 => file[..i].to_string(),
        _ => file.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Port of "Security: pipe ACL grants only the current user and denies network logons".
    #[test]
    fn pipe_acl_grants_only_the_current_user_and_denies_network_logons() {
        let me = current_user_sid().unwrap();
        let name = format!("KeyMate.Sdk.acl-test-{}", keymate_core::time::new_guid_n());
        let l = Listener::create(&name, &pipe_sddl(&me)).unwrap();
        let sddl = dacl_sddl(l.raw()).unwrap();
        let aces: Vec<&str> = sddl
            .split('(')
            .skip(1)
            .map(|a| a.trim_end_matches(')'))
            .collect();
        let allows: Vec<_> = aces.iter().filter(|a| a.starts_with("A;")).collect();
        let denies: Vec<_> = aces.iter().filter(|a| a.starts_with("D;")).collect();
        assert!(sddl.starts_with("D:P"), "DACL inherits: {sddl}");
        assert_eq!(allows.len(), 1, "{sddl}");
        // Windows renders some well-known account SIDs as aliases (built-in Administrator -> LA, Guest -> LG).
        let alias = match me.rsplit('-').next() {
            Some("500") => Some("LA"),
            Some("501") => Some("LG"),
            _ => None,
        };
        assert!(
            allows[0].ends_with(&format!(";;;{me}"))
                || alias.is_some_and(|a| allows[0].ends_with(&format!(";;;{a}"))),
            "{sddl}"
        );
        assert!(
            denies.iter().any(|d| d.ends_with(";;;NU")),
            "network not denied: {sddl}"
        );
    }
}
