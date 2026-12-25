//! Raw Input service: one dedicated thread with a message-only window registered for mice and keyboards with
//! `RIDEV_INPUTSINK | RIDEV_DEVNOTIFY`. Reads are batched (`GetRawInputData` for the message, then
//! `GetRawInputBuffer` drains whatever is queued). Packets are handed to the attached in-thread handler (the router)
//! without allocation, and forwarded in one `Vec` per drain to the app channel with `try_send`.
//!
//! The thread waits in `MsgWaitForMultipleObjectsEx` on a high-resolution waitable timer, so the router can schedule
//! precise deadlines (pointer move flushes, watchdog, foreground restores) on its own thread without `SetTimer`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WAIT_OBJECT_0, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateWaitableTimerExW, GetCurrentThread, SetThreadPriority, SetWaitableTimer,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, THREAD_PRIORITY_HIGHEST, TIMER_ALL_ACCESS,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputBuffer, GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT,
    RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDEV_NOLEGACY, RIDEV_REMOVE,
    RID_INPUT, RIM_TYPEHID, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
    MsgWaitForMultipleObjectsEx, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW,
    TranslateMessage, HWND_MESSAGE, MSG, MWMO_INPUTAVAILABLE, PM_NOREMOVE, PM_QS_SENDMESSAGE,
    PM_REMOVE, QS_ALLINPUT, QS_SENDMESSAGE, WM_APP, WM_HOTKEY, WM_INPUT, WM_INPUT_DEVICE_CHANGE,
    WM_QUIT, WNDCLASSW,
};

use crate::device::{self, DeviceKind, InputDevice, ListedDevice, UNATTRIBUTED_POINTER_ID};
use crate::util::{qpc, qpc_freq, tick_ms, wide, window_pid};
use crate::{llmouse, Error, Result, ROUTER_MARKER, TOUCH_MARKER, TOUCH_MARKER_MASK};

/// Posted to the service window: run queued commands.
pub(crate) const WM_KM_COMMAND: u32 = WM_APP + 0x4E;
/// Ctrl+Alt+F11 hot key id.
const HOTKEY_ID: i32 = 0x4B4D;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawPayload {
    /// `flags` = RAWMOUSE.usFlags (MOUSE_MOVE_ABSOLUTE = 1, MOUSE_VIRTUAL_DESKTOP = 2), `button_flags` =
    /// usButtonFlags (RI_MOUSE_*), `button_data` = wheel delta.
    Mouse {
        flags: u16,
        button_flags: u16,
        button_data: i16,
        dx: i32,
        dy: i32,
        extra: u32,
    },
    /// RAWKEYBOARD fields; `flags` RI_KEY_BREAK = 1, RI_KEY_E0 = 2, RI_KEY_E1 = 4.
    Keyboard {
        make_code: u16,
        flags: u16,
        vkey: u16,
        message: u32,
        extra: u32,
    },
    Hid {
        size: u32,
        count: u32,
    },
}

#[derive(Clone, Debug)]
pub struct RawPacket {
    /// Stable device id; `virtual-<n>` for tagged virtual test devices; `UNATTRIBUTED_POINTER_ID` for handle-less pointers.
    pub device_id: Arc<str>,
    pub kind: DeviceKind,
    pub payload: RawPayload,
    pub tick_ms: u64,
    /// Virtual test device number (extra = 0x4B4D00nn) when the packet is tagged, else None.
    pub virtual_device: Option<u8>,
    /// QPC time the packet was read (latency accounting).
    pub qpc: i64,
}

#[derive(Debug)]
pub enum ServiceEvent {
    Packets(Vec<RawPacket>),
    DevicesChanged,
    /// Ctrl+Alt+F11. The router has already failed open by the time this is received.
    EmergencyStop,
    Status(String),
}

