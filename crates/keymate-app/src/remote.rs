//! Remote participants: a person on another computer on the same network joins this shared desktop with
//! the Remote Desktop page of their own KeyMate. The host (crates/keymate-remote) streams the screen and, once the person at this PC
//! approves, turns their pointer and keys into a KeyMate seat (own coloured pointer, own keyboard target)
//! through the seat pipe. Off unless "Allow AI agents and remote seats" is on; everything stops on
//! Ctrl+Alt+F11, when sharing stops and when KeyMate exits.

#[cfg(all(feature = "router", feature = "sdk"))]
mod imp {
    use std::sync::{Mutex, MutexGuard};
    use std::time::Duration;

    use eframe::egui::{self, RichText};
    use keymate_ipc::seat::{SeatButton, SeatKind};
    use keymate_ipc::SeatClient;
    use keymate_remote::host::{Host, HostConfig, HostEvent, SeatInput, SeatSink};
    use keymate_remote::proto::{Button, Permission};

    use crate::theme::{self, Kind, Palette};

    #[derive(Default)]
    struct State {
        host: Option<Host>,
        internet: bool,
        relay_endpoint: String,
        relay_address: Option<String>,
        error: String,
        permission: Option<Permission>,
        log: Vec<String>,
    }

    static STATE: Mutex<Option<State>> = Mutex::new(None);

