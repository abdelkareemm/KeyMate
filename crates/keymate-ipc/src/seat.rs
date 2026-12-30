//! External seats: AI agents and remote participants that get their own KeyMate pointer and keyboard.
//!
//! A seat connects to the per-session pipe `KeyMate.Seats.<session>` (current user only, like the SDK pipe), asks
//! to register, waits for the person at the PC to approve it, and then sends input requests. KeyMate turns each
//! request into input of a seat device (`seat-<n>`) that the router handles exactly like a physical mouse and
//! keyboard owned by the seat's person: own coloured pointer, own keyboard target, hover/drag leases, posted keys.
//!
//! Wire format: the SDK's 4-byte little-endian length prefix followed by one UTF-8 JSON object, up to
//! [`MAX_SEAT_FRAME_BYTES`]. Requests carry `"id"` (echoed) and `"op"`; replies carry `"ok"` and either result
//! fields or `"error"`. This module is platform independent; [`crate::seat_server`] / [`crate::seat_client`] are
//! the Windows ends.
use serde_json::{json, Map, Value};
use std::fmt;
use std::io::{self, Read, Write};

/// Prefix of the per-session seat pipe name.
pub const SEAT_PIPE_PREFIX: &str = "KeyMate.Seats.";
/// Largest seat frame (screenshots travel as base64 PNG).
pub const MAX_SEAT_FRAME_BYTES: usize = 48 * 1024 * 1024;
/// Longest seat name kept.
pub const MAX_SEAT_NAME: usize = 40;
/// Longest text accepted by one `type` request.
pub const MAX_TYPE_CHARS: usize = 4096;

/// Seat pipe name for a Windows session.
pub fn seat_pipe_name_for_session(session_id: u32) -> String {
    format!("{SEAT_PIPE_PREFIX}{session_id}")
}

/// What kind of participant a seat is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SeatKind {
    /// An AI agent (for example through `KeyMate.exe --mcp`).
    #[default]
    Agent,
    /// A person on another computer.
    Remote,
}

impl SeatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SeatKind::Agent => "agent",
            SeatKind::Remote => "remote",
        }
    }
    pub fn parse(s: &str) -> Option<SeatKind> {
        match s.to_ascii_lowercase().as_str() {
            "agent" => Some(SeatKind::Agent),
            "remote" => Some(SeatKind::Remote),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            SeatKind::Agent => "AI agent",
            SeatKind::Remote => "Remote participant",
        }
    }
}

/// Mouse button of a seat request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SeatButton {
    Left,
    Right,
    Middle,
}

impl SeatButton {
    pub fn as_str(self) -> &'static str {
        match self {
            SeatButton::Left => "left",
            SeatButton::Right => "right",
            SeatButton::Middle => "middle",
        }
    }
    pub fn parse(s: &str) -> Option<SeatButton> {
        match s.to_ascii_lowercase().as_str() {
            "left" => Some(SeatButton::Left),
            "right" => Some(SeatButton::Right),
            "middle" => Some(SeatButton::Middle),
            _ => None,
        }
    }
}

/// A rectangle in physical virtual-screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SeatRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// One request a seat can make.
#[derive(Debug, Clone, PartialEq)]
pub enum SeatRequest {
    /// First request of every connection; blocks until approved or denied.
    Register {
        name: String,
        kind: SeatKind,
    },
    /// Moves the seat's pointer to absolute physical virtual-screen coordinates.
    Move {
        x: i32,
        y: i32,
    },
    Button {
        button: SeatButton,
        down: bool,
    },
    /// `count` clicks (1 = click, 2 = double-click) at the current position.
    Click {
        button: SeatButton,
        count: u32,
    },
    /// Wheel notches ×120 (positive = up / right).
    Wheel {
        delta: i32,
        horizontal: bool,
    },
    /// Virtual-key press or release (delivered to the seat's keyboard target).
    Key {
        vk: u16,
        down: bool,
    },
    /// Unicode text typed into the seat's keyboard target.
    Type {
        text: String,
    },
    ListWindows,
    /// PNG of `rect` (whole virtual screen when None), scaled down to at most `max_width` pixels wide.
    Screenshot {
        rect: Option<SeatRect>,
        max_width: Option<u32>,
    },
    /// Makes `hwnd` the seat's keyboard target (and, with ownership on, claims it).
    Claim {
        hwnd: i64,
    },
    /// Accessibility-tree tools (`snapshot`, `find`, element actions); `args.op` is `snapshot` or `act`.
    Ui {
        args: Value,
    },
    /// Window and app management (`args.op` = `activate`, `minimize`, `restore`, `open_url`, `launch`).
    Window {
        args: Value,
    },
    Status,
    Unregister,
}