/// Code that runs on the input thread, attached with [`RawInputService::attach`] (the router).
pub(crate) trait InputHandler {
    /// A batch of packets, already attributed. Not called for router injections or foreign injected pointer input.
    fn on_packets(&mut self, core: &mut ServiceCore, packets: &[RawPacket]);
    /// Window messages not handled by the service. Return Some to answer the message.
    fn on_message(
        &mut self,
        core: &mut ServiceCore,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT>;
    /// Called when the deadline returned by `next_deadline` passed.
    fn on_timer(&mut self, core: &mut ServiceCore);
    /// Next QPC time `on_timer` should run, if any.
    fn next_deadline(&self) -> Option<i64>;
    /// Ctrl+Alt+F11.
    fn on_emergency(&mut self, core: &mut ServiceCore);
    /// Detached (router stopped or service ending): undo all effects.
    fn on_detach(&mut self, core: &mut ServiceCore);
    /// For commands addressed to a concrete handler type.
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
}

type Command = Box<dyn FnOnce(&mut Service) + Send>;

struct Shared {
    devices: Mutex<Vec<InputDevice>>,
    commands: Mutex<VecDeque<Command>>,
    hwnd: AtomicIsize,
    dropped: AtomicU64,
    packets: AtomicU64,
    injected_dropped: AtomicU64,
    running: AtomicBool,
}

/// Handle to the Raw Input service thread. Dropping it stops the thread.
pub struct RawInputService {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

struct DeviceEntry {
    handle: HANDLE,
    id: Arc<str>,
    kind: DeviceKind,
    last_ms: u64,
}

/// Service state available to the attached handler on the input thread.
pub(crate) struct ServiceCore {
    pub hwnd: HWND,
    pub pid: u32,
    shared: Arc<Shared>,
    events: Option<SyncSender<ServiceEvent>>,
    table: Vec<DeviceEntry>,
    handleless: Arc<str>,
    handleless_listed: bool,
    virtual_ids: Vec<Option<Arc<str>>>,
    seat_ids: Vec<Option<Arc<str>>>,
    empty: Arc<str>,
    last_refresh_ms: u64,
    last_publish_ms: u64,
    injected_seen: u64,
    suppress_local: bool,
    buffer: Vec<u64>,
}

pub(crate) struct Service {
    pub core: ServiceCore,
    pub handler: Option<Box<dyn InputHandler>>,
    packets: Vec<RawPacket>,
    timer: HANDLE,
    armed: Option<i64>,
    /// The last wakeup delivered mouse packets: coalesce the next ones (see [`MOUSE_COALESCE_US`]).
    mouse_burst: bool,
}

/// After a wakeup that handled mouse input, the input thread waits this long (answering hook queries and other sent
/// messages immediately) before draining raw input again, so a burst of high-rate mouse packets is handled in one
/// batch instead of one wakeup each. Each wakeup costs ~40 µs of kernel time; 1 ms is far below the system pointer's
/// own 8 ms move interval and a display frame. Override with `KEYMATE_MOUSE_COALESCE_US` (0 disables).
pub const MOUSE_COALESCE_US: u32 = 1000;

fn mouse_coalesce_us() -> u32 {
    std::env::var("KEYMATE_MOUSE_COALESCE_US")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map_or(MOUSE_COALESCE_US, |v| v.min(8000))
}

thread_local! {
    static SERVICE: std::cell::Cell<*mut Service> = const { std::cell::Cell::new(std::ptr::null_mut()) };
    static BUSY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl RawInputService {
    /// Starts the input thread. `events` receives packets and device changes (send with `try_send`; never blocks input).
    pub fn start(events: SyncSender<ServiceEvent>) -> Result<Self> {
        Self::start_with(Some(events))
    }

    /// Starts without an event channel (tests and tools that only use the router).
    pub fn start_with(events: Option<SyncSender<ServiceEvent>>) -> Result<Self> {
        let shared = Arc::new(Shared {
            devices: Mutex::new(Vec::new()),
            commands: Mutex::new(VecDeque::new()),
            hwnd: AtomicIsize::new(0),
            dropped: AtomicU64::new(0),
            packets: AtomicU64::new(0),
            injected_dropped: AtomicU64::new(0),
            running: AtomicBool::new(true),
        });
        let (tx, rx) = sync_channel::<std::result::Result<(), Error>>(1);
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("KeyMate Raw Input".into())
            .spawn(move || thread_main(sh, events, tx))
            .map_err(|_| Error::Thread("spawn failed"))?;
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => Ok(Self {
                shared,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err(Error::Thread("did not start")),
        }
    }

    /// Current device list (connected and previously seen devices, plus the handle-less pointer pseudo-device).
    pub fn devices(&self) -> Vec<InputDevice> {
        self.shared
            .devices
            .lock()
            .map(|d| d.clone())
            .unwrap_or_default()
    }

    pub fn refresh_devices(&self) {
        self.execute(|s| s.core.refresh(true));
    }

    /// RIDEV_NOLEGACY: legacy mouse/keyboard messages are suppressed only for KeyMate's own windows, and only while
    /// one of them is foreground (Windows refuses otherwise).
    pub fn set_suppress_local(&self, on: bool) {
        self.execute(move |s| {
            s.core.suppress_local = on;
            s.core.register();
        });
    }

    pub fn hwnd(&self) -> isize {
        self.shared.hwnd.load(Relaxed)
    }

    /// Packets dropped because the event channel was full.
    pub fn dropped_packets(&self) -> u64 {
        self.shared.dropped.load(Relaxed)
    }

    /// Packets read so far.
    pub fn packets_read(&self) -> u64 {
        self.shared.packets.load(Relaxed)
    }

    /// Handle-less pointer packets discarded because they were injected by some process (not a real device).
    pub fn injected_handleless_dropped(&self) -> u64 {
        self.shared.injected_dropped.load(Relaxed)
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(t) = self.thread.take() {
            self.shared.running.store(false, Relaxed);
            // SAFETY: PostMessage to the service window; harmless if it is already gone.
            unsafe { PostMessageW(self.hwnd() as HWND, WM_KM_COMMAND, 0, 0) };
            let _ = t.join();
        }
    }

    /// Runs `f` on the input thread (asynchronously).
    pub(crate) fn execute(&self, f: impl FnOnce(&mut Service) + Send + 'static) -> bool {
        execute_on(&self.shared, Box::new(f))
    }

    pub(crate) fn remote(&self) -> ServiceRemote {
        ServiceRemote {
            shared: self.shared.clone(),
        }
    }
}

impl Drop for RawInputService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn execute_on(shared: &Arc<Shared>, f: Command) -> bool {
    if !shared.running.load(Relaxed) {
        return false;
    }
    if let Ok(mut q) = shared.commands.lock() {
        q.push_back(f);
    }
    // SAFETY: PostMessage to the service window; fails harmlessly if the window is gone.
    unsafe { PostMessageW(shared.hwnd.load(Relaxed) as HWND, WM_KM_COMMAND, 0, 0) != 0 }
}

/// Cloneable handle that queues work on the input thread (used by the router handle).
#[derive(Clone)]
pub(crate) struct ServiceRemote {
    shared: Arc<Shared>,
}

impl ServiceRemote {
    pub fn execute(&self, f: impl FnOnce(&mut Service) + Send + 'static) -> bool {
        execute_on(&self.shared, Box::new(f))
    }

    /// Runs `f` on the input thread and waits for its result (None on timeout or if the service is gone).
    pub fn call<R: Send + 'static>(
        &self,
        timeout: Duration,
        f: impl FnOnce(&mut Service) -> R + Send + 'static,
    ) -> Option<R> {
        let (tx, rx) = sync_channel(1);
        if !self.execute(move |s| {
            let _ = tx.send(f(s));
        }) {
            return None;
        }
        rx.recv_timeout(timeout).ok()
    }

    pub fn hwnd(&self) -> isize {
        self.shared.hwnd.load(Relaxed)
    }
}

fn thread_main(
    shared: Arc<Shared>,
    events: Option<SyncSender<ServiceEvent>>,
    ready: SyncSender<std::result::Result<(), Error>>,
) {
    // SAFETY: raising the priority of the current thread.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    let class = wide("KeyMate.RawInput.Rust");
    // SAFETY: registering a window class with a static window procedure; duplicate registration fails harmlessly.
    let hwnd = unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(std::ptr::null()),
            lpszClassName: class.as_ptr(),
            // SAFETY: remaining fields are optional and valid when zero.
            ..std::mem::zeroed()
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
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        let _ = ready.send(Err(crate::last_error("CreateWindowExW")));
        return;
    }
    // SAFETY: high-resolution waitable timer, closed at the end of this function.
    let timer = unsafe {
        let t = CreateWaitableTimerExW(
            std::ptr::null(),
            std::ptr::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS,
        );
        if t.is_null() {
            CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), 0, TIMER_ALL_ACCESS)
        } else {
            t
        }
    };
    let coalesce_us = mouse_coalesce_us();
    // Second high-resolution timer for mouse coalescing, closed at the end of this function. Null (no
    // high-resolution timers) disables coalescing: a low-resolution 1 ms wait would round up to ~15.6 ms.
    let coalesce_timer = if coalesce_us == 0 {
        std::ptr::null_mut()
    } else {
        // SAFETY: plain creation call; the handle is closed at the end of this function.
        unsafe {
            CreateWaitableTimerExW(
                std::ptr::null(),
                std::ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        }
    };
    shared.hwnd.store(hwnd as isize, Relaxed);
    let mut service = Box::new(Service {
        core: ServiceCore {
            hwnd,
            pid: std::process::id(),
            shared: shared.clone(),
            events,
            table: Vec::new(),
            handleless: Arc::from(UNATTRIBUTED_POINTER_ID),
            handleless_listed: false,
            virtual_ids: vec![None; 256],
            seat_ids: vec![None; 256],
            empty: Arc::from(""),
            last_refresh_ms: 0,
            last_publish_ms: 0,
            injected_seen: 0,
            suppress_local: false,
            buffer: vec![0u64; 2048],
        },
        handler: None,
        packets: Vec::with_capacity(256),
        timer,
        armed: None,
        mouse_burst: false,
    });
    llmouse::acquire();
    service.core.injected_seen = llmouse::unmarked_injected().0;
    service.core.refresh(false);
    if !service.core.register() {
        let err = crate::last_error("RegisterRawInputDevices");
        llmouse::release();
        // SAFETY: destroying our own window on its thread.
        unsafe { DestroyWindow(hwnd) };
        let _ = ready.send(Err(err));
        return;
    }
    // SAFETY: hot key on our window; failure (already registered by another instance) is tolerated.
    unsafe { RegisterHotKey(hwnd, HOTKEY_ID, MOD_NOREPEAT | MOD_CONTROL | MOD_ALT, 0x7A) };
    SERVICE.with(|s| s.set(&mut *service as *mut Service));
    let _ = ready.send(Ok(()));

    // SAFETY: MSG is plain data.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    'run: while shared.running.load(Relaxed) {
        service.arm_timer();
        let handles = [timer];
        let count = if timer.is_null() { 0 } else { 1 };
        // SAFETY: waits on our own timer handle and the message queue.
        let r = unsafe {
            MsgWaitForMultipleObjectsEx(
                count,
                handles.as_ptr(),
                INFINITE,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if r == WAIT_OBJECT_0 && count == 1 {
            service.armed = None;
        }
        // SAFETY: standard message pump on the window's own thread.
        unsafe {
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    break 'run;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        service.run_timer_if_due();
        if std::mem::take(&mut service.mouse_burst) && !coalesce_timer.is_null() {
            coalesce_wait(coalesce_timer, coalesce_us, &shared.running);
        }
    }

    SERVICE.with(|s| s.set(std::ptr::null_mut()));
    service.detach_handler();
    llmouse::release();
    // SAFETY: undoing our own registrations and destroying our own window/timer on this thread.
    unsafe {
        UnregisterHotKey(hwnd, HOTKEY_ID);
        let remove = [
            RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 2,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: std::ptr::null_mut(),
            },
            RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 6,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: std::ptr::null_mut(),
            },
        ];
        RegisterRawInputDevices(
            remove.as_ptr(),
            2,
            std::mem::size_of::<RAWINPUTDEVICE>() as u32,
        );
        DestroyWindow(hwnd);
        if !timer.is_null() {
            windows_sys::Win32::Foundation::CloseHandle(timer);
        }
        if !coalesce_timer.is_null() {
            windows_sys::Win32::Foundation::CloseHandle(coalesce_timer);
        }
    }
    shared.hwnd.store(0, Relaxed);
    // Commands queued after the end are dropped (their reply channels close, so callers see None).
    if let Ok(mut q) = shared.commands.lock() {
        q.clear();
    }
}

impl Service {
    fn arm_timer(&mut self) {
        let Some(deadline) = self.handler.as_ref().and_then(|h| h.next_deadline()) else {
            return;
        };
        // Re-arm only when the deadline moves earlier: a timer that fires before a later deadline is harmless
        // (run_timer_if_due checks, then re-arms), and skipping re-arms saves a syscall per input packet.
        if self.timer.is_null() || self.armed.is_some_and(|a| a <= deadline) {
            return;
        }
        let now = qpc();
        // Relative due time in 100 ns units (negative = relative).
        let due_100ns = ((deadline - now).max(0) as i128 * 10_000_000 / qpc_freq() as i128) as i64;
        let due = -due_100ns.max(1);
        // SAFETY: our own timer handle; no completion routine.
        unsafe { SetWaitableTimer(self.timer, &due, 0, None, std::ptr::null(), 0) };
        self.armed = Some(deadline);
    }

