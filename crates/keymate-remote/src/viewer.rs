//! Shared remote-desktop viewer used inside KeyMate and by the optional standalone viewer.
//!
//! Usage: `KeyMate.Remote.exe [--connect <host[:port]>] [--code <123456>] [--name <your name>]`

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::client::{self, ClientEvent, Connection};
use crate::keys::{self, Mods, Os};
use crate::proto::{Button, Input, Permission};
use eframe::egui::{
    self, Color32, Key, PointerButton, RichText, Sense, TextureHandle, TextureOptions,
};

pub fn run_standalone() -> eframe::Result<()> {
    let mut app = Viewer::load();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    let mut auto = false;
    while i < args.len() {
        let v = args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--connect" => {
                app.addr = v;
                auto = true;
                i += 1;
            }
            "--code" => {
                app.code = v;
                i += 1;
            }
            "--name" => {
                app.name = v;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    if auto && app.code.len() >= 6 {
        app.start_connect();
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("KeyMate Remote")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([480.0, 320.0]),
        ..Default::default()
    };
    eframe::run_native("KeyMate Remote", options, Box::new(|_cc| Ok(Box::new(app))))
}

enum State {
    Form { error: Option<String> },
    Connecting(Receiver<Result<Connection, String>>),
    Live(Box<Live>),
}

struct Live {
    conn: Connection,
    host: Option<String>,
    permission: Permission,
    color: Option<String>,
    texture: Option<TextureHandle>,
    frame_size: [usize; 2],
    latency: Option<u32>,
    frames: (Instant, u32, f32),
    kbps: (Instant, usize, f32),
    last_move: Option<(f32, f32)>,
    buttons_down: Vec<Button>,
    keyboard_active: bool,
    /// Host OS (from the welcome); decides which modifier makes shortcuts there.
    host_os: Os,
    /// Map the viewer's shortcut key onto the host's (⌘ ↔ Ctrl).
    match_shortcuts: bool,
}

pub struct Viewer {
    addr: String,
    code: String,
    name: String,
    match_shortcuts: bool,
    state: State,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Saved {
    addr: String,
    name: String,
    match_shortcuts: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            addr: String::new(),
            name: String::new(),
            match_shortcuts: true,
        }
    }
}

/// `%LOCALAPPDATA%\KeyMate\remote-viewer.json` on Windows,
/// `~/Library/Application Support/KeyMate/remote-viewer.json` on macOS.
fn saved_path() -> Option<std::path::PathBuf> {
    let dir = if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| {
            std::path::PathBuf::from(h)
                .join("Library")
                .join("Application Support")
        })
    } else {
        std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)
    };
    dir.map(|d| d.join("KeyMate").join("remote-viewer.json"))
}

