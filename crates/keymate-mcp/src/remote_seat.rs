//! `--remote <host:port> --code <code>`: the same agent tools, driving a KeyMate on another computer
//! through KeyMate remote (encrypted, paired with the host's code, approved by the person there).
//! Coordinates are pixels of the streamed screen; screenshots come from the live stream.

use crate::Seat;
use keymate_ipc::seat::{SeatButton, SeatRect, SeatStatus, SeatWindow};
use keymate_remote::client::{self, ClientEvent, InputSender};
use keymate_remote::proto::{Button, Input, Permission};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Shared {
    frame: Option<(usize, usize, Arc<Vec<u8>>)>,
    welcome: Option<String>,
    permission: Option<Permission>,
    closed: Option<String>,
    waiting: bool,
}

pub struct RemoteSeat {
    addr: String,
    code: String,
    name: String,
    input: Option<InputSender>,
    shared: Arc<Mutex<Shared>>,
    x: i32,
    y: i32,
}

impl RemoteSeat {
    pub fn new(addr: String, code: String, name: String) -> Self {
        RemoteSeat {
            addr,
            code,
            name,
            input: None,
            shared: Arc::default(),
            x: 0,
            y: 0,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Connects (first call, or after the session ended) and waits for the host person to accept.
    fn session(&mut self) -> Result<InputSender, String> {
        if let Some(i) = &self.input {
            if self.lock().closed.is_none() {
                return Ok(i.clone());
            }
            self.input = None;
        }
        eprintln!(
            "keymate-mcp: connecting to {} as \"{}\"",
            self.addr, self.name
        );
        let conn = client::connect(&self.addr, &self.code, &self.name, Duration::from_secs(10))
            .map_err(|e| format!("could not connect to {}: {e}", self.addr))?;
        *self.lock() = Shared::default();
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            for ev in conn.events {
                let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
                match ev {
                    ClientEvent::Waiting => s.waiting = true,
                    ClientEvent::Welcome {
                        host, permission, ..
                    } => {
                        s.welcome = Some(host);
                        s.permission = Some(permission);
                    }
                    ClientEvent::Permission(p) => s.permission = Some(p),
                    ClientEvent::Frame {
                        width,
                        height,
                        image,
                        ..
                    } => s.frame = Some((width, height, Arc::new(image.as_raw().to_vec()))),
                    ClientEvent::Latency(_)
                    | ClientEvent::Negotiated(_)
                    | ClientEvent::Video { .. } => {}
                    ClientEvent::Closed(r) => {
                        eprintln!("keymate-mcp: session closed: {r}");
                        s.closed = Some(r);
                        return;
                    }
                }
            }
            let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
            if s.closed.is_none() {
                eprintln!("keymate-mcp: connection lost");
                s.closed = Some("connection lost".into());
            }
        });
        let start = Instant::now();
        let mut said = false;
        loop {
            {
                let s = self.lock();
                if let Some(r) = &s.closed {
                    return Err(format!("the host ended the session: {r}"));
                }
                if s.welcome.is_some() && s.frame.is_some() {
                    eprintln!(
                        "keymate-mcp: accepted by {}",
                        s.welcome.as_deref().unwrap_or("host")
                    );
                    break;
                }
                if s.waiting && !said {
                    eprintln!(
                        "keymate-mcp: waiting for the person at {} to accept",
                        self.addr
                    );
                    said = true;
                }
            }
            if start.elapsed() > Duration::from_secs(150) {
                conn.input.disconnect();
                return Err("the person at the other computer did not accept in time".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.input = Some(conn.input.clone());
        Ok(conn.input)
    }

    fn send(&mut self, i: Input) -> Result<(), String> {
        let tx = self.session()?;
        if let Some(p) = self.lock().permission {
            if p == Permission::ViewOnly {
                return Err("the host only lets you watch (view only) right now".into());
            }
        }
        tx.send(i).map_err(|e| {
            self.input = None;
            format!("the session ended ({e}); the next call reconnects")
        })
    }

    fn size(&mut self) -> Result<(usize, usize), String> {
        self.session()?;
        self.lock()
            .frame
            .as_ref()
            .map(|f| (f.0, f.1))
            .ok_or_else(|| "no picture from the host yet".into())
    }
}

fn btn(b: SeatButton) -> Button {
    match b {
        SeatButton::Left => Button::Left,
        SeatButton::Right => Button::Right,
        SeatButton::Middle => Button::Middle,
    }
}

impl Seat for RemoteSeat {
    fn move_to(&mut self, x: i32, y: i32) -> Result<(), String> {
        let (w, h) = self.size()?;
        let x = x.clamp(0, w as i32 - 1);
        let y = y.clamp(0, h as i32 - 1);
        self.send(Input::Move {
            x: (x as f32 + 0.5) / w as f32,
            y: (y as f32 + 0.5) / h as f32,
        })?;
        self.x = x;
        self.y = y;
        Ok(())
    }
    fn button(&mut self, b: SeatButton, down: bool) -> Result<(), String> {
        self.send(Input::Button {
            button: btn(b),
            down,
        })
    }
    fn click(&mut self, b: SeatButton, count: u32) -> Result<(), String> {
        for _ in 0..count.max(1) {
            self.button(b, true)?;
            std::thread::sleep(Duration::from_millis(30));
            self.button(b, false)?;
            std::thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }
    fn wheel(&mut self, delta: i32, horizontal: bool) -> Result<(), String> {
        self.send(Input::Wheel { delta, horizontal })
    }
    fn key(&mut self, vk: u16, down: bool) -> Result<(), String> {
        self.send(Input::Key { vk, down })
    }
    fn type_text(&mut self, text: &str) -> Result<(), String> {
        self.send(Input::Text {
            text: text.to_string(),
        })
    }
    fn list_windows(&mut self) -> Result<Vec<SeatWindow>, String> {
        Err("list_windows is not available over KeyMate remote; take a screenshot and click the window instead".into())
    }
    fn claim(&mut self, _hwnd: i64) -> Result<(), String> {
        Err("claim_window is not available over KeyMate remote; click inside the window to type into it".into())
    }
    fn screenshot(
        &mut self,
        rect: Option<SeatRect>,
        max_width: Option<u32>,
    ) -> Result<(Vec<u8>, SeatRect, u32, u32), String> {
        self.session()?;
        // let a fresh frame arrive after the last input
        std::thread::sleep(Duration::from_millis(250));
        let (fw, fh, px) = self
            .lock()
            .frame
            .clone()
            .ok_or("no picture from the host yet")?;
        let r = rect.unwrap_or(SeatRect {
            x: 0,
            y: 0,
            width: fw as i32,
            height: fh as i32,
        });
        let x0 = r.x.clamp(0, fw as i32 - 1) as usize;
        let y0 = r.y.clamp(0, fh as i32 - 1) as usize;
        let cw = (r.width.max(1) as usize).min(fw - x0);
        let ch = (r.height.max(1) as usize).min(fh - y0);
        let ow = (max_width.unwrap_or(cw as u32) as usize).clamp(1, cw);
        let oh = (ch * ow / cw).max(1);
        let mut out = vec![0u8; ow * oh * 4];
        for oy in 0..oh {
            let sy = y0 + oy * ch / oh;
            for ox in 0..ow {
                let sx = x0 + ox * cw / ow;
                let s = (sy * fw + sx) * 4;
                let d = (oy * ow + ox) * 4;
                out[d..d + 4].copy_from_slice(&px[s..s + 4]);
            }
        }
        let mut jpg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpg, 85)
            .encode(&out, ow as u16, oh as u16, jpeg_encoder::ColorType::Rgba)
            .map_err(|e| format!("jpeg: {e}"))?;
        let used = SeatRect {
            x: x0 as i32,
            y: y0 as i32,
            width: cw as i32,
            height: ch as i32,
        };
        Ok((jpg, used, ow as u32, oh as u32))
    }
    fn status(&mut self) -> Result<SeatStatus, String> {
        let (w, h) = self.size()?;
        let s = self.lock();
        Ok(SeatStatus {
            x: self.x,
            y: self.y,
            keyboard_target: 0,
            target_title: format!(
                "remote: {} ({:?})",
                s.welcome.as_deref().unwrap_or("host"),
                s.permission.unwrap_or(Permission::ViewOnly)
            ),
            sharing: true,
            paused: false,
            screen: SeatRect {
                x: 0,
                y: 0,
                width: w as i32,
                height: h as i32,
            },
        })
    }
    fn pause_ms(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

impl Drop for RemoteSeat {
    fn drop(&mut self) {
        if let Some(i) = self.input.take() {
            i.disconnect();
        }
    }
}