    fn run_timer_if_due(&mut self) {
        let Some(deadline) = self.handler.as_ref().and_then(|h| h.next_deadline()) else {
            return;
        };
        if qpc() >= deadline {
            self.armed = None;
            if let Some(mut h) = self.handler.take() {
                // BUSY: messages sent to our window while the handler runs (e.g. hook queries during SendInput or
                // SendMessage) get the safe default answer instead of re-entering the handler.
                BUSY.with(|b| b.set(true));
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    h.on_timer(&mut self.core)
                }));
                BUSY.with(|b| b.set(false));
                if r.is_err() {
                    self.core.status(
                        "KeyMate input thread: a timed router task failed; continuing".into(),
                    );
                }
                self.handler = Some(h);
            }
        }
    }

    /// Attaches the handler, detaching (and stopping) any previous one.
    pub fn attach(&mut self, handler: Box<dyn InputHandler>) {
        self.detach_handler();
        self.handler = Some(handler);
        self.armed = None;
    }

    pub fn detach_handler(&mut self) {
        if let Some(mut h) = self.handler.take() {
            h.on_detach(&mut self.core);
        }
        self.armed = None;
    }

    fn run_commands(&mut self) {
        loop {
            let cmd = match self.core.shared.commands.lock() {
                Ok(mut q) => q.pop_front(),
                Err(_) => None,
            };
            let Some(cmd) = cmd else { break };
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cmd(self)));
            if r.is_err() {
                self.core
                    .status("KeyMate input thread: a command failed; continuing".into());
            }
        }
        if !self.core.shared.running.load(Relaxed) {
            // SAFETY: ends the message loop of this thread.
            unsafe { PostQuitMessage(0) };
        }
    }

    fn on_input(&mut self, lparam: LPARAM) {
        self.packets.clear();
        let core = &mut self.core;
        // SAFETY: the first block is the RAWINPUT for this WM_INPUT; buffer is 8-byte aligned and large enough
        // for one packet (mouse/keyboard ~48 bytes; HID reports larger than the buffer are skipped).
        unsafe {
            let mut size = (core.buffer.len() * 8) as u32;
            let n = GetRawInputData(
                lparam as HRAWINPUT,
                RID_INPUT,
                core.buffer.as_mut_ptr().cast(),
                &mut size,
                std::mem::size_of::<RAWINPUTHEADER>() as u32,
            );
            if n != u32::MAX && n > 0 {
                let raw = &*(core.buffer.as_ptr() as *const RAWINPUT);
                if let Some(p) = core.packet(raw, qpc()) {
                    self.packets.push(p);
                }
            }
        }
        core.drain(&mut self.packets);
        self.deliver();
    }

    fn deliver(&mut self) {
        if self.packets.is_empty() {
            return;
        }
        if self
            .packets
            .iter()
            .any(|p| matches!(p.payload, RawPayload::Mouse { .. }))
        {
            self.mouse_burst = true;
        }
        if let Some(mut h) = self.handler.take() {
            h.on_packets(&mut self.core, &self.packets);
            self.handler = Some(h);
        }
        self.core.forward(&self.packets);
    }
}