fn load_saved() -> Saved {
    saved_path()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_saved(s: &Saved) {
    if let Some(p) = saved_path() {
        let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
        if let Ok(b) = serde_json::to_vec_pretty(s) {
            let _ = std::fs::write(p, b);
        }
    }
}

impl Viewer {
    pub fn load() -> Viewer {
        let s = load_saved();
        Viewer {
            addr: s.addr,
            code: String::new(),
            name: if s.name.is_empty() {
                std::env::var("USERNAME")
                    .or_else(|_| std::env::var("USER"))
                    .unwrap_or_default()
            } else {
                s.name
            },
            match_shortcuts: s.match_shortcuts,
            state: State::Form { error: None },
        }
    }

    fn save(&self) {
        write_saved(&Saved {
            addr: self.addr.clone(),
            name: self.name.clone(),
            match_shortcuts: self.match_shortcuts,
        });
    }

    fn start_connect(&mut self) {
        self.save();
        let (tx, rx) = mpsc::channel();
        let (addr, code, name) = (self.addr.clone(), self.code.clone(), self.name.clone());
        std::thread::spawn(move || {
            let r = client::connect(&addr, &code, &name, Duration::from_secs(5))
                .map_err(|e| e.to_string());
            if let Err(mpsc::SendError(Ok(connection))) = tx.send(r) {
                connection.input.disconnect();
            }
        });
        self.code.clear(); // single-use; never kept
        self.state = State::Connecting(rx);
    }
}

impl Viewer {
    /// Draw the viewer in the space left by the main application shell.
    pub fn show(&mut self, ctx: &egui::Context) {
        let mut next: Option<State> = None;
        match &mut self.state {
            State::Form { error } => {
                let error = error.clone();
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(60.0);
                        ui.heading("Join a KeyMate desktop");
                        ui.add_space(6.0);
                        ui.label("Ask the person at the computer for the address and the 6-digit code shown under\nCollaboration → Remote people → Invite.");
                        ui.add_space(18.0);
                        egui::Grid::new("form").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
                            ui.label("Address");
                            ui.add(egui::TextEdit::singleline(&mut self.addr).hint_text("host:47411 or relay://server/room").desired_width(240.0));
                            ui.end_row();
                            ui.label("Code");
                            ui.add(egui::TextEdit::singleline(&mut self.code).hint_text("123456").desired_width(240.0));
                            ui.end_row();
                            ui.label("Your name");
                            ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(240.0));
                            ui.end_row();
                        });
                        ui.add_space(14.0);
                        let digits = self.code.chars().filter(|c| c.is_ascii_digit()).count();
                        let ready = !self.addr.trim().is_empty() && digits == 6 && !self.name.trim().is_empty();
                        if ui.add_enabled(ready, egui::Button::new("Connect").min_size([140.0, 30.0].into())).clicked()
                            || (ready && ui.input(|i| i.key_pressed(Key::Enter)))
                        {
                            self.start_connect();
                        }
                        if let Some(e) = error {
                            ui.add_space(12.0);
                            ui.colored_label(Color32::from_rgb(0xE5, 0x48, 0x4D), e);
                        }
                        ui.add_space(24.0);
                        ui.small("Connect by Internet or VPN address, or use a relay invite address. The host approves access.");
                    });
                });
            }
            State::Connecting(rx) => {
                match rx.try_recv() {
                    Ok(Ok(conn)) => {
                        next = Some(State::Live(Box::new(Live {
                            conn,
                            host: None,
                            permission: Permission::ViewOnly,
                            color: None,
                            texture: None,
                            frame_size: [0, 0],
                            latency: None,
                            frames: (Instant::now(), 0, 0.0),
                            kbps: (Instant::now(), 0, 0.0),
                            last_move: None,
                            buttons_down: Vec::new(),
                            keyboard_active: false,
                            host_os: Os::Windows,
                            match_shortcuts: self.match_shortcuts,
                        })))
                    }
                    Ok(Err(e)) => next = Some(State::Form { error: Some(e) }),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        next = Some(State::Form {
                            error: Some("connection failed".into()),
                        })
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.centered_and_justified(|ui| ui.label("Connecting…"));
                });
                ctx.request_repaint_after(Duration::from_millis(50));
            }
            State::Live(live) => {
                let before = live.match_shortcuts;
                let ended = live_ui(ctx, live);
                if live.match_shortcuts != before {
                    self.match_shortcuts = live.match_shortcuts;
                    let mut s = load_saved();
                    s.match_shortcuts = self.match_shortcuts;
                    write_saved(&s);
                }
                if let Some(reason) = ended {
                    next = Some(State::Form {
                        error: Some(reason),
                    });
                }
            }
        }
        if let Some(n) = next {
            self.state = n;
        }
    }

    /// Leaving the page releases input but keeps the session available to return to.
    pub fn background_tick(&mut self, ctx: &egui::Context) {
        if matches!(self.state, State::Connecting(_)) {
            self.disconnect();
        }
        if let State::Live(live) = &mut self.state {
            release_all(live);
            live.buttons_down.clear();
            live.keyboard_active = false;
            if let Some(reason) = poll_events(ctx, live) {
                self.state = State::Form {
                    error: Some(reason),
                };
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
    pub fn disconnect(&mut self) {
        if let State::Live(l) = &self.state {
            release_all(l);
            l.conn.input.disconnect();
        }
        self.state = State::Form { error: None };
    }
}
impl Default for Viewer {
    fn default() -> Self {
        Self::load()
    }
}
impl Drop for Viewer {
    fn drop(&mut self) {
        self.disconnect();
    }
}
impl eframe::App for Viewer {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.show(ctx);
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.disconnect();
    }
}

fn release_all(l: &Live) {
    for b in &l.buttons_down {
        let _ = l.conn.input.send(Input::Button {
            button: *b,
            down: false,
        });
    }
}

/// Draws the session; returns a reason when it ended.
fn live_ui(ctx: &egui::Context, l: &mut Live) -> Option<String> {
    if let Some(reason) = poll_events(ctx, l) {
        return Some(reason);
    }
    if !ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
        release_all(l);
        l.buttons_down.clear();
        l.keyboard_active = false;
    }
    if l.frames.0.elapsed() >= Duration::from_secs(1) {
        let s = l.frames.0.elapsed().as_secs_f32();
        l.frames = (Instant::now(), 0, l.frames.1 as f32 / s);
        l.kbps = (Instant::now(), 0, l.kbps.1 as f32 * 8.0 / 1000.0 / s);
    }
    let mut leave = false;
    egui::TopBottomPanel::bottom("remote-viewer-status").show(ctx, |ui| {
        ui.horizontal(|ui| {
            if let Some(c) = &l.color {
                let col = hex(c);
                ui.label(RichText::new("●").color(col).size(16.0));
            }
            match &l.host {
                Some(h) => ui.label(format!("Connected to {h}")),
                None => ui.label("Waiting for the host to accept…"),
            };
            ui.separator();
            ui.label(l.permission.label());
            ui.separator();
            ui.label(format!("{:.0} fps · {:.0} kbit/s", l.frames.2, l.kbps.2));
            if let Some(ms) = l.latency {
                ui.separator();
                ui.label(format!("{ms} ms"));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Disconnect").clicked() {
                    leave = true;
                }
                if l.permission.allows_keyboard() && l.host_os != Os::current() {
                    let (mine, theirs) = match Os::current() {
                        Os::MacOs => ("⌘", "Ctrl"),
                        _ => ("Ctrl", "⌘"),
                    };
                    ui.checkbox(&mut l.match_shortcuts, format!("{mine} works as {theirs}"))
                        .on_hover_text(format!(
                            "Your {mine} shortcuts (copy, paste, save …) are sent as {theirs} shortcuts, which the {} host expects. Turn off to send every key as it is.",
                            l.host_os.name()
                        ));
                }
            });
        });
    });
    if leave {
        release_all(l);
        l.conn.input.disconnect();
        return Some("You left the session".into());
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(Color32::from_gray(16)))
        .show(ctx, |ui| {
            let avail = ui.available_rect_before_wrap();
            let Some(tex) = &l.texture else {
                ui.centered_and_justified(|ui| {
                    ui.label(if l.host.is_some() {
                        "Waiting for the first picture…"
                    } else {
                        "Waiting for the host to accept…"
                    })
                });
                return;
            };
            let [fw, fh] = l.frame_size;
            let scale = (avail.width() / fw as f32).min(avail.height() / fh as f32);
            let size = egui::vec2(fw as f32 * scale, fh as f32 * scale);
            let rect = egui::Rect::from_center_size(avail.center(), size);
            let resp = ui.allocate_rect(rect, Sense::click_and_drag());
            ui.painter().image(
                tex.id(),
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            if ctx.input(|i| i.pointer.any_pressed()) {
                l.keyboard_active = resp.hovered();
                if l.keyboard_active {
                    resp.request_focus();
                }
            }
            if l.permission.allows_pointer() {
                pointer_input(ui, l, rect, resp.hovered());
            }
            if l.permission.allows_keyboard()
                && l.keyboard_active
                && ctx.input(|i| i.viewport().focused.unwrap_or(true))
            {
                keyboard_input(ctx, l);
            }
        });
    ctx.request_repaint_after(Duration::from_millis(15));
    None
}

