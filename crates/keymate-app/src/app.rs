//! Application state and shell: navigation rail, header, status bar, timers, sharing lifecycle,
//! and the glue between configuration, the input host, overlays and the tray.

use crate::collab::{self, Surface};
use crate::config::*;
use crate::host::{
    Delivery, DeviceInfo, Host, IdentifyKind, Pointer, PointerLook, RouteConfig, Stats, UiEvent,
};
use crate::logic::{self, Chord, Tone};
use crate::platform::{self, TopWindow};
use crate::theme::{self, icon, Kind, Palette};
use crate::tray::{Tray, TrayCmd, TrayState};
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Sense, Stroke, Vec2};
use keymate_overlay::{CursorStyle, Rgba, Shape, Tool};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

static DEV_CHANGES: std::sync::Mutex<(crate::devlog::Changes, Option<Instant>)> =
    std::sync::Mutex::new((crate::devlog::Changes::new(), None));

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Page {
    Overview,
    Users,
    Devices,
    Workspaces,
    Applications,
    Collaboration,
    RemoteDesktop,
    Diagnostics,
    Settings,
}

impl Page {
    pub const ALL: [Page; 9] = [
        Page::Overview,
        Page::Users,
        Page::Devices,
        Page::Workspaces,
        Page::Applications,
        Page::Collaboration,
        Page::Diagnostics,
        Page::Settings,
        Page::RemoteDesktop,
    ];
    pub const SHORTCUT_KEYS: [egui::Key; 9] = [
        egui::Key::Num1,
        egui::Key::Num2,
        egui::Key::Num3,
        egui::Key::Num4,
        egui::Key::Num5,
        egui::Key::Num6,
        egui::Key::Num7,
        egui::Key::Num8,
        egui::Key::Num9,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Users => "People",
            Page::Devices => "Devices",
            Page::Workspaces => "Workspaces",
            Page::Applications => "Applications",
            Page::Collaboration => "Collaboration",
            Page::RemoteDesktop => "Remote Desktop",
            Page::Diagnostics => "Diagnostics",
            Page::Settings => "Settings",
        }
    }
    pub fn slug(self) -> &'static str {
        match self {
            Page::Overview => "overview",
            Page::Users => "users",
            Page::Devices => "devices",
            Page::Workspaces => "workspaces",
            Page::Applications => "applications",
            Page::Collaboration => "collaboration",
            Page::RemoteDesktop => "remote-desktop",
            Page::Diagnostics => "diagnostics",
            Page::Settings => "settings",
        }
    }
    fn glyph(self) -> &'static str {
        match self {
            Page::Overview => icon::HOME,
            Page::Users => icon::PEOPLE,
            Page::Devices => icon::MOUSE,
            Page::Workspaces => icon::MONITOR,
            Page::Applications => icon::APPS,
            Page::Collaboration => icon::PEN,
            Page::RemoteDesktop => icon::MONITOR,
            Page::Diagnostics => icon::PULSE,
            Page::Settings => icon::SETTINGS,
        }
    }
    pub fn subtitle(self) -> &'static str {
        match self {
            Page::Overview => "Who is sharing this desktop right now",
            Page::Users => {
                if cfg!(target_os = "macos") {
                    "Names, colours and pointers for everyone at this Mac"
                } else {
                    "Names, colours and pointers for everyone at this PC"
                }
            }
            Page::Devices => "Connect each mouse and keyboard to a person",
            Page::Workspaces => "Optional screen regions for each person",
            Page::Applications => "Who owns which window, and how keys reach each app",
            Page::Collaboration => "Type together with every keyboard at once",
            Page::RemoteDesktop => "Connect to another computer",
            Page::Diagnostics => "Live routing state, counters and reports",
            Page::Settings => "Appearance, behaviour, startup and backups",
        }
    }
}

/// Screenshot capture (`--capture <dir>`): renders every page, saves PNGs and exits.
pub struct Capture {
    pub dir: PathBuf,
    pub queue: Vec<Page>,
    pub frames: u32,
    pub requested: bool,
}

pub struct Options {
    pub theme: Option<Theme>,
    pub safe: bool,
    pub capture: Option<PathBuf>,
    /// `--connect <addr> [--code <code>] [--name <name>]`: open Remote Desktop and connect to another computer.
    pub connect: Option<Connect>,
}

pub struct Connect {
    pub addr: String,
    pub code: Option<String>,
    pub name: Option<String>,
}

/// A program started for one person from the Applications page, waiting for its first window.
pub(crate) struct PendingLaunch {
    pub pid: u32,
    pub exe: String,
    pub user: String,
    pub until: Instant,
    /// Windows that already existed, so an older window of the same program is never taken.
    pub before: std::collections::HashSet<isize>,
}

/// Once, when the window first knows its screen: shrink the 1280x860 start size and move the window
/// so it fits the screen's work area (a 1440x900 Mac has a menu bar and Dock; a 1366x768 or scaled
/// laptop has a taskbar), instead of starting with its bottom or right edge off-screen.
fn fit_to_screen(ctx: &egui::Context) {
    let id = egui::Id::new("keymate-fitted-to-screen");
    if ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false) {
        return;
    }
    let (Some(monitor), Some(outer), Some(inner)) = ctx.input(|i| {
        let v = i.viewport();
        (v.monitor_size, v.outer_rect, v.inner_rect)
    }) else {
        return;
    };
    ctx.data_mut(|d| d.insert_temp(id, true));
    // Menu bar above and Dock below on macOS; the taskbar below on Windows.
    let (top, bottom) = if cfg!(target_os = "macos") {
        (34.0, 80.0)
    } else {
        (0.0, 56.0)
    };
    let deco = outer.size() - inner.size();
    let avail = egui::vec2(monitor.x - 16.0, monitor.y - top - bottom) - deco;
    let size = inner.size().min(avail).max(egui::vec2(900.0, 560.0));
    if size != inner.size() {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
    }
    // Window coordinates are global; only nudge a window that starts on the screen measured here.
    if outer.min.x < 0.0
        || outer.min.y < 0.0
        || outer.min.x >= monitor.x
        || outer.min.y >= monitor.y
    {
        return;
    }
    let outer_size = size + deco;
    let max = egui::pos2(
        (monitor.x - outer_size.x).max(0.0),
        (monitor.y - bottom - outer_size.y).max(top),
    );
    let pos = egui::pos2(outer.min.x.clamp(0.0, max.x), outer.min.y.clamp(top, max.y));
    if pos != outer.min {
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
    }
}