impl ServiceCore {
    /// Counts packets, updates device activity and forwards them to the event channel (never blocks; a full channel
    /// drops the batch and counts it). Called for every batch, including batches drained by the router.
    pub fn forward(&mut self, packets: &[RawPacket]) {
        if packets.is_empty() {
            return;
        }
        self.shared.packets.fetch_add(packets.len() as u64, Relaxed);
        let now = tick_ms();
        for p in packets {
            if let Some(e) = self
                .table
                .iter_mut()
                .find(|e| Arc::ptr_eq(&e.id, &p.device_id))
            {
                e.last_ms = now;
            }
        }
        if now.saturating_sub(self.last_publish_ms) >= 100 {
            self.publish_activity(now);
        }
        if let Some(tx) = &self.events {
            let batch: Vec<RawPacket> = packets
                .iter()
                .filter(|p| !p.device_id.is_empty())
                .cloned()
                .collect();
            if !batch.is_empty() {
                let n = batch.len() as u64;
                if tx.try_send(ServiceEvent::Packets(batch)).is_err() {
                    self.shared.dropped.fetch_add(n, Relaxed);
                }
            }
        }
    }

    pub fn status(&self, text: String) {
        if let Some(tx) = &self.events {
            let _ = tx.try_send(ServiceEvent::Status(text));
        }
    }

