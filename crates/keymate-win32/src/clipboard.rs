//! Per-user clipboards on one shared desktop.
//!
//! Windows has one system clipboard per session. To give each person their own copy/paste, the broker keeps one
//! snapshot per user and swaps the matching one onto the system clipboard just before that user pastes:
//!
//! * **Copy attribution.** Every clipboard change (`WM_CLIPBOARDUPDATE`) is snapshotted (all data formats) and
//!   assigned to the user who pressed a copy shortcut (Ctrl+C, Ctrl+X, Ctrl+Insert, Shift+Delete) within the last
//!   3 s; otherwise to the user who clicked last (context-menu "Copy") within 10 s; otherwise it is unowned (copied
//!   by something outside KeyMate) and becomes the shared baseline.
//! * **Paste.** When a user presses Ctrl (prefetch) or a paste shortcut (Ctrl+V, Shift+Insert), the router asks
//!   [`ClipboardBroker::request`]. If someone else's copy is on the clipboard, the broker writes this user's snapshot
//!   (or the baseline when they never copied, so nobody pastes another person's copy) on its own thread; the router
//!   holds the paste keystroke until the swap is done (bounded wait).
//! * **Privacy.** Snapshots live in memory only, are never logged or persisted, and are dropped when routing stops.
//!   Content marked `ExcludeClipboardContentFromMonitorProcessing` (password managers) is not snapshotted. Swapped-in
//!   data is marked `CanIncludeInClipboardHistory = 0` and `CanUploadToCloudClipboard = 0` so swaps do not flood
//!   Win+V history or the cloud clipboard.
//!
//! Limits (documented in docs/compatibility.md): a paste through a context menu or toolbar uses whatever is on the
//! system clipboard (the clicking user's copy is not swapped in); formats that are GDI handles (CF_BITMAP, metafiles,
//! palettes, private/GDI-object ranges) are not copied (CF_BITMAP is re-synthesised by Windows from CF_DIB); a format
//! larger than 32 MB, or snapshots past 64 MB in total, are skipped.

use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, EnumClipboardFormats,
    GetClipboardData, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW,
    RemoveClipboardFormatListener, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, PostMessageW,
    PostQuitMessage, RegisterClassW, HWND_MESSAGE, MSG, WM_APP, WM_CLIPBOARDUPDATE, WM_CLOSE,
    WNDCLASSW,
};

use crate::util::wide;

const WM_KM_SWAP: u32 = WM_APP + 0x31;
const COPY_HINT: Duration = Duration::from_secs(3);
const CLICK_HINT: Duration = Duration::from_secs(10);
const MAX_FORMAT_BYTES: usize = 32 << 20;
const MAX_SLOT_BYTES: usize = 64 << 20;

/// One clipboard snapshot: (format, bytes) pairs in the order Windows enumerated them.
#[derive(Clone, Default)]
struct Slot {
    formats: Vec<(u32, Vec<u8>)>,
    bytes: usize,
    at: Option<Instant>,
}

/// What the UI may show about a user's clipboard (never its contents).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardSlotInfo {
    pub user_id: Arc<str>,
    pub formats: usize,
    pub bytes: usize,
    pub age_ms: u64,
    /// This user's copy is the one on the system clipboard now.
    pub on_system_clipboard: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardStats {
    pub copies_attributed: u64,
    pub copies_unowned: u64,
    pub swaps: u64,
    pub swap_failures: u64,
    pub skipped_private: u64,
}

#[derive(Default)]
struct State {
    slots: HashMap<Arc<str>, Slot>,
    baseline: Slot,
    /// Whose copy is on the system clipboard (None = baseline / unowned).
    owner: Option<Arc<str>>,
    want: Option<(u64, Arc<str>)>,
    copy_hint: Option<(Arc<str>, Instant)>,
    click_hint: Option<(Arc<str>, Instant)>,
    own_seq: u32,
    stats: ClipboardStats,
}

struct Inner {
    state: Mutex<State>,
    hwnd: AtomicIsize,
    next_ticket: AtomicU64,
    done_ticket: AtomicU64,
}

/// Keeps one clipboard per user (see module docs). Dropping it stops the thread and forgets all snapshots; the system
/// clipboard keeps whatever is on it.
pub struct ClipboardBroker {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
}

