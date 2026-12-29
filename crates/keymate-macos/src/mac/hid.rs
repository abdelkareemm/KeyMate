//! IOHID lifetime is confined to one run-loop thread. Only explicitly selected external
//! interfaces are seized; the default registration is observation only.
use super::{
    ffi::{self, Cf},
    *,
};
use crate::logic::{hidconv, ids};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

pub(crate) type Route = Arc<dyn Fn(RawPacket) + Send + Sync>;
pub(crate) enum Command {
    Select(Vec<Arc<str>>),
    SelectChecked(Vec<Arc<str>>, SyncSender<Result<()>>),
    Run(Box<dyn FnOnce() + Send>),
}
pub(crate) struct Shared {
    pub pause: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    pub devices: Mutex<Vec<InputDevice>>,
    pub callback: Mutex<Option<Route>>,
    pub tick: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    pub stop: AtomicBool,
    pub read: AtomicU64,
    pub dropped: AtomicU64,
    /// Assigned devices macOS would not hand to KeyMate: they keep driving the normal pointer/keyboard.
    pub uncaptured: Mutex<HashSet<String>>,
}
pub struct RawInputService {
    pub(crate) shared: Arc<Shared>,
    pub(crate) commands: mpsc::Sender<Command>,
    worker: Option<thread::JoinHandle<()>>,
}
struct Context {
    shared: Arc<Shared>,
    events: Option<SyncSender<ServiceEvent>>,
    devices: HashMap<usize, InputDevice>,
    seized: Vec<usize>,
}
fn close_seized(c: &mut Context) {
    for h in c.seized.drain(..) {
        unsafe {
            ffi::IOHIDDeviceClose(h as _, 0);
        }
    }
}
/// Seizes the assigned devices. Best effort: a device that cannot be captured (built-in, trackpad, refused by
/// macOS) is reported in the returned list and keeps working natively, instead of stopping everyone's routing.
/// `strict` (the capture-backend API) keeps the old all-or-nothing contract.
fn select_devices(c: &mut Context, ids: &[Arc<str>], strict: bool) -> Result<Vec<String>> {
    close_seized(c);
    c.shared
        .uncaptured
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    if ids.is_empty() {
        mlog!(
            "hid",
            "capture released (no assigned external devices to seize)"
        );
        return Ok(Vec::new());
    }
    if secure_input() {
        mlog!("hid", "capture refused: Secure Keyboard Entry is on");
        return Err(Error::Unsupported("capture during Secure Input"));
    }
    let mut failed = Vec::new();
    for id in ids {
        let Some((h, d)) = c.devices.iter().find(|(_, d)| d.id == *id) else {
            mlog!("hid", "capture: assigned device {id} is not connected");
            if strict {
                close_seized(c);
                return Err(Error::Missing("assigned HID device"));
            }
            continue;
        };
        let allowed = matches!(d.connection.as_str(), "USB" | "Bluetooth")
            && matches!(d.kind, DeviceKind::Mouse | DeviceKind::Keyboard);
        if c.seized.contains(h) {
            continue;
        }
        let status = if allowed {
            unsafe { ffi::IOHIDDeviceOpen(*h as _, 1) }
        } else {
            -1
        };
        if status != 0 {
            let why = if allowed {
                format!("macOS refused exclusive capture (IOHIDDeviceOpen 0x{status:08x})")
            } else {
                format!(
                    "{} {:?} devices cannot be captured on macOS",
                    d.connection, d.kind
                )
            };
            mlog!("hid", "capture FAILED for {} [{}]: {why}", d.name, d.id);
            if strict {
                close_seized(c);
                return Err(if allowed {
                    Error::Os("IOHIDDeviceOpen(seize)", status)
                } else {
                    Error::Unsupported("exclusive capture of built-in/unattributed HID")
                });
            }
            c.shared
                .uncaptured
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(d.id.to_string());
            failed.push(format!("{} ({why})", d.name));
            continue;
        }
        mlog!("hid", "captured {} [{}] ({})", d.name, d.id, d.connection);
        c.seized.push(*h);
    }
    Ok(failed)
}
fn prop(d: ffi::IOHIDDeviceRef, k: &str) -> ffi::CFTypeRef {
    let k = ffi::cfstr(k);
    unsafe { ffi::IOHIDDeviceGetProperty(d, k.ptr()) }
}
fn describe(d: ffi::IOHIDDeviceRef) -> InputDevice {
    let n = |k| ffi::i64_of(prop(d, k)).unwrap_or(0) as u32;
    let s = |k| ffi::string_of(prop(d, k)).unwrap_or_default();
    let mut registry = 0;
    unsafe {
        ffi::IORegistryEntryGetRegistryEntryID(ffi::IOHIDDeviceGetService(d), &mut registry);
    }
    let i = ids::HidIdentity {
        vendor_id: n("VendorID"),
        product_id: n("ProductID"),
        serial: Some(s("SerialNumber")),
        location_id: Some(n("LocationID")),
        usage_page: n("PrimaryUsagePage"),
        usage: n("PrimaryUsage"),
        product: s("Product"),
        manufacturer: s("Manufacturer"),
        transport: s("Transport"),
        registry_id: registry,
    };
    InputDevice {
        id: ids::stable_id(&i).into(),
        name: ids::name_of(&i),
        kind: ids::kind_of(&i),
        connection: if ffi::bool_of(prop(d, "Built-In")).unwrap_or(false) {
            "Built-in".into()
        } else {
            ids::connection_of(&i)
        },
        manufacturer: i.manufacturer.clone(),
        hardware_id: ids::hardware_id(&i),
        device_path: ids::device_path(&i),
        connected: true,
        last_activity_ms: 0,
        capabilities:
            "IOHID values; exclusive routing only for explicitly assigned external interfaces"
                .into(),
    }
}
fn publish(c: &mut Context) {
    *c.shared.devices.lock().unwrap_or_else(|e| e.into_inner()) =
        c.devices.values().cloned().collect();
    if let Some(tx) = &c.events {
        let _ = tx.try_send(ServiceEvent::DevicesChanged);
    }
}
extern "C" fn added(
    ctx: *mut std::ffi::c_void,
    _: i32,
    _: *mut std::ffi::c_void,
    d: ffi::IOHIDDeviceRef,
) {
    let c = unsafe { &mut *ctx.cast::<Context>() };
    let info = describe(d);
    mlog!(
        "hid",
        "device added: {} [{}] {:?} via {}",
        info.name,
        info.id,
        info.kind,
        info.connection
    );
    c.devices.insert(d as usize, info);
    publish(c);
}
extern "C" fn removed(
    ctx: *mut std::ffi::c_void,
    _: i32,
    _: *mut std::ffi::c_void,
    d: ffi::IOHIDDeviceRef,
) {
    let c = unsafe { &mut *ctx.cast::<Context>() };
    c.seized.retain(|h| *h != d as usize);
    if let Some(pause) = c
        .shared
        .pause
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .cloned()
    {
        pause();
    }
    c.devices.remove(&(d as usize));
    publish(c);
}
extern "C" fn value(
    ctx: *mut std::ffi::c_void,
    _: i32,
    _: *mut std::ffi::c_void,
    v: ffi::IOHIDValueRef,
) {
    let c = unsafe { &mut *ctx.cast::<Context>() };
    let e = unsafe { ffi::IOHIDValueGetElement(v) };
    let d = unsafe { ffi::IOHIDElementGetDevice(e) };
    let Some(dev) = c.devices.get(&(d as usize)) else {
        return;
    };
    let event = unsafe {
        hidconv::classify(
            ffi::IOHIDElementGetUsagePage(e),
            ffi::IOHIDElementGetUsage(e),
            ffi::IOHIDValueGetIntegerValue(v) as i64,
        )
    };
    let Some(payload) = event.and_then(hidconv::payload) else {
        return;
    };
    let p = RawPacket {
        device_id: dev.id.clone(),
        kind: dev.kind,
        payload,
        tick_ms: util::tick_ms(),
        virtual_device: None,
        qpc: util::qpc(),
    };
    c.shared.read.fetch_add(1, Ordering::Relaxed);
    if c.seized.contains(&(d as usize)) {
        let callback = c
            .shared
            .callback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .cloned();
        if let Some(f) = callback {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(p.clone()))).is_err() {
                for h in c.seized.drain(..) {
                    unsafe {
                        ffi::IOHIDDeviceClose(h as _, 0);
                    }
                }
            }
        }
    }
    if let Some(tx) = &c.events {
        if tx.try_send(ServiceEvent::Packets(vec![p])).is_err() {
            c.shared.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}
impl RawInputService {
    pub fn start(events: SyncSender<ServiceEvent>) -> Result<Self> {
        Self::start_with(Some(events))
    }
    pub fn start_with(events: Option<SyncSender<ServiceEvent>>) -> Result<Self> {
        if !permissions::input_monitoring() {
            mlog!("hid", "input service NOT started: Input Monitoring is not allowed for this copy of KeyMate");
            return Err(Error::Permission("Input Monitoring"));
        }
        mlog!("hid", "starting the input service (IOHIDManager)");
        let shared = Arc::new(Shared {
            pause: Mutex::new(None),
            devices: Mutex::new(Vec::new()),
            callback: Mutex::new(None),
            tick: Mutex::new(None),
            stop: AtomicBool::new(false),
            read: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            uncaptured: Mutex::new(HashSet::new()),
        });
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let st = shared.clone();
        let worker = thread::Builder::new()
            .name("keymate-hid".into())
            .spawn(move || unsafe {
                let Some(manager) = Cf::new(ffi::IOHIDManagerCreate(ffi::kCFAllocatorDefault, 0))
                else {
                    let _ = ready_tx.send(Err(Error::Os("IOHIDManagerCreate", 0)));
                    return;
                };
                let m = manager.ptr() as ffi::IOHIDManagerRef;
                let mut context = Box::new(Context {
                    shared: st.clone(),
                    events,
                    devices: HashMap::new(),
                    seized: Vec::new(),
                });
                let ctx = (&mut *context as *mut Context).cast();
                ffi::IOHIDManagerSetDeviceMatchingMultiple(m, std::ptr::null());
                ffi::IOHIDManagerRegisterDeviceMatchingCallback(m, added, ctx);
                ffi::IOHIDManagerRegisterDeviceRemovalCallback(m, removed, ctx);
                ffi::IOHIDManagerRegisterInputValueCallback(m, value, ctx);
                let rl = ffi::CFRunLoopGetCurrent();
                ffi::IOHIDManagerScheduleWithRunLoop(m, rl, ffi::kCFRunLoopDefaultMode);
                let result = ffi::IOHIDManagerOpen(m, 0);
                if result != 0 {
                    mlog!("hid", "IOHIDManagerOpen FAILED 0x{result:08x} (Input Monitoring missing or revoked?)");
                    let _ = ready_tx.send(Err(Error::Os("IOHIDManagerOpen", result)));
                    return;
                }
                mlog!("hid", "input service running");
                let _ = ready_tx.send(Ok(()));
                while !st.stop.load(Ordering::Acquire) {
                    if let Some(tick) = st
                        .tick
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .cloned()
                    {
                        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tick()))
                            .is_err()
                        {
                            for h in context.seized.drain(..) {
                                ffi::IOHIDDeviceClose(h as _, 0);
                            }
                        }
                    }
                    if secure_input() {
                        if !context.seized.is_empty() {
                            if let Some(pause) = st
                                .pause
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .as_ref()
                                .cloned()
                            {
                                pause();
                            }
                            if let Some(tx) = &context.events {
                                let _ = tx.try_send(ServiceEvent::EmergencyStop);
                            }
                        }
                        for h in context.seized.drain(..) {
                            ffi::IOHIDDeviceClose(h as _, 0);
                        }
                    }
                    while let Ok(cmd) = rx.try_recv() {
                        match cmd {
                            Command::Run(f) => {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
                            }
                            Command::Select(ids) => {
                                let result = select_devices(&mut context, &ids, false);
                                if let (Ok(failed), Some(tx)) = (&result, &context.events) {
                                    if !failed.is_empty() {
                                        let _ = tx.try_send(ServiceEvent::Status(format!(
                                            "These devices still move the normal Mac pointer because macOS would not hand them to KeyMate: {}. Use a USB or Bluetooth mouse or keyboard for each extra person.",
                                            failed.join("; ")
                                        )));
                                    }
                                }
                                if result.is_err() {
                                    if let Some(pause) = st
                                        .pause
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .as_ref()
                                        .cloned()
                                    {
                                        pause();
                                    }
                                }
                            }
                            Command::SelectChecked(ids, reply) => {
                                let result = select_devices(&mut context, &ids, true).map(|_| ());
                                let _ = reply.try_send(result);
                            }
                        }
                    }
                    ffi::CFRunLoopRunInMode(ffi::kCFRunLoopDefaultMode, 0.005, 1);
                }
                for h in context.seized.drain(..) {
                    ffi::IOHIDDeviceClose(h as _, 0);
                }
                ffi::IOHIDManagerUnscheduleFromRunLoop(m, rl, ffi::kCFRunLoopDefaultMode);
                ffi::IOHIDManagerClose(m, 0);
            })
            .map_err(|e| Error::Thread(e.to_string()))?;
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| Error::Thread(e.to_string()))??;
        Ok(Self {
            shared,
            commands: tx,
            worker: Some(worker),
        })
    }
    pub fn devices(&self) -> Vec<InputDevice> {
        self.shared
            .devices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn refresh_devices(&self) {}
    pub fn set_suppress_local(&self, _: bool) {} // never seize every host device
    pub fn hwnd(&self) -> isize {
        0
    }
    pub fn packets_read(&self) -> u64 {
        self.shared.read.load(Ordering::Relaxed)
    }
    pub fn dropped_packets(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }
    pub fn injected_handleless_dropped(&self) -> u64 {
        0
    }
    pub fn stop(self) {}
}
impl Drop for RawInputService {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
impl keymate_platform::InputServiceApi for RawInputService {
    fn devices(&self) -> Vec<InputDevice> {
        self.devices()
    }
    fn refresh_devices(&self) {
        self.refresh_devices()
    }
    fn set_suppress_local(&self, on: bool) {
        self.set_suppress_local(on)
    }
    fn packets_read(&self) -> u64 {
        self.packets_read()
    }
    fn dropped_packets(&self) -> u64 {
        self.dropped_packets()
    }
}
#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> bool;
}
pub(crate) fn secure_input() -> bool {
    unsafe { IsSecureEventInputEnabled() }
}

impl keymate_core::backend::DeviceCaptureBackend for RawInputService {
    type Error = Error;
    fn enumerate(&self) -> Result<Vec<keymate_core::backend::CaptureDevice>> {
        Ok(super::backend::capture_inventory(self.devices()))
    }
    fn isolate(&mut self, persistent_ids: &[String]) -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.commands
            .send(Command::SelectChecked(
                persistent_ids
                    .iter()
                    .map(|s| Arc::from(s.as_str()))
                    .collect(),
                tx,
            ))
            .map_err(|_| Error::Thread("HID worker stopped".into()))?;
        rx.recv_timeout(Duration::from_secs(2)).map_err(|_| {
            // Cancel a queued selection if the caller times out. Do not leave a delayed
            // seize request active after reporting failure to the caller.
            let _ = self.commands.send(Command::Select(Vec::new()));
            Error::Thread("HID selection timed out".into())
        })?
    }
    fn release_all(&mut self) -> Result<()> {
        self.isolate(&[])
    }
    fn keyboard_paused(&self) -> bool {
        secure_input()
    }
}
