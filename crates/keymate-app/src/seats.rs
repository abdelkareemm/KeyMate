//! External seats: AI agents (through `KeyMate.Mcp.exe` or any seat client) and remote participants.
//!
//! Off by default (Collaboration → "Allow AI agents and remote seats"). Each connection asks the person at the PC
//! to approve it. An approved seat gets its own person (colour, labelled pointer, keyboard target) and its input is
//! injected as device `seat-<n>`, so the router handles it exactly like a physical mouse and keyboard: hover and
//! drag leases, background clicks, posted keys. Seats only act while sharing runs, are rate limited, yield to people
//! who are using the same window, stop with "Pause agents" (tray, Collaboration page) and Ctrl+Alt+F11, and disappear
//! when their connection ends. A local action log records what seats did, never what they typed.

use crate::host::PointerLook;

#[cfg(all(feature = "router", feature = "sdk"))]
mod imp {
    use super::PointerLook;
    use crate::host::Host;
    use crate::os::router::seat as inj;
    use crate::os::util;
    use crate::theme::{self, Kind, Palette};
    use eframe::egui::{self, RichText};
    use keymate_ipc::seat::{
        RateLimiter, SeatButton, SeatInfo, SeatKind, SeatRect, SeatReply, SeatRequest, SeatStatus,
        SeatWindow,
    };
    use keymate_ipc::{SeatHandler, SeatPeer, SeatServer};
    use keymate_overlay::{CursorStyle, Rgba};
    use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Arc, Mutex, MutexGuard, RwLock};
    use std::time::{Duration, Instant};

    /// Seat colours (purple, orange, pink, cyan, amber, slate) — distinct from the default people colours.
    const COLORS: [&str; 6] = [
        "#8B5CF6", "#F97316", "#EC4899", "#06B6D4", "#EAB308", "#64748B",
    ];
    /// Most seats at once.
    pub const MAX_SEATS: usize = 6;
    /// A person's pointer active this recently in the same window makes seat clicks wait.
    pub const YIELD_MS: u64 = 500;
    /// Longest a seat click waits for people before it is refused.
    const YIELD_WAIT: Duration = Duration::from_secs(2);
    /// Approval prompts expire after this.
    const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);
    const LOG_LINES: usize = 300;

    struct Seat {
        info: SeatInfo,
        peer: SeatPeer,
        limiter: RateLimiter,
        x: i32,
        y: i32,
        held_keys: HashSet<u16>,
        held_buttons: HashSet<&'static str>,
        actions: u64,
        since: Instant,
    }

    pub struct Pending {
        pub id: u64,
        pub name: String,
        pub kind: SeatKind,
        pub process: String,
        pub remember: bool,
        tx: Sender<bool>,
    }

    #[derive(Default)]
    struct State {
        host: Option<Host>,
        server: Option<Arc<SeatServer>>,
        allow: bool,
        remembered: Vec<String>,
        seats: BTreeMap<u8, Seat>,
        pending: Vec<Pending>,
        log: VecDeque<String>,
        status: String,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        settings_path: Option<PathBuf>,
    }

    static STATE: Mutex<Option<State>> = Mutex::new(None);
    static PAUSED: AtomicBool = AtomicBool::new(false);
    static NEXT_PENDING: AtomicU64 = AtomicU64::new(1);
    /// Private pipe name for `--selftest-seats`, so the test never collides with a running KeyMate.
    static PIPE_OVERRIDE: Mutex<Option<String>> = Mutex::new(None);
    /// Seat device id (lower case) → user id, read by the router's owner lookup on the input thread.
    static OWNERS: RwLock<Option<HashMap<String, Arc<str>>>> = RwLock::new(None);
    static LOOKS: RwLock<Option<HashMap<String, PointerLook>>> = RwLock::new(None);
    /// User ids of the seats that belong to remote viewers.
    static REMOTE_USERS: RwLock<Vec<String>> = RwLock::new(Vec::new());

    pub fn is_remote_user(user: &str) -> bool {
        REMOTE_USERS
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|u| u == user)
    }

    fn state() -> MutexGuard<'static, Option<State>> {
        STATE.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
        let mut g = state();
        f(g.get_or_insert_with(State::default))
    }

    /// macOS: a seat's click on KeyMate's own window is an Accessibility press, which egui only runs on its next
    /// frame; an idle window draws none until someone at the Mac moves, so wake it a few times after a button.
    fn wake_after_button() {
        if cfg!(target_os = "macos") {
            std::thread::spawn(|| {
                for ms in [30, 120, 400] {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    wake();
                }
            });
        }
    }

    fn wake() {
        TRAY_DIRTY.store(true, Ordering::SeqCst);
        let w = with(|s| s.wake.clone());
        if let Some(w) = w {
            w();
        }
    }

    pub fn user_id(seat: u8) -> String {
        format!("seat-{seat}")
    }

    pub fn is_seat_user(id: &str) -> bool {
        id.strip_prefix("seat-")
            .is_some_and(|n| n.parse::<u8>().is_ok())
    }

    pub fn owner_of(device: &str) -> Option<Arc<str>> {
        let g = OWNERS.read().unwrap_or_else(|p| p.into_inner());
        g.as_ref()?.get(&device.to_ascii_lowercase()).cloned()
    }

    pub fn look_for(user: &str) -> Option<PointerLook> {
        if !is_seat_user(user) {
            return None;
        }
        let g = LOOKS.read().unwrap_or_else(|p| p.into_inner());
        g.as_ref()?.get(user).cloned()
    }

    fn publish_maps(s: &State) {
        let mut owners = HashMap::new();
        let mut looks = HashMap::new();
        let mut remote = Vec::new();
        for (n, seat) in &s.seats {
            let uid = user_id(*n);
            if seat.info.kind == SeatKind::Remote {
                remote.push(uid.clone());
            }
            owners.insert(
                crate::os::seat_device_id(*n),
                Arc::<str>::from(uid.as_str()),
            );
            let label = match seat.info.kind {
                SeatKind::Agent => format!("{} (AI)", seat.info.name),
                SeatKind::Remote => format!("{} (remote)", seat.info.name),
            };
            looks.insert(
                uid,
                PointerLook {
                    style: Arc::new(CursorStyle {
                        color: Rgba::parse_hex(&seat.info.color)
                            .unwrap_or(Rgba::rgb(0x8B, 0x5C, 0xF6)),
                        label,
                        ..CursorStyle::default()
                    }),
                    visible: true,
                },
            );
        }
        *OWNERS.write().unwrap_or_else(|p| p.into_inner()) = Some(owners);
        *LOOKS.write().unwrap_or_else(|p| p.into_inner()) = Some(looks);
        *REMOTE_USERS.write().unwrap_or_else(|p| p.into_inner()) = remote;
    }

    #[cfg(not(windows))]
    fn timestamp() -> String {
        // UTC "YYYY-MM-DD HH:MM:SS".
        crate::platform::now_rfc3339()
            .replace('T', " ")
            .chars()
            .take(19)
            .collect()
    }

    #[cfg(windows)]
    fn timestamp() -> String {
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: GetLocalTime fills the out structure.
        let t = unsafe {
            let mut t = std::mem::zeroed();
            GetLocalTime(&mut t);
            t
        };
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        )
    }

    fn log_dir() -> PathBuf {
        keymate_core::config::data_dir().join("logs")
    }

    /// The action log file, kept open (and its size known) so logging an action costs one write.
    struct LogFile {
        file: std::fs::File,
        len: u64,
    }
    static LOG_FILE: std::sync::Mutex<Option<LogFile>> = std::sync::Mutex::new(None);

    fn open_log() -> Option<LogFile> {
        let dir = log_dir();
        let path = dir.join("seat-actions.log");
        let _ = std::fs::create_dir_all(&dir);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1024 * 1024) {
            let _ = std::fs::rename(&path, dir.join("seat-actions.1.log"));
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;
        let len = file.metadata().map_or(0, |m| m.len());
        Some(LogFile { file, len })
    }

    /// Adds an action-log line (never typed text; see `SeatRequest::log_line`).
    fn log(s: &mut State, who: &str, what: &str) {
        let line = format!("{} {who}: {what}", timestamp());
        if s.log.len() >= LOG_LINES {
            s.log.pop_front();
        }
        s.log.push_back(line.clone());
        let mut guard = LOG_FILE.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_some_and(|f| f.len > 1024 * 1024) {
            *guard = None; // reopen, which rotates
        }
        if guard.is_none() {
            *guard = open_log();
        }
        if let Some(f) = guard.as_mut() {
            if writeln!(f.file, "{line}").is_ok() {
                f.len += line.len() as u64 + 1;
            } else {
                *guard = None;
            }
        }
    }

    // ---------------------------------------------------------------- settings

    fn default_settings_path() -> PathBuf {
        keymate_core::config::data_dir().join("seats.json")
    }

    fn load_settings(path: &PathBuf) -> (bool, Vec<String>) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return (false, Vec::new());
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            return (false, Vec::new());
        };
        let allow = v.get("allow").and_then(|a| a.as_bool()).unwrap_or(false);
        let remembered = v
            .get("remembered")
            .and_then(|r| r.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .take(32)
                    .collect()
            })
            .unwrap_or_default();
        (allow, remembered)
    }

    fn save_settings(s: &State) {
        let path = s
            .settings_path
            .clone()
            .unwrap_or_else(default_settings_path);
        let v = serde_json::json!({"allow": s.allow, "remembered": s.remembered});
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    fn remember_key(kind: SeatKind, name: &str) -> String {
        format!("{}:{}", kind.as_str(), name.to_lowercase())
    }

    // ---------------------------------------------------------------- lifecycle

    /// Called once by the app. `start` = whether a saved "allow" may start the server now (not in safe mode or
    /// screenshot capture).
    pub fn init(host: Host, wake_ui: Arc<dyn Fn() + Send + Sync>, start: bool) {
        let path = default_settings_path();
        let (allow, remembered) = load_settings(&path);
        with(|s| {
            s.host = Some(host);
            s.wake = Some(wake_ui);
            s.remembered = remembered;
            s.settings_path = Some(path);
        });
        if allow && start {
            set_allowed(true);
        }
    }

    /// `--selftest-seats`: private settings file and pipe, the given names pre-approved, server started.
    #[cfg_attr(not(windows), allow(dead_code))] // used by the Windows self-tests
    pub fn init_selftest(
        host: Host,
        settings: PathBuf,
        pipe: String,
        remembered: &[(SeatKind, &str)],
    ) {
        *PIPE_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()) = Some(pipe);
        PAUSED.store(false, Ordering::SeqCst);
        with(|s| {
            s.host = Some(host);
            s.wake = None;
            s.remembered = remembered
                .iter()
                .map(|(k, n)| remember_key(*k, n))
                .collect();
            s.settings_path = Some(settings);
        });
        set_allowed(true);
    }

    /// Server problem text ("" when fine) and whether the server runs.
    #[cfg_attr(not(windows), allow(dead_code))] // used by the Windows self-tests
    pub fn server_state() -> (String, bool) {
        with(|s| (s.status.clone(), s.server.is_some()))
    }

    /// Seat numbers currently connected and their user ids.
    #[cfg_attr(not(windows), allow(dead_code))] // used by the Windows self-tests
    pub fn seat_users() -> Vec<(u8, String)> {
        with(|s| s.seats.keys().map(|n| (*n, user_id(*n))).collect())
    }

    /// Recent action-log lines (newest last).
    #[cfg_attr(not(windows), allow(dead_code))] // used by the Windows self-tests
    pub fn recent_log() -> Vec<String> {
        with(|s| s.log.iter().cloned().collect())
    }

    /// App glue: remembers the host and how to wake the UI.
    pub fn init_app(host: &Host, ctx: &egui::Context, start: bool) {
        let ctx = ctx.clone();
        init(host.clone(), Arc::new(move || ctx.request_repaint()), start);
    }

    static TRAY_DIRTY: AtomicBool = AtomicBool::new(false);

    /// What the tray shows: `Some(paused)` while seats are allowed.
    pub fn tray_state() -> Option<bool> {
        allowed().then(paused)
    }

    /// Whether the tray needs republishing (allow/pause changed).
    pub fn take_tray_dirty() -> bool {
        TRAY_DIRTY.swap(false, Ordering::SeqCst)
    }

    pub fn allowed() -> bool {
        with(|s| s.allow)
    }

    /// Turns the seat server on or off (saved). Off disconnects every seat.
    pub fn set_allowed(on: bool) {
        let old = with(|s| {
            s.allow = on;
            save_settings(s);
            if on {
                None
            } else {
                for p in s.pending.drain(..) {
                    let _ = p.tx.send(false);
                }
                s.server.take()
            }
        });
        if let Some(server) = old {
            server.stop();
        }
        if on && with(|s| s.server.is_none()) {
            let handler: Arc<dyn SeatHandler> = Arc::new(Handler);
            let server = match PIPE_OVERRIDE
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
            {
                Some(name) => SeatServer::with_pipe_name(name, handler),
                None => SeatServer::new(handler),
            };
            match server {
                Ok(server) => match server.start() {
                    Ok(()) => with(|s| {
                        s.server = Some(Arc::new(server));
                        s.status.clear();
                    }),
                    Err(e) => with(|s| s.status = format!("Seats could not start: {e}")),
                },
                Err(e) => with(|s| s.status = format!("Seats could not start: {e}")),
            }
        }
        wake();
    }

    pub fn paused() -> bool {
        PAUSED.load(Ordering::SeqCst)
    }

    pub fn set_paused(on: bool) {
        PAUSED.store(on, Ordering::SeqCst);
        with(|s| {
            log(
                s,
                "KeyMate",
                if on {
                    "agents and remote seats paused"
                } else {
                    "agents and remote seats resumed"
                },
            )
        });
        if on {
            release_all();
        }
        wake();
    }

    /// Ctrl+Alt+F11 / fail-open: seats stop acting until resumed.
    pub fn on_emergency() {
        if !PAUSED.swap(true, Ordering::SeqCst) {
            with(|s| log(s, "KeyMate", "seats paused by emergency restore"));
            TRAY_DIRTY.store(true, Ordering::SeqCst);
        }
    }

    /// Stops the server (app exit).
    pub fn shutdown() {
        let server = with(|s| s.server.take());
        if let Some(server) = server {
            server.stop();
        }
    }

    /// Releases buttons and keys every seat holds.
    fn release_all() {
        let (host, list) = with(|s| {
            let list: Vec<(u8, Vec<u16>, Vec<&'static str>)> = s
                .seats
                .iter_mut()
                .map(|(n, seat)| {
                    (
                        *n,
                        seat.held_keys.drain().collect(),
                        seat.held_buttons.drain().collect(),
                    )
                })
                .collect();
            (s.host.clone(), list)
        });
        let sharing = host.as_ref().is_some_and(|h| h.sharing());
        for (n, keys, buttons) in list {
            if sharing {
                for k in keys {
                    inj::key_event(n, k, true);
                }
                for b in buttons {
                    inj::button(n, button_of(b), false);
                }
            }
            if let Some(h) = &host {
                h.release_user(&user_id(n));
            }
        }
    }

    fn button_of(b: &str) -> inj::SeatMouseButton {
        match b {
            "right" => inj::SeatMouseButton::Right,
            "middle" => inj::SeatMouseButton::Middle,
            _ => inj::SeatMouseButton::Left,
        }
    }

    fn map_button(b: SeatButton) -> inj::SeatMouseButton {
        match b {
            SeatButton::Left => inj::SeatMouseButton::Left,
            SeatButton::Right => inj::SeatMouseButton::Right,
            SeatButton::Middle => inj::SeatMouseButton::Middle,
        }
    }

    // ---------------------------------------------------------------- the handler

    struct Handler;

    impl SeatHandler for Handler {
        fn register(
            &self,
            peer: &SeatPeer,
            name: &str,
            kind: SeatKind,
        ) -> Result<SeatInfo, String> {
            let key = remember_key(kind, name);
            let pid = NEXT_PENDING.fetch_add(1, Ordering::Relaxed);
            let (rx, remembered) = {
                let mut g = state();
                let s = g.get_or_insert_with(State::default);
                if !s.allow {
                    return Err("AI agents and remote seats are turned off in KeyMate".into());
                }
                if s.seats.len() + s.pending.len() >= MAX_SEATS {
                    return Err(format!("KeyMate allows at most {MAX_SEATS} seats at once"));
                }
                // KeyMate's own remote-participants host already asked the person at the PC.
                if s.remembered.contains(&key) || peer.pid == std::process::id() {
                    (None, true)
                } else {
                    let (tx, rx) = channel();
                    s.pending.push(Pending {
                        id: pid,
                        name: name.to_string(),
                        kind,
                        process: peer.process.clone(),
                        remember: false,
                        tx,
                    });
                    log(
                        s,
                        name,
                        &format!("asks to join as {} ({})", kind.label(), peer.process),
                    );
                    (Some(rx), false)
                }
            };
            wake();
            if let Some(rx) = rx {
                let ok = rx.recv_timeout(APPROVAL_TIMEOUT).unwrap_or(false);
                with(|s| s.pending.retain(|p| p.id != pid));
                if !ok {
                    with(|s| log(s, name, "was not approved"));
                    wake();
                    return Err("The person at the PC did not approve this seat".into());
                }
            }
            let info = with(|s| -> Result<SeatInfo, String> {
                if !s.allow {
                    return Err("AI agents and remote seats are turned off in KeyMate".into());
                }
                let n = (1..=250u8)
                    .find(|n| !s.seats.contains_key(n))
                    .ok_or("no free seat")?;
                let used: HashSet<&str> = s.seats.values().map(|x| x.info.color.as_str()).collect();
                let color = COLORS
                    .iter()
                    .find(|c| !used.contains(**c))
                    .unwrap_or(&COLORS[n as usize % COLORS.len()]);
                let info = SeatInfo {
                    seat: n,
                    user_id: user_id(n),
                    name: name.to_string(),
                    kind,
                    color: (*color).to_string(),
                };
                let (x, y) = util_cursor();
                s.seats.insert(
                    n,
                    Seat {
                        info: info.clone(),
                        peer: peer.clone(),
                        limiter: RateLimiter::new(120.0, 240.0),
                        x,
                        y,
                        held_keys: HashSet::new(),
                        held_buttons: HashSet::new(),
                        actions: 0,
                        since: Instant::now(),
                    },
                );
                publish_maps(s);
                log(
                    s,
                    name,
                    &format!(
                        "joined as {} (seat {n}{})",
                        kind.label(),
                        if remembered { ", remembered" } else { "" }
                    ),
                );
                Ok(info)
            })?;
            if let Some(h) = with(|s| s.host.clone()) {
                h.place_user(&info.user_id, info_x(&info), info_y(&info));
            }
            wake();
            Ok(info)
        }

        fn request(&self, seat: u8, req: &SeatRequest) -> Result<SeatReply, String> {
            handle(seat, req)
        }

        fn unregister(&self, seat: u8) {
            #[cfg(windows)]
            if let Some(m) = UI_SESSIONS
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_mut()
            {
                m.remove(&seat); // drops the session: its worker process is killed
            }
            let (host, gone) = with(|s| {
                let gone = s.seats.remove(&seat);
                if let Some(g) = &gone {
                    log(
                        s,
                        &g.info.name,
                        &format!("left after {} actions", g.actions),
                    );
                }
                publish_maps(s);
                (s.host.clone(), gone)
            });
            if let Some(g) = gone {
                if host.as_ref().is_some_and(|h| h.sharing()) {
                    for k in &g.held_keys {
                        inj::key_event(seat, *k, true);
                    }
                    for b in &g.held_buttons {
                        inj::button(seat, button_of(b), false);
                    }
                }
                if let Some(h) = &host {
                    h.release_user(&user_id(seat));
                }
            }
            wake();
        }
    }

    fn info_x(i: &SeatInfo) -> f64 {
        with(|s| s.seats.get(&i.seat).map_or(0.0, |x| x.x as f64))
    }
    fn info_y(i: &SeatInfo) -> f64 {
        with(|s| s.seats.get(&i.seat).map_or(0.0, |x| x.y as f64))
    }

    #[cfg(not(windows))]
    fn util_cursor() -> (i32, i32) {
        let b = crate::platform::primary_bounds();
        (
            (b.x + b.width / 2.0) as i32 + 60,
            (b.y + b.height / 2.0) as i32 + 60,
        )
    }

    #[cfg(windows)]
    fn util_cursor() -> (i32, i32) {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: valid out pointer.
        unsafe { GetCursorPos(&mut p) };
        // start a little away from the shared pointer so both are visible
        (p.x + 60, p.y + 60)
    }

    #[cfg(not(windows))]
    fn root_at(x: i32, y: i32) -> isize {
        crate::platform::top_window_at(f64::from(x), f64::from(y))
    }

    #[cfg(windows)]
    fn root_at(x: i32, y: i32) -> isize {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::WindowFromPoint;
        // SAFETY: plain query.
        let h = unsafe { WindowFromPoint(POINT { x, y }) } as isize;
        if h == 0 {
            0
        } else {
            util::root(h)
        }
    }

    /// Types `text` with key strokes of the seat (no fixed sleeps); characters the layout cannot type are posted.
    fn type_strokes(seat: u8, uid: &str, text: &str, host: &Host) -> Result<(), String> {
        for (i, c) in text.chars().enumerate() {
            if i % 32 == 0 && paused() {
                return Err("paused while typing".into());
            }
            if !inj::type_char(seat, c) {
                host.post_text(uid, &c.to_string());
            }
        }
        Ok(())
    }

    /// Whether a person (not a seat) is working in the current foreground window right now.
    #[cfg(windows)]
    fn person_in_foreground(host: &Host) -> bool {
        let now = util::tick_ms();
        let fg = inj::foreground_top();
        host.snapshot().iter().any(|p| {
            !is_seat_user(&p.user_id)
                && p.last_activity_ms != 0
                && now.saturating_sub(p.last_activity_ms) < YIELD_MS
                && root_at(p.x as i32, p.y as i32) == fg
        })
    }

    /// Typing into a coordinated-delivery window: foreground once, exact strokes in order, foreground back.
    #[cfg(windows)]
    fn type_foreground_session(
        seat: u8,
        uid: &str,
        text: &str,
        top: isize,
        host: &Host,
    ) -> Result<SeatReply, String> {
        let prev = inj::foreground_top();
        if prev != top {
            let start = Instant::now();
            while person_in_foreground(host) {
                if start.elapsed() >= YIELD_WAIT || paused() {
                    return Err(
                        "deferred: a person is using the foreground window right now; try again in a moment"
                            .into(),
                    );
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            if !inj::raise_window(top) {
                return Err("could not bring the target window forward to type into it".into());
            }
        }
        let typed = type_strokes(seat, uid, text, host);
        if prev != top {
            // Let the target take what is queued before the foreground moves away.
            std::thread::sleep(Duration::from_millis(40));
            if inj::foreground_top() == top && is_window(prev) {
                inj::raise_window(prev);
            }
        }
        typed.map(|()| SeatReply::Done)
    }

    #[cfg(not(windows))]
    fn type_foreground_session(
        _seat: u8,
        _uid: &str,
        _text: &str,
        _top: isize,
        _host: &Host,
    ) -> Result<SeatReply, String> {
        Err("not supported on this platform".into())
    }

    /// Whether a person (not a seat) used a pointer in the window under (x, y) within [`YIELD_MS`].
    pub fn human_busy(host: &Host, x: i32, y: i32) -> bool {
        let now = util::tick_ms();
        let target = root_at(x, y);
        if target == 0 {
            return false;
        }
        host.snapshot().iter().any(|p| {
            !is_seat_user(&p.user_id)
                && p.last_activity_ms != 0
                && now.saturating_sub(p.last_activity_ms) < YIELD_MS
                && root_at(p.x as i32, p.y as i32) == target
        })
    }

    fn wait_for_people(host: &Host, x: i32, y: i32) -> Result<(), String> {
        let start = Instant::now();
        while human_busy(host, x, y) {
            if start.elapsed() >= YIELD_WAIT || paused() {
                return Err(
                    "deferred: a person is using that window right now; try again in a moment"
                        .into(),
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    fn check(seat: u8, req: &SeatRequest) -> Result<(Host, String, i32, i32), String> {
        let mut g = state();
        let s = g.get_or_insert_with(State::default);
        if !s.allow {
            return Err("AI agents and remote seats are turned off in KeyMate".into());
        }
        let host = s.host.clone().ok_or("KeyMate is starting")?;
        let st = s.seats.get_mut(&seat).ok_or("seat not registered")?;
        let name = st.info.name.clone();
        let (x, y) = (st.x, st.y);
        if req.is_input() {
            if PAUSED.load(Ordering::SeqCst) {
                return Err(
                    "paused: the person at the PC paused AI agents and remote seats".into(),
                );
            }
            if !host.sharing() {
                return Err(
                    "KeyMate is not sharing the desktop; ask the person at the PC to start sharing"
                        .into(),
                );
            }
            let cost = match req {
                SeatRequest::Type { text } => 1.0 + text.chars().count() as f64 / 10.0,
                _ => 1.0,
            };
            if !st.limiter.take(util::tick_ms(), cost) {
                return Err("rate limited: slow down".into());
            }
            st.actions += 1;
        }
        if !matches!(req, SeatRequest::Move { .. } | SeatRequest::Status) {
            let line = match req {
                SeatRequest::Click { .. } | SeatRequest::Button { down: true, .. } => {
                    format!("{} at ({x}, {y})", req.log_line())
                }
                _ => req.log_line(),
            };
            log(s, &name, &line);
        }
        Ok((host, name, x, y))
    }

    fn handle(seat: u8, req: &SeatRequest) -> Result<SeatReply, String> {
        let (host, _name, x, y) = check(seat, req)?;
        let uid = user_id(seat);
        #[cfg(windows)]
        let fail = || Err::<SeatReply, String>("Windows refused the input".into());
        #[cfg(not(windows))]
        let fail = || {
            dev!("seat", "seat {seat}: the router refused {}", req.log_line());
            Err::<SeatReply, String>(
                "the Mac refused the input: sharing is not routing (check KeyMate's macOS permissions)".into(),
            )
        };
        match req {
            SeatRequest::Move { x, y } => {
                let (vx, vy, vw, vh) = inj::virtual_screen();
                let cx = (*x).clamp(vx, vx + vw - 1);
                let cy = (*y).clamp(vy, vy + vh - 1);
                with(|s| {
                    if let Some(st) = s.seats.get_mut(&seat) {
                        st.x = cx;
                        st.y = cy;
                    }
                });
                if !inj::move_to(seat, cx, cy) {
                    return fail();
                }
                Ok(SeatReply::Done)
            }
            SeatRequest::Button { button, down } => {
                if *down {
                    wait_for_people(&host, x, y)?;
                }
                with(|s| {
                    if let Some(st) = s.seats.get_mut(&seat) {
                        if *down {
                            st.held_buttons.insert(button.as_str());
                        } else {
                            st.held_buttons.remove(button.as_str());
                        }
                    }
                });
                if !inj::button(seat, map_button(*button), *down) {
                    return fail();
                }
                if !*down {
                    wake_after_button();
                }
                Ok(SeatReply::Done)
            }
            SeatRequest::Click { button, count } => {
                wait_for_people(&host, x, y)?;
                let b = map_button(*button);
                for i in 0..*count {
                    if !inj::button(seat, b, true) {
                        return fail();
                    }
                    std::thread::sleep(Duration::from_millis(10));
                    inj::button(seat, b, false);
                    wake_after_button();
                    if i + 1 < *count {
                        std::thread::sleep(Duration::from_millis(35)); // keep multi-clicks inside the double-click time
                    }
                }
                Ok(SeatReply::Done)
            }
            SeatRequest::Wheel { delta, horizontal } => {
                if !inj::wheel(seat, *delta, *horizontal) {
                    return fail();
                }
                Ok(SeatReply::Done)
            }
            SeatRequest::Key { vk, down } if host.collab_takes_seat_keys() => {
                // The Collaboration page captures every keyboard: the key goes to the shared note, not to a window.
                let held = with(|s| {
                    s.seats.get_mut(&seat).map(|st| {
                        if *down {
                            st.held_keys.insert(*vk);
                        } else {
                            st.held_keys.remove(vk);
                        }
                        st.held_keys.clone()
                    })
                })
                .unwrap_or_default();
                if *down && !matches!(*vk, 0x10 | 0x11 | 0x12 | 0xA0..=0xA5 | 0x5B | 0x5C) {
                    let shift = held.iter().any(|k| matches!(k, 0x10 | 0xA0 | 0xA1));
                    let ctrl_alt = held.iter().any(|k| matches!(k, 0x11 | 0x12 | 0xA2..=0xA5));
                    host.collab_key(&uid, u32::from(*vk), shift, ctrl_alt);
                }
                Ok(SeatReply::Done)
            }
            SeatRequest::Type { text } if host.collab_takes_seat_keys() => {
                host.collab_text(&uid, text);
                Ok(SeatReply::Done)
            }
            SeatRequest::Key { vk, down } => {
                with(|s| {
                    if let Some(st) = s.seats.get_mut(&seat) {
                        if *down {
                            st.held_keys.insert(*vk);
                        } else {
                            st.held_keys.remove(vk);
                        }
                    }
                });
                if !inj::key_event(seat, *vk, !*down) {
                    return fail();
                }
                Ok(SeatReply::Done)
            }
            SeatRequest::Type { text } => {
                let target = host
                    .snapshot()
                    .into_iter()
                    .find(|p| p.user_id == uid)
                    .map_or(0, |p| p.keyboard_target);
                if target == 0 {
                    return Err(
                        "no keyboard target yet: click into a window or claim one first".into(),
                    );
                }
                // A target whose keys are delivered by focus swaps (Chromium) would swap the foreground for every
                // single key; keys sent at full speed overtake those swaps and arrive scrambled or lost. Bring the
                // window forward once, type with plain strokes and hand the foreground back afterwards.
                let top = host.coordinated_text_top(&uid);
                if top != 0 {
                    return type_foreground_session(seat, &uid, text, top, &host);
                }
                // A background target that takes posted keys gets the whole text directly (key strokes through
                // the system input queue would pass the person's foreground window first).
                if host.type_background(&uid, text) {
                    return Ok(SeatReply::Done);
                }
                type_strokes(seat, &uid, text, &host)?;
                Ok(SeatReply::Done)
            }
            SeatRequest::ListWindows => Ok(SeatReply::Windows(list_windows(&host))),
            SeatRequest::Ui { args } => ui_request(seat, &uid, args, &host).map(SeatReply::Ui),
            SeatRequest::Window { args } => {
                crate::seat_windows::handle(&uid, args, &host).map(SeatReply::Window)
            }
            SeatRequest::Screenshot { rect, max_width } => {
                let (png, r, w, h) = super::capture::screenshot(*rect, max_width.unwrap_or(1600))?;
                Ok(SeatReply::Screenshot {
                    png,
                    rect: r,
                    width: w,
                    height: h,
                })
            }
            SeatRequest::Claim { hwnd } => {
                let h = *hwnd as isize;
                if !is_window(h) {
                    return Err("no such window".into());
                }
                let own = std::process::id();
                if util::window_pid(h) == own {
                    return Err("KeyMate's own windows cannot be claimed".into());
                }
                host.set_keyboard_target(&uid, h);
                Ok(SeatReply::Done)
            }
            SeatRequest::Status => {
                let me = host.snapshot().into_iter().find(|p| p.user_id == uid);
                let (vx, vy, vw, vh) = inj::virtual_screen();
                Ok(SeatReply::Status(SeatStatus {
                    x: me.as_ref().map_or(x, |p| p.x.round() as i32),
                    y: me.as_ref().map_or(y, |p| p.y.round() as i32),
                    keyboard_target: me.as_ref().map_or(0, |p| p.keyboard_target as i64),
                    target_title: me.map(|p| p.target_title).unwrap_or_default(),
                    sharing: host.sharing(),
                    paused: paused(),
                    screen: SeatRect {
                        x: vx,
                        y: vy,
                        width: vw,
                        height: vh,
                    },
                }))
            }
            SeatRequest::Register { .. } | SeatRequest::Unregister => {
                Err("unexpected request".into())
            }
        }
    }

    // ------------------------------------------------------------ accessibility tree (snapshot / element actions)

    /// Picks the window a snapshot reads: explicit hwnd, else a process/title match, else the seat's keyboard
    /// target, else the foreground window (never one of KeyMate's own).
    fn ui_target(uid: &str, args: &serde_json::Value, host: &Host) -> Result<isize, String> {
        if let Some(h) = args.get("hwnd").and_then(serde_json::Value::as_i64) {
            if h != 0 {
                return if is_window(h as isize)
                    && util::window_pid(h as isize) != std::process::id()
                {
                    Ok(h as isize)
                } else {
                    Err("no such window (call list_windows for current handles)".into())
                };
            }
        }
        let process = args
            .get("process")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let title = args
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if !process.is_empty() || !title.is_empty() {
            return list_windows(host)
                .into_iter()
                .find(|w| {
                    (process.is_empty() || w.process.to_lowercase().contains(&process))
                        && (title.is_empty() || w.title.to_lowercase().contains(&title))
                })
                .map(|w| w.hwnd as isize)
                .ok_or_else(|| "no window matches that process/title filter".to_string());
        }
        let kt = host
            .snapshot()
            .into_iter()
            .find(|p| p.user_id == uid)
            .map_or(0, |p| p.keyboard_target);
        if kt != 0 {
            let r = util::root(kt);
            if is_window(r) && util::window_pid(r) != std::process::id() {
                return Ok(r);
            }
        }
        #[cfg(windows)]
        {
            // SAFETY: plain query.
            let fg = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }
                as isize;
            if fg != 0 && util::window_pid(fg) != std::process::id() {
                return Ok(util::root(fg));
            }
        }
        list_windows(host)
            .first()
            .map(|w| w.hwnd as isize)
            .ok_or_else(|| "no window to read; open one or pass hwnd".to_string())
    }

    #[cfg(windows)]
    static UI_SESSIONS: Mutex<Option<HashMap<u8, keymate_uia::session::Session>>> =
        Mutex::new(None);

    #[cfg(windows)]
    fn ui_request(
        seat: u8,
        uid: &str,
        args: &serde_json::Value,
        host: &Host,
    ) -> Result<serde_json::Value, String> {
        let mut req = args.clone();
        if req.get("op").and_then(serde_json::Value::as_str) == Some("snapshot") {
            let h = ui_target(uid, args, host)?;
            req["hwnd"] = serde_json::json!(h as i64);
            req["process"] = serde_json::json!(util::process_name(util::window_pid(h)));
        }
        // Take the seat's session out of the map so other seats are not blocked while this one waits on an app.
        let mut sess = UI_SESSIONS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_or_insert_with(HashMap::new)
            .remove(&seat)
            .unwrap_or_default();
        let timeout = Duration::from_millis(
            req.get("timeout_ms")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(8000)
                .clamp(500, 12000),
        );
        let out = sess.call(&req, timeout);
        if let Some(m) = UI_SESSIONS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_mut()
        {
            m.insert(seat, sess);
        }
        let v = out?;
        if v.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
            return Err(v
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("automation failed")
                .to_string());
        }
        if req.get("op").and_then(serde_json::Value::as_str) == Some("act") {
            after_act(uid, &req, &v, host)?;
        }
        Ok(v)
    }

    /// What an element action means for the seat's input: the window of the element becomes the keyboard target (a
    /// click or focus inside a page must move typing there, away from e.g. the address bar), and a pointer click
    /// that would land in a different window on top of it is never sent: the target is brought forward first
    /// (after people using the foreground window are given time) or the action fails with a clear message.
    #[cfg(windows)]
    fn after_act(
        uid: &str,
        req: &serde_json::Value,
        v: &serde_json::Value,
        host: &Host,
    ) -> Result<(), String> {
        let action = req
            .get("action")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let h = v
            .get("hwnd")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as isize;
        if h == 0
            || action == "scroll_to"
            || !is_window(h)
            || util::window_pid(h) == std::process::id()
        {
            return Ok(());
        }
        let top = util::root(h);
        let used = v
            .get("used")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let focused = v.get("focused").and_then(serde_json::Value::as_bool) == Some(true);
        let pointer = used == "pointer" || (used == "keyboard" && !focused);
        if pointer {
            let px = v.get("x").and_then(serde_json::Value::as_i64).unwrap_or(0) as i32;
            let py = v.get("y").and_then(serde_json::Value::as_i64).unwrap_or(0) as i32;
            if root_at(px, py) != top {
                let start = Instant::now();
                while person_in_foreground(host) && inj::foreground_top() != top {
                    if start.elapsed() >= YIELD_WAIT || paused() {
                        return Err("deferred: that window is covered and a person is using the foreground window right now; try again in a moment".into());
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                inj::raise_window(top);
                let t0 = Instant::now();
                while root_at(px, py) != top && t0.elapsed() < Duration::from_millis(400) {
                    std::thread::sleep(Duration::from_millis(15));
                }
                let over = root_at(px, py);
                if over != top {
                    return Err(format!(
                        "that element is covered by \"{}\" and the window could not be brought forward; use activate_window or move the other window",
                        util::window_title(over)
                    ));
                }
            }
        }
        host.set_keyboard_target(uid, top);
        Ok(())
    }

    #[cfg(not(windows))]
    fn ui_request(
        _seat: u8,
        uid: &str,
        args: &serde_json::Value,
        host: &Host,
    ) -> Result<serde_json::Value, String> {
        let mut req = args.clone();
        if req.get("op").and_then(serde_json::Value::as_str) == Some("snapshot") {
            let h = ui_target(uid, args, host)?;
            req["hwnd"] = serde_json::json!(h as i64);
        }
        crate::platform::ui_request(&req)
    }

    #[cfg(not(windows))]
    fn is_window(h: isize) -> bool {
        crate::platform::window_exists(h)
    }

    #[cfg(windows)]
    fn is_window(h: isize) -> bool {
        // SAFETY: plain query.
        h != 0
            && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(util::hwnd(h)) } != 0
    }

    #[cfg(not(windows))]
    fn list_windows(host: &Host) -> Vec<SeatWindow> {
        let typing: HashMap<isize, String> = host
            .snapshot()
            .into_iter()
            .filter(|p| p.keyboard_target != 0)
            .map(|p| (util::root(p.keyboard_target), person_name(&p.user_id)))
            .collect();
        crate::platform::top_windows()
            .into_iter()
            .take(100)
            .map(|w| SeatWindow {
                hwnd: w.hwnd as i64,
                process: util::process_name(w.pid),
                rect: SeatRect {
                    x: w.bounds.x as i32,
                    y: w.bounds.y as i32,
                    width: w.bounds.width as i32,
                    height: w.bounds.height as i32,
                },
                typing: typing.get(&w.hwnd).cloned(),
                title: w.title,
            })
            .collect()
    }

    #[cfg(windows)]
    fn list_windows(host: &Host) -> Vec<SeatWindow> {
        use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
        use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowRect, IsIconic, IsWindowVisible,
        };
        unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> i32 {
            // SAFETY: lp is the &mut Vec passed to EnumWindows below, alive for the call.
            let v = unsafe { &mut *(lp as *mut Vec<isize>) };
            v.push(h as isize);
            1
        }
        let mut all: Vec<isize> = Vec::new();
        // SAFETY: the callback only pushes into `all`, which outlives the call.
        unsafe { EnumWindows(Some(cb), &mut all as *mut Vec<isize> as LPARAM) };
        let own = std::process::id();
        let typing: HashMap<isize, String> = host
            .snapshot()
            .into_iter()
            .filter(|p| p.keyboard_target != 0)
            .map(|p| (util::root(p.keyboard_target), person_name(&p.user_id)))
            .collect();
        let mut out = Vec::new();
        for h in all {
            let hw = util::hwnd(h);
            // SAFETY: plain queries on a window handle (stale handles just fail).
            let visible = unsafe { IsWindowVisible(hw) != 0 && IsIconic(hw) == 0 };
            if !visible || util::window_pid(h) == own {
                continue;
            }
            let mut cloaked = 0u32;
            // SAFETY: valid out pointer of the documented size.
            unsafe {
                DwmGetWindowAttribute(
                    hw,
                    DWMWA_CLOAKED as u32,
                    &mut cloaked as *mut u32 as *mut _,
                    4,
                )
            };
            if cloaked != 0 {
                continue;
            }
            let title = util::window_title(h);
            if title.trim().is_empty() {
                continue;
            }
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: valid out pointer.
            unsafe { GetWindowRect(hw, &mut r) };
            if r.right - r.left < 40 || r.bottom - r.top < 30 {
                continue;
            }
            out.push(SeatWindow {
                hwnd: h as i64,
                title,
                process: util::process_name(util::window_pid(h)),
                rect: SeatRect {
                    x: r.left,
                    y: r.top,
                    width: r.right - r.left,
                    height: r.bottom - r.top,
                },
                typing: typing.get(&h).cloned(),
            });
            if out.len() >= 100 {
                break;
            }
        }
        out
    }

    fn person_name(user: &str) -> String {
        if is_seat_user(user) {
            if let Some(n) = user
                .strip_prefix("seat-")
                .and_then(|n| n.parse::<u8>().ok())
            {
                if let Some(name) = with(|s| s.seats.get(&n).map(|x| x.info.name.clone())) {
                    return name;
                }
            }
        }
        NAMES
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .and_then(|m| m.get(user).cloned())
            .unwrap_or_else(|| user.to_string())
    }

    static NAMES: RwLock<Option<HashMap<String, String>>> = RwLock::new(None);

    /// Display names of configured people (for `list_windows`).
    pub fn set_people(names: HashMap<String, String>) {
        *NAMES.write().unwrap_or_else(|p| p.into_inner()) = Some(names);
    }

    // ---------------------------------------------------------------- UI

    /// Approve / Deny prompts for new seats. Call every frame.
    pub fn approval_window(ctx: &egui::Context, p: &Palette) {
        let first = with(|s| {
            s.pending
                .first()
                .map(|x| (x.id, x.name.clone(), x.kind, x.process.clone(), x.remember))
        });
        let Some((id, name, kind, process, mut remember)) = first else {
            return;
        };
        let mut decision: Option<bool> = None;
        egui::Window::new(RichText::new(format!("{} wants to join", kind.label())).size(17.0).strong())
            .id(egui::Id::new("keymate-seat-approval"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .fixed_size(egui::vec2(460.0, 0.0))
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(p.surface)
                    .inner_margin(egui::Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.label(RichText::new(format!("\"{name}\"")).size(16.0).color(p.text));
                if !process.is_empty() {
                    ui.label(theme::muted(p, format!("Connecting from {process}")));
                }
                ui.add_space(8.0);
                ui.label(RichText::new(match kind {
                    SeatKind::Agent => "If you approve, this AI agent gets its own coloured pointer and keyboard on this desktop. It can see the screen, move, click and type in the windows it chooses while sharing runs. People always come first: it waits while someone is using the same window. You can pause or remove it at any time, and {} stops it.",
                    SeatKind::Remote => "If you approve, this person gets their own coloured pointer and keyboard on this desktop and can see the screen. You can pause or remove them at any time, and {} stops them.",
                }.replace("{}", crate::platform_text::emergency_combo())).color(p.text));
                ui.add_space(10.0);
                theme::switch(ui, p, &mut remember, "Approve this name automatically next time");
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if theme::button(ui, p, Kind::Primary, "Approve", true).clicked() {
                        decision = Some(true);
                    }
                    if theme::button(ui, p, Kind::Secondary, "Deny", true).clicked() {
                        decision = Some(false);
                    }
                });
            });
        with(|s| {
            if let Some(i) = s.pending.iter().position(|x| x.id == id) {
                s.pending[i].remember = remember;
                if let Some(ok) = decision {
                    let pnd = s.pending.remove(i);
                    if ok && pnd.remember {
                        let key = remember_key(pnd.kind, &pnd.name);
                        if !s.remembered.contains(&key) {
                            s.remembered.push(key);
                            save_settings(s);
                        }
                    }
                    let _ = pnd.tx.send(ok);
                }
            }
        });
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    /// Settings / control section shown on the Collaboration page.
    pub fn section(ui: &mut egui::Ui, p: &Palette, sharing: bool) {
        theme::section(
            ui,
            p,
            "AI agents and remote seats",
            Some("Let an AI agent (for example Claude Code or Codex through KeyMate --mcp) or a remote participant use this desktop with its own pointer and keyboard."),
        );
        let (mut allow, seats, log, status, remembered) = with(|s| {
            (
                s.allow,
                s.seats
                    .values()
                    .map(|x| {
                        (
                            x.info.seat,
                            x.info.name.clone(),
                            x.info.kind,
                            x.info.color.clone(),
                            x.peer.process.clone(),
                            x.actions,
                            x.since.elapsed().as_secs(),
                        )
                    })
                    .collect::<Vec<_>>(),
                s.log.iter().rev().take(12).cloned().collect::<Vec<_>>(),
                s.status.clone(),
                s.remembered.len(),
            )
        });
        theme::card(ui, p, |ui| {
            if theme::switch(ui, p, &mut allow, "Allow AI agents and remote seats").changed() {
                set_allowed(allow);
            }
            ui.label(theme::muted(p, format!("Off by default. Only programs running as you on {} can connect, and each new connection asks you first.", crate::platform_text::computer())));
            if !status.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(&status).color(p.danger));
            }
            if !allow {
                return;
            }
            ui.add_space(10.0);
            let paused_now = paused();
            ui.horizontal(|ui| {
                let label = if paused_now {
                    "Resume agents"
                } else {
                    "Pause agents"
                };
                let kind = if paused_now {
                    Kind::Primary
                } else {
                    Kind::Secondary
                };
                if theme::button(ui, p, kind, label, true).clicked() {
                    set_paused(!paused_now);
                }
                if remembered > 0
                    && theme::button(
                        ui,
                        p,
                        Kind::Link,
                        &format!("Forget {remembered} approved name(s)"),
                        true,
                    )
                    .clicked()
                {
                    with(|s| {
                        s.remembered.clear();
                        save_settings(s);
                    });
                }
            });
            if paused_now {
                ui.add_space(6.0);
                theme::banner(
                    ui,
                    p,
                    p.warning,
                    theme::icon::INFO,
                    "Paused: seats stay connected but cannot move, click or type.",
                );
            } else if !sharing {
                ui.add_space(6.0);
                theme::banner(
                    ui,
                    p,
                    p.muted,
                    theme::icon::INFO,
                    "Seats can act only while sharing runs.",
                );
            }
            ui.add_space(10.0);
            if seats.is_empty() {
                ui.label(theme::muted(p, "No seats connected."));
            }
            let mut kick = None;
            for (n, name, kind, color, process, actions, secs) in &seats {
                ui.horizontal(|ui| {
                    let c = Rgba::parse_hex(color).unwrap_or(Rgba::rgb(0x8B, 0x5C, 0xF6));
                    theme::dot(
                        ui,
                        egui::Color32::from_rgb(
                            (c.r * 255.0) as u8,
                            (c.g * 255.0) as u8,
                            (c.b * 255.0) as u8,
                        ),
                        5.0,
                    );
                    ui.label(RichText::new(name).color(p.text).strong());
                    ui.label(theme::muted(
                        p,
                        format!(
                            "{} · {} · {actions} actions · {}m",
                            kind.label(),
                            process,
                            secs / 60
                        ),
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::button(ui, p, Kind::Danger, "Remove", true).clicked() {
                            kick = Some(*n);
                        }
                    });
                });
            }
            if let Some(n) = kick {
                kick_seat(n);
            }
            if !log.is_empty() {
                ui.add_space(10.0);
                ui.label(RichText::new("Recent seat actions").color(p.text).strong());
                ui.label(theme::muted(
                    p,
                    format!(
                        "Actions only; typed text is never recorded. Full log: {}",
                        crate::platform_text::seat_log_display()
                    ),
                ));
                // Fixed height: a growing list pushed the buttons below it down between a click's press and
                // release, so a remote person's click on "Invite remote person" landed on empty space.
                egui::ScrollArea::vertical()
                    .id_salt("seat-log")
                    .min_scrolled_height(130.0)
                    .max_height(130.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for l in &log {
                            ui.label(RichText::new(l).small().monospace().color(p.muted));
                        }
                    });
            }
        });
    }

    /// Removes a seat now: restarts the server, which drops every connection, then lets others reconnect.
    /// (The pipe layer has no per-connection kick; seats are expected to reconnect and ask again.)
    pub fn kick_seat(n: u8) {
        let name = with(|s| s.seats.get(&n).map(|x| x.info.name.clone()));
        if let Some(name) = name {
            with(|s| {
                s.remembered
                    .retain(|k| !k.ends_with(&format!(":{}", name.to_lowercase())));
                save_settings(s);
                log(s, &name, "removed by the person at the PC");
            });
        }
        let server = with(|s| s.server.take());
        if let Some(server) = server {
            server.stop();
        }
        if allowed() {
            set_allowed(true);
        }
    }

    #[cfg(test)]
    pub fn test_reset() {
        *state() = None;
        PAUSED.store(false, Ordering::SeqCst);
        *OWNERS.write().unwrap() = None;
        *LOOKS.write().unwrap() = None;
    }

    #[cfg(test)]
    pub fn test_add_seat(n: u8, name: &str) {
        with(|s| {
            s.seats.insert(
                n,
                Seat {
                    info: SeatInfo {
                        seat: n,
                        user_id: user_id(n),
                        name: name.into(),
                        kind: SeatKind::Agent,
                        color: COLORS[0].into(),
                    },
                    peer: SeatPeer {
                        pid: 1,
                        process: "test.exe".into(),
                    },
                    limiter: RateLimiter::new(1.0, 1.0),
                    x: 0,
                    y: 0,
                    held_keys: HashSet::new(),
                    held_buttons: HashSet::new(),
                    actions: 0,
                    since: Instant::now(),
                },
            );
            publish_maps(s);
        });
    }

    #[cfg(test)]
    pub fn test_log() -> Vec<String> {
        with(|s| s.log.iter().cloned().collect())
    }

    #[cfg(test)]
    pub fn test_log_line(who: &str, req: &SeatRequest) {
        with(|s| log(s, who, &req.log_line()));
    }
}

#[cfg(all(feature = "router", feature = "sdk"))]
mod capture {
    //! GDI screen capture for seats.
    use keymate_ipc::seat::SeatRect;

    /// Intersects `r` with the virtual screen.
    pub fn clip(r: SeatRect, vx: i32, vy: i32, vw: i32, vh: i32) -> Option<SeatRect> {
        let l = r.x.max(vx);
        let t = r.y.max(vy);
        let rr = (r.x + r.width).min(vx + vw);
        let b = (r.y + r.height).min(vy + vh);
        (rr > l && b > t).then_some(SeatRect {
            x: l,
            y: t,
            width: rr - l,
            height: b - t,
        })
    }

    /// Box-filter downscale of BGRA rows to RGB at `ow` x `oh`.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn scale_to_rgb(bgra: &[u8], w: usize, h: usize, ow: usize, oh: usize) -> Vec<u8> {
        let mut out = vec![0u8; ow * oh * 3];
        scale_rows(bgra, w, h, ow, oh, 0, &mut out);
        out
    }

    /// Same result as [`scale_to_rgb`], split over the available cores when the image is big.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn scale_to_rgb_par(bgra: &[u8], w: usize, h: usize, ow: usize, oh: usize) -> Vec<u8> {
        let mut out = vec![0u8; ow * oh * 3];
        let threads = if w * h < 400_000 {
            1
        } else {
            std::thread::available_parallelism()
                .map_or(4, |n| n.get())
                .clamp(1, 8)
        };
        if threads == 1 || oh < threads * 2 {
            scale_rows(bgra, w, h, ow, oh, 0, &mut out);
            return out;
        }
        let per = oh.div_ceil(threads);
        std::thread::scope(|sc| {
            for (i, chunk) in out.chunks_mut(per * ow * 3).enumerate() {
                sc.spawn(move || scale_rows(bgra, w, h, ow, oh, i * per, chunk));
            }
        });
        out
    }

    /// Fills `out` with output rows starting at `oy0`.
    fn scale_rows(
        bgra: &[u8],
        w: usize,
        h: usize,
        ow: usize,
        oh: usize,
        oy0: usize,
        out: &mut [u8],
    ) {
        if ow == w && oh == h {
            // no scaling: just BGRA -> RGB
            for (row, o) in out.chunks_exact_mut(w * 3).enumerate() {
                let src = &bgra[(oy0 + row) * w * 4..][..w * 4];
                for (px, d) in src.chunks_exact(4).zip(o.chunks_exact_mut(3)) {
                    d[0] = px[2];
                    d[1] = px[1];
                    d[2] = px[0];
                }
            }
            return;
        }
        // column spans do not depend on the row
        let spans: Vec<(usize, usize)> = (0..ow)
            .map(|ox| {
                let x0 = ox * w / ow;
                (x0, ((ox + 1) * w / ow).max(x0 + 1).min(w))
            })
            .collect();
        let mut acc = vec![0u32; w * 3];
        for (row, o) in out.chunks_exact_mut(ow * 3).enumerate() {
            let oy = oy0 + row;
            let y0 = oy * h / oh;
            let y1 = ((oy + 1) * h / oh).max(y0 + 1).min(h);
            // sum the source rows of this output row per column first, then box over the columns
            acc.fill(0);
            for y in y0..y1 {
                let src = &bgra[y * w * 4..][..w * 4];
                for (px, a) in src.chunks_exact(4).zip(acc.chunks_exact_mut(3)) {
                    a[0] += u32::from(px[2]);
                    a[1] += u32::from(px[1]);
                    a[2] += u32::from(px[0]);
                }
            }
            let rows = (y1 - y0) as u32;
            for (d, &(x0, x1)) in o.chunks_exact_mut(3).zip(&spans) {
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for a in acc[x0 * 3..x1 * 3].chunks_exact(3) {
                    r += a[0];
                    g += a[1];
                    b += a[2];
                }
                let n = rows * (x1 - x0) as u32;
                d[0] = (r / n) as u8;
                d[1] = (g / n) as u8;
                d[2] = (b / n) as u8;
            }
        }
    }

    pub fn encode_png(rgb: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fast);
            let mut wr = enc.write_header().map_err(|e| e.to_string())?;
            wr.write_image_data(rgb).map_err(|e| e.to_string())?;
        }
        Ok(out)
    }

    /// PNG of `rect` (whole virtual screen when None), at most `max_width` wide.
    pub fn screenshot(
        rect: Option<SeatRect>,
        max_width: u32,
    ) -> Result<(Vec<u8>, SeatRect, u32, u32), String> {
        let (vx, vy, vw, vh) = crate::os::router::seat::virtual_screen();
        let r = clip(
            rect.unwrap_or(SeatRect {
                x: vx,
                y: vy,
                width: vw,
                height: vh,
            }),
            vx,
            vy,
            vw,
            vh,
        )
        .ok_or("the rectangle is outside the screen")?;
        let (w, h) = (r.width as usize, r.height as usize);
        #[cfg(not(windows))]
        let bgra = crate::os::capture::screen_bgra(crate::os::desktop::RectI {
            left: r.x,
            top: r.y,
            right: r.x + r.width,
            bottom: r.y + r.height,
        })
        .map_err(|e| e.to_string())?;
        let max_w = (max_width as usize).clamp(64, 8192);
        let (ow, oh) = if w > max_w {
            (max_w, (h * max_w / w).max(1))
        } else {
            (w, h)
        };
        #[cfg(windows)]
        let rgb = win_grab::grab(&r, ow, oh)?;
        #[cfg(not(windows))]
        let rgb = scale_to_rgb(&bgra, w, h, ow, oh);
        let png = encode_png(&rgb, ow as u32, oh as u32)?;
        Ok((png, r, ow as u32, oh as u32))
    }

    /// GDI capture into a reused DIB section (no per-call bitmap, no GetDIBits copy), scaled on all cores.
    #[cfg(windows)]
    mod win_grab {
        use super::{scale_to_rgb_par, SeatRect};
        use std::sync::Mutex;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Graphics::Gdi::{
            BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
            SelectObject, BITMAPINFO, BITMAPINFOHEADER, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC,
            SRCCOPY,
        };

        struct Surface {
            dc: HDC,
            bmp: HBITMAP,
            old: HANDLE,
            bits: *mut u8,
            w: i32,
            h: i32,
        }
        // SAFETY: the handles are only used while holding the SURFACE mutex.
        unsafe impl Send for Surface {}

        impl Surface {
            fn new(w: i32, h: i32) -> Option<Surface> {
                // SAFETY: plain GDI object creation; failures are checked and everything is released.
                unsafe {
                    let screen = GetDC(std::ptr::null_mut());
                    if screen.is_null() {
                        return None;
                    }
                    let dc = CreateCompatibleDC(screen);
                    ReleaseDC(std::ptr::null_mut(), screen);
                    if dc.is_null() {
                        return None;
                    }
                    let mut bi: BITMAPINFO = std::mem::zeroed();
                    bi.bmiHeader = BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..std::mem::zeroed()
                    };
                    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                    let bmp = CreateDIBSection(
                        dc,
                        &bi,
                        DIB_RGB_COLORS,
                        &mut bits,
                        std::ptr::null_mut(),
                        0,
                    );
                    if bmp.is_null() || bits.is_null() {
                        DeleteDC(dc);
                        return None;
                    }
                    let old = SelectObject(dc, bmp);
                    Some(Surface {
                        dc,
                        bmp,
                        old,
                        bits: bits.cast(),
                        w,
                        h,
                    })
                }
            }
        }

        impl Drop for Surface {
            fn drop(&mut self) {
                // SAFETY: handles created in `new`, released once.
                unsafe {
                    SelectObject(self.dc, self.old);
                    DeleteObject(self.bmp);
                    DeleteDC(self.dc);
                }
            }
        }

        static SURFACE: Mutex<Option<Surface>> = Mutex::new(None);

        /// Copies `r` from the screen and returns it box-scaled to `ow` x `oh` RGB.
        pub fn grab(r: &SeatRect, ow: usize, oh: usize) -> Result<Vec<u8>, String> {
            let mut guard = SURFACE.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .as_ref()
                .is_none_or(|s| s.w != r.width || s.h != r.height)
            {
                *guard = None; // free the old size first
                *guard = Surface::new(r.width, r.height);
            }
            let sf = guard.as_ref().ok_or("the screen could not be captured")?;
            // SAFETY: the DIB section holds w*h 32-bit pixels at `bits` for as long as the surface lives (we hold
            // the mutex), and the screen DC is released right after the copy.
            unsafe {
                let screen = GetDC(std::ptr::null_mut());
                if screen.is_null() {
                    return Err("the screen could not be captured".into());
                }
                let blt = BitBlt(
                    sf.dc,
                    0,
                    0,
                    r.width,
                    r.height,
                    screen,
                    r.x,
                    r.y,
                    SRCCOPY | CAPTUREBLT,
                );
                ReleaseDC(std::ptr::null_mut(), screen);
                if blt == 0 {
                    *guard = None;
                    return Err("the screen could not be captured".into());
                }
                let px = std::slice::from_raw_parts(sf.bits, sf.w as usize * sf.h as usize * 4);
                Ok(scale_to_rgb_par(px, sf.w as usize, sf.h as usize, ow, oh))
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn clip_and_scale() {
            let r = SeatRect {
                x: -10,
                y: 5,
                width: 50,
                height: 2000,
            };
            assert_eq!(
                clip(r, 0, 0, 1920, 1080),
                Some(SeatRect {
                    x: 0,
                    y: 5,
                    width: 40,
                    height: 1075
                })
            );
            assert_eq!(
                clip(
                    SeatRect {
                        x: 3000,
                        y: 0,
                        width: 5,
                        height: 5
                    },
                    0,
                    0,
                    1920,
                    1080
                ),
                None
            );
            // 2x2 BGRA → 1x1 averages
            let px = [
                0, 0, 255, 255, 0, 0, 255, 255, 255, 0, 0, 255, 255, 0, 0, 255,
            ];
            assert_eq!(scale_to_rgb(&px, 2, 2, 1, 1), vec![127, 0, 127]);
            assert_eq!(scale_to_rgb(&px, 2, 2, 2, 2).len(), 12);
            let png = encode_png(&[1, 2, 3], 1, 1).unwrap();
            assert_eq!(&png[1..4], b"PNG");
        }

        #[test]
        fn live_screenshot_is_a_png() {
            let (png, r, w, h) = screenshot(None, 320).unwrap();
            assert_eq!(&png[1..4], b"PNG");
            assert!(w <= 320 && h > 0 && r.width > 0);
        }
    }
}

