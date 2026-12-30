//! KeyMate overlays: one small layered, click-through, never-activating window per person's
//! pointer plus an optional full-desktop presentation ink layer.
//!
//! Producers (the input host thread) call [`Handle::update`] with the latest pointer frame. The
//! frame lands in a latest-value slot and wakes a dedicated render thread; intermediate frames
//! are skipped, never queued. The render thread re-rasterises a sprite only when its look
//! changes (style, DPI, press, ripple, trail) and otherwise just moves the window, so an idle
//! desktop costs no CPU.

pub mod ink;
#[cfg(windows)]
mod native;
pub mod raster;
pub mod sprite;

pub use ink::{Change, InkModel, PenTracker, Segment, Tool};
pub use raster::{Canvas, Mask, Rgba};
pub use sprite::{CursorStyle, Shape, Sprite, SpriteState};

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// One person's pointer for one frame (physical virtual-desktop pixels).
#[derive(Clone, Debug, PartialEq)]
pub struct PointerFrame {
    pub id: String,
    pub x: f64,
    pub y: f64,
    /// Router button bits: 1 primary, 2 secondary, 4 middle.
    pub buttons: u32,
    pub visible: bool,
    /// Keep this pointer out of screen captures (the remote desktop stream): the window is drawn for the
    /// people at this computer but excluded from capture (Windows `WDA_EXCLUDEFROMCAPTURE`, macOS
    /// `sharingType = none`). Ignored where the OS cannot do it.
    pub exclude_from_capture: bool,
    pub style: Arc<CursorStyle>,
}

/// Overlay failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayError {
    Unsupported,
    ThreadStart(String),
}

impl std::fmt::Display for OverlayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OverlayError::Unsupported => write!(f, "overlays need Windows"),
            OverlayError::ThreadStart(e) => write!(f, "overlay thread failed to start: {e}"),
        }
    }
}

impl std::error::Error for OverlayError {}

/// Render statistics. Latency is measured from `update` to the end of the layered-window call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OverlayStats {
    pub frames: u64,
    pub skipped_frames: u64,
    pub sprite_renders: u64,
    pub moves: u64,
    pub ink_redraws: u64,
    /// Find-my-pointer pulses started.
    pub locates: u64,
    pub latency_p50_us: u64,
    pub latency_p95_us: u64,
    pub latency_p99_us: u64,
    pub latency_max_us: u64,
    pub samples: usize,
}

#[derive(Clone, Debug)]
#[cfg_attr(not(windows), allow(dead_code))] // only the Windows renderer consumes commands
enum Command {
    Presentation(Option<Tool>),
    ClearInk,
    HideAll,
    /// Pulse one person's pointer; `name` is shown even when their label is turned off.
    Locate {
        id: String,
        name: String,
    },
}

#[derive(Default)]
struct Slot {
    frames: Option<(Vec<PointerFrame>, Instant)>,
    commands: Vec<Command>,
}

const LATENCY_RING: usize = 1024;

#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Shared {
    slot: Mutex<Slot>,
    wake_pending: AtomicBool,
    thread_id: AtomicU64,
    published: AtomicU64,
    stats: Mutex<(OverlayStats, Vec<u32>, usize)>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Shared {
    fn record(&self, f: impl FnOnce(&mut OverlayStats), latency: Option<Duration>) {
        let mut g = lock(&self.stats);
        f(&mut g.0);
        if let Some(l) = latency {
            let us = l.as_micros().min(u32::MAX as u128) as u32;
            let i = g.2;
            if g.1.len() < LATENCY_RING {
                g.1.push(us);
            } else {
                g.1[i % LATENCY_RING] = us;
            }
            g.2 = i.wrapping_add(1);
        }
    }
}