/// The `args.op` values a `Window` request accepts.
/// `focus` is the seat's opt-in "bring forward what I click or type into" (it waits for, and never overrides, a person).
pub const WINDOW_OPS: [&str; 6] = [
    "activate", "minimize", "restore", "open_url", "launch", "focus",
];

impl SeatRequest {
    pub fn op(&self) -> &'static str {
        match self {
            SeatRequest::Register { .. } => "register",
            SeatRequest::Move { .. } => "move",
            SeatRequest::Button { .. } => "button",
            SeatRequest::Click { .. } => "click",
            SeatRequest::Wheel { .. } => "wheel",
            SeatRequest::Key { .. } => "key",
            SeatRequest::Type { .. } => "type",
            SeatRequest::ListWindows => "list_windows",
            SeatRequest::Screenshot { .. } => "screenshot",
            SeatRequest::Claim { .. } => "claim",
            SeatRequest::Ui { .. } => "ui",
            SeatRequest::Window { .. } => "window",
            SeatRequest::Status => "status",
            SeatRequest::Unregister => "unregister",
        }
    }

    /// Whether this request produces input (counted by rate limits, refused while paused).
    pub fn is_input(&self) -> bool {
        matches!(
            self,
            SeatRequest::Move { .. }
                | SeatRequest::Button { .. }
                | SeatRequest::Click { .. }
                | SeatRequest::Wheel { .. }
                | SeatRequest::Key { .. }
                | SeatRequest::Type { .. }
                | SeatRequest::Window { .. }
        ) || matches!(self, SeatRequest::Ui { args } if args.get("op").and_then(Value::as_str) == Some("act"))
    }

    /// Action-log line: what happened, never typed content.
    pub fn log_line(&self) -> String {
        match self {
            SeatRequest::Register { name, kind } => {
                format!("register {} \"{name}\"", kind.as_str())
            }
            SeatRequest::Move { x, y } => format!("move to ({x}, {y})"),
            SeatRequest::Button { button, down } => {
                format!("{} {}", button.as_str(), if *down { "down" } else { "up" })
            }
            SeatRequest::Click { button, count } => format!("{} click ×{count}", button.as_str()),
            SeatRequest::Wheel { delta, horizontal } => {
                format!(
                    "{} wheel {delta}",
                    if *horizontal {
                        "horizontal"
                    } else {
                        "vertical"
                    }
                )
            }
            SeatRequest::Key { vk, down } => {
                format!("key 0x{vk:02X} {}", if *down { "down" } else { "up" })
            }
            SeatRequest::Type { text } => format!("typed {} chars", text.chars().count()),
            SeatRequest::ListWindows => "list windows".into(),
            SeatRequest::Screenshot { rect, .. } => match rect {
                Some(r) => format!("screenshot {}x{} at ({}, {})", r.width, r.height, r.x, r.y),
                None => "screenshot (whole desktop)".into(),
            },
            SeatRequest::Claim { hwnd } => format!("claim window 0x{hwnd:X}"),
            SeatRequest::Ui { args } => {
                let op = args.get("op").and_then(Value::as_str).unwrap_or("?");
                match args.get("action").and_then(Value::as_str) {
                    Some(a) => format!(
                        "ui {op} {a} {}",
                        args.get("ref").and_then(Value::as_str).unwrap_or("")
                    ),
                    None => format!("ui {op}"),
                }
            }
            SeatRequest::Window { args } => {
                let op = args.get("op").and_then(Value::as_str).unwrap_or("?");
                // the URL host only (never the path or query, which can carry secrets)
                match (op, args.get("url").and_then(Value::as_str)) {
                    ("open_url", Some(u)) => format!("window open_url {}", url_host(u)),
                    ("launch", _) => format!(
                        "window launch {}",
                        args.get("app").and_then(Value::as_str).unwrap_or("")
                    ),
                    ("activate" | "minimize" | "restore", _) => {
                        match args.get("hwnd").and_then(Value::as_i64) {
                            Some(h) => format!("window {op} 0x{h:X}"),
                            None => format!("window {op}"),
                        }
                    }
                    _ => format!("window {op}"),
                }
            }
            SeatRequest::Status => "status".into(),
            SeatRequest::Unregister => "unregister".into(),
        }
    }

    pub fn to_json(&self, id: u64) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(id));
        m.insert("op".into(), json!(self.op()));
        match self {
            SeatRequest::Register { name, kind } => {
                m.insert("name".into(), json!(name));
                m.insert("kind".into(), json!(kind.as_str()));
            }
            SeatRequest::Move { x, y } => {
                m.insert("x".into(), json!(x));
                m.insert("y".into(), json!(y));
            }
            SeatRequest::Button { button, down } => {
                m.insert("button".into(), json!(button.as_str()));
                m.insert("down".into(), json!(down));
            }
            SeatRequest::Click { button, count } => {
                m.insert("button".into(), json!(button.as_str()));
                m.insert("count".into(), json!(count));
            }
            SeatRequest::Wheel { delta, horizontal } => {
                m.insert("delta".into(), json!(delta));
                m.insert("horizontal".into(), json!(horizontal));
            }
            SeatRequest::Key { vk, down } => {
                m.insert("vk".into(), json!(vk));
                m.insert("down".into(), json!(down));
            }
            SeatRequest::Type { text } => {
                m.insert("text".into(), json!(text));
            }
            SeatRequest::Screenshot { rect, max_width } => {
                if let Some(r) = rect {
                    m.insert(
                        "rect".into(),
                        json!({"x": r.x, "y": r.y, "width": r.width, "height": r.height}),
                    );
                }
                if let Some(w) = max_width {
                    m.insert("max_width".into(), json!(w));
                }
            }
            SeatRequest::Claim { hwnd } => {
                m.insert("hwnd".into(), json!(hwnd));
            }
            SeatRequest::Ui { args } | SeatRequest::Window { args } => {
                m.insert("args".into(), args.clone());
            }
            SeatRequest::ListWindows | SeatRequest::Status | SeatRequest::Unregister => {}
        }
        Value::Object(m)
    }

    /// Parses a request object; returns its id (0 when missing) and the request or an error message.
    pub fn from_json(v: &Value) -> (u64, Result<SeatRequest, String>) {
        let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
        (id, Self::parse_inner(v))
    }

    fn parse_inner(v: &Value) -> Result<SeatRequest, String> {
        let op = v
            .get("op")
            .and_then(Value::as_str)
            .ok_or("missing \"op\"")?;
        let int = |k: &str| -> Result<i64, String> {
            v.get(k)
                .and_then(Value::as_i64)
                .ok_or_else(|| format!("\"{k}\" must be an integer"))
        };
        let i32_of = |k: &str| -> Result<i32, String> {
            i32::try_from(int(k)?).map_err(|_| format!("\"{k}\" is out of range"))
        };
        let boolean = |k: &str| -> Result<bool, String> {
            v.get(k)
                .and_then(Value::as_bool)
                .ok_or_else(|| format!("\"{k}\" must be true or false"))
        };
        let button = || -> Result<SeatButton, String> {
            match v.get("button") {
                None => Ok(SeatButton::Left),
                Some(b) => b
                    .as_str()
                    .and_then(SeatButton::parse)
                    .ok_or_else(|| "\"button\" must be left, right or middle".to_string()),
            }
        };
        Ok(match op {
            "register" => {
                let name = clean_seat_name(v.get("name").and_then(Value::as_str).unwrap_or(""));
                if name.is_empty() {
                    return Err("\"name\" is required".into());
                }
                let kind = v
                    .get("kind")
                    .and_then(Value::as_str)
                    .map_or(Some(SeatKind::Agent), SeatKind::parse)
                    .ok_or("\"kind\" must be agent or remote")?;
                SeatRequest::Register { name, kind }
            }
            "move" => SeatRequest::Move {
                x: i32_of("x")?,
                y: i32_of("y")?,
            },
            "button" => SeatRequest::Button {
                button: button()?,
                down: boolean("down")?,
            },
            "click" => {
                let count = v.get("count").and_then(Value::as_u64).unwrap_or(1);
                if !(1..=3).contains(&count) {
                    return Err("\"count\" must be 1, 2 or 3".into());
                }
                SeatRequest::Click {
                    button: button()?,
                    count: count as u32,
                }
            }
            "wheel" => {
                let delta = i32_of("delta")?;
                if delta == 0 || delta.abs() > 120 * 50 {
                    return Err("\"delta\" must be non-zero and at most 6000".into());
                }
                SeatRequest::Wheel {
                    delta,
                    horizontal: v
                        .get("horizontal")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                }
            }
            "key" => {
                let vk = int("vk")?;
                if !(1..=254).contains(&vk) {
                    return Err("\"vk\" must be a virtual-key code 1..254".into());
                }
                SeatRequest::Key {
                    vk: vk as u16,
                    down: boolean("down")?,
                }
            }
            "type" => {
                let text = v
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or("\"text\" must be a string")?;
                if text.chars().count() > MAX_TYPE_CHARS {
                    return Err(format!(
                        "\"text\" is longer than {MAX_TYPE_CHARS} characters"
                    ));
                }
                SeatRequest::Type {
                    text: text.to_string(),
                }
            }
            "list_windows" => SeatRequest::ListWindows,
            "screenshot" => {
                let rect = match v.get("rect") {
                    None | Some(Value::Null) => None,
                    Some(r) => {
                        let g = |k: &str| {
                            r.get(k)
                                .and_then(Value::as_i64)
                                .and_then(|n| i32::try_from(n).ok())
                                .ok_or_else(|| format!("\"rect.{k}\" must be an integer"))
                        };
                        let rect = SeatRect {
                            x: g("x")?,
                            y: g("y")?,
                            width: g("width")?,
                            height: g("height")?,
                        };
                        if rect.width <= 0 || rect.height <= 0 {
                            return Err("\"rect\" must have a positive size".into());
                        }
                        Some(rect)
                    }
                };
                let max_width = v
                    .get("max_width")
                    .and_then(Value::as_u64)
                    .map(|w| w.clamp(64, 8192) as u32);
                SeatRequest::Screenshot { rect, max_width }
            }
            "claim" => SeatRequest::Claim { hwnd: int("hwnd")? },
            "ui" => {
                let args = v.get("args").cloned().unwrap_or(Value::Null);
                match args.get("op").and_then(Value::as_str) {
                    Some("snapshot" | "act") => SeatRequest::Ui { args },
                    _ => return Err("\"args.op\" must be \"snapshot\" or \"act\"".into()),
                }
            }
            "window" => {
                let args = v.get("args").cloned().unwrap_or(Value::Null);
                match args.get("op").and_then(Value::as_str) {
                    Some(o) if WINDOW_OPS.contains(&o) => SeatRequest::Window { args },
                    _ => {
                        return Err(format!(
                            "\"args.op\" must be one of {}",
                            WINDOW_OPS.join(", ")
                        ))
                    }
                }
            }
            "status" => SeatRequest::Status,
            "unregister" => SeatRequest::Unregister,
            other => return Err(format!("unknown op \"{other}\"")),
        })
    }
}