#[cfg(all(feature = "router", feature = "sdk"))]
pub use imp::*;

#[cfg(not(all(feature = "router", feature = "sdk")))]
mod stub {
    use super::PointerLook;
    use std::sync::Arc;
    pub fn owner_of(_d: &str) -> Option<Arc<str>> {
        None
    }
    pub fn look_for(_u: &str) -> Option<PointerLook> {
        None
    }
    pub fn is_remote_user(_u: &str) -> bool {
        false
    }
    pub fn is_seat_user(_u: &str) -> bool {
        false
    }
    pub fn on_emergency() {}
    pub fn paused() -> bool {
        false
    }
    pub fn set_paused(_on: bool) {}
    pub fn shutdown() {}
    pub fn tray_state() -> Option<bool> {
        None
    }
    pub fn take_tray_dirty() -> bool {
        false
    }
    pub fn set_people(_n: std::collections::HashMap<String, String>) {}
    pub fn init_app(_h: &crate::host::Host, _c: &eframe::egui::Context, _s: bool) {}
    pub fn approval_window(_c: &eframe::egui::Context, _p: &crate::theme::Palette) {}
    pub fn section(_u: &mut eframe::egui::Ui, _p: &crate::theme::Palette, _s: bool) {}
}

#[cfg(not(all(feature = "router", feature = "sdk")))]
pub use stub::*;

