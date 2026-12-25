//! KeyMate.Remote.exe — join someone's KeyMate desktop from another computer on the same network.
//!
//! Usage: `KeyMate.Remote.exe [--connect <host[:port]>] [--code <123456>] [--name <your name>]`

#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, Key, PointerButton, RichText, Sense, TextureHandle, TextureOptions,
};
use keymate_remote::client::{self, ClientEvent, Connection};
use keymate_remote::proto::{vk, Button, Input, Permission};

fn main() -> eframe::Result<()> {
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
}

struct Viewer {
    addr: String,
    code: String,
    name: String,
    state: State,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Saved {
    addr: String,
    name: String,
}

fn saved_path() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| {
        std::path::PathBuf::from(d)
            .join("KeyMate")
            .join("remote-viewer.json")
    })
}

impl Viewer {
    fn load() -> Viewer {
        let s: Saved = saved_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Viewer {
            addr: s.addr,
            code: String::new(),
            name: if s.name.is_empty() {
                std::env::var("USERNAME").unwrap_or_default()
            } else {
                s.name
            },
            state: State::Form { error: None },
        }
    }

    fn save(&self) {
        if let Some(p) = saved_path() {
            let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
            let s = Saved {
                addr: self.addr.clone(),
                name: self.name.clone(),
            };
            if let Ok(b) = serde_json::to_vec_pretty(&s) {
                let _ = std::fs::write(p, b);
            }
        }
    }

    fn start_connect(&mut self) {
        self.save();
        let (tx, rx) = mpsc::channel();
        let (addr, code, name) = (self.addr.clone(), self.code.clone(), self.name.clone());
        std::thread::spawn(move || {
            let r = client::connect(&addr, &code, &name, Duration::from_secs(5))
                .map_err(|e| e.to_string());
            let _ = tx.send(r);
        });
        self.code.clear(); // single-use; never kept
        self.state = State::Connecting(rx);
    }
}

impl eframe::App for Viewer {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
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
                            ui.add(egui::TextEdit::singleline(&mut self.addr).hint_text("192.168.1.20:47411").desired_width(240.0));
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
                        ui.small("The connection is end-to-end encrypted and works on the local network only.");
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
                if let Some(reason) = live_ui(ctx, live) {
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

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let State::Live(l) = &self.state {
            release_all(l);
            l.conn.input.disconnect();
        }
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
    // events from the host
    while let Ok(ev) = l.conn.events.try_recv() {
        match ev {
            ClientEvent::Waiting => {}
            ClientEvent::Welcome {
                host,
                permission,
                color,
            } => {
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
    if l.frames.0.elapsed() >= Duration::from_secs(1) {
        let s = l.frames.0.elapsed().as_secs_f32();
        l.frames = (Instant::now(), 0, l.frames.1 as f32 / s);
        l.kbps = (Instant::now(), 0, l.kbps.1 as f32 * 8.0 / 1000.0 / s);
    }
    let mut leave = false;
    egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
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
            if l.permission.allows_pointer() {
                pointer_input(ui, l, rect, resp.hovered());
            }
            if l.permission.allows_keyboard() && ctx.input(|i| i.viewport().focused.unwrap_or(true))
            {
                keyboard_input(ctx, l);
            }
        });
    ctx.request_repaint_after(Duration::from_millis(15));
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

/// Windows virtual-key code for an egui key; `text` = the key normally produces a character (sent as
/// text instead unless Ctrl/Alt is held).
fn vk_of(key: Key) -> Option<(u16, bool)> {
    use Key::*;
    let k = key as u32;
    Some(match key {
        A | B | C | D | E | F | G | H | I | J | K | L | M | N | O | P | Q | R | S | T | U | V
        | W | X | Y | Z => (0x41 + (k - A as u32) as u16, true),
        Num0 | Num1 | Num2 | Num3 | Num4 | Num5 | Num6 | Num7 | Num8 | Num9 => {
            (0x30 + (k - Num0 as u32) as u16, true)
        }
        F1 | F2 | F3 | F4 | F5 | F6 | F7 | F8 | F9 | F10 | F11 | F12 => {
            (0x70 + (k - F1 as u32) as u16, false)
        }
        Space => (0x20, true),
        Enter => (0x0D, false),
        Tab => (0x09, false),
        Backspace => (0x08, false),
        Escape => (0x1B, false),
        Insert => (0x2D, false),
        Delete => (vk::DELETE, false),
        Home => (0x24, false),
        End => (0x23, false),
        PageUp => (0x21, false),
        PageDown => (0x22, false),
        ArrowLeft => (0x25, false),
        ArrowUp => (0x26, false),
        ArrowRight => (0x27, false),
        ArrowDown => (0x28, false),
        Minus => (0xBD, true),
        Equals | Plus => (0xBB, true),
        Comma => (0xBC, true),
        Period => (0xBE, true),
        Semicolon | Colon => (0xBA, true),
        Slash | Questionmark => (0xBF, true),
        Backslash | Pipe => (0xDC, true),
        OpenBracket => (0xDB, true),
        CloseBracket => (0xDD, true),
        Backtick => (0xC0, true),
        Quote => (0xDE, true),
        _ => return None,
    })
}

fn keyboard_input(ctx: &egui::Context, l: &mut Live) {
    let events = ctx.input(|i| i.events.clone());
    let send = |i: Input| {
        let _ = l.conn.input.send(i);
    };
    let chord = |mods: egui::Modifiers, vkc: u16| {
        let ms: Vec<u16> = [
            (mods.ctrl, vk::CONTROL),
            (mods.alt, vk::MENU),
            (mods.shift, vk::SHIFT),
        ]
        .into_iter()
        .filter_map(|(on, v)| on.then_some(v))
        .collect();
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
    for ev in events {
        match ev {
            egui::Event::Text(t) => send(Input::Text { text: t }),
            egui::Event::Paste(t) => send(Input::Text { text: t }),
            egui::Event::Copy => chord(egui::Modifiers::CTRL, 0x43),
            egui::Event::Cut => chord(egui::Modifiers::CTRL, 0x58),
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                let Some((code, text)) = vk_of(key) else {
                    continue;
                };
                let shortcut = modifiers.ctrl || modifiers.alt || modifiers.command;
                if text && !shortcut {
                    continue; // arrives as Event::Text
                }
                let mut m = modifiers;
                m.ctrl |= m.command;
                chord(m, code);
            }
            _ => {}
        }
    }
}