/// The person KeyMate created for a seat.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SeatInfo {
    /// Seat number (device `seat-<n>`).
    pub seat: u8,
    pub user_id: String,
    pub name: String,
    pub kind: SeatKind,
    /// `#RRGGBB`.
    pub color: String,
}

/// A top-level window as seen by a seat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatWindow {
    pub hwnd: i64,
    pub title: String,
    pub process: String,
    pub rect: SeatRect,
    /// Person whose keyboard targets this window, if any.
    pub typing: Option<String>,
}

/// A seat's state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SeatStatus {
    pub x: i32,
    pub y: i32,
    pub keyboard_target: i64,
    pub target_title: String,
    pub sharing: bool,
    pub paused: bool,
    /// The virtual screen (all monitors).
    pub screen: SeatRect,
}

/// Successful replies.
#[derive(Debug, Clone, PartialEq)]
pub enum SeatReply {
    Done,
    Registered(SeatInfo),
    Windows(Vec<SeatWindow>),
    /// PNG bytes plus the captured rect and the image size.
    Screenshot {
        png: Vec<u8>,
        rect: SeatRect,
        width: u32,
        height: u32,
    },
    Status(SeatStatus),
    /// Result object of a `Ui` request.
    Ui(Value),
    /// Result object of a `Window` request.
    Window(Value),
}