fn poll_events(ctx: &egui::Context, l: &mut Live) -> Option<String> {
    while let Ok(ev) = l.conn.events.try_recv() {
        match ev {
            ClientEvent::Waiting => {}
            ClientEvent::Welcome {
                host,
                permission,
                color,
                os,
            } => {
                l.host_os = os;
                l.host = Some(host);
                l.permission = permission;
                l.color = color;
            }
            ClientEvent::Permission(p) => l.permission = p,
            ClientEvent::Frame {
                width,
                height,
                rgba,
                bytes,
                ..
            } => {
                let img = egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
                match &mut l.texture {
                    Some(t) => t.set(img, TextureOptions::LINEAR),
                    None => {
                        l.texture = Some(ctx.load_texture("remote", img, TextureOptions::LINEAR))
                    }
                }
                l.frame_size = [width, height];
                l.frames.1 += 1;
                l.kbps.1 += bytes;
            }
            ClientEvent::Latency(ms) => l.latency = Some(ms),
            ClientEvent::Closed(reason) => return Some(format!("Disconnected: {reason}")),
        }
    }
    None
}

fn hex(s: &str) -> Color32 {
    let s = s.trim_start_matches('#');
    let v = u32::from_str_radix(s, 16).unwrap_or(0x168BFF);
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn pointer_input(ui: &egui::Ui, l: &mut Live, rect: egui::Rect, hovered: bool) {
    let send = |l: &Live, i: Input| {
        let _ = l.conn.input.send(i);
    };
    let norm = |p: egui::Pos2| {
        (
            (p.x - rect.min.x) / rect.width(),
            (p.y - rect.min.y) / rect.height(),
        )
    };
    let events = ui.input(|i| i.events.clone());
    if hovered || !l.buttons_down.is_empty() {
        if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
            let (x, y) = norm(p);
            let (x, y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
            if l.last_move != Some((x, y)) {
                l.last_move = Some((x, y));
                send(l, Input::Move { x, y });
            }
        }
    }
    for ev in events {
        match ev {
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } => {
                let b = match button {
                    PointerButton::Primary => Button::Left,
                    PointerButton::Secondary => Button::Right,
                    PointerButton::Middle => Button::Middle,
                    _ => continue,
                };
                if pressed && rect.contains(pos) {
                    let (x, y) = norm(pos);
                    send(l, Input::Move { x, y });
                    send(
                        l,
                        Input::Button {
                            button: b,
                            down: true,
                        },
                    );
                    if !l.buttons_down.contains(&b) {
                        l.buttons_down.push(b);
                    }
                } else if !pressed && l.buttons_down.contains(&b) {
                    send(
                        l,
                        Input::Button {
                            button: b,
                            down: false,
                        },
                    );
                    l.buttons_down.retain(|x| *x != b);
                }
            }
            egui::Event::MouseWheel { unit, delta, .. } if hovered => {
                let per = match unit {
                    egui::MouseWheelUnit::Point => 120.0 / 50.0,
                    egui::MouseWheelUnit::Line => 120.0,
                    egui::MouseWheelUnit::Page => 360.0,
                };
                let (dy, dx) = (
                    (delta.y * per).round() as i32,
                    (delta.x * per).round() as i32,
                );
                if dy != 0 {
                    send(
                        l,
                        Input::Wheel {
                            delta: dy,
                            horizontal: false,
                        },
                    );
                }
                if dx != 0 {
                    send(
                        l,
                        Input::Wheel {
                            delta: -dx,
                            horizontal: true,
                        },
                    );
                }
            }
            egui::Event::PointerGone => {}
            _ => {}
        }
    }
}

