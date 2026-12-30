//! Remote-desktop viewer shown on KeyMate's Remote Desktop page.
//!
//! `KeyMate.exe --connect <host[:port]> [--code <123456>] [--name <your name>]` opens that page and connects
//! (see [`Viewer::prefill`]). There is no separate viewer program.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::client::{self, ClientEvent, Connection};
use crate::keys::{self, Mods, Os};
use crate::proto::{Button, Input, Permission};
use eframe::egui::{
    self, Color32, Key, PointerButton, RichText, Sense, TextureHandle, TextureOptions,
};

impl Viewer {
    /// Fills the connect form (from `KeyMate.exe --connect ... --code ... --name ...`) and, when `addr` is set and
    /// the code is complete, connects straight away.
    pub fn prefill(
        &mut self,
        ctx: &egui::Context,
        addr: Option<String>,
        code: Option<String>,
        name: Option<String>,
    ) {
        let auto = addr.is_some();
        if let Some(a) = addr {
            self.addr = a;
        }
        if let Some(n) = name.filter(|n| !n.trim().is_empty()) {
            self.name = n;
        }
        if let Some(c) = code {
            self.code = c;
        }
        if auto && self.code.len() >= 6 && !matches!(self.state, State::Live(_)) {
            self.start_connect(ctx);
        }
    }
}

enum State {
    Form { error: Option<String> },
    Connecting(Receiver<Result<Connection, String>>),
    Live(Box<Live>),
}

struct Live {
    conn: Connection,
    /// Decoder for H.264 video, created with the first video record.
    h264: Option<crate::decode::H264Pipeline>,
    wake: client::Wake,
    host: Option<String>,
    permission: Permission,
    color: Option<String>,
    texture: Option<TextureHandle>,
    /// NV12 pictures drawn by a shader; `nv12_shown` says the newest picture is one of those.
    surface: crate::nv12_gl::Nv12Surface,
    nv12_shown: bool,
    frame_size: [usize; 2],
    latency: Option<u32>,
    /// (window start, count in window, rate of the last full window): pictures decoded, pictures shown, bytes.
    decoded: (Instant, u32, f32),
    shown: (Instant, u32, f32),
    kbps: (Instant, usize, f32),
    /// Protocol version negotiated with the host (0 until known).
    host_version: u32,
    /// Last view size sent to the host, in physical pixels, and when.
    view_sent: Option<([u16; 2], Instant)>,
    /// A picture arrived that has not been painted yet.
    fresh: bool,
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