/// Owner of the overlay render thread. Dropping it hides every overlay and joins the thread.
pub struct Handle {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Entry point named by the migration contract.
pub struct OverlayHost;

pub fn backend_frames(pointers: &[keymate_core::backend::OverlayPointer]) -> Vec<PointerFrame> {
    pointers
        .iter()
        .map(|p| PointerFrame {
            id: p.user.clone(),
            x: p.at.x as f64,
            y: p.at.y as f64,
            buttons: u32::from(p.pressed),
            visible: true,
            exclude_from_capture: false,
            style: Arc::new(CursorStyle {
                color: Rgba::rgb(p.color[0], p.color[1], p.color[2])
                    .with_alpha(p.color[3] as f32 / 255.),
                label: p.label.clone(),
                ..Default::default()
            }),
        })
        .collect()
}
impl keymate_core::backend::OverlayBackend for Handle {
    type Error = OverlayError;
    fn present(
        &mut self,
        pointers: &[keymate_core::backend::OverlayPointer],
    ) -> Result<(), Self::Error> {
        self.update(backend_frames(pointers));
        Ok(())
    }
    fn hide(&mut self) -> Result<(), Self::Error> {
        self.hide_all();
        Ok(())
    }
}

impl OverlayHost {
    pub fn start() -> Result<Handle, OverlayError> {
        Handle::start()
    }
}

impl Handle {
    #[cfg(windows)]
    pub fn start() -> Result<Handle, OverlayError> {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let s2 = shared.clone();
        let thread = std::thread::Builder::new()
            .name("keymate-overlay".into())
            .spawn(move || render::run(s2, tx))
            .map_err(|e| OverlayError::ThreadStart(e.to_string()))?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(true) => Ok(Handle {
                shared,
                thread: Some(thread),
            }),
            _ => Err(OverlayError::ThreadStart(
                "render thread did not initialise".into(),
            )),
        }
    }

    #[cfg(not(windows))]
    pub fn start() -> Result<Handle, OverlayError> {
        Err(OverlayError::Unsupported)
    }

    /// Publishes the latest frame. Never blocks on rendering; older unrendered frames are replaced.
    pub fn update(&self, frames: Vec<PointerFrame>) {
        {
            let mut slot = lock(&self.shared.slot);
            if slot.frames.is_some() {
                self.shared.record(|s| s.skipped_frames += 1, None);
            }
            slot.frames = Some((frames, Instant::now()));
        }
        self.shared.published.fetch_add(1, Ordering::Relaxed);
        self.wake();
    }

    /// Enables presentation ink with the given primary-button tool, or disables it (`None`).
    pub fn set_presentation(&self, tool: Option<Tool>) {
        self.command(Command::Presentation(tool));
    }

    pub fn clear_ink(&self) {
        self.command(Command::ClearInk);
    }

    /// Plays the "find my pointer" pulse (shrinking rings and name) on one person's pointer.
    /// Pointers that are hidden or not on screen are ignored.
    pub fn locate(&self, id: &str, name: &str) {
        self.command(Command::Locate {
            id: id.to_string(),
            name: name.to_string(),
        });
    }

    pub fn hide_all(&self) {
        {
            let mut slot = lock(&self.shared.slot);
            slot.frames = None;
            slot.commands.push(Command::HideAll);
        }
        self.wake();
    }

    pub fn stats(&self) -> OverlayStats {
        let g = lock(&self.shared.stats);
        let mut out = g.0.clone();
        let mut v = g.1.clone();
        drop(g);
        v.sort_unstable();
        out.samples = v.len();
        if !v.is_empty() {
            let pct = |p: f64| v[((v.len() as f64 - 1.0) * p).round() as usize] as u64;
            out.latency_p50_us = pct(0.50);
            out.latency_p95_us = pct(0.95);
            out.latency_p99_us = pct(0.99);
            out.latency_max_us = *v.last().unwrap_or(&0) as u64;
        }
        out
    }