pub struct App {
    pub(crate) host: Host,
    events: Receiver<UiEvent>,
    tray: Option<Tray>,
    tray_rx: Receiver<TrayCmd>,
    pub(crate) store: ConfigStore,
    pub(crate) config: KeyMateConfig,
    pub(crate) routing: RoutingSettings,
    routing_path: PathBuf,
    pub(crate) p: Palette,
    theme_override: Option<Theme>,
    applied_dark: Option<bool>,
    pub(crate) page: Page,
    pub(crate) status: (String, Tone),
    dirty_config: Option<Instant>,
    dirty_routing: Option<Instant>,
    host_stale: bool,
    pub(crate) devices: Vec<DeviceInfo>,
    pub(crate) pointers: Vec<Pointer>,
    pub(crate) stats: Option<Stats>,
    pub(crate) metrics: (f64, f64, f64, Instant),
    pub(crate) cpu_percent: f64,
    last_live: Instant,
    pub(crate) identify_user: String,
    pub(crate) identify_kind: IdentifyKind,
    pub(crate) device_search: String,
    pub(crate) expanded: Option<String>,
    pub(crate) collab: Surface,
    collab_on: bool,
    pub(crate) windows: Vec<TopWindow>,
    pub(crate) region_text: HashMap<String, String>,
    pub(crate) new_rule: String,
    pub(crate) launch_path: String,
    pub(crate) launch_for: Option<String>,
    pub(crate) launches: Vec<PendingLaunch>,
    pub(crate) tool: Tool,
    pub(crate) keep_inside: bool,
    pub(crate) act_as: String,
    /// Optional ownership upkeep (borders, auto-assign, expired claims), about once a second.
    own_tick: Instant,
    own_known: std::collections::HashSet<isize>,
    /// Refused interactions waiting for the owner's answer ("request control").
    pub(crate) requests: Vec<crate::ownership::Denial>,
    pub(crate) automation: crate::automation::Automation,
    pub(crate) automation_user: String,
    pub(crate) problems: Vec<String>,
    #[cfg(target_os = "macos")]
    mac_retry_at: Option<Instant>,
    pub(crate) watchdog: Result<std::process::Child, String>,
    pub(crate) heartbeat_path: PathBuf,
    pub(crate) last_emergency: Option<String>,
    pub(crate) monitors: Vec<logic::Monitor>,
    monitors_at: Instant,
    pub(crate) allow_close: bool,
    pub(crate) updater: keymate_update::updater::Updater,
    pub(crate) update_review: bool,
    pub(crate) update_requested: bool,
    pub(crate) update_tray_seen: Option<u32>,
    capture: Option<Capture>,
    pub(crate) started: Instant,
    pub(crate) startup_ms: Option<u128>,
    logo: Option<egui::TextureHandle>,
    pub(crate) shortcut_draft: HashMap<String, (String, String)>,
    pub(crate) safe: bool,
    pub(crate) setup: Option<crate::wizard::Setup>,
    #[cfg(feature = "sdk")]
    remote_viewer: keymate_remote::viewer::Viewer,
}

pub fn user_color(p: &UserProfile) -> Color32 {
    theme::color_from_hex(&p.color)
}

fn style_for(p: &UserProfile) -> CursorStyle {
    CursorStyle {
        color: Rgba::parse_hex(&p.color).unwrap_or(Rgba::rgb(0x16, 0x8B, 0xFF)),
        size: p.cursor_size.clamp(12.0, 128.0) as f32,
        shape: Shape::parse(p.cursor_shape.as_str()),
        outline: p.cursor_outline,
        label: if p.show_label {
            if p.display_name.trim().is_empty() {
                p.name.clone()
            } else {
                p.display_name.clone()
            }
        } else {
            String::new()
        },
        trail: p.trails,
        click_indicator: p.click_indicators,
    }
}

pub fn delivery_for(level: CompatibilityLevel) -> Delivery {
    match level {
        CompatibilityLevel::FullyIndependent => Delivery::Posted,
        CompatibilityLevel::TargetableWithLimitations => Delivery::Auto,
        CompatibilityLevel::CoordinatedSharedControl => Delivery::Coordinated,
        CompatibilityLevel::MonitorOnly | CompatibilityLevel::Unsupported => Delivery::Native,
    }
}

/// Router options for the current settings (pure; tested).
pub fn route_config(
    config: &KeyMateConfig,
    routing: &RoutingSettings,
    local_suppression: bool,
) -> RouteConfig {
    let ids: Vec<&str> = config
        .profiles
        .iter()
        .filter(|p| p.allow_input)
        .map(|p| p.id.as_str())
        .collect();
    let mut delivery: Vec<(String, Delivery)> = Vec::new();
    for r in &config.application_rules {
        let key = logic::process_key(&r.executable);
        if !key.is_empty() {
            delivery.retain(|(k, _)| *k != key);
            delivery.push((key, delivery_for(rule_level(r))));
        }
    }
    for (exe, level) in &config.compatibility_overrides {
        let key = logic::process_key(exe);
        if !key.is_empty() {
            delivery.retain(|(k, _)| *k != key);
            delivery.push((key, delivery_for(*level)));
        }
    }
    RouteConfig {
        #[cfg(target_os = "macos")]
        primary_user: config.profiles.first().map(|p| p.id.clone()),
        route_mouse: routing.route_mouse,
        route_keyboard: routing.route_keyboard && !local_suppression,
        hide_system_cursor: routing.hide_system_cursor,
        background_clicks_during_drag: routing.background_clicks_during_drag,
        hover_lease_ms: routing.hover_lease_milliseconds.clamp(40, 1000) as u32,
        pointer_only_users: pointer_only_users(routing, config.mode, &ids),
        delivery_by_process: delivery,
        virtual_test_devices: false,
        per_user_clipboard: config.clipboard_mode
            != keymate_core::model::ClipboardMode::SharedSystem,
        window_ownership: config.ownership_enabled,
    }
}