/// Accepts only absolute http/https URLs: no `file:`, `javascript:`, `data:`, `ms-*:` or other schemes, no
/// credentials, no control characters. Returns the URL to open.
pub fn validate_url(url: &str) -> Result<String, String> {
    let u = url.trim();
    if u.is_empty() || u.len() > 2048 {
        return Err("url must be 1 to 2048 characters".into());
    }
    if u.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(
            "url must not contain spaces or control characters (percent-encode them)".into(),
        );
    }
    let lower = u.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return Err("only http:// and https:// URLs can be opened".into());
    };
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    if auth.is_empty() || auth.starts_with('.') {
        return Err("url has no host".into());
    }
    if auth.contains('@') || auth.contains('\\') {
        return Err("urls with credentials or backslashes are refused".into());
    }
    Ok(u.to_string())
}

/// App names are looked up by the backend among the windows and Start-menu apps; only plain names are accepted.
pub fn validate_app(app: &str) -> Result<String, String> {
    let a = app.trim();
    if a.is_empty() || a.len() > 120 {
        return Err("app must be 1 to 120 characters".into());
    }
    if a.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\\' | '/' | ':' | '"' | '<' | '>' | '|' | '*' | '?' | '%'
            )
    }) {
        return Err(
            "app is a name such as \"notepad\" or \"Visual Studio Code\", not a path or command line"
                .into(),
        );
    }
    Ok(a.to_string())
}