    fn register(&mut self) -> bool {
        let mut flags = RIDEV_INPUTSINK | RIDEV_DEVNOTIFY;
        if self.suppress_local {
            // NOLEGACY is honoured by Windows only while a window of ours is foreground.
            // SAFETY: plain query.
            let fg = unsafe { GetForegroundWindow() } as isize;
            if fg != 0 && window_pid(fg) == self.pid {
                flags |= RIDEV_NOLEGACY;
            }
        }
        let rid = [
            RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 2,
                dwFlags: flags,
                hwndTarget: self.hwnd,
            },
            RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 6,
                dwFlags: flags,
                hwndTarget: self.hwnd,
            },
        ];
        // SAFETY: two valid registrations for our window.
        unsafe {
            RegisterRawInputDevices(
                rid.as_ptr(),
                2,
                std::mem::size_of::<RAWINPUTDEVICE>() as u32,
            ) != 0
        }
    }

    /// Re-enumerates devices. Devices that disappeared stay listed with `connected = false`.
    pub fn refresh(&mut self, notify: bool) {
        self.last_refresh_ms = tick_ms();
        let Some(listed) = device::enumerate() else {
            return;
        };
        let Ok(mut devs) = self.shared.devices.lock() else {
            return;
        };
        for d in devs.iter_mut() {
            if &*d.id != UNATTRIBUTED_POINTER_ID {
                d.connected = false;
            }
        }
        let mut table = Vec::with_capacity(listed.len());
        for ListedDevice { handle, device } in listed {
            let id = match devs.iter_mut().find(|d| d.id == device.id) {
                Some(existing) => {
                    let last = existing.last_activity_ms;
                    *existing = device;
                    existing.last_activity_ms = last;
                    existing.id.clone()
                }
                None => {
                    let id = device.id.clone();
                    devs.push(device);
                    id
                }
            };
            let kind = devs
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.kind)
                .unwrap_or(DeviceKind::Hid);
            let last_ms = self
                .table
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.last_ms)
                .unwrap_or(0);
            table.push(DeviceEntry {
                handle,
                id,
                kind,
                last_ms,
            });
        }
        // Reuse the same Arc for the same id so packet ids stay pointer-comparable.
        self.table = table;
        drop(devs);
        if notify {
            if let Some(tx) = &self.events {
                let _ = tx.try_send(ServiceEvent::DevicesChanged);
            }
        }
    }

    fn publish_activity(&mut self, now: u64) {
        self.last_publish_ms = now;
        let Ok(mut devs) = self.shared.devices.lock() else {
            return;
        };
        for e in &self.table {
            if e.last_ms != 0 {
                if let Some(d) = devs
                    .iter_mut()
                    .find(|d| Arc::ptr_eq(&d.id, &e.id) || d.id == e.id)
                {
                    d.last_activity_ms = e.last_ms;
                }
            }
        }
    }

    fn seat_id(&mut self, n: u8) -> Arc<str> {
        let slot = &mut self.seat_ids[n as usize];
        slot.get_or_insert_with(|| Arc::from(crate::seat_device_id(n)))
            .clone()
    }

    fn virtual_id(&mut self, n: u8) -> Arc<str> {
        let slot = &mut self.virtual_ids[n as usize];
        slot.get_or_insert_with(|| Arc::from(format!("virtual-{n}")))
            .clone()
    }

    fn handleless_injected(&mut self, now_qpc: i64) -> bool {
        let (count, last) = llmouse::unmarked_injected();
        let age = now_qpc - last;
        if count > self.injected_seen {
            self.injected_seen += 1;
            return true;
        }
        // An injected event may not produce a packet (e.g. zero move): keep a short time window as well.
        last != 0 && age >= 0 && age < qpc_freq() / 20
    }

    /// Converts one RAWINPUT to a packet. None = not attributable / ours / foreign injected.
    ///
    /// # Safety
    /// `raw` must point to a complete RAWINPUT written by GetRawInputData / GetRawInputBuffer.
    unsafe fn packet(&mut self, raw: &RAWINPUT, now_qpc: i64) -> Option<RawPacket> {
        let handle = raw.header.hDevice;
        let tick = tick_ms();
        match raw.header.dwType {
            RIM_TYPEMOUSE => {
                // SAFETY: dwType says the mouse member is active.
                let m = unsafe { raw.data.mouse };
                let extra = m.ulExtraInformation;
                // SAFETY: plain union of two u16 views over the button word.
                let (bf, bd) = unsafe {
                    (
                        m.Anonymous.Anonymous.usButtonFlags,
                        m.Anonymous.Anonymous.usButtonData,
                    )
                };
                let payload = RawPayload::Mouse {
                    flags: m.usFlags,
                    button_flags: bf,
                    button_data: bd as i16,
                    dx: m.lLastX,
                    dy: m.lLastY,
                    extra,
                };
                let e = extra as usize;
                if e == ROUTER_MARKER {
                    return None;
                }
                if let Some(n) = crate::seat_number(e) {
                    return Some(RawPacket {
                        device_id: self.seat_id(n),
                        kind: DeviceKind::Mouse,
                        payload,
                        tick_ms: tick,
                        virtual_device: None,
                        qpc: now_qpc,
                    });
                }
                if let Some(n) = crate::virtual_device_number(e) {
                    return Some(RawPacket {
                        device_id: self.virtual_id(n as u8),
                        kind: DeviceKind::Mouse,
                        payload,
                        tick_ms: tick,
                        virtual_device: Some(n as u8),
                        qpc: now_qpc,
                    });
                }
                if handle.is_null() {
                    if (e & TOUCH_MARKER_MASK) == TOUCH_MARKER || self.handleless_injected(now_qpc)
                    {
                        self.shared.injected_dropped.fetch_add(1, Relaxed);
                        return None;
                    }
                    if !self.handleless_listed {
                        self.handleless_listed = true;
                        if let Ok(mut devs) = self.shared.devices.lock() {
                            if !devs.iter().any(|d| &*d.id == UNATTRIBUTED_POINTER_ID) {
                                devs.push(device::handleless_device());
                            }
                        }
                        if let Some(tx) = &self.events {
                            let _ = tx.try_send(ServiceEvent::DevicesChanged);
                        }
                    }
                    return Some(RawPacket {
                        device_id: self.handleless.clone(),
                        kind: DeviceKind::Mouse,
                        payload,
                        tick_ms: tick,
                        virtual_device: None,
                        qpc: now_qpc,
                    });
                }
                let (id, kind) = self.lookup(handle)?;
                Some(RawPacket {
                    device_id: id,
                    kind,
                    payload,
                    tick_ms: tick,
                    virtual_device: None,
                    qpc: now_qpc,
                })
            }
            RIM_TYPEKEYBOARD => {
                // SAFETY: dwType says the keyboard member is active.
                let k = unsafe { raw.data.keyboard };
                if k.VKey == 255 {
                    return None; // fake keys of E1/pause sequences
                }
                let payload = RawPayload::Keyboard {
                    make_code: k.MakeCode,
                    flags: k.Flags,
                    vkey: k.VKey,
                    message: k.Message,
                    extra: k.ExtraInformation,
                };
                let e = k.ExtraInformation as usize;
                if e == ROUTER_MARKER {
                    return None;
                }
                if let Some(n) = crate::seat_number(e) {
                    return Some(RawPacket {
                        device_id: self.seat_id(n),
                        kind: DeviceKind::Keyboard,
                        payload,
                        tick_ms: tick,
                        virtual_device: None,
                        qpc: now_qpc,
                    });
                }
                if let Some(n) = crate::virtual_device_number(e) {
                    return Some(RawPacket {
                        device_id: self.virtual_id(n as u8),
                        kind: DeviceKind::Keyboard,
                        payload,
                        tick_ms: tick,
                        virtual_device: Some(n as u8),
                        qpc: now_qpc,
                    });
                }
                if handle.is_null() {
                    return None; // injected by some other process: stays native
                }
                let (id, kind) = self.lookup(handle)?;
                Some(RawPacket {
                    device_id: id,
                    kind,
                    payload,
                    tick_ms: tick,
                    virtual_device: None,
                    qpc: now_qpc,
                })
            }
            RIM_TYPEHID => {
                // SAFETY: dwType says the hid member is active.
                let h = unsafe { raw.data.hid };
                let (id, kind) = self.lookup(handle)?;
                Some(RawPacket {
                    device_id: id,
                    kind,
                    payload: RawPayload::Hid {
                        size: h.dwSizeHid,
                        count: h.dwCount,
                    },
                    tick_ms: tick,
                    virtual_device: None,
                    qpc: now_qpc,
                })
            }
            _ => None,
        }
    }

    fn lookup(&mut self, handle: HANDLE) -> Option<(Arc<str>, DeviceKind)> {
        if let Some(e) = self.table.iter().find(|e| e.handle == handle) {
            return Some((e.id.clone(), e.kind));
        }
        // Unknown handle: a device arrived before its WM_INPUT_DEVICE_CHANGE. Refresh at most twice a second.
        if tick_ms().saturating_sub(self.last_refresh_ms) >= 500 {
            self.refresh(true);
            return self
                .table
                .iter()
                .find(|e| e.handle == handle)
                .map(|e| (e.id.clone(), e.kind));
        }
        None
    }

    /// Drains every queued raw input packet into `out` (GetRawInputBuffer, up to 64 rounds of 16 KB).
    pub fn drain(&mut self, out: &mut Vec<RawPacket>) {
        let header = std::mem::size_of::<RAWINPUTHEADER>() as u32;
        for _ in 0..64 {
            let mut size = (self.buffer.len() * 8) as u32;
            // SAFETY: 8-byte aligned buffer of `size` bytes.
            let count =
                unsafe { GetRawInputBuffer(self.buffer.as_mut_ptr().cast(), &mut size, header) };
            if count == 0 || count == u32::MAX {
                break;
            }
            let base = self.buffer.as_ptr() as *const u8;
            let cap = self.buffer.len() * 8;
            let mut offset = 0usize;
            let now = qpc();
            for _ in 0..count {
                if offset + std::mem::size_of::<RAWINPUTHEADER>() > cap {
                    break;
                }
                // SAFETY: offset is inside the buffer and 8-byte aligned (NEXTRAWINPUTBLOCK alignment).
                let raw = unsafe { &*(base.add(offset) as *const RAWINPUT) };
                let item = raw.header.dwSize as usize;
                if item == 0 || offset + item > cap {
                    break;
                }
                // SAFETY: a complete RAWINPUT written by GetRawInputBuffer.
                if let Some(p) = unsafe { self.packet(raw, now) } {
                    out.push(p);
                }
                offset = (offset + item + 7) & !7;
            }
        }
    }

    /// The empty device id (packets with it are never forwarded).
    #[allow(dead_code)]
    pub fn empty_id(&self) -> Arc<str> {
        self.empty.clone()
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = SERVICE.with(|s| s.get());
    let busy = BUSY.with(|b| b.get());
    if ptr.is_null() || busy {
        // Re-entered (a Win32 call inside the handler dispatched a sent message) or not ready: answer safely.
        if msg == crate::router::WM_KM_KEY_QUERY {
            return 0; // native delivery
        }
        if msg == WM_KM_COMMAND {
            // Will run on the next normal dispatch.
            // SAFETY: re-post to ourselves.
            unsafe { PostMessageW(hwnd, WM_KM_COMMAND, 0, 0) };
            return 0;
        }
        // SAFETY: default processing.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    BUSY.with(|b| b.set(true));
    // SAFETY: the pointer is the Service owned by the thread loop, only used on this thread, and BUSY guarantees
    // no other &mut to it exists during this call.
    let service = unsafe { &mut *ptr };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Option<LRESULT> {
        match msg {
            WM_INPUT => {
                service.on_input(lparam);
                None // DefWindowProc must run for WM_INPUT cleanup
            }
            WM_INPUT_DEVICE_CHANGE => {
                service.core.refresh(true);
                Some(0)
            }
            WM_HOTKEY if wparam as i32 == HOTKEY_ID => {
                if let Some(mut h) = service.handler.take() {
                    h.on_emergency(&mut service.core);
                    service.handler = Some(h);
                }
                if let Some(tx) = &service.core.events {
                    let _ = tx.try_send(ServiceEvent::EmergencyStop);
                }
                Some(0)
            }
            WM_KM_COMMAND => {
                service.run_commands();
                Some(0)
            }
            _ => {
                let mut h = service.handler.take()?;
                let r = h.on_message(&mut service.core, msg, wparam, lparam);
                if service.handler.is_none() {
                    service.handler = Some(h);
                }
                r
            }
        }
    }));
    BUSY.with(|b| b.set(false));
    match result {
        Ok(Some(r)) => r,
        Ok(None) => {
            // SAFETY: default processing.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        Err(_) => {
            // A panic in routing code: fail open for this message.
            if msg == crate::router::WM_KM_KEY_QUERY {
                0
            } else {
                // SAFETY: default processing.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
    }
}

/// Waits `us` microseconds on `timer` while dispatching only sent messages: hook queries are answered without delay;
/// posted messages and raw input wait for the main loop.
fn coalesce_wait(timer: HANDLE, us: u32, running: &AtomicBool) {
    let due = -(us as i64 * 10);
    // SAFETY: our own high-resolution timer; relative due time; no completion routine.
    if unsafe { SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0) } == 0 {
        return;
    }
    // SAFETY: MSG is plain data.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while running.load(Relaxed) {
        // SAFETY: waits on our own timer handle; wakes for sent messages only.
        let r = unsafe { MsgWaitForMultipleObjectsEx(1, &timer, INFINITE, QS_SENDMESSAGE, 0) };
        if r != WAIT_OBJECT_0 + 1 {
            break; // timer elapsed (or the wait failed)
        }
        // SAFETY: PM_QS_SENDMESSAGE dispatches pending sent messages; PM_NOREMOVE leaves posted messages queued.
        unsafe {
            PeekMessageW(
                &mut msg,
                std::ptr::null_mut(),
                0,
                0,
                PM_NOREMOVE | PM_QS_SENDMESSAGE,
            )
        };
    }
}