    fn state() -> MutexGuard<'static, Option<State>> {
        STATE.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
        let mut g = state();
        f(g.get_or_insert_with(State::default))
    }

    /// A remote person's seat on this desktop (seat pipe of this same process).
    struct PipeSeat {
        client: Option<SeatClient>,
        color: Option<String>,
    }

    impl SeatSink for PipeSeat {
        fn apply(&mut self, input: &SeatInput) -> Result<(), String> {
            let c = self.client.as_mut().ok_or("seat closed")?;
            let r = match input {
                SeatInput::Move { x, y } => c.move_to(*x, *y),
                SeatInput::Button { button, down } => c.button(
                    match button {
                        Button::Left => SeatButton::Left,
                        Button::Right => SeatButton::Right,
                        Button::Middle => SeatButton::Middle,
                    },
                    *down,
                ),
                SeatInput::Wheel { delta, horizontal } => c.wheel(*delta, *horizontal),
                SeatInput::Key { vk, down } => c.key(*vk, *down),
                SeatInput::Text(t) => c.type_text(t),
            };
            r.map_err(|e| e.to_string())
        }
        fn color(&self) -> Option<String> {
            self.color.clone()
        }
    }

    impl Drop for PipeSeat {
        fn drop(&mut self) {
            if let Some(c) = self.client.take() {
                let _ = c.unregister();
            }
        }
    }

    fn make_seat(name: &str) -> Result<Box<dyn SeatSink>, String> {
        if !crate::seats::allowed() {
            return Err("AI agents and remote seats are turned off".into());
        }
        let mut c = SeatClient::connect(Duration::from_secs(2)).map_err(|e| e.to_string())?;
        let info = c
            .register(
                // the seat label already appends " (remote)" for SeatKind::Remote
                name,
                SeatKind::Remote,
                Duration::from_secs(150),
            )
            .map_err(|e| e.to_string())?;
        Ok(Box::new(PipeSeat {
            client: Some(c),
            color: Some(info.color),
        }))
    }

    fn ensure_host(s: &mut State) -> Option<&Host> {
        if s.host.is_none() {
            let relay = if s.relay_endpoint.trim().is_empty() {
                None
            } else {
                match keymate_remote::relay::RelayConfig::new(s.relay_endpoint.trim()) {
                    Ok(config) => {
                        s.relay_address = Some(config.address());
                        Some(config)
                    }
                    Err(error) => {
                        s.error = error.to_string();
                        return None;
                    }
                }
            };
            let cfg = HostConfig {
                lan_only: !s.internet,
                relay,
                host_name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "KeyMate".into()),
                ..HostConfig::default()
            };
            match Host::start(cfg, std::sync::Arc::new(make_seat)) {
                Ok(h) => {
                    s.error.clear();
                    s.host = Some(h);
                }
                Err(e) => s.error = format!("Could not listen for remote people: {e}"),
            }
        }
        s.host.as_ref()
    }

    /// Ends every remote session and the invite (stop sharing, emergency stop, setting turned off).
    pub fn stop_all(reason: &str) {
        let host = with(|s| s.host.take());
        if let Some(h) = host {
            if h.is_busy() {
                with(|s| push_log(s, format!("remote sessions ended: {reason}")));
            }
            h.stop_all(reason);
        }
    }

    pub fn shutdown() {
        stop_all("KeyMate closed");
    }

    /// Names of connected remote people (for the indicator).
    fn connected_names() -> Vec<String> {
        with(|s| {
            s.host
                .as_ref()
                .map(|h| h.sessions().into_iter().map(|x| x.name).collect())
                .unwrap_or_default()
        })
    }

    fn push_log(s: &mut State, line: String) {
        s.log.push(line);
        if s.log.len() > 30 {
            s.log.remove(0);
        }
    }

    /// Keeps state in step with the setting and collects host events; call every frame.
    fn tick() {
        if !crate::seats::allowed() {
            let busy = with(|s| s.host.is_some());
            if busy {
                stop_all("Remote seats were turned off at the host");
            }
            return;
        }
        with(|s| {
            let evs = s.host.as_ref().map(|h| h.take_events()).unwrap_or_default();
            for e in evs {
                let line = match e {
                    HostEvent::Pending(pi) => format!("{} ({}) asks to join", pi.name, pi.addr),
                    HostEvent::Connected { name, .. } => format!("{name} joined"),
                    HostEvent::Disconnected { name, reason, .. } => {
                        format!("{name} left: {reason}")
                    }
                    HostEvent::FailedAttempt { addr, .. } => format!("wrong code from {addr}"),
                    HostEvent::Refused { addr, reason } => format!("refused {addr}: {reason}"),
                };
                push_log(s, line);
            }
        });
        if dev_remote() {
            dev_remote_tick();
        }
    }

    /// Unattended remote testing: only with the `-dev` console AND `KEYMATE_DEV_REMOTE=1` in the environment
    /// of the launched app. KeyMate keeps one Pointer-and-keyboard invite open, writes its code to
    /// `logs/dev-invite.txt` (in the per-user data folder) and approves whoever enters it. Never on by default.
    pub fn dev_remote() -> bool {
        crate::devlog::enabled()
            && std::env::var("KEYMATE_DEV_REMOTE").is_ok_and(|v| v.trim() == "1")
    }

    fn dev_remote_tick() {
        with(|s| {
            let Some(h) = ensure_host(s) else { return };
            for p in h.pending() {
                h.approve(p.id, p.permission);
                dev!("remote", "dev remote: approved {} ({})", p.name, p.addr);
            }
            if h.current_invite().is_none() {
                let inv = h.invite(Permission::FullInput);
                let path = crate::config::data_dir()
                    .join("logs")
                    .join("dev-invite.txt");
                let _ = std::fs::write(&path, format!("{}\n", inv.code));
                dev!(
                    "remote",
                    "dev remote: new invite {} on port {}",
                    inv.code,
                    h.port()
                );
            }
        });
    }

    fn perm_options() -> Vec<(Permission, String)> {
        Permission::ALL
            .iter()
            .map(|p| (*p, p.label().to_string()))
            .collect()
    }

    /// Approve/Deny prompt for a person who entered the right code.
    pub fn approval_window(ctx: &egui::Context, p: &Palette) {
        tick();
        let names = connected_names();
        if !names.is_empty() {
            // One line just above the status bar: at the top right it covered the sharing pill and
            // Start/Stop sharing, and four names wrapped into a tall box.
            let text = match names.len() {
                1 | 2 => names.join(", "),
                n => format!("{}, {} +{} more", names[0], names[1], n - 2),
            };
            egui::Area::new(egui::Id::new("keymate-remote-indicator"))
                .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-14.0, -40.0))
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(p.warning)
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::symmetric(10, 4))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("Remote: {text}"))
                                        .color(egui::Color32::BLACK)
                                        .strong(),
                                )
                                .extend(),
                            );
                        });
                });
        }
        if dev_remote() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        let first = with(|s| s.host.as_ref().and_then(|h| h.pending().into_iter().next()));
        let Some(pend) = first else {
            if with(|s| s.host.as_ref().is_some_and(|h| h.is_busy())) {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            return;
        };
        let mut perm = with(|s| *s.permission.get_or_insert(pend.permission));
        let mut decision: Option<bool> = None;
        egui::Window::new(RichText::new("Remote person wants to join").size(17.0).strong())
            .id(egui::Id::new("keymate-remote-approval"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .fixed_size(egui::vec2(460.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(p.surface).inner_margin(egui::Margin::same(22)))
            .show(ctx, |ui| {
                ui.label(RichText::new(format!("\"{}\"", pend.name)).size(16.0).color(p.text));
                ui.label(theme::muted(p, format!("From {} with your invite code", pend.addr)));
                ui.add_space(8.0);
                ui.label(RichText::new("If you approve, they see this screen. With pointer or full access they also get their own coloured pointer (and keyboard) here. You can change their access or remove them at any time, and Ctrl+Alt+F11 disconnects everyone.").color(p.text));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label("Access");
                    theme::combo(ui, "remote-approve-perm", 220.0, &mut perm, &perm_options());
                });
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
            s.permission = Some(perm);
            if let (Some(ok), Some(h)) = (decision, s.host.as_ref()) {
                if ok {
                    h.approve(pend.id, perm);
                } else {
                    h.deny(pend.id);
                }
                s.permission = None;
            }
        });
        ctx.request_repaint_after(Duration::from_millis(300));
    }

    /// "Remote people" card on the Collaboration page.
    pub fn section(ui: &mut egui::Ui, p: &Palette, sharing: bool) {
        if !crate::seats::allowed() {
            return;
        }
        ui.add_space(16.0);
        theme::section(
            ui,
            p,
            "Remote people",
            Some("Invite someone over your network, Internet/VPN, or a self-hosted relay. They connect from Remote Desktop in KeyMate."),
        );
        theme::card(ui, p, |ui| {
            with(|s| {
                ui.add_enabled_ui(s.host.is_none(), |ui| {
                    ui.checkbox(&mut s.internet, "Accept direct Internet/VPN connections");
                    ui.horizontal(|ui| {
                        ui.label("Optional relay server");
                        ui.add(
                            egui::TextEdit::singleline(&mut s.relay_endpoint)
                                .hint_text("relay.example.com:47412"),
                        );
                    });
                });
                if s.host.is_some() && ui.button("Stop remote hosting").clicked() {
                    s.host = None;
                    s.relay_address = None;
                }
                if let Some(address) = &s.relay_address {
                    ui.label("Relay invite address");
                    ui.code(address);
                }
                if let Some(status) = s.host.as_ref().and_then(|h| h.relay_status()) {
                    ui.small(status);
                }
            });
            let mut new_invite: Option<Permission> = None;
            let mut cancel = false;
            let mut actions: Vec<(u64, Option<Permission>)> = Vec::new();
            let (invite, sessions, port, error, log) = with(|s| {
                let (inv, ses, port) = match &s.host {
                    Some(h) => (h.current_invite(), h.sessions(), Some(h.port())),
                    None => (None, Vec::new(), None),
                };
                (
                    inv,
                    ses,
                    port,
                    s.error.clone(),
                    s.log.iter().rev().take(6).cloned().collect::<Vec<_>>(),
                )
            });
            if !sharing {
                theme::banner(ui, p, p.muted, crate::theme::icon::INFO, "Sharing is off: remote people can watch, but their pointer and keys only work while sharing runs.");
                ui.add_space(6.0);
            }
            match &invite {
                Some(inv) => {
                    let ip = keymate_remote::host::primary_lan_ip()
                        .map(|a| a.to_string())
                        .unwrap_or_else(|| {
                            format!("{}'s address", crate::platform_text::computer())
                        });
                    ui.label(theme::muted(
                        p,
                        "Give the other person this address and code:",
                    ));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            theme::semibold(format!("{}:{}", ip, port.unwrap_or(0)), 18.0)
                                .color(p.text),
                        );
                        ui.add_space(16.0);
                        let code = format!("{} {}", &inv.code[..3], &inv.code[3..]);
                        ui.label(theme::semibold(code, 22.0).color(p.accent));
                    });
                    ui.label(theme::muted(
                        p,
                        format!(
                            "{} · works once · expires in {} min{}",
                            inv.permission.label(),
                            inv.expires_in.as_secs().div_ceil(60),
                            if inv.failed_attempts > 0 {
                                format!(" · {} wrong code(s)", inv.failed_attempts)
                            } else {
                                String::new()
                            }
                        ),
                    ));
                    ui.add_space(6.0);
                    if theme::button(ui, p, Kind::Secondary, "Cancel invite", true).clicked() {
                        cancel = true;
                    }
                }
                None => {
                    ui.horizontal(|ui| {
                        let mut perm = with(|s| *s.permission.get_or_insert(Permission::FullInput));
                        if theme::combo(ui, "remote-invite-perm", 200.0, &mut perm, &perm_options())
                        {
                            with(|s| s.permission = Some(perm));
                        }
                        if theme::button(ui, p, Kind::Primary, "Invite remote person", true)
                            .clicked()
                        {
                            new_invite = Some(perm);
                        }
                    });
                    ui.label(theme::muted(p, "The code works once. You approve the person before they see anything. Direct Internet access requires a reachable address and firewall/router configuration; a relay uses outbound connections."));
                }
            }
            if !error.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(&error).color(p.danger));
            }
            if !sessions.is_empty() {
                ui.add_space(10.0);
                ui.separator();
                for s in &sessions {
                    ui.horizontal(|ui| {
                        theme::dot(
                            ui,
                            theme::color_from_hex(s.color.as_deref().unwrap_or("#8A8A8A")),
                            6.0,
                        );
                        ui.label(
                            RichText::new(format!("Remote: {}", s.name))
                                .color(p.text)
                                .strong(),
                        );
                        ui.label(theme::muted(
                            p,
                            format!(
                                "{} · {:.0} fps{}",
                                s.addr,
                                s.fps,
                                s.latency_ms
                                    .map(|l| format!(" · {l} ms"))
                                    .unwrap_or_default()
                            ),
                        ));
                        let mut perm = s.permission;
                        if theme::combo(
                            ui,
                            ("remote-perm", s.id),
                            170.0,
                            &mut perm,
                            &perm_options(),
                        ) {
                            actions.push((s.id, Some(perm)));
                        }
                        if theme::button(ui, p, Kind::Danger, "Remove", true).clicked() {
                            actions.push((s.id, None));
                        }
                    });
                    if let Some(e) = &s.seat_error {
                        ui.label(
                            RichText::new(format!("Pointer not available: {e}")).color(p.warning),
                        );
                    }
                }
            }
            if !log.is_empty() {
                ui.add_space(8.0);
                for l in &log {
                    ui.label(theme::muted(p, l));
                }
            }
            with(|s| {
                if let Some(perm) = new_invite {
                    if let Some(h) = ensure_host(s) {
                        let _ = h.invite(perm);
                    }
                }
                if let Some(h) = &s.host {
                    if cancel {
                        h.cancel_invite();
                    }
                    for (id, a) in &actions {
                        match a {
                            Some(perm) => h.set_permission(*id, *perm),
                            None => h.kick(*id, "Removed by the host"),
                        }
                    }
                }
            });
        });
    }
}

#[cfg(all(feature = "router", feature = "sdk"))]
pub use imp::*;

#[cfg(not(all(feature = "router", feature = "sdk")))]
mod stub {
    pub fn stop_all(_r: &str) {}
    pub fn shutdown() {}
    pub fn approval_window(_c: &eframe::egui::Context, _p: &crate::theme::Palette) {}
    pub fn section(_u: &mut eframe::egui::Ui, _p: &crate::theme::Palette, _s: bool) {}
}

#[cfg(not(all(feature = "router", feature = "sdk")))]
pub use stub::*;