/// Why sharing cannot start yet, or Ok (pure; tested).
pub fn start_blocker(
    input_running: bool,
    router: bool,
    hotkey: bool,
    connected_assigned: usize,
) -> Result<(), String> {
    if !input_running {
        return Err("Cannot start: the input service is not running. Restart KeyMate; if it keeps failing, export a diagnostics report.".into());
    }
    if !router {
        return Err(
            "Cannot start: this build of KeyMate does not include the input router.".into(),
        );
    }
    if !hotkey {
        return Err(format!("Cannot start: {} is taken by another program, so there would be no emergency stop. Close that program and try again.", crate::platform_text::emergency_combo()));
    }
    if connected_assigned == 0 {
        return Err(
            "Assign at least one connected mouse or keyboard to a person who has input enabled."
                .into(),
        );
    }
    Ok(())
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: Options, startup: Instant) -> App {
        theme::install_fonts(&cc.egui_ctx);
        #[cfg(target_os = "macos")]
        {
            fn mac_log(cat: &str, msg: &str) {
                if crate::devlog::enabled() {
                    crate::devlog::write(cat, msg);
                }
            }
            keymate_macos::set_logger(mac_log);
            crate::permissions::log_changes();
        }
        let store = ConfigStore::open_default();
        let loaded = store.load();
        let routing_path = routing_path();
        let (routing, routing_msg) = RoutingSettings::load(&routing_path);
        let start = Host::start(opts.capture.is_none());
        let ctx = cc.egui_ctx.clone();
        start.host.set_repaint(move || ctx.request_repaint());
        let (tray_tx, tray_rx) = std::sync::mpsc::channel();
        let tray = if opts.capture.is_some() {
            None
        } else {
            let ctx = cc.egui_ctx.clone();
            Tray::start(start.host.clone(), tray_tx.clone(), move || {
                ctx.request_repaint()
            })
            .ok()
        };
        let mut power_problem = None;
        if opts.capture.is_none() {
            let ctx = cc.egui_ctx.clone();
            power_problem =
                crate::power::start(start.host.clone(), move || ctx.request_repaint()).err();
        }
        let heartbeat_path = data_dir().join(format!("heartbeat-{}.txt", std::process::id()));
        let watchdog = if opts.capture.is_some() {
            Err("Not started while capturing.".to_string())
        } else {
            let hb = heartbeat_path.clone();
            platform::write_heartbeat(&hb);
            let _ = std::thread::Builder::new()
                .name("keymate-heartbeat".into())
                .spawn(move || loop {
                    std::thread::sleep(Duration::from_secs(2));
                    platform::write_heartbeat(&hb);
                });
            platform::spawn_watchdog(&heartbeat_path)
        };
        match &watchdog {
            Ok(c) => dev!("recovery", "watchdog running (pid {})", c.id()),
            Err(e) => dev!("recovery", "watchdog not started: {e}"),
        }
        let mut problems = start.problems;
        problems.extend(power_problem);
        if platform::restore_cursor_if_marker() {
            problems.push(format!(
                "The {} pointer was restored after an unexpected exit.",
                crate::platform_text::os_name()
            ));
        }
        let mut status = (String::from("Ready."), Tone::Muted);
        if let Some(m) = loaded.recovery_message.clone().or(routing_msg) {
            status = (m, Tone::Warning);
        }
        if opts.safe {
            status = (
                "Started in safe mode: sharing stays off until you start it.".into(),
                Tone::Muted,
            );
        }
        if routing.sdk_enabled && opts.capture.is_none() {
            crate::sdk::set_enabled(true);
        }
        let tool = Tool::parse(&routing.presentation_tool);
        let first_user = loaded
            .config
            .profiles
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_default();
        let mut app = App {
            host: start.host,
            events: start.events,
            tray,
            tray_rx,
            store,
            config: loaded.config,
            routing,
            routing_path,
            p: theme::LIGHT,
            theme_override: opts.theme,
            applied_dark: None,
            page: Page::Overview,
            status,
            dirty_config: None,
            dirty_routing: None,
            host_stale: true,
            devices: Vec::new(),
            pointers: Vec::new(),
            automation: Default::default(),
            automation_user: first_user.clone(),
            stats: None,
            metrics: (0.0, 0.0, 0.0, Instant::now()),
            cpu_percent: 0.0,
            last_live: Instant::now() - Duration::from_secs(10),
            identify_user: first_user.clone(),
            identify_kind: IdentifyKind::Any,
            device_search: String::new(),
            expanded: None,
            collab: Surface::default(),
            collab_on: false,
            windows: Vec::new(),
            region_text: HashMap::new(),
            new_rule: String::new(),
            launch_path: String::new(),
            launch_for: None,
            launches: Vec::new(),
            tool,
            keep_inside: false,
            act_as: first_user,
            own_tick: Instant::now(),
            own_known: std::collections::HashSet::new(),
            requests: Vec::new(),
            problems,
            #[cfg(target_os = "macos")]
            mac_retry_at: None,
            watchdog,
            heartbeat_path,
            last_emergency: None,
            monitors: platform::monitors(),
            monitors_at: Instant::now(),
            allow_close: false,
            updater: {
                let ctx = cc.egui_ctx.clone();
                keymate_update::updater::Updater::start(data_dir(), move || ctx.request_repaint())
            },
            update_review: false,
            update_requested: false,
            update_tray_seen: None,
            capture: opts.capture.map(|dir| Capture {
                dir,
                queue: Page::ALL.iter().rev().copied().collect(),
                frames: 0,
                requested: false,
            }),
            started: startup,
            startup_ms: None,
            logo: None,
            shortcut_draft: HashMap::new(),
            safe: opts.safe,
            setup: None,
            #[cfg(feature = "sdk")]
            remote_viewer: keymate_remote::viewer::Viewer::load(),
        };
        #[cfg(feature = "sdk")]
        if let Some(c) = opts.connect {
            app.remote_viewer
                .prefill(&cc.egui_ctx, Some(c.addr), c.code, c.name);
            app.page = Page::RemoteDesktop;
        }
        #[cfg(not(feature = "sdk"))]
        let _ = opts.connect;
        app.devices = app.host.devices();
        app.sync_host();
        crate::seats::init_app(&app.host, &cc.egui_ctx, app.capture.is_none() && !app.safe);
        if !app.config.setup_verified && app.capture.is_none() && !app.safe {
            app.open_setup();
        }
        if app.capture.is_some() {
            // Visual QA (docs/TESTING.md): emulate display scaling and capture the setup dialog.
            if let Some(z) = std::env::var("KEYMATE_CAPTURE_ZOOM")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
            {
                cc.egui_ctx.set_zoom_factor(z.clamp(0.5, 3.0));
            }
            if std::env::var_os("KEYMATE_CAPTURE_SETUP").is_some() {
                app.open_setup();
            }
        }
        app.update_housekeeping();
        app
    }

    // ---- persistence ------------------------------------------------------------------------

    pub(crate) fn changed(&mut self) {
        self.dirty_config = Some(Instant::now());
        self.host_stale = true;
    }

    pub(crate) fn routing_changed(&mut self) {
        self.dirty_routing = Some(Instant::now());
        self.host_stale = true;
    }

    fn flush_saves(&mut self, force: bool) {
        let due = |t: Option<Instant>| {
            t.is_some_and(|t| force || t.elapsed() >= Duration::from_millis(450))
        };
        if due(self.dirty_config) {
            self.dirty_config = None;
            if let Err(e) = self.store.save(&self.config) {
                self.set_status(format!("Settings were not saved: {e}"), Tone::Danger);
            }
        }
        if due(self.dirty_routing) {
            self.dirty_routing = None;
            if let Err(e) = self.routing.save(&self.routing_path) {
                self.set_status(
                    format!("Routing settings were not saved: {e}"),
                    Tone::Danger,
                );
            }
        }
    }

    pub(crate) fn set_status(&mut self, text: impl Into<String>, tone: Tone) {
        self.status = (text.into(), tone);
        dev!("status", "[{tone:?}] {}", self.status.0);
    }

    // ---- host synchronisation ----------------------------------------------------------------

    pub(crate) fn sync_host(&mut self) {
        self.host_stale = false;
        let mut owners = HashMap::new();
        let mut sens = HashMap::new();
        let mut looks = HashMap::new();
        let mut shortcuts: HashMap<String, Vec<(Chord, String)>> = HashMap::new();
        for p in &self.config.profiles {
            sens.insert(p.id.clone(), p.sensitivity);
            sens.insert(keymate_core::routing::scroll_key(&p.id), p.scroll_speed);
            sens.insert(
                keymate_core::routing::double_click_key(&p.id),
                p.double_click_milliseconds as f64,
            );
            looks.insert(
                p.id.clone(),
                PointerLook {
                    style: Arc::new(style_for(p)),
                    visible: p.show_cursor,
                },
            );
            let list: Vec<(Chord, String)> = p
                .shortcuts
                .iter()
                .filter_map(|(k, a)| {
                    Chord::parse(k)
                        .filter(|c| *c != Chord::emergency())
                        .map(|c| (c, a.clone()))
                })
                .collect();
            if !list.is_empty() {
                shortcuts.insert(p.id.clone(), list);
            }
        }
        let sdk_users: Vec<(String, String, String)> = self
            .config
            .profiles
            .iter()
            .map(|p| (p.id.clone(), p.name.clone(), p.color.clone()))
            .collect();
        crate::sdk::set_users(&sdk_users);
        for (dev, user) in &self.config.assignments {
            if self.config.profile(user).is_some_and(|p| p.allow_input) {
                owners.insert(dev.to_ascii_uppercase(), user.clone());
            }
        }
        let unassigned = self.routing.show_unassigned_pointer.then(|| {
            let gray = if self.p.dark {
                Rgba::rgb(0xB4, 0xB9, 0xC4)
            } else {
                Rgba::rgb(0x6B, 0x72, 0x80)
            };
            PointerLook {
                style: Arc::new(CursorStyle {
                    color: gray,
                    size: 26.0,
                    label: "Unassigned".into(),
                    ..CursorStyle::default()
                }),
                visible: true,
            }
        });
        crate::seats::set_people(
            self.config
                .profiles
                .iter()
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect(),
        );
        crate::ownership::set_rules(
            self.config.ownership_enabled,
            self.config.application_rules.clone(),
            self.config.conflict_policy,
            Duration::from_millis(
                self.config.conflict_timeout_milliseconds.clamp(100, 60_000) as u64
            ),
        );
        self.host.set_maps(owners, sens);
        self.host
            .set_looks(looks, unassigned, self.routing.hide_system_cursor);
        self.host.set_shortcuts(shortcuts);
        self.host.set_find_pointer(
            self.routing.find_pointer_double_ctrl,
            self.config
                .profiles
                .iter()
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect(),
        );
        if self.host.sharing() {
            self.host.configure(&self.route_config());
            self.apply_workspace_bounds();
            let tool = (self.config.mode == OperatingMode::Presentation).then_some(self.tool);
            self.host.set_presentation(tool);
        }
        self.publish_tray();
    }

    pub(crate) fn route_config(&self) -> RouteConfig {
        route_config(&self.config, &self.routing, self.collab_on)
    }

    pub(crate) fn publish_tray(&self) {
        if let Some(t) = &self.tray {
            t.update(TrayState {
                sharing: self.host.sharing(),
                can_start: self.connected_assigned() > 0,
                mode: self.config.mode,
                users: self
                    .config
                    .profiles
                    .iter()
                    .map(|p| (p.id.clone(), p.name.clone(), p.allow_input))
                    .collect(),
                seats: crate::seats::tray_state(),
                update: self.update_tray_label(),
            });
        }
    }

    pub(crate) fn device_connected(&self, id: &str) -> bool {
        self.devices
            .iter()
            .any(|d| d.connected && d.id.eq_ignore_ascii_case(id))
    }

    /// macOS: once Input Monitoring is switched on, start the input service that failed at launch, without a restart.
    #[cfg(target_os = "macos")]
    fn mac_retry_input(&mut self) {
        crate::permissions::log_changes();
        if self.host.input_running()
            || !keymate_macos::permissions::input_monitoring()
            || self
                .mac_retry_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.mac_retry_at = Some(Instant::now());
        match self.host.retry_input() {
            Ok(()) => {
                dev!(
                    "perm",
                    "input service started after Input Monitoring was allowed"
                );
                self.problems
                    .retain(|p| !p.starts_with("The input service could not start"));
                self.devices = self.host.devices();
            }
            Err(e) => dev!("perm", "input service still not starting: {e}"),
        }
    }

    pub(crate) fn connected_assigned(&self) -> usize {
        self.config
            .assignments
            .iter()
            .filter(|(d, u)| {
                self.config.profile(u).is_some_and(|p| p.allow_input) && self.device_connected(d)
            })
            .count()
    }

    pub(crate) fn apply_workspace_bounds(&self) {
        for p in &self.config.profiles {
            let b = if p.restrict_to_workspace {
                p.workspace
                    .and_then(|w| logic::region_on_screen(w, &self.monitors))
            } else {
                None
            };
            self.host.set_user_bounds(&p.id, b);
        }
    }

    fn spread_pointers(&self) {
        let primary = platform::primary_bounds();
        let active: Vec<&UserProfile> = self
            .config
            .profiles
            .iter()
            .filter(|p| {
                p.allow_input
                    && self
                        .config
                        .devices_of(&p.id)
                        .iter()
                        .any(|d| self.device_connected(d))
            })
            .collect();
        for (id, x, y) in logic::spread_positions(&active, primary) {
            self.host.place_user(&id, x, y);
        }
    }

    // ---- sharing lifecycle --------------------------------------------------------------------

    pub(crate) fn start_sharing(&mut self) {
        if self.host.sharing() {
            return;
        }
        self.devices = self.host.devices();
        if let Err(why) = start_blocker(
            self.host.input_running(),
            self.host.router_available(),
            self.host.hotkey_ready(),
            self.connected_assigned(),
        ) {
            self.set_status(why, Tone::Danger);
            if self.connected_assigned() == 0 {
                self.page = Page::Devices;
            }
            return;
        }
        self.sync_host();
        dev!(
            "sharing",
            "starting: {} assigned device(s) connected",
            self.connected_assigned()
        );
        match self.host.start_routing(&self.route_config()) {
            Ok(()) => {
                self.apply_workspace_bounds();
                self.spread_pointers();
                let tool = (self.config.mode == OperatingMode::Presentation).then_some(self.tool);
                self.host.set_presentation(tool);
                self.last_emergency = None;
                self.set_status(format!("Shared desktop is on. Each person's mouse moves their own pointer; each keyboard types where its person last clicked. {} stops everything.", crate::platform_text::emergency_combo()), Tone::Success);
            }
            Err(e) => self.set_status(format!("Sharing could not start: {e}"), Tone::Danger),
        }
        self.publish_tray();
    }

    pub(crate) fn pause(&mut self, reason: &str) {
        let was = self.host.sharing();
        dev!("sharing", "stopping (was on: {was}) {reason}");
        crate::ownership::clear_borders();
        crate::ownership::clear_grants();
        self.requests.clear();
        self.host.identify(None);
        self.host.stop_routing();
        self.host.set_presentation(None);
        if was {
            crate::remote::stop_all("Sharing stopped at the host");
        }
        if was || !reason.is_empty() {
            self.set_status(
                if reason.is_empty() {
                    format!(
                        "Sharing stopped. Normal {} input is back.",
                        crate::platform_text::os_name()
                    )
                } else {
                    reason.to_string()
                },
                Tone::Muted,
            );
        }
        self.publish_tray();
    }

    pub(crate) fn set_mode(&mut self, mode: OperatingMode) {
        if self.config.mode == mode {
            return;
        }
        self.config.mode = mode;
        self.changed();
        self.set_status(format!("Operating mode: {}.", mode.label()), Tone::Muted);
    }

    pub(crate) fn apply_preset(&mut self, preset: WorkspacePreset) {
        if preset == WorkspacePreset::Custom {
            return;
        }
        self.monitors = platform::monitors();
        let ids: Vec<String> = self.config.profiles.iter().map(|p| p.id.clone()).collect();
        let layout = logic::build_preset(preset, &ids, &self.monitors, self.keep_inside);
        for a in &layout {
            if let Some(p) = self.config.profile_mut(&a.user_id) {
                p.workspace = Some(a.region);
                p.monitor_id = a.monitor_id.clone();
                p.restrict_to_workspace = a.restricted;
            }
        }
        let name = preset.label().to_string();
        self.config
            .saved_layouts
            .retain(|l| !l.name.eq_ignore_ascii_case(&name));
        self.config.saved_layouts.push(SavedLayout {
            name: name.clone(),
            preset,
            assignments: layout,
        });
        self.config.active_layout = Some(name.clone());
        self.region_text.clear();
        self.changed();
        if self.host.sharing() {
            self.apply_workspace_bounds();
        }
        self.set_status(format!("Layout applied: {name}."), Tone::Success);
    }

    /// Optional-ownership upkeep: expired claims, owner-coloured frames, auto-assigning new windows and the
    /// "request control" prompt. Does nothing while ownership rules are off.
    fn ownership_tick(&mut self, ctx: &egui::Context) {
        for d in crate::ownership::take_denials() {
            if !self
                .requests
                .iter()
                .any(|r| r.user == d.user && r.window == d.window)
            {
                self.requests.push(d);
            }
        }
        self.requests.truncate(4);
        if !self.requests.is_empty() {
            self.request_window(ctx);
        }
        if !self.launches.is_empty() {
            self.place_launches();
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if !self.config.ownership_enabled {
            if !self.own_known.is_empty() {
                crate::ownership::clear_borders();
                self.own_known.clear();
            }
            return;
        }
        if self.own_tick.elapsed() < Duration::from_secs(1) {
            ctx.request_repaint_after(Duration::from_secs(1));
            return;
        }
        self.own_tick = Instant::now();
        ctx.request_repaint_after(Duration::from_secs(1));
        crate::ownership::prune(platform::window_exists);
        let wins: Vec<(isize, String)> = platform::top_windows()
            .into_iter()
            .map(|w| (w.hwnd, w.exe))
            .collect();
        let sharing = self.host.sharing();
        if sharing && !self.own_known.is_empty() {
            let newest = if self.routing.auto_assign_new_windows {
                self.host
                    .snapshot()
                    .into_iter()
                    .filter(|x| x.last_activity_ms > 0)
                    .min_by_key(|x| x.last_activity_ms)
                    .map(|x| x.user_id)
            } else {
                None
            };
            let policy = crate::ownership::snapshot();
            for (w, exe) in &wins {
                if self.own_known.contains(w) || policy.owner_of(*w, exe).is_some() {
                    continue;
                }
                // A person's preferred applications open as theirs; otherwise the most recent person, if asked.
                let owner = logic::preferred_owner(&self.config.profiles, exe).or(newest.clone());
                if let Some(user) = owner {
                    crate::ownership::claim_window(*w, Some(&user));
                }
            }
        }
        self.own_known = wins.iter().map(|(w, _)| *w).collect();
        self.own_known.insert(0);
        let profiles = &self.config.profiles;
        crate::ownership::paint_borders(
            &wins,
            |id| {
                profiles
                    .iter()
                    .find(|p| p.id == id)
                    .and_then(|p| logic::parse_hex(&p.color))
            },
            self.routing.window_borders && sharing,
        );
    }

    /// Moves the first window of a program started "for" someone into their region and claims it.
    fn place_launches(&mut self) {
        if self.launches.is_empty() {
            return;
        }
        let now = Instant::now();
        let wins = platform::top_windows();
        let mut done = Vec::new();
        for (i, l) in self.launches.iter().enumerate() {
            // Programs such as Notepad hand off to another process; fall back to the same program's newest window.
            let w = wins
                .iter()
                .find(|w| platform::window_pid(w.hwnd) == l.pid)
                .or_else(|| {
                    let key = logic::process_key(&l.exe);
                    wins.iter()
                        .find(|w| logic::process_key(&w.exe) == key && !l.before.contains(&w.hwnd))
                });
            if let Some(w) = w {
                if let Some(r) = self.config.profile(&l.user).and_then(|p| p.workspace) {
                    if r.is_valid() {
                        platform::move_window(w.hwnd, r);
                    }
                }
                if self.config.ownership_enabled {
                    crate::ownership::claim_window(w.hwnd, Some(&l.user));
                }
                done.push(i);
            } else if now > l.until {
                done.push(i);
            }
        }
        for i in done.into_iter().rev() {
            self.launches.remove(i);
        }
    }

    fn request_window(&mut self, ctx: &egui::Context) {
        let p = self.p;
        let Some(d) = self.requests.first().cloned() else {
            return;
        };
        let who = self.person_name(&d.user);
        let owner = self.person_name(&d.owner);
        let app = d
            .exe
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&d.exe)
            .to_string();
        let restricted = crate::ownership::snapshot()
            .owner_of(d.window, &d.exe)
            .is_some_and(|(_, r)| r);
        let mut answer = None;
        egui::Window::new("Request control")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -16.0))
            .show(ctx, |ui| {
                ui.set_max_width(340.0);
                ui.label(
                    egui::RichText::new(format!(
                        "{who} wants to use {app}, which belongs to {owner}."
                    ))
                    .color(p.text),
                );
                ui.label(
                    egui::RichText::new("Allowing lets them use this window for 2 minutes.")
                        .size(12.5)
                        .color(p.muted),
                );
                if restricted {
                    ui.label(
                        egui::RichText::new(
                            "This program is restricted to its owner, so it cannot be lent out.",
                        )
                        .size(12.5)
                        .color(p.muted),
                    );
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if !restricted
                        && theme::button(ui, &p, theme::Kind::Primary, "Allow 2 minutes", true)
                            .clicked()
                    {
                        answer = Some(true);
                    }
                    let no = if restricted { "OK" } else { "Not now" };
                    if theme::button(ui, &p, theme::Kind::Secondary, no, true).clicked() {
                        answer = Some(false);
                    }
                });
            });
        if let Some(yes) = answer {
            if yes {
                crate::ownership::grant(&d.user, d.window, "");
                self.set_status(format!("{who} may use {app} for 2 minutes."), Tone::Success);
            }
            self.requests.remove(0);
        }
    }

    // ---- events -----------------------------------------------------------------------------

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.events.try_recv() {
            match &ev {
                // Never log the character a person typed.
                UiEvent::CollabKey { user, .. } => dev!("event", "collaboration key from {user}"),
                other => dev!("event", "{other:?}"),
            }
            match ev {
                UiEvent::Emergency(reason) => {
                    crate::ownership::clear_borders();
                    crate::remote::stop_all(&format!(
                        "Emergency stop at the host ({})",
                        crate::platform_text::emergency_combo()
                    ));
                    self.host.set_collaboration(false);
                    self.collab_on = false;
                    self.last_emergency = Some(reason.clone());
                    self.set_status(reason, Tone::Warning);
                    self.publish_tray();
                }
                UiEvent::DevicesChanged => {
                    self.devices = self.host.devices();
                    if self.host.sharing() && self.connected_assigned() == 0 {
                        self.pause("Sharing paused: no assigned device is connected any more.");
                    }
                    self.publish_tray();
                }
                UiEvent::Status(s) => self.set_status(s, Tone::Muted),
                UiEvent::Identified { device, user } => {
                    self.config.assign(&device, Some(&user));
                    self.changed();
                    self.devices = self.host.devices();
                    let dname = self
                        .devices
                        .iter()
                        .find(|d| d.id.eq_ignore_ascii_case(&device))
                        .map(|d| d.name.clone())
                        .unwrap_or(device);
                    let uname = self
                        .config
                        .profile(&user)
                        .map(|p| p.name.clone())
                        .unwrap_or(user);
                    self.set_status(
                        format!("{dname} assigned to {uname}. Nothing that was typed was kept."),
                        Tone::Success,
                    );
                }
                UiEvent::Shortcut { user, action } => self.run_shortcut(&user, &action),
                UiEvent::HotkeyUnavailable => self.set_status(
                    format!(
                        "{} is taken by another program. Sharing cannot start until it is free.",
                        crate::platform_text::emergency_combo()
                    ),
                    Tone::Danger,
                ),
                UiEvent::CollabKey { user, vk, ch } => {
                    if self.page == Page::Collaboration
                        && (crate::seats::is_seat_user(&user)
                            || self
                                .config
                                .profile(&user)
                                .is_some_and(|p| p.allow_collaboration))
                    {
                        if let Some(c) = ch.filter(|_| collab::edit_for_vk(vk).is_none()) {
                            self.collab.apply(&user, collab::Edit::Insert(c));
                        } else if let Some(e) = collab::edit_for_vk(vk) {
                            self.collab.apply(&user, e);
                        }
                    }
                }
            }
        }
        while let Ok(cmd) = self.tray_rx.try_recv() {
            dev!("tray", "{cmd:?}");
            match cmd {
                TrayCmd::Open => ctx.send_viewport_cmd(egui::ViewportCommand::Focus),
                TrayCmd::UpdateOpen => {
                    self.update_review = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayCmd::Start => self.start_sharing(),
                TrayCmd::Stop => self.pause(""),
                TrayCmd::Mode(m) => self.set_mode(m),
                TrayCmd::Preset(p) => self.apply_preset(p),
                TrayCmd::ToggleUser(u) => {
                    if let Some(p) = self.config.profile_mut(&u) {
                        p.allow_input = !p.allow_input;
                        self.changed();
                    }
                }
                TrayCmd::PauseSeats(on) => crate::seats::set_paused(on),
                TrayCmd::LocateAll => self.find_pointer(None),
                TrayCmd::ClearInk => {
                    self.host.clear_ink();
                    self.set_status("Annotations cleared.", Tone::Muted);
                }
                TrayCmd::Emergency => {}
                TrayCmd::Exit => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn run_shortcut(&mut self, user: &str, action: &str) {
        let name = self
            .config
            .profile(user)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        match action {
            "Toggle cursor" | "Toggle label" | "Toggle boundaries" => {
                if let Some(p) = self.config.profile_mut(user) {
                    match action {
                        "Toggle cursor" => p.show_cursor = !p.show_cursor,
                        "Toggle label" => p.show_label = !p.show_label,
                        _ => {
                            p.restrict_to_workspace =
                                !p.restrict_to_workspace && p.workspace.is_some()
                        }
                    }
                }
                self.changed();
                self.set_status(format!("{action} for {name}."), Tone::Muted);
            }
            "Collaboration" => self.page = Page::Collaboration,
            "Clear annotations" => self.host.clear_ink(),
            "Next presentation tool" => {
                self.tool = self.tool.next();
                self.routing.presentation_tool = self.tool.name().to_string();
                self.routing_changed();
                self.set_status(
                    format!("Presentation tool: {}.", self.tool.name()),
                    Tone::Muted,
                );
            }
            "Find my pointer" => self.find_pointer(Some(user)),
            "Claim or release window" | "Move window to my region" => {
                let at = self.host.snapshot().into_iter().find(|x| x.user_id == user);
                let w = at.map_or(0, |x| platform::top_window_at(x.x, x.y));
                if w == 0 || platform::window_pid(w) == std::process::id() {
                    self.set_status(
                        format!("{name}: point at a program window first."),
                        Tone::Muted,
                    );
                } else if action == "Move window to my region" {
                    match self.config.profile(user).and_then(|p| p.workspace) {
                        Some(r) if r.is_valid() => {
                            platform::move_window(w, r);
                        }
                        _ => self.set_status(
                            format!("{name} has no region yet (Workspaces page)."),
                            Tone::Muted,
                        ),
                    }
                } else if !self.config.ownership_enabled {
                    self.set_status(
                        "Turn on ownership rules on the Applications page to claim windows.",
                        Tone::Muted,
                    );
                } else {
                    let policy = crate::ownership::snapshot();
                    match policy.windows.get(&w).cloned() {
                        Some(o) if o == user => {
                            crate::ownership::claim_window(w, None);
                            self.set_status(format!("{name} released the window."), Tone::Muted);
                        }
                        Some(o) => self.set_status(
                            format!("That window belongs to {}.", self.person_name(&o)),
                            Tone::Muted,
                        ),
                        None => {
                            crate::ownership::claim_window(w, Some(user));
                            self.set_status(format!("{name} claimed the window."), Tone::Muted);
                        }
                    }
                }
            }
            "Open applications" => self.page = Page::Applications,
            "Stop sharing" => self.pause(&format!("Stopped by {name}'s shortcut.")),
            _ => {}
        }
    }

    /// Pulses one person's pointer (`Some`) or everyone's (`None`) so they can spot it.
    pub(crate) fn find_pointer(&mut self, user: Option<&str>) {
        if !self.host.sharing() {
            self.set_status(
                "Pointers are shown while sharing is on. Start sharing first.",
                Tone::Muted,
            );
            return;
        }
        match user {
            Some(u) => {
                self.host.locate(u);
            }
            None => {
                self.host.locate_all();
            }
        }
    }

    /// `-dev` console: prints what changed in pointers, devices and router counters (about once a second).
    fn dev_tick(&mut self) {
        let mut g = DEV_CHANGES.lock().unwrap_or_else(|e| e.into_inner());
        let (changes, at) = &mut *g;
        if at.is_some_and(|t: Instant| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        *at = Some(Instant::now());
        for p in &self.pointers {
            let name = self
                .config
                .profile(&p.user_id)
                .map(|u| u.name.clone())
                .unwrap_or_else(|| p.user_id.clone());
            let target = if p.keyboard_target == 0 {
                "nothing yet".to_string()
            } else {
                format!("\"{}\"", p.target_title)
            };
            if changes.changed(
                &format!("ptr:{}", p.user_id),
                &format!("{:.0},{:.0} b{}", p.x, p.y, p.buttons),
            ) {
                dev!(
                    "pointer",
                    "{name}: at ({:.0}, {:.0}) buttons {:#x}{}",
                    p.x,
                    p.y,
                    p.buttons,
                    if p.holds_system_pointer {
                        ", holds the system pointer"
                    } else {
                        ""
                    }
                );
            }
            if changes.changed(&format!("kbd:{}", p.user_id), &target) {
                dev!("keyboard", "{name} types into {target}");
            }
        }
        for d in self.host.devices() {
            let who = self
                .config
                .assignments
                .get(&d.id)
                .map(|u| self.person_name(u))
                .unwrap_or_default();
            let v = format!("{} {} {}", d.connected, d.kind.label(), who);
            if changes.changed(&format!("dev:{}", d.id), &v) {
                dev!(
                    "device",
                    "{} ({}, {}): {}{}",
                    d.name,
                    d.kind.label(),
                    d.connection,
                    if d.connected {
                        "connected"
                    } else {
                        "disconnected"
                    },
                    if who.is_empty() {
                        String::new()
                    } else {
                        format!(", assigned to {who}")
                    }
                );
            }
        }
        if let Some(st) = self.host.stats() {
            for (k, v) in &st.rows {
                if changes.changed(&format!("stat:{k}"), v) {
                    dev!("router", "{k}: {v}");
                }
            }
            if let Some(f) = &st.last_fail_open {
                if changes.changed("stat:fail-open", f) {
                    dev!("router", "fail-open: {f}");
                }
            }
        }
    }

    fn refresh_live(&mut self) {
        if self.last_live.elapsed() < Duration::from_millis(100) {
            return;
        }
        self.last_live = Instant::now();
        #[cfg(target_os = "macos")]
        self.mac_retry_input();
        self.pointers = self.host.snapshot();
        if crate::devlog::enabled() {
            self.dev_tick();
        }
        if matches!(
            self.page,
            Page::Diagnostics | Page::Devices | Page::Overview
        ) {
            self.devices = self.host.devices();
        }
        if self.page == Page::Diagnostics {
            self.stats = self.host.stats();
            let (ws, pv, cpu) = platform::process_metrics();
            let dt = self.metrics.3.elapsed().as_secs_f64();
            if dt >= 1.0 {
                self.cpu_percent =
                    ((cpu - self.metrics.2) / (dt * 1000.0) / platform::cpu_count() as f64 * 100.0)
                        .max(0.0);
                self.metrics = (ws, pv, cpu, Instant::now());
            }
        }
        if self.monitors_at.elapsed() > Duration::from_secs(2) {
            self.monitors_at = Instant::now();
            let now = platform::monitors();
            if now != self.monitors {
                self.monitors = now;
                if self.host.sharing() {
                    // The router re-clamps pointers itself on WM_DISPLAYCHANGE; drop regions that left the screen so
                    // nobody is confined to a monitor that is gone.
                    self.apply_workspace_bounds();
                    self.set_status(
                        "The display layout changed. Pointers were moved onto the screens that remain.",
                        Tone::Muted,
                    );
                }
            }
        }
    }

    fn set_collab(&mut self, on: bool) {
        if on != self.collab_on {
            self.collab_on = on;
            self.host.set_collaboration(on);
            if self.host.sharing() {
                self.host.configure(&self.route_config());
            }
            if on {
                for p in self
                    .config
                    .profiles
                    .iter()
                    .filter(|p| p.allow_collaboration)
                {
                    self.collab.join(&p.id);
                }
            }
        }
    }

    // ---- shell --------------------------------------------------------------------------------

    fn apply_theme(&mut self, ctx: &egui::Context) {
        let dark = match self.theme_override.unwrap_or(Theme::of(&self.config)) {
            Theme::Light => false,
            Theme::Dark => true,
            Theme::System => platform::system_prefers_dark(),
        };
        if self.applied_dark != Some(dark) {
            self.applied_dark = Some(dark);
            self.p = if dark { theme::DARK } else { theme::LIGHT };
            theme::apply(ctx, &self.p);
            if let Some(h) = platform::own_main_window() {
                platform::style_window(h, dark);
            }
            self.host_stale = true;
        }
    }

    fn logo(&mut self, ctx: &egui::Context) -> egui::TextureId {
        self.logo
            .get_or_insert_with(|| {
                let n = 64;
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [n, n],
                    &crate::icon::icon_rgba(n as u32),
                );
                ctx.load_texture("logo", img, egui::TextureOptions::LINEAR)
            })
            .id()
    }

    fn rail(&mut self, ctx: &egui::Context) {
        let p = self.p;
        let logo = self.logo(ctx);
        egui::SidePanel::left("rail")
            .exact_width(236.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(p.rail)
                    .inner_margin(Margin {
                        left: 14,
                        right: 14,
                        top: 18,
                        bottom: 14,
                    })
                    .stroke(Stroke::new(1.0, p.stroke)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    ui.add(egui::Image::new((logo, Vec2::splat(34.0))).corner_radius(8));
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.add_space(1.0);
                        ui.label(theme::semibold("KeyMate", 17.0).color(p.text));
                        ui.label(
                            RichText::new("One desktop, many hands")
                                .size(12.0)
                                .color(p.muted),
                        );
                    });
                });
                ui.add_space(22.0);
                for (i, page) in Page::ALL.iter().enumerate() {
                    let selected = self.page == *page;
                    let (rect, resp) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::click());
                    let resp = resp.on_hover_text(format!(
                        "{}+{}",
                        if cfg!(target_os = "macos") {
                            "Cmd"
                        } else {
                            "Ctrl"
                        },
                        i + 1
                    ));
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            selected,
                            page.title(),
                        )
                    });
                    let fill = if selected {
                        p.surface
                    } else if resp.hovered() {
                        p.hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    ui.painter().rect_filled(rect, CornerRadius::same(7), fill);
                    if selected {
                        ui.painter().rect_stroke(
                            rect,
                            CornerRadius::same(7),
                            Stroke::new(1.0, p.stroke),
                            egui::StrokeKind::Inside,
                        );
                        let bar = egui::Rect::from_min_size(
                            rect.left_top() + Vec2::new(0.0, 10.0),
                            Vec2::new(3.0, 18.0),
                        );
                        ui.painter()
                            .rect_filled(bar, CornerRadius::same(2), p.accent);
                    }
                    let c = if selected { p.text } else { p.muted };
                    ui.painter().text(
                        rect.left_center() + Vec2::new(16.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        page.glyph(),
                        egui::FontId::new(16.0, egui::FontFamily::Name(theme::ICONS.into())),
                        if selected { p.accent } else { c },
                    );
                    let font = if selected {
                        egui::FontId::new(14.0, egui::FontFamily::Name(theme::SEMIBOLD.into()))
                    } else {
                        egui::FontId::proportional(14.0)
                    };
                    ui.painter().text(
                        rect.left_center() + Vec2::new(46.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        page.title(),
                        font,
                        if selected { p.text } else { c },
                    );
                    if resp.clicked() {
                        self.page = *page;
                    }
                    ui.add_space(2.0);
                }
                // The reminder card only shows when it fits below the navigation (short windows,
                // high display scaling); the shortcut itself always works.
                if ui.available_height() < 96.0 {
                    return;
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    egui::Frame::new()
                        .fill(p.surface_alt)
                        .stroke(Stroke::new(1.0, p.stroke))
                        .corner_radius(8)
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(theme::icon_text(icon::SHIELD, 15.0).color(p.danger));
                                ui.label(theme::semibold("Emergency stop", 13.0).color(p.text));
                            });
                            ui.label(
                                RichText::new(format!(
                                    "{} restores normal input at any time.",
                                    crate::platform_text::emergency_combo().replace('+', " + ")
                                ))
                                .size(12.0)
                                .color(p.muted),
                            );
                        });
                });
            });
    }

    fn header(&mut self, ctx: &egui::Context) {
        let p = self.p;
        egui::TopBottomPanel::top("header")
            .show_separator_line(false)
            .exact_height(84.0)
            .frame(egui::Frame::new().fill(p.background).inner_margin(Margin {
                left: 36,
                right: 32,
                top: 20,
                bottom: 8,
            }))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(theme::semibold(self.page.title(), 26.0).color(p.text));
                        ui.label(
                            RichText::new(self.page.subtitle())
                                .size(13.0)
                                .color(p.muted),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let sharing = self.host.sharing();
                        if self.page != Page::Overview {
                            if sharing {
                                if theme::button(ui, &p, Kind::Secondary, "Stop sharing", true)
                                    .clicked()
                                {
                                    self.pause("");
                                }
                            } else if theme::button(ui, &p, Kind::Primary, "Start sharing", true)
                                .clicked()
                            {
                                self.start_sharing();
                            }
                            ui.add_space(8.0);
                        }
                        let active = self
                            .pointers
                            .iter()
                            .filter(|x| {
                                x.last_activity_ms > 0
                                    && platform::now_tick_ms().saturating_sub(x.last_activity_ms)
                                        < 5000
                            })
                            .count();
                        let (text, tone) = logic::header_pill(
                            self.host.input_running(),
                            sharing,
                            active,
                            self.host.identifying().is_some(),
                        );
                        theme::pill(ui, &p, &text, p.tone(tone));
                        // People connected from other computers, left of the sharing pill.
                        if let Some((short, all)) = crate::remote::indicator() {
                            ui.add_space(8.0);
                            theme::pill(ui, &p, &short, p.warning).on_hover_text(all);
                        }
                    });
                });
            });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        let p = self.p;
        egui::TopBottomPanel::bottom("status")
            .show_separator_line(false)
            .exact_height(32.0)
            .frame(
                egui::Frame::new()
                    .fill(p.rail)
                    .stroke(Stroke::new(1.0, p.stroke))
                    .inner_margin(Margin {
                        left: 16,
                        right: 16,
                        top: 0,
                        bottom: 0,
                    }),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let (text, tone) = &self.status;
                    theme::dot(
                        ui,
                        if *tone == Tone::Muted {
                            p.muted
                        } else {
                            p.tone(*tone)
                        },
                        4.0,
                    );
                    ui.add(
                        egui::Label::new(RichText::new(text.as_str()).size(12.5).color(p.text))
                            .truncate(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("KeyMate {}", env!("CARGO_PKG_VERSION")))
                                .size(12.0)
                                .color(p.muted),
                        );
                        if self.dirty_config.is_some() || self.dirty_routing.is_some() {
                            ui.label(RichText::new("Saving…").size(12.0).color(p.muted));
                        }
                    });
                });
            });
    }

    fn keyboard_nav(&mut self, ctx: &egui::Context) {
        ctx.input_mut(|i| {
            for (n, k) in Page::SHORTCUT_KEYS.iter().enumerate() {
                // Ctrl+1… on Windows, Cmd+1… on macOS.
                if i.consume_key(egui::Modifiers::COMMAND, *k) {
                    self.page = Page::ALL[n];
                }
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::F5) {
                self.last_live = Instant::now() - Duration::from_secs(1);
                self.host.refresh_devices();
            }
        });
    }

    fn run_capture(&mut self, ctx: &egui::Context) {
        let Some(cap) = &mut self.capture else { return };
        let shot = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = shot {
            let name = format!("{}.png", self.page.slug());
            if let Err(e) = save_png(&cap.dir.join(&name), &img) {
                eprintln!("capture {name}: {e}");
            }
            cap.queue.pop();
            cap.frames = 0;
            cap.requested = false;
        }
        match cap.queue.last() {
            None => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Some(next) => {
                self.page = *next;
                cap.frames += 1;
                if cap.frames >= 4 && !cap.requested {
                    cap.requested = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                        egui::UserData::default(),
                    ));
                }
            }
        }
        ctx.request_repaint();
    }
}