    /// Blocks until the render thread has consumed everything published so far (tests, perf).
    pub fn flush(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let idle = {
                let slot = lock(&self.shared.slot);
                slot.frames.is_none() && slot.commands.is_empty()
            } && !self.shared.wake_pending.load(Ordering::Acquire);
            if idle {
                return true;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        false
    }

    fn command(&self, c: Command) {
        lock(&self.shared.slot).commands.push(c);
        self.wake();
    }

    fn wake(&self) {
        if !self.shared.wake_pending.swap(true, Ordering::AcqRel) {
            #[cfg(windows)]
            render::post_wake(self.shared.thread_id.load(Ordering::Acquire) as u32);
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        #[cfg(windows)]
        render::post_quit(self.shared.thread_id.load(Ordering::Acquire) as u32);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Live desktop regression probe used by keymate-e2e. It creates one pointer and a
/// competing topmost utility, then verifies the production render thread repairs Z order.
#[cfg(windows)]
pub fn verify_topmost_recovery() -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let overlay = OverlayHost::start().map_err(|e| e.to_string())?;
    overlay.update(vec![PointerFrame {
        id: "z-order-probe".into(),
        x: 24.,
        y: 24.,
        buttons: 0,
        visible: true,
        exclude_from_capture: false,
        style: Arc::new(CursorStyle::default()),
    }]);
    if !overlay.flush(Duration::from_secs(2)) {
        return Err("overlay did not render".into());
    }
    unsafe {
        let mut pointer = std::ptr::null_mut();
        let find_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            pointer = FindWindowExW(
                std::ptr::null_mut(),
                pointer,
                native::wide("KeyMate.Overlay").as_ptr(),
                std::ptr::null(),
            );
            if pointer.is_null() {
                if Instant::now() >= find_deadline {
                    return Err("overlay HWND missing".into());
                }
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            if GetWindowThreadProcessId(pointer, std::ptr::null_mut())
                == overlay.shared.thread_id.load(Ordering::Acquire) as u32
                && IsWindowVisible(pointer) != 0
            {
                break;
            }
        }
        let required =
            WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if GetWindowLongW(pointer, GWL_EXSTYLE) as u32 & required != required {
            return Err("overlay extended styles missing".into());
        }
        let competitor = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            native::wide("STATIC").as_ptr(),
            native::wide("KeyMate topmost competitor").as_ptr(),
            WS_POPUP,
            0,
            0,
            80,
            80,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        if competitor.is_null() {
            return Err("could not create competing topmost window".into());
        }
        let before = GetForegroundWindow();
        ShowWindow(competitor, SW_SHOWNOACTIVATE);
        let result = (|| {
            for _ in 0..3 {
                SetWindowPos(competitor, HWND_TOPMOST, 0, 0, 0, 0, native::RAISE_FLAGS);
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    if GetForegroundWindow() != before {
                        return Err("foreground changed during Z-order repair".into());
                    }
                    let mut above = GetWindow(pointer, GW_HWNDPREV);
                    let mut behind = false;
                    while !above.is_null() {
                        if above == competitor {
                            behind = true;
                            break;
                        }
                        above = GetWindow(above, GW_HWNDPREV);
                    }
                    if !behind {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Err("competing topmost window remained above pointer".into());
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            Ok(())
        })();
        DestroyWindow(competitor);
        result
    }
}

#[cfg(windows)]
mod render {
    use super::*;
    use crate::native::{self, LayeredWindow};
    use std::collections::{HashMap, VecDeque};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, PostThreadMessageW,
        TranslateMessage, MSG, PM_NOREMOVE, PM_REMOVE, QS_ALLINPUT, WM_APP, WM_QUIT,
    };

    const WM_WAKE: u32 = WM_APP + 0x4B;
    const RIPPLE: Duration = Duration::from_millis(360);
    const TRAIL: Duration = Duration::from_millis(180);
    pub(crate) const LOCATE: Duration = Duration::from_millis(1100);
    const ANIMATION_TICK_MS: u32 = 8;

    pub fn post_wake(tid: u32) {
        if tid != 0 {
            // SAFETY: posting a message to a thread id has no memory-safety preconditions.
            unsafe { PostThreadMessageW(tid, WM_WAKE, 0, 0) };
        }
    }

    pub fn post_quit(tid: u32) {
        if tid != 0 {
            // SAFETY: see `post_wake`.
            unsafe { PostThreadMessageW(tid, WM_QUIT, 0, 0) };
        }
    }

    struct UserOverlay {
        win: LayeredWindow,
        style: Option<Arc<CursorStyle>>,
        scale: f32,
        label: Option<(String, i32, Mask)>,
        pressed: bool,
        ripple_from: Option<Instant>,
        trail: VecDeque<(f32, f32, Instant)>,
        hot: (i32, i32),
        last: (f64, f64),
        seen: bool,
        locate_from: Option<Instant>,
        locate_name: String,
    }

    impl UserOverlay {
        fn effects_running(&self) -> bool {
            self.ripple_from.is_some() || !self.trail.is_empty() || self.locate_from.is_some()
        }
    }

    struct InkLayer {
        win: LayeredWindow,
        origin: (i32, i32),
        persistent: Canvas,
        composed: Canvas,
        laser_box: Option<(i32, i32, i32, i32)>,
    }

    struct State {
        shared: Arc<Shared>,
        users: HashMap<String, UserOverlay>,
        tool: Option<Tool>,
        ink: InkModel,
        pens: PenTracker,
        layer: Option<InkLayer>,
        pending_ink: Change,
    }

    pub fn run(shared: Arc<Shared>, ready: std::sync::mpsc::SyncSender<bool>) {
        native::init_thread();
        // SAFETY: forces creation of this thread's message queue before publishing its id.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
            shared
                .thread_id
                .store(GetCurrentThreadId() as u64, Ordering::Release);
        }
        let _ = ready.send(true);
        let mut st = State {
            shared,
            users: HashMap::new(),
            tool: None,
            ink: InkModel::default(),
            pens: PenTracker::default(),
            layer: None,
            pending_ink: Change::None,
        };
        let mut animating = false;
        let watchdog = native::ZOrderWatchdog::new();
        let mut last_raise = Instant::now();
        loop {
            let timeout = if animating { ANIMATION_TICK_MS } else { 300 };
            // SAFETY: waits on this thread's queue only; no handles passed.
            unsafe { MsgWaitForMultipleObjects(0, std::ptr::null(), 0, timeout, QS_ALLINPUT) };
            // SAFETY: standard message pump on the owning thread.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == WM_QUIT {
                        st.users.clear();
                        st.layer = None;
                        return;
                    }
                    if msg.message != WM_WAKE {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            st.shared.wake_pending.store(false, Ordering::Release);
            let (frames, commands) = {
                let mut slot = lock(&st.shared.slot);
                (slot.frames.take(), std::mem::take(&mut slot.commands))
            };
            for c in commands {
                st.command(c);
            }
            let now = Instant::now();
            let recover = watchdog.recovery_requested();
            if watchdog.requested()
                || recover
                || now.duration_since(last_raise) >= Duration::from_millis(300)
            {
                // Ink first, pointers last: a large ink layer must never cover the pointers.
                if let Some(layer) = &st.layer {
                    if recover {
                        layer.win.recover_surface();
                    }
                    layer.win.raise();
                }
                for u in st.users.values_mut() {
                    if recover {
                        u.win.recover_surface();
                        u.style = None; // force DPI/sprite/bounds recalculation on next frame
                    }
                    u.win.raise();
                }
                last_raise = now;
            }
            animating = match frames {
                Some((frames, published)) => {
                    let a = st.frame(&frames, now);
                    st.shared
                        .record(|s| s.frames += 1, Some(published.elapsed()));
                    a
                }
                None => st.animate(now),
            };
        }
    }

    impl State {
        fn command(&mut self, c: Command) {
            match c {
                Command::Presentation(tool) => {
                    self.tool = tool;
                    if tool.is_none() {
                        self.ink.clear();
                        self.pending_ink = Change::None;
                        self.layer = None;
                    }
                }
                Command::ClearInk => {
                    self.pending_ink = self.pending_ink.merge(self.ink.clear());
                    self.draw_ink(Instant::now());
                }
                Command::Locate { id, name } => {
                    if let Some(u) = self.users.get_mut(&id).filter(|u| u.win.visible) {
                        u.locate_from = Some(Instant::now());
                        u.locate_name = name;
                        self.shared.record(|s| s.locates += 1, None);
                    }
                }
                Command::HideAll => {
                    for u in self.users.values_mut() {
                        u.win.hide();
                        u.trail.clear();
                        u.ripple_from = None;
                        u.locate_from = None;
                    }
                    self.ink.clear();
                    self.layer = None;
                }
            }
        }

        /// Renders one frame; returns whether animations still need ticks.
        fn frame(&mut self, frames: &[PointerFrame], now: Instant) -> bool {
            for u in self.users.values_mut() {
                u.seen = false;
            }
            for f in frames {
                if !f.x.is_finite() || !f.y.is_finite() {
                    continue;
                }
                if let Some(tool) = self.tool {
                    let scale = native::scale_at(f.x as i32, f.y as i32);
                    let c = self.pens.apply(
                        &mut self.ink,
                        tool,
                        &f.id,
                        (f.x as f32, f.y as f32),
                        f.buttons,
                        f.style.color,
                        f.style.size * scale,
                        now,
                    );
                    self.pending_ink = self.pending_ink.merge(c);
                }
                let entry = match self.users.entry(f.id.clone()) {
                    std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
                    std::collections::hash_map::Entry::Vacant(v) => match LayeredWindow::new() {
                        Some(win) => v.insert(UserOverlay {
                            win,
                            style: None,
                            scale: 0.0,
                            label: None,
                            pressed: false,
                            ripple_from: None,
                            trail: VecDeque::new(),
                            hot: (0, 0),
                            last: (f.x, f.y),
                            seen: false,
                            locate_from: None,
                            locate_name: String::new(),
                        }),
                        None => continue,
                    },
                };
                entry.seen = true;
                entry.win.set_capture_excluded(f.exclude_from_capture);
                if !f.visible {
                    entry.win.hide();
                    entry.trail.clear();
                    entry.locate_from = None;
                    continue;
                }
                Self::draw_user(&self.shared, entry, f, now);
            }
            for u in self.users.values_mut() {
                if !u.seen {
                    u.win.hide();
                }
            }
            if self.tool.is_some() {
                self.draw_ink(now);
            }
            self.animating()
        }

        fn animating(&self) -> bool {
            !self.ink.lasers.is_empty()
                || self
                    .users
                    .values()
                    .any(|u| u.win.visible && u.effects_running())
        }

        fn animate(&mut self, now: Instant) -> bool {
            for u in self.users.values_mut() {
                if !u.win.visible || !u.effects_running() {
                    continue;
                }
                if let Some(style) = u.style.clone() {
                    let f = PointerFrame {
                        id: String::new(),
                        x: u.last.0,
                        y: u.last.1,
                        buttons: if u.pressed { 1 } else { 0 },
                        visible: true,
                        exclude_from_capture: u.win.capture_excluded,
                        style,
                    };
                    Self::draw_user(&self.shared, u, &f, now);
                }
            }
            if self.tool.is_some() && !self.ink.lasers.is_empty() {
                self.draw_ink(now);
            }
            self.animating()
        }

        fn draw_user(shared: &Shared, u: &mut UserOverlay, f: &PointerFrame, now: Instant) {
            let style = &f.style;
            let scale = native::scale_at(f.x as i32, f.y as i32);
            let pressed = f.buttons & 0x7 != 0;
            let mut dirty = u
                .style
                .as_ref()
                .is_none_or(|s| !Arc::ptr_eq(s, style) && **s != **style)
                || (u.scale - scale).abs() > 0.01
                || !u.win.visible;
            if pressed != u.pressed {
                if u.pressed && !pressed && style.click_indicator {
                    u.ripple_from = Some(now);
                }
                u.pressed = pressed;
                dirty |= style.click_indicator;
            }
            if u.ripple_from
                .is_some_and(|t| now.duration_since(t) >= RIPPLE)
            {
                u.ripple_from = None;
                dirty = true;
            }
            dirty |= u.ripple_from.is_some();
            if u.locate_from
                .is_some_and(|t| now.duration_since(t) >= LOCATE)
            {
                u.locate_from = None;
                dirty = true;
            }
            dirty |= u.locate_from.is_some();
            let moved = (f.x, f.y) != u.last;
            if style.trail {
                if moved {
                    u.trail.push_back((u.last.0 as f32, u.last.1 as f32, now));
                    while u.trail.len() > 12 {
                        u.trail.pop_front();
                    }
                }
                let before = u.trail.len();
                while u
                    .trail
                    .front()
                    .is_some_and(|p| now.duration_since(p.2) >= TRAIL)
                {
                    u.trail.pop_front();
                }
                dirty |= !u.trail.is_empty() || before != u.trail.len();
            } else if !u.trail.is_empty() {
                u.trail.clear();
                dirty = true;
            }
            u.last = (f.x, f.y);
            u.style = Some(style.clone());
            u.scale = scale;
            let (x, y) = (f.x.round() as i32, f.y.round() as i32);
            if !dirty {
                if u.win.move_to(x - u.hot.0, y - u.hot.1) {
                    shared.record(|s| s.moves += 1, None);
                }
                return;
            }
            let label_px = ((style.size * 0.46).clamp(11.0, 22.0) * scale).round() as i32;
            // While locating, the name shows even if this person's label is turned off.
            let text = if style.label.is_empty() && u.locate_from.is_some() {
                u.locate_name.clone()
            } else {
                style.label.clone()
            };
            if !text.is_empty()
                && u.label
                    .as_ref()
                    .is_none_or(|(t, p, _)| *t != text || *p != label_px)
            {
                u.label = native::text_mask(&text, label_px).map(|m| (text.clone(), label_px, m));
            }
            let state = SpriteState {
                pressed,
                ripple: u
                    .ripple_from
                    .map(|t| now.duration_since(t).as_secs_f32() / RIPPLE.as_secs_f32()),
                trail: u
                    .trail
                    .iter()
                    .map(|&(tx, ty, t)| {
                        (
                            tx - f.x as f32,
                            ty - f.y as f32,
                            now.duration_since(t).as_secs_f32() / TRAIL.as_secs_f32(),
                        )
                    })
                    .collect(),
                locate: u
                    .locate_from
                    .map(|t| now.duration_since(t).as_secs_f32() / LOCATE.as_secs_f32()),
            };
            let label = if text.is_empty() {
                None
            } else {
                u.label.as_ref().map(|l| &l.2)
            };
            let sp = sprite::render(style, scale, &state, label);
            u.hot = (sp.hot_x, sp.hot_y);
            if u.win.present(&sp.canvas, x - sp.hot_x, y - sp.hot_y) {
                shared.record(|s| s.sprite_renders += 1, None);
            }
        }

        fn draw_ink(&mut self, now: Instant) {
            self.ink.expire(now);
            let change = std::mem::take(&mut self.pending_ink);
            if self.ink.is_empty()
                && self.layer.as_ref().is_none_or(|l| l.laser_box.is_none())
                && change != Change::Rebuilt
            {
                if let Some(l) = self.layer.as_mut() {
                    if self.ink.segments.is_empty() {
                        l.win.release_pixels();
                        l.persistent = Canvas::new(0, 0);
                        l.composed = Canvas::new(0, 0);
                        self.layer = None;
                    }
                }
                return;
            }
            let (vx, vy, vw, vh) = native::virtual_screen();
            let layer = match self.layer.as_mut() {
                Some(l)
                    if l.origin == (vx, vy)
                        && l.persistent.width == vw as usize
                        && l.persistent.height == vh as usize =>
                {
                    l
                }
                _ => {
                    let Some(win) = LayeredWindow::new() else {
                        return;
                    };
                    self.ink.painted = 0;
                    self.layer.insert(InkLayer {
                        win,
                        origin: (vx, vy),
                        persistent: Canvas::new(vw as usize, vh as usize),
                        composed: Canvas::new(vw as usize, vh as usize),
                        laser_box: None,
                    })
                }
            };
            let (w, h) = (vw, vh);
            let mut dirty: Option<(i32, i32, i32, i32)> = None;
            let mut grow = |b: (i32, i32, i32, i32)| {
                dirty = Some(match dirty {
                    None => b,
                    Some(d) => (d.0.min(b.0), d.1.min(b.1), d.2.max(b.2), d.3.max(b.3)),
                })
            };
            if change == Change::Rebuilt
                || self.ink.painted > self.ink.segments.len()
                || (self.ink.painted == 0 && !self.ink.segments.is_empty())
            {
                layer.persistent.clear();
                self.ink.painted = 0;
                grow((0, 0, w, h));
            }
            for s in &self.ink.segments[self.ink.painted..] {
                let c = s.paint_color();
                layer.persistent.line(
                    s.a.0 - vx as f32,
                    s.a.1 - vy as f32,
                    s.b.0 - vx as f32,
                    s.b.1 - vy as f32,
                    s.width,
                    c,
                );
                let b = s.bounds();
                grow((
                    b.0 as i32 - vx,
                    b.1 as i32 - vy,
                    b.2 as i32 - vx + 1,
                    b.3 as i32 - vy + 1,
                ));
            }
            self.ink.painted = self.ink.segments.len();
            if let Some(b) = layer.laser_box.take() {
                grow(b);
            }
            let mut laser_box: Option<(i32, i32, i32, i32)> = None;
            for l in self.ink.lasers.values() {
                for p in &l.points {
                    let r = (l.size * 1.5 + 2.0) as i32;
                    let (px, py) = (p.at.0 as i32 - vx, p.at.1 as i32 - vy);
                    let b = (px - r, py - r, px + r, py + r);
                    laser_box = Some(match laser_box {
                        None => b,
                        Some(d) => (d.0.min(b.0), d.1.min(b.1), d.2.max(b.2), d.3.max(b.3)),
                    });
                }
            }
            if let Some(b) = laser_box {
                grow(b);
            }
            layer.laser_box = laser_box;
            let Some(d) = dirty else { return };
            let (x0, y0) = (d.0.clamp(0, w) as usize, d.1.clamp(0, h) as usize);
            let (x1, y1) = (d.2.clamp(0, w) as usize, d.3.clamp(0, h) as usize);
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            let stride = layer.persistent.width;
            for row in y0..y1 {
                layer.composed.px[row * stride + x0..row * stride + x1]
                    .copy_from_slice(&layer.persistent.px[row * stride + x0..row * stride + x1]);
            }
            for l in self.ink.lasers.values() {
                draw_laser(&mut layer.composed, l, (vx, vy), now);
            }
            if self.ink.is_empty() {
                layer.win.hide();
            } else {
                layer
                    .win
                    .present_region(&layer.composed, vx, vy, (x0, y0, x1 - x0, y1 - y0));
                layer.win.raise();
            }
            self.shared.record(|s| s.ink_redraws += 1, None);
        }
    }

    fn draw_laser(c: &mut Canvas, l: &ink::Laser, origin: (i32, i32), now: Instant) {
        let life = ink::LASER_LIFETIME.as_secs_f32();
        let off = |p: (f32, f32)| (p.0 - origin.0 as f32, p.1 - origin.1 as f32);
        let pts: Vec<_> = l.points.iter().collect();
        for w in pts.windows(2) {
            let age =
                (now.saturating_duration_since(w[1].stamp).as_secs_f32() / life).clamp(0.0, 1.0);
            let (a, b) = (off(w[0].at), off(w[1].at));
            c.line(
                a.0,
                a.1,
                b.0,
                b.1,
                l.size * 0.6,
                l.color.with_alpha((1.0 - age) * 200.0 / 255.0),
            );
        }
        if let Some(head) = pts.last() {
            let fade = 1.0
                - (now.saturating_duration_since(head.stamp).as_secs_f32() / life).clamp(0.0, 1.0);
            let (x, y) = off(head.at);
            c.fill_circle(x, y, l.size * 1.4, l.color.with_alpha(70.0 / 255.0 * fade));
            c.fill_circle(x, y, l.size * 0.5 + 1.5, Rgba::WHITE.with_alpha(fade));
            c.fill_circle(x, y, l.size * 0.5, l.color.with_alpha(fade));
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn overlay_thread_renders_moves_and_shuts_down() {
        let h = Handle::start().expect("overlay thread");
        let style = Arc::new(CursorStyle {
            label: "Test".into(),
            ..CursorStyle::default()
        });
        for i in 0..20 {
            h.update(vec![PointerFrame {
                id: "t".into(),
                x: -30000.0 + i as f64,
                y: -30000.0,
                buttons: 0,
                visible: true,
                exclude_from_capture: false,
                style: style.clone(),
            }]);
            assert!(h.flush(Duration::from_secs(2)));
        }
        let s = h.stats();
        assert!(s.frames >= 1);
        assert!(s.sprite_renders >= 1);
        assert!(s.moves >= 1, "pure moves must not re-render: {s:?}");
        assert!(
            s.sprite_renders < 5,
            "sprite re-rendered on every move: {s:?}"
        );
        let renders = s.sprite_renders;
        h.locate("t", "Test");
        h.locate("nobody", "Nobody");
        // The pulse keeps re-rendering for its whole length; debug builds on a busy machine are slow.
        let until = std::time::Instant::now() + Duration::from_millis(900);
        while h.stats().sprite_renders <= renders + 2 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(h.flush(Duration::from_secs(2)));
        let s = h.stats();
        assert_eq!(s.locates, 1, "only the visible pointer pulses: {s:?}");
        assert!(s.sprite_renders > renders + 2, "pulse must animate: {s:?}");
        h.update(vec![PointerFrame {
            id: "t".into(),
            x: -30000.0,
            y: -30000.0,
            buttons: 0,
            visible: false,
            exclude_from_capture: false,
            style,
        }]);
        h.hide_all();
        assert!(h.flush(Duration::from_secs(2)));
        drop(h);
    }
}