impl ClipboardBroker {
    /// Starts the broker thread (its own message-only window; clipboard calls may block on other applications'
    /// delayed rendering, so they never run on the input thread).
    pub fn start() -> crate::Result<ClipboardBroker> {
        let inner = Arc::new(Inner {
            state: Mutex::new(State::default()),
            hwnd: AtomicIsize::new(0),
            next_ticket: AtomicU64::new(1),
            done_ticket: AtomicU64::new(0),
        });
        let (tx, rx) = std::sync::mpsc::sync_channel::<crate::Result<()>>(1);
        let i2 = inner.clone();
        let thread = std::thread::Builder::new()
            .name("keymate-clipboard".into())
            .spawn(move || thread_main(i2, tx))
            .map_err(|_| crate::Error::Thread("clipboard thread spawn"))?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(ClipboardBroker {
                inner,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err(crate::Error::Thread("clipboard thread did not start")),
        }
    }

    /// `user` pressed a copy/cut shortcut: the next clipboard change is theirs.
    pub fn note_copy(&self, user: &Arc<str>) {
        if let Ok(mut s) = self.inner.state.lock() {
            s.copy_hint = Some((user.clone(), Instant::now()));
        }
    }

    /// `user` clicked: a clipboard change without a copy shortcut (context menu) is attributed to them.
    pub fn note_click(&self, user: &Arc<str>) {
        if let Ok(mut s) = self.inner.state.lock() {
            match &s.click_hint {
                Some((u, _)) if Arc::ptr_eq(u, user) || **u == **user => {
                    s.click_hint = Some((u.clone(), Instant::now()))
                }
                _ => s.click_hint = Some((user.clone(), Instant::now())),
            }
        }
    }

    /// Makes `user`'s clipboard the system clipboard. Returns `None` when it already is, else a ticket for
    /// [`ClipboardBroker::is_done`]. Never blocks.
    pub fn request(&self, user: &Arc<str>) -> Option<u64> {
        let mut s = self.inner.state.lock().ok()?;
        if let Some((t, u)) = &s.want {
            if **u == **user {
                return Some(*t);
            }
        }
        let needed = match &s.owner {
            Some(o) => **o != **user,
            None => s.slots.contains_key(user),
        };
        // A queued swap for someone else must be superseded even when this user's copy is on the clipboard now.
        if !needed && s.want.is_none() {
            return None;
        }
        let t = self.inner.next_ticket.fetch_add(1, Ordering::AcqRel);
        s.want = Some((t, user.clone()));
        drop(s);
        let hwnd = self.inner.hwnd.load(Ordering::Acquire);
        // SAFETY: posting to our own message-only window (or a stale handle, which fails harmlessly).
        if hwnd == 0 || unsafe { PostMessageW(hwnd as HWND, WM_KM_SWAP, 0, 0) } == 0 {
            self.inner.done_ticket.fetch_max(t, Ordering::AcqRel);
        }
        Some(t)
    }

    /// The swap for `ticket` (and every earlier one) has finished, successfully or not.
    pub fn is_done(&self, ticket: u64) -> bool {
        self.inner.done_ticket.load(Ordering::Acquire) >= ticket
    }

    /// Copies `from`'s clipboard into `to`'s (the next paste by `to` uses it). False if `from` has none.
    pub fn transfer(&self, from: &str, to: &Arc<str>) -> bool {
        let Ok(mut s) = self.inner.state.lock() else {
            return false;
        };
        let Some(slot) = s.slots.get(from).cloned() else {
            return false;
        };
        s.slots.insert(to.clone(), slot);
        if s.owner.as_deref() == Some(&**to) {
            // The receiver's old copy is on the system clipboard: make the next paste re-swap.
            s.owner = Some(Arc::from(""));
        }
        true
    }

    /// Forgets `user`'s clipboard.
    pub fn clear_user(&self, user: &str) {
        if let Ok(mut s) = self.inner.state.lock() {
            s.slots.remove(user);
        }
    }

    pub fn slots(&self) -> Vec<ClipboardSlotInfo> {
        let Ok(s) = self.inner.state.lock() else {
            return Vec::new();
        };
        let mut v: Vec<ClipboardSlotInfo> = s
            .slots
            .iter()
            .map(|(u, slot)| ClipboardSlotInfo {
                user_id: u.clone(),
                formats: slot.formats.len(),
                bytes: slot.bytes,
                age_ms: slot.at.map_or(0, |t| t.elapsed().as_millis() as u64),
                on_system_clipboard: s.owner.as_deref() == Some(&**u),
            })
            .collect();
        v.sort_by(|a, b| a.user_id.cmp(&b.user_id));
        v
    }

    pub fn stats(&self) -> ClipboardStats {
        self.inner
            .state
            .lock()
            .map(|s| s.stats.clone())
            .unwrap_or_default()
    }
}

impl Drop for ClipboardBroker {
    fn drop(&mut self) {
        let hwnd = self.inner.hwnd.swap(0, Ordering::AcqRel);
        if hwnd != 0 {
            // SAFETY: our own window; WM_CLOSE ends its message loop.
            unsafe { PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0) };
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ---------------------------------------------------------------------------------------------- broker thread

thread_local! {
    static INNER: std::cell::RefCell<Option<Arc<Inner>>> = const { std::cell::RefCell::new(None) };
}

struct Formats {
    exclude: u32,
    history: u32,
    cloud: u32,
}

static FORMATS: std::sync::OnceLock<Formats> = std::sync::OnceLock::new();

fn formats() -> &'static Formats {
    FORMATS.get_or_init(|| {
        let reg = |n: &str| {
            let w = wide(n);
            // SAFETY: NUL-terminated name.
            unsafe { RegisterClipboardFormatW(w.as_ptr()) }
        };
        Formats {
            exclude: reg("ExcludeClipboardContentFromMonitorProcessing"),
            history: reg("CanIncludeInClipboardHistory"),
            cloud: reg("CanUploadToCloudClipboard"),
        }
    })
}

fn thread_main(inner: Arc<Inner>, ready: std::sync::mpsc::SyncSender<crate::Result<()>>) {
    let class = wide("KeyMateClipboardBroker");
    // SAFETY: registering a window class with a static wndproc; re-registration fails harmlessly.
    let hwnd = unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        let _ = ready.send(Err(crate::last_error("CreateWindowExW (clipboard)")));
        return;
    }
    INNER.with(|i| *i.borrow_mut() = Some(inner.clone()));
    let _ = formats();
    // The clipboard as it was when routing started is the baseline (unowned).
    {
        let snap = snapshot(hwnd);
        if let Ok(mut s) = inner.state.lock() {
            if let Some(slot) = snap {
                s.baseline = slot;
            }
            // SAFETY: no arguments.
            s.own_seq = unsafe { GetClipboardSequenceNumber() };
        }
    }
    // SAFETY: our own window.
    if unsafe { AddClipboardFormatListener(hwnd) } == 0 {
        let e = crate::last_error("AddClipboardFormatListener");
        // SAFETY: our own window.
        unsafe { DestroyWindow(hwnd) };
        let _ = ready.send(Err(e));
        return;
    }
    inner.hwnd.store(hwnd as isize, Ordering::Release);
    let _ = ready.send(Ok(()));
    // SAFETY: MSG is plain data; standard message loop on this thread.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
        RemoveClipboardFormatListener(hwnd);
        DestroyWindow(hwnd);
    }
    inner.done_ticket.store(u64::MAX, Ordering::Release);
    INNER.with(|i| *i.borrow_mut() = None);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            if let Some(inner) = INNER.with(|i| i.borrow().clone()) {
                on_update(hwnd, &inner);
            }
            0
        }
        WM_KM_SWAP => {
            if let Some(inner) = INNER.with(|i| i.borrow().clone()) {
                on_swap(hwnd, &inner);
            }
            0
        }
        WM_CLOSE => {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: default processing.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn on_update(hwnd: HWND, inner: &Inner) {
    // SAFETY: no arguments.
    let seq = unsafe { GetClipboardSequenceNumber() };
    let owner = {
        let Ok(mut s) = inner.state.lock() else {
            return;
        };
        if seq == s.own_seq {
            return; // our own swap
        }
        let now = Instant::now();
        let hint = |h: &Option<(Arc<str>, Instant)>, within: Duration| {
            h.as_ref()
                .filter(|(_, t)| now.duration_since(*t) <= within)
                .map(|(u, _)| u.clone())
        };
        let owner = hint(&s.copy_hint, COPY_HINT).or_else(|| hint(&s.click_hint, CLICK_HINT));
        s.copy_hint = None;
        owner
    };
    let snap = snapshot(hwnd);
    let Ok(mut s) = inner.state.lock() else {
        return;
    };
    let slot = match snap {
        Some(slot) => slot,
        None => {
            s.stats.skipped_private += 1;
            Slot::default()
        }
    };
    match &owner {
        Some(u) => {
            s.stats.copies_attributed += 1;
            s.slots.insert(u.clone(), slot);
        }
        None => {
            s.stats.copies_unowned += 1;
            s.baseline = slot;
        }
    }
    s.owner = owner;
}

fn on_swap(hwnd: HWND, inner: &Inner) {
    let (ticket, user, data) = {
        let Ok(mut s) = inner.state.lock() else {
            return;
        };
        let Some((t, u)) = s.want.take() else {
            return;
        };
        if s.owner.as_deref() == Some(&*u) {
            inner.done_ticket.fetch_max(t, Ordering::AcqRel);
            return;
        }
        let data = s
            .slots
            .get(&u)
            .cloned()
            .unwrap_or_else(|| s.baseline.clone());
        (t, u, data)
    };
    let ok = write(hwnd, &data);
    if let Ok(mut s) = inner.state.lock() {
        if ok {
            // SAFETY: no arguments.
            s.own_seq = unsafe { GetClipboardSequenceNumber() };
            s.owner = Some(user);
            s.stats.swaps += 1;
        } else {
            s.stats.swap_failures += 1;
        }
    }
    inner.done_ticket.fetch_max(ticket, Ordering::AcqRel);
}

fn open(hwnd: HWND) -> bool {
    for i in 0..20 {
        // SAFETY: opening the clipboard for our own window; closed by the caller.
        if unsafe { OpenClipboard(hwnd) } != 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(if i < 5 { 1 } else { 5 }));
    }
    false
}