#[cfg(all(test, feature = "router", feature = "sdk"))]
mod tests {
    use super::*;
    use keymate_ipc::seat::SeatRequest;
    use std::sync::Mutex;

    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn seat_devices_map_to_seat_people() {
        let _g = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        test_reset();
        assert!(owner_of("seat-1").is_none());
        test_add_seat(1, "Claude");
        assert_eq!(owner_of("SEAT-1").as_deref(), Some("seat-1"));
        assert!(owner_of("seat-2").is_none());
        let look = look_for("seat-1").unwrap();
        assert_eq!(look.style.label, "Claude (AI)");
        assert!(is_seat_user("seat-1"));
        assert!(!is_seat_user("user-1"));
        assert!(!is_seat_user("seat-x"));
        assert!(look_for("user-1").is_none());
        test_reset();
    }

    #[test]
    fn emergency_pauses_seats_and_logs_without_text() {
        let _g = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        test_reset();
        assert!(!paused());
        on_emergency();
        assert!(paused());
        test_log_line(
            "Claude",
            &SeatRequest::Type {
                text: "my secret".into(),
            },
        );
        let log = test_log();
        assert!(log.iter().any(|l| l.contains("emergency")));
        assert!(log.iter().any(|l| l.ends_with("typed 9 chars")));
        assert!(!log.iter().any(|l| l.contains("secret")));
        test_reset();
    }
}