/// Host part of a URL for logging (`scheme://host`, no path, query or credentials).
pub fn url_host(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = auth.rsplit('@').next().unwrap_or("");
    format!("{scheme}://{host}")
}

fn rect_json(r: &SeatRect) -> Value {
    json!({"x": r.x, "y": r.y, "width": r.width, "height": r.height})
}

fn rect_from(v: Option<&Value>) -> SeatRect {
    let g = |k: &str| {
        v.and_then(|r| r.get(k))
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32
    };
    SeatRect {
        x: g("x"),
        y: g("y"),
        width: g("width"),
        height: g("height"),
    }
}

impl SeatReply {
    pub fn to_json(&self, id: u64) -> Value {
        let mut v = match self {
            SeatReply::Done => json!({}),
            SeatReply::Registered(s) => json!({
                "seat": s.seat, "user_id": s.user_id, "name": s.name,
                "kind": s.kind.as_str(), "color": s.color,
            }),
            SeatReply::Windows(w) => json!({
                "windows": w.iter().map(|w| json!({
                    "hwnd": w.hwnd, "title": w.title, "process": w.process,
                    "rect": rect_json(&w.rect), "typing": w.typing,
                })).collect::<Vec<_>>()
            }),
            SeatReply::Screenshot {
                png,
                rect,
                width,
                height,
            } => json!({
                "png_base64": base64_encode(png), "rect": rect_json(rect),
                "width": width, "height": height,
            }),
            SeatReply::Ui(v) | SeatReply::Window(v) => json!({ "data": v }),
            SeatReply::Status(s) => json!({
                "x": s.x, "y": s.y, "keyboard_target": s.keyboard_target,
                "target_title": s.target_title, "sharing": s.sharing, "paused": s.paused,
                "screen": rect_json(&s.screen),
            }),
        };
        if let Value::Object(m) = &mut v {
            m.insert("id".into(), json!(id));
            m.insert("ok".into(), json!(true));
        }
        v
    }