fn keyboard_input(ctx: &egui::Context, l: &mut Live) {
    let events = ctx.input(|i| i.events.clone());
    let viewer = Os::current();
    let (host, matching) = (l.host_os, l.match_shortcuts);
    let send = |i: Input| {
        let _ = l.conn.input.send(i);
    };
    let chord = |mods: Mods, vkc: u16| {
        let ms = keys::modifier_vks(viewer, host, matching, mods);
        for m in &ms {
            send(Input::Key { vk: *m, down: true });
        }
        send(Input::Key {
            vk: vkc,
            down: true,
        });
        send(Input::Key {
            vk: vkc,
            down: false,
        });
        for m in ms.iter().rev() {
            send(Input::Key {
                vk: *m,
                down: false,
            });
        }
    };
    let shortcut = Mods {
        shortcut: true,
        ..Mods::default()
    };
    for ev in events {
        match ev {
            egui::Event::Text(t) => send(Input::Text { text: t }),
            egui::Event::Paste(t) => send(Input::Text { text: t }),
            egui::Event::Copy => chord(shortcut, 0x43),
            egui::Event::Cut => chord(shortcut, 0x58),
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                let Some((code, text)) = keys::vk_of(key) else {
                    continue;
                };
                let mods = Mods::from_egui(modifiers, viewer);
                // On a Mac, Option+letter types a character (arrives as Event::Text); on Windows,
                // Alt+letter is a menu shortcut.
                let is_shortcut = mods.any_shortcut() || (mods.alt && viewer != Os::MacOs);
                if text && !is_shortcut {
                    continue; // arrives as Event::Text
                }
                chord(mods, code);
            }
            _ => {}
        }
    }
}