fn save_png(path: &std::path::Path, img: &egui::ColorImage) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(f),
        img.size[0] as u32,
        img.size[1] as u32,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    let bytes: Vec<u8> = img
        .pixels
        .iter()
        .flat_map(|c| c.to_srgba_unmultiplied())
        .collect();
    w.write_image_data(&bytes).map_err(|e| e.to_string())
}

impl eframe::App for App {
    #[cfg(target_os = "macos")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        crate::own_input_mac::feed(ctx, raw_input);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Gaps between panels show the clear colour; keep it identical to the page background.
        self.p.background.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        self.host.pump_overlay();
        if self.startup_ms.is_none() {
            self.startup_ms = Some(self.started.elapsed().as_millis());
        }
        self.apply_theme(ctx);
        if self.capture.is_none() {
            fit_to_screen(ctx);
        }
        self.handle_events(ctx);
        self.keyboard_nav(ctx);
        self.refresh_live();
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && self.host.sharing()
            && self.capture.is_none()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            self.set_status(
                format!(
                    "KeyMate keeps sharing in the {}. Use Exit there, or stop sharing first.",
                    crate::platform_text::tray_area()
                ),
                Tone::Muted,
            );
        }
        self.set_collab(self.page == Page::Collaboration && self.host.sharing());
        self.rail(ctx);
        self.header(ctx);
        self.status_bar(ctx);
        let p = self.p;
        #[cfg(feature = "sdk")]
        if self.page == Page::RemoteDesktop {
            self.remote_viewer.show(ctx);
        }
        #[cfg(feature = "sdk")]
        if self.page != Page::RemoteDesktop {
            self.remote_viewer.background_tick(ctx);
        }
        if self.page != Page::RemoteDesktop || !cfg!(feature = "sdk") {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(p.background).inner_margin(Margin {
                    left: 36,
                    right: 24,
                    top: 6,
                    bottom: 0,
                }))
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .id_salt(self.page)
                        .show(ui, |ui| {
                            ui.set_max_width(ui.available_width().min(1040.0));
                            ui.add_space(4.0);
                            match self.page {
                                Page::Overview => self.page_overview(ui),
                                Page::Users => self.page_users(ui),
                                Page::Devices => self.page_devices(ui),
                                Page::Workspaces => self.page_workspaces(ui),
                                Page::Applications => self.page_applications(ui),
                                Page::Collaboration => self.page_collaboration(ui),
                                Page::RemoteDesktop => {
                                    ui.label("Remote support is unavailable in this build.");
                                }
                                Page::Diagnostics => self.page_diagnostics(ui),
                                Page::Settings => self.page_settings(ui),
                            }
                            ui.add_space(28.0);
                        });
                });
        }
        if self.host_stale {
            self.sync_host();
        }
        self.flush_saves(false);
        self.automation.poll();
        if self.dirty_config.is_some() || self.dirty_routing.is_some() {
            ctx.request_repaint_after(Duration::from_millis(460));
        }
        let live = self.host.sharing()
            || self.host.identifying().is_some()
            || matches!(self.page, Page::Diagnostics | Page::Devices);
        if live {
            ctx.request_repaint_after(Duration::from_millis(
                if self.page == Page::Diagnostics || self.host.identifying().is_some() {
                    250
                } else {
                    1000
                },
            ));
        }
        self.ownership_tick(ctx);
        self.setup_window(ctx);
        self.power_events(ctx);
        crate::seats::approval_window(ctx, &self.p);
        crate::remote::approval_window(ctx, &self.p);
        // Unattended remote testing (-dev with KEYMATE_DEV_REMOTE=1): start sharing once at launch, because
        // nobody is at the computer to press Start sharing and remote seats only act while sharing.
        {
            static DEV_SHARE: std::sync::Once = std::sync::Once::new();
            if crate::remote::dev_remote() && !self.host.sharing() {
                DEV_SHARE.call_once(|| self.start_sharing());
            }
        }
        self.updates_ui(ctx);
        if crate::seats::take_tray_dirty() {
            self.publish_tray();
        }
        self.run_capture(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_saves(true);
        crate::ownership::clear_borders();
        crate::sdk::set_enabled(false);
        #[cfg(feature = "sdk")]
        self.remote_viewer.disconnect();
        crate::remote::shutdown();
        crate::seats::shutdown();
        self.host.shutdown();
        if let Ok(child) = &mut self.watchdog {
            let _ = child.kill();
        }
        let _ = std::fs::remove_file(&self.heartbeat_path);
        self.tray = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_config_maps_rules_overrides_and_pointer_only() {
        let mut c = KeyMateConfig::create_default();
        c.application_rules.push(ApplicationRule {
            executable: "C:\\Apps\\Notepad.exe".into(),
            owner_id: None,
            shared: true,
            restricted: false,
            locked: false,
            backend: "FullyIndependent".into(),
        });
        c.compatibility_overrides
            .insert("game", CompatibilityLevel::MonitorOnly);
        let mut r = RoutingSettings::default();
        let rc = route_config(&c, &r, false);
        assert!(
            rc.pointer_only_users.is_empty(),
            "shared desktop has no pointer-only users"
        );
        assert!(rc
            .delivery_by_process
            .contains(&("notepad".into(), Delivery::Posted)));
        assert!(rc
            .delivery_by_process
            .contains(&("game".into(), Delivery::Native)));
        c.mode = OperatingMode::Presentation;
        r.presentation_click_through = vec!["user-1".into()];
        let rc = route_config(&c, &r, true);
        assert_eq!(rc.pointer_only_users, vec!["user-2".to_string()]);
        assert!(
            !rc.route_keyboard,
            "collaboration surface takes local keyboards"
        );
        r.hover_lease_milliseconds = 5;
        assert_eq!(route_config(&c, &r, false).hover_lease_ms, 40);
        c.clipboard_mode = keymate_core::model::ClipboardMode::SharedSystem;
        assert!(!route_config(&c, &r, false).per_user_clipboard);
        for m in [
            keymate_core::model::ClipboardMode::PerUserLogical,
            keymate_core::model::ClipboardMode::ExplicitCommands,
            keymate_core::model::ClipboardMode::Disabled,
        ] {
            c.clipboard_mode = m;
            assert!(
                route_config(&c, &r, false).per_user_clipboard,
                "{m:?} keeps copies apart"
            );
        }
    }

    #[test]
    fn start_blockers_in_order() {
        assert!(start_blocker(false, true, true, 1)
            .unwrap_err()
            .contains("input service"));
        assert!(start_blocker(true, false, true, 1)
            .unwrap_err()
            .contains("router"));
        assert!(start_blocker(true, true, false, 1)
            .unwrap_err()
            .contains(crate::platform_text::emergency_combo()));
        assert!(start_blocker(true, true, true, 0)
            .unwrap_err()
            .contains("Assign"));
        assert!(start_blocker(true, true, true, 2).is_ok());
    }

    #[test]
    fn delivery_mapping() {
        assert_eq!(
            delivery_for(CompatibilityLevel::CoordinatedSharedControl),
            Delivery::Coordinated
        );
        assert_eq!(
            delivery_for(CompatibilityLevel::TargetableWithLimitations),
            Delivery::Auto
        );
        assert_eq!(
            delivery_for(CompatibilityLevel::Unsupported),
            Delivery::Native
        );
    }

    #[test]
    fn cursor_style_from_profile() {
        let mut p = new_profile("a", "Ada", "AD", "#DC2626");
        p.cursor_shape = CursorShape::Crosshair;
        p.cursor_size = 500.0;
        let s = style_for(&p);
        assert_eq!(s.shape, Shape::Crosshair);
        assert_eq!(s.size, 128.0);
        assert_eq!(s.label, "Ada");
        p.show_label = false;
        assert_eq!(style_for(&p).label, "");
    }

    #[test]
    fn every_page_has_title_slug_and_unique_shortcut() {
        let slugs: std::collections::HashSet<_> = Page::ALL.iter().map(|p| p.slug()).collect();
        assert_eq!(slugs.len(), Page::ALL.len());
        let shortcuts: std::collections::HashSet<_> = Page::SHORTCUT_KEYS.iter().collect();
        assert_eq!(shortcuts.len(), Page::ALL.len());
        assert_eq!(Page::ALL[7], Page::Settings);
        assert_eq!(Page::ALL[8], Page::RemoteDesktop);
        assert!(Page::ALL
            .iter()
            .all(|p| !p.title().is_empty() && !p.subtitle().is_empty()));
    }
}