    /// Parses a reply for request `op`; `Err` carries the server's error message.
    pub fn from_json(op: &str, v: &Value) -> Result<SeatReply, String> {
        if v.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(v
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("request failed")
                .to_string());
        }
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let i = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
        Ok(match op {
            "register" => SeatReply::Registered(SeatInfo {
                seat: i("seat") as u8,
                user_id: s("user_id"),
                name: s("name"),
                kind: SeatKind::parse(&s("kind")).unwrap_or(SeatKind::Agent),
                color: s("color"),
            }),
            "list_windows" => SeatReply::Windows(
                v.get("windows")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .map(|w| SeatWindow {
                                hwnd: w.get("hwnd").and_then(Value::as_i64).unwrap_or(0),
                                title: w.get("title").and_then(Value::as_str).unwrap_or("").into(),
                                process: w
                                    .get("process")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .into(),
                                rect: rect_from(w.get("rect")),
                                typing: w.get("typing").and_then(Value::as_str).map(String::from),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            ),
            "screenshot" => SeatReply::Screenshot {
                png: base64_decode(&s("png_base64")).ok_or("bad screenshot data")?,
                rect: rect_from(v.get("rect")),
                width: i("width") as u32,
                height: i("height") as u32,
            },
            "ui" => SeatReply::Ui(v.get("data").cloned().unwrap_or(Value::Null)),
            "window" => SeatReply::Window(v.get("data").cloned().unwrap_or(Value::Null)),
            "status" => SeatReply::Status(SeatStatus {
                x: i("x") as i32,
                y: i("y") as i32,
                keyboard_target: i("keyboard_target"),
                target_title: s("target_title"),
                sharing: v.get("sharing").and_then(Value::as_bool).unwrap_or(false),
                paused: v.get("paused").and_then(Value::as_bool).unwrap_or(false),
                screen: rect_from(v.get("screen")),
            }),
            _ => SeatReply::Done,
        })
    }
}

/// Error reply object.
pub fn error_json(id: u64, error: &str) -> Value {
    json!({"id": id, "ok": false, "error": error})
}

/// Trims, removes control characters and caps a seat name.
pub fn clean_seat_name(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_SEAT_NAME)
        .collect()
}

/// Writes one length-prefixed JSON frame.
pub fn write_seat_frame(w: &mut impl Write, v: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(v).map_err(io::Error::other)?;
    if body.len() > MAX_SEAT_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut f = Vec::with_capacity(body.len() + 4);
    f.extend_from_slice(&(body.len() as u32).to_le_bytes());
    f.extend_from_slice(&body);
    w.write_all(&f)
}

/// Encodes one frame into bytes.
pub fn seat_frame_bytes(v: &Value) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    write_seat_frame(&mut out, v)?;
    Ok(out)
}

/// Reads one frame; `Ok(None)` at a clean end of stream.
pub fn read_seat_frame(r: &mut impl Read) -> io::Result<Option<Value>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        let n = r.read(&mut len[got..])?;
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated frame header",
                ))
            };
        }
        got += n;
    }
    let n = u32::from_le_bytes(len) as usize;
    if n == 0 || n > MAX_SEAT_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad frame length",
        ));
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Decodes standard base64 (padding optional, whitespace ignored).
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let mut acc = 0u32;
    let mut bits = 0;
    for ch in s.bytes() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// Simple token bucket: `rate` events per second, bursts up to `burst`.
#[derive(Debug, Clone)]
pub struct RateLimiter {
    rate: f64,
    burst: f64,
    tokens: f64,
    last_ms: u64,
}

impl RateLimiter {
    pub fn new(rate_per_second: f64, burst: f64) -> RateLimiter {
        RateLimiter {
            rate: rate_per_second.max(0.1),
            burst: burst.max(1.0),
            tokens: burst.max(1.0),
            last_ms: 0,
        }
    }

    /// Takes `cost` tokens at time `now_ms`; false when the seat is over its limit.
    pub fn take(&mut self, now_ms: u64, cost: f64) -> bool {
        if self.last_ms != 0 {
            let dt = now_ms.saturating_sub(self.last_ms) as f64 / 1000.0;
            self.tokens = (self.tokens + dt * self.rate).min(self.burst);
        }
        self.last_ms = now_ms;
        if self.tokens >= cost {
            self.tokens -= cost;
            true
        } else {
            false
        }
    }
}