/// Formats whose data is not an HGLOBAL (GDI handles, owner-display, private ranges).
fn handle_format(f: u32) -> bool {
    matches!(
        f,
        2 | 3 | 9 | 14 | 0x80 | 0x82 | 0x83 | 0x8E | 0x0200..=0x03FF
    )
}

/// Reads every HGLOBAL format. `None` if the content asks monitors to ignore it (or the clipboard is unavailable).
fn snapshot(hwnd: HWND) -> Option<Slot> {
    if !open(hwnd) {
        return None;
    }
    let f = formats();
    let mut slot = Slot {
        at: Some(Instant::now()),
        ..Slot::default()
    };
    let mut private = false;
    let mut fmt = 0u32;
    loop {
        // SAFETY: the clipboard is open on this thread.
        fmt = unsafe { EnumClipboardFormats(fmt) };
        if fmt == 0 {
            break;
        }
        if fmt == f.exclude {
            private = true;
            break;
        }
        if handle_format(fmt) {
            continue;
        }
        // SAFETY: the clipboard is open; the handle stays owned by the clipboard; we only read it while locked.
        unsafe {
            let h: HANDLE = GetClipboardData(fmt);
            if h.is_null() {
                continue;
            }
            let size = GlobalSize(h);
            if size == 0 || size > MAX_FORMAT_BYTES || slot.bytes + size > MAX_SLOT_BYTES {
                continue;
            }
            let p = GlobalLock(h) as *const u8;
            if p.is_null() {
                continue;
            }
            let bytes = std::slice::from_raw_parts(p, size).to_vec();
            GlobalUnlock(h);
            slot.bytes += size;
            slot.formats.push((fmt, bytes));
        }
    }
    // SAFETY: opened above.
    unsafe { CloseClipboard() };
    (!private).then_some(slot)
}