    fn start_connect(&mut self, ctx: &egui::Context) {
        self.save();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        let (addr, code, name) = (self.addr.clone(), self.code.clone(), self.name.clone());
        std::thread::spawn(move || {
            let wake: client::Wake = {
                let ctx = ctx.clone();
                std::sync::Arc::new(move || ctx.request_repaint())
            };
            let mut opts = client::ConnectOptions {
                wake,
                ..client::ConnectOptions::default()
            };
            if crate::decode::h264_available() {
                opts.codecs.insert(0, "h264".into());
            }
            let r = client::connect_with(&addr, &code, &name, Duration::from_secs(5), opts)
                .map_err(|e| e.to_string());
            ctx.request_repaint();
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
                            self.start_connect(ctx);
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
                            h264: None,
                            wake: {
                                let ctx = ctx.clone();
                                std::sync::Arc::new(move || ctx.request_repaint())
                            },
                            host: None,
                            permission: Permission::ViewOnly,
                            color: None,
                            texture: None,
                            surface: Default::default(),
                            nv12_shown: false,
                            frame_size: [0, 0],
                            latency: None,
                            decoded: (Instant::now(), 0, 0.0),
                            shown: (Instant::now(), 0, 0.0),
                            kbps: (Instant::now(), 0, 0.0),
                            host_version: 0,
                            view_sent: None,
                            fresh: false,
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
    if l.decoded.0.elapsed() >= Duration::from_secs(1) {
        let s = l.decoded.0.elapsed().as_secs_f32();
        l.decoded = (Instant::now(), 0, l.decoded.1 as f32 / s);
        l.shown = (Instant::now(), 0, l.shown.1 as f32 / s);
        l.kbps = (Instant::now(), 0, l.kbps.1 as f32 * 8.0 / 1000.0 / s);
        if std::env::var_os("KEYMATE_REMOTE_STATS").is_some() {
            eprintln!(
                "viewer: {:.1} fps shown, {:.1} decoded, {:.0} kbit/s, picture {}x{}, h264 {}, host v{}, view {:?}",
                l.shown.2, l.decoded.2, l.kbps.2, l.frame_size[0], l.frame_size[1], l.h264.is_some(), l.host_version, l.view_sent.map(|v| v.0)
            );
        }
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
            ui.label(format!(
                "{:.0} fps shown · {:.0} decoded · {:.0} kbit/s",
                l.shown.2, l.decoded.2, l.kbps.2
            ));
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
            if !l.nv12_shown && l.texture.is_none() {
                ui.centered_and_justified(|ui| {
                    ui.label(if l.host.is_some() {
                        "Waiting for the first picture…"
                    } else {
                        "Waiting for the host to accept…"
                    })
                });
                return;
            }
            let [fw, fh] = l.frame_size;
            let scale = (avail.width() / fw as f32).min(avail.height() / fh as f32);
            let size = egui::vec2(fw as f32 * scale, fh as f32 * scale);
            let rect = egui::Rect::from_center_size(avail.center(), size);
            let resp = ui.allocate_rect(rect, Sense::click_and_drag());
            if l.nv12_shown {
                let surface = l.surface.clone();
                ui.painter().add(egui::PaintCallback {
                    rect,
                    callback: std::sync::Arc::new(eframe::egui_glow::CallbackFn::new(
                        move |_, painter| surface.paint(painter.gl()),
                    )),
                });
            } else if let Some(tex) = &l.texture {
                ui.painter().image(
                    tex.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            if std::mem::take(&mut l.fresh) {
                l.shown.1 += 1;
            }
            send_view_size(ctx, l, rect);
            if ctx.input(|i| i.pointer.any_pressed()) {
                l.keyboard_active = resp.hovered();
                if l.keyboard_active {
                    resp.request_focus();
                }
            }
            if l.permission.allows_pointer() {
                pointer_input(ui, l, rect, resp.hovered());
                // The person's own pointer is replaced by the remote one while it is over the picture.
                let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
                let over = resp.hovered() || (!l.buttons_down.is_empty() && focused);
                if focused && over {
                    ctx.set_cursor_icon(egui::CursorIcon::None);
                    if l.host_version >= crate::VIEW_SIZE_VERSION {
                        if let Some(p) = ctx.input(|i| i.pointer.latest_pos()) {
                            if rect.contains(p) {
                                predicted_pointer(ui.painter(), p, l.color.as_deref());
                            }
                        }
                    }
                }
            }
            if l.permission.allows_keyboard()
                && l.keyboard_active
                && ctx.input(|i| i.viewport().focused.unwrap_or(true))
            {
                keyboard_input(ctx, l);
            }
        });
    // Pictures wake the UI themselves; this only refreshes the numbers in the status bar.
    ctx.request_repaint_after(Duration::from_millis(250));
    None
}

/// Tells hosts that understand it the size (physical pixels) the picture is shown at, so they can scale
/// before encoding. Only when it changed noticeably, at most four times a second.
fn send_view_size(ctx: &egui::Context, l: &mut Live, rect: egui::Rect) {
    if l.host_version < crate::VIEW_SIZE_VERSION {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let size = [
        (rect.width() * ppp).round().clamp(1.0, 65535.0) as u16,
        (rect.height() * ppp).round().clamp(1.0, 65535.0) as u16,
    ];
    let due = match l.view_sent {
        None => true,
        Some((old, at)) => {
            at.elapsed() >= Duration::from_millis(250)
                && (old[0].abs_diff(size[0]) >= 8 || old[1].abs_diff(size[1]) >= 8)
        }
    };
    if due && l.conn.input.send_view_size(size[0], size[1]).is_ok() {
        l.view_sent = Some((size, Instant::now()));
    }
}

/// An arrow in the person's seat colour at the local pointer position, drawn the moment the pointer moves
/// (the host's own picture of it arrives a round trip later).
fn predicted_pointer(painter: &egui::Painter, at: egui::Pos2, color: Option<&str>) {
    let fill = color
        .map(hex)
        .unwrap_or(Color32::from_rgb(0x16, 0x8B, 0xFF));
    let pts: Vec<egui::Pos2> = [
        (0.0, 0.0),
        (0.0, 17.0),
        (4.2, 13.2),
        (7.0, 19.5),
        (9.6, 18.4),
        (6.9, 12.3),
        (12.3, 12.3),
    ]
    .iter()
    .map(|(x, y)| at + egui::vec2(*x, *y))
    .collect();
    painter.add(egui::Shape::convex_polygon(
        pts,
        fill,
        egui::Stroke::new(1.5, Color32::WHITE),
    ));
}

fn poll_events(ctx: &egui::Context, l: &mut Live) -> Option<String> {
    let mut latest: Option<egui::ColorImage> = None;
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
            ClientEvent::Negotiated(v) => l.host_version = v,
            ClientEvent::Permission(p) => l.permission = p,
            ClientEvent::Video {
                capture_ms,
                keyframe,
                data,
                ..
            } => {
                let p = l.h264.get_or_insert_with(|| {
                    let input = l.conn.input.clone();
                    crate::decode::H264Pipeline::new(
                        l.wake.clone(),
                        std::sync::Arc::new(move || {
                            let _ = input.request_keyframe();
                        }),
                        std::env::var_os("KEYMATE_REMOTE_CPU_CONVERT").is_none(),
                    )
                });
                p.push(data, keyframe, capture_ms);
            }
            ClientEvent::Frame { image, bytes, .. } => {
                // latest picture wins: older ones queued behind it are never uploaded
                latest = Some(image);
                l.decoded.1 += 1;
                l.kbps.1 += bytes;
            }
            ClientEvent::Latency(ms) => l.latency = Some(ms),
            ClientEvent::Closed(reason) => return Some(format!("Disconnected: {reason}")),
        }
    }
    if let Some(d) = l.h264.as_ref().and_then(|p| p.take()) {
        l.decoded.1 += 1;
        l.kbps.1 += d.bytes;
        match d.pixels {
            crate::decode::Pixels::Image(img) => {
                latest = Some(img);
                l.nv12_shown = false;
            }
            crate::decode::Pixels::Nv12(n) if l.surface.broken() => {
                latest = Some(egui::ColorImage::from_rgba_premultiplied(
                    [n.width, n.height],
                    &n.to_rgba(),
                ));
                l.nv12_shown = false;
            }
            crate::decode::Pixels::Nv12(n) => {
                l.frame_size = [n.width, n.height];
                l.surface.set(n);
                l.nv12_shown = true;
                l.fresh = true;
                latest = None;
            }
        }
    }
    if let Some(img) = latest {
        l.frame_size = img.size;
        match &mut l.texture {
            Some(t) => t.set(img, TextureOptions::LINEAR),
            None => l.texture = Some(ctx.load_texture("remote", img, TextureOptions::LINEAR)),
        }
        l.fresh = true;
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