impl fmt::Display for SeatKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_requests_count_as_input_only_for_act() {
        assert!(!SeatRequest::Ui {
            args: json!({"op": "snapshot"})
        }
        .is_input());
        assert!(SeatRequest::Ui {
            args: json!({"op": "act"})
        }
        .is_input());
        let r = SeatReply::Ui(json!({"text": "x"}));
        assert_eq!(SeatReply::from_json("ui", &r.to_json(1)).unwrap(), r);
    }

    #[test]
    fn window_requests_round_trip_and_log_without_secrets() {
        let r = SeatRequest::Window {
            args: json!({"op": "open_url", "url": "https://user:pw@example.com/a?token=s3cret"}),
        };
        assert!(r.is_input());
        let (_, back) = SeatRequest::from_json(&r.to_json(3));
        assert_eq!(back.unwrap(), r);
        let line = r.log_line();
        assert_eq!(line, "window open_url https://example.com");
        assert!(!line.contains("s3cret") && !line.contains("pw"));
        let bad = json!({"op": "window", "args": {"op": "format_disk"}});
        assert!(SeatRequest::from_json(&bad).1.is_err());
        let rep = SeatReply::Window(json!({"hwnd": 5}));
        assert_eq!(
            SeatReply::from_json("window", &rep.to_json(1)).unwrap(),
            rep
        );
    }

    #[test]
    fn requests_round_trip() {
        let all = vec![
            SeatRequest::Register {
                name: "Claude".into(),
                kind: SeatKind::Agent,
            },
            SeatRequest::Move { x: -10, y: 2000 },
            SeatRequest::Button {
                button: SeatButton::Right,
                down: true,
            },
            SeatRequest::Click {
                button: SeatButton::Left,
                count: 2,
            },
            SeatRequest::Wheel {
                delta: -240,
                horizontal: true,
            },
            SeatRequest::Key {
                vk: 0x41,
                down: false,
            },
            SeatRequest::Type {
                text: "héllo\n".into(),
            },
            SeatRequest::ListWindows,
            SeatRequest::Screenshot {
                rect: Some(SeatRect {
                    x: 1,
                    y: 2,
                    width: 3,
                    height: 4,
                }),
                max_width: Some(800),
            },
            SeatRequest::Screenshot {
                rect: None,
                max_width: None,
            },
            SeatRequest::Claim { hwnd: 0x1234 },
            SeatRequest::Ui {
                args: json!({"op": "snapshot", "hwnd": 5}),
            },
            SeatRequest::Ui {
                args: json!({"op": "act", "ref": "e1", "action": "click"}),
            },
            SeatRequest::Status,
            SeatRequest::Unregister,
        ];
        for (i, r) in all.into_iter().enumerate() {
            let v = r.to_json(i as u64 + 7);
            let (id, back) = SeatRequest::from_json(&v);
            assert_eq!(id, i as u64 + 7);
            assert_eq!(back.unwrap(), r);
        }
    }

    #[test]
    fn bad_requests_are_refused() {
        for v in [
            json!({"op": "fly"}),
            json!({"id": 1}),
            json!({"op": "register", "name": "  "}),
            json!({"op": "register", "name": "x", "kind": "robot"}),
            json!({"op": "move", "x": 1}),
            json!({"op": "key", "vk": 0, "down": true}),
            json!({"op": "key", "vk": 300, "down": true}),
            json!({"op": "click", "count": 9}),
            json!({"op": "wheel", "delta": 0}),
            json!({"op": "screenshot", "rect": {"x":0,"y":0,"width":0,"height":5}}),
            json!({"op": "type", "text": "a".repeat(MAX_TYPE_CHARS + 1)}),
        ] {
            assert!(SeatRequest::from_json(&v).1.is_err(), "{v}");
        }
    }

    #[test]
    fn log_never_contains_text() {
        let r = SeatRequest::Type {
            text: "secret password".into(),
        };
        assert_eq!(r.log_line(), "typed 15 chars");
        assert!(!r.log_line().contains("secret"));
    }

    #[test]
    fn replies_round_trip() {
        let info = SeatInfo {
            seat: 3,
            user_id: "seat-3".into(),
            name: "Claude".into(),
            kind: SeatKind::Agent,
            color: "#AA00FF".into(),
        };
        let v = SeatReply::Registered(info.clone()).to_json(1);
        assert_eq!(
            SeatReply::from_json("register", &v).unwrap(),
            SeatReply::Registered(info)
        );
        let shot = SeatReply::Screenshot {
            png: vec![0, 1, 2, 250, 251, 252, 253],
            rect: SeatRect {
                x: 0,
                y: 0,
                width: 10,
                height: 20,
            },
            width: 5,
            height: 10,
        };
        assert_eq!(
            SeatReply::from_json("screenshot", &shot.to_json(2)).unwrap(),
            shot
        );
        let st = SeatReply::Status(SeatStatus {
            x: 5,
            y: 6,
            keyboard_target: 99,
            target_title: "Notepad".into(),
            sharing: true,
            paused: false,
            screen: SeatRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
        });
        assert_eq!(SeatReply::from_json("status", &st.to_json(3)).unwrap(), st);
        let w = SeatReply::Windows(vec![SeatWindow {
            hwnd: 5,
            title: "A".into(),
            process: "notepad.exe".into(),
            rect: SeatRect::default(),
            typing: Some("Alice".into()),
        }]);
        assert_eq!(
            SeatReply::from_json("list_windows", &w.to_json(4)).unwrap(),
            w
        );
        assert_eq!(
            SeatReply::from_json("move", &error_json(5, "paused")),
            Err("paused".to_string())
        );
    }

    #[test]
    fn base64_matches_rfc4648() {
        for (a, b) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(a.as_bytes()), b);
            assert_eq!(base64_decode(b).unwrap(), a.as_bytes());
        }
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(base64_decode(&base64_encode(&all)).unwrap(), all);
        assert!(base64_decode("@@").is_none());
    }

    #[test]
    fn frames_round_trip_and_reject_garbage() {
        let v = json!({"id": 1, "op": "status"});
        let bytes = seat_frame_bytes(&v).unwrap();
        let mut r = &bytes[..];
        assert_eq!(read_seat_frame(&mut r).unwrap(), Some(v));
        assert_eq!(read_seat_frame(&mut r).unwrap(), None);
        let mut bad = &[0u8, 0, 0, 0][..];
        assert!(read_seat_frame(&mut bad).is_err());
        let mut huge = &[0xFFu8, 0xFF, 0xFF, 0xFF][..];
        assert!(read_seat_frame(&mut huge).is_err());
    }

    #[test]
    fn rate_limiter_refills() {
        let mut r = RateLimiter::new(10.0, 2.0);
        assert!(r.take(1000, 1.0));
        assert!(r.take(1000, 1.0));
        assert!(!r.take(1000, 1.0));
        assert!(r.take(1100, 1.0));
        assert!(!r.take(1100, 1.0));
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_seat_name("  Cl\u{7}aude  "), "Claude");
        assert_eq!(clean_seat_name(&"x".repeat(100)).len(), MAX_SEAT_NAME);
    }

    #[test]
    fn only_plain_http_urls_pass() {
        assert_eq!(
            validate_url(" https://example.com/a?b=1#c ").unwrap(),
            "https://example.com/a?b=1#c"
        );
        assert!(validate_url("HTTP://localhost:8080").is_ok());
        for bad in [
            "",
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "data:text/html,hi",
            "ms-settings:",
            "calc.exe",
            "ftp://example.com",
            "https://",
            "https://user:pw@example.com",
            "https://example.com/a b",
            "https://example.com/\nx",
            "//example.com",
            "https:\\example.com",
        ] {
            assert!(validate_url(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn app_names_are_not_paths() {
        assert_eq!(
            validate_app("Visual Studio Code").unwrap(),
            "Visual Studio Code"
        );
        for bad in [
            "",
            "C:\\Windows\\notepad.exe",
            "cmd /c calc",
            "a|b",
            "../x",
            "%APPDATA%",
            "calc:",
        ] {
            assert!(validate_app(bad).is_err(), "{bad:?}");
        }
        assert!(validate_app("x").is_ok());
    }
}