fn write(hwnd: HWND, slot: &Slot) -> bool {
    if !open(hwnd) {
        return false;
    }
    let f = formats();
    // SAFETY: the clipboard is open on this thread; each HGLOBAL is handed to the system on success and freed on
    // failure.
    unsafe {
        if EmptyClipboard() == 0 {
            CloseClipboard();
            return false;
        }
        let zero = 0u32.to_ne_bytes();
        let extra = [(f.history, &zero[..]), (f.cloud, &zero[..])];
        let items = slot
            .formats
            .iter()
            .filter(|(fmt, _)| *fmt != f.history && *fmt != f.cloud)
            .map(|(fmt, b)| (*fmt, b.as_slice()))
            .chain(extra.iter().map(|(fmt, b)| (*fmt, *b)));
        for (fmt, bytes) in items {
            if fmt == 0 {
                continue;
            }
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
            if h.is_null() {
                continue;
            }
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                GlobalFree(h);
                continue;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            GlobalUnlock(h);
            if SetClipboardData(fmt, h).is_null() {
                GlobalFree(h);
            }
        }
        CloseClipboard();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_text(hwnd: HWND, s: &str) {
        let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes: Vec<u8> = w.iter().flat_map(|c| c.to_ne_bytes()).collect();
        let slot = Slot {
            formats: vec![(13, bytes)],
            bytes: 0,
            at: None,
        };
        assert!(write(hwnd, &slot));
    }

    fn get_text() -> String {
        // SAFETY: test helper; clipboard opened without owner and closed below.
        unsafe {
            if !open(std::ptr::null_mut()) {
                return "<busy>".into();
            }
            let h = GetClipboardData(13);
            let mut out = String::new();
            if !h.is_null() {
                let p = GlobalLock(h) as *const u16;
                if !p.is_null() {
                    let n = GlobalSize(h) / 2;
                    let s = std::slice::from_raw_parts(p, n);
                    let end = s.iter().position(|&c| c == 0).unwrap_or(n);
                    out = String::from_utf16_lossy(&s[..end]);
                    GlobalUnlock(h);
                }
            }
            CloseClipboard();
            out
        }
    }

    fn wait(b: &ClipboardBroker, t: Option<u64>) {
        if let Some(t) = t {
            let start = Instant::now();
            while !b.is_done(t) && start.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(b.is_done(t), "swap timed out");
        }
    }

    fn wait_owner(b: &ClipboardBroker, user: &str) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            if b.slots().iter().any(|s| &*s.user_id == user) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("copy by {user} was not attributed");
    }

    /// Live test against the real system clipboard (saved and restored as text). Run with
    /// `cargo test -p keymate-win32 -- --ignored clipboard` on an interactive desktop.
    #[test]
    #[ignore = "uses the real system clipboard"]
    fn clipboard_per_user_swap() {
        let before = get_text();
        let b = ClipboardBroker::start().expect("broker");
        let hwnd = b.inner.hwnd.load(Ordering::Acquire) as HWND;
        let (alice, bob): (Arc<str>, Arc<str>) = ("alice".into(), "bob".into());

        b.note_copy(&alice);
        set_text(hwnd, "from alice");
        // write() outside on_swap records no own_seq, so this behaves like an application's copy.
        wait_owner(&b, "alice");

        b.note_copy(&bob);
        set_text(hwnd, "from bob");
        let start = Instant::now();
        while b.slots().len() < 2 && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(get_text(), "from bob");

        wait(&b, b.request(&alice));
        assert_eq!(get_text(), "from alice", "alice pastes her own copy");
        assert_eq!(b.request(&alice), None, "already alice's");
        wait(&b, b.request(&bob));
        assert_eq!(get_text(), "from bob", "bob pastes his own copy");

        let carol: Arc<str> = "carol".into();
        wait(&b, b.request(&carol));
        assert_ne!(get_text(), "from bob", "carol never sees bob's copy");

        assert!(b.transfer("alice", &carol));
        wait(&b, b.request(&carol));
        assert_eq!(get_text(), "from alice", "transferred copy");
        assert!(b.stats().swaps >= 3);
        drop(b);
        if !before.is_empty() {
            let tmp = ClipboardBroker::start().expect("broker");
            set_text(tmp.inner.hwnd.load(Ordering::Acquire) as HWND, &before);
        }
    }

    #[test]
    fn handle_formats_are_not_copied() {
        assert!(handle_format(2)); // CF_BITMAP
        assert!(handle_format(14)); // CF_ENHMETAFILE
        assert!(handle_format(0x0300)); // CF_GDIOBJFIRST
        assert!(!handle_format(13)); // CF_UNICODETEXT
        assert!(!handle_format(8)); // CF_DIB
        assert!(!handle_format(15)); // CF_HDROP
        assert!(!handle_format(0xC123)); // registered formats
    }
}
