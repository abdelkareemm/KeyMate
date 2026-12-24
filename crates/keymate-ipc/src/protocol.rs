//! KeyMate SDK wire protocol, version 1 (port of `src/KeyMate.Sdk/Protocol.cs`).
//!
//! Transport: a local named pipe `KeyMate.Sdk.<WindowsSessionId>` created by KeyMate, ACL-restricted to the current
//! user (network logons denied). Every message is one frame: a 4-byte little-endian unsigned payload length
//! (1..=[`MAX_FRAME_BYTES`]) followed by that many bytes of UTF-8 JSON. The JSON object's first property is `"t"`, the
//! message type. Unknown types are ignored by both sides (forward compatibility).
//!
//! JSON matches .NET `JsonSerializerDefaults.Web` output byte for byte: camelCase names, nulls omitted, enum values as
//! camelCase strings, the same string escaping and number formatting as `System.Text.Json`.
use keymate_core::json::{format_net_double, write_net_compact};
use serde_json::{Map, Value};
use std::fmt;
use std::io::{self, Read, Write};

/// Protocol version spoken by this crate.
pub const PROTOCOL_VERSION: i32 = 1;
/// Largest frame payload in bytes.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Prefix of the per-session pipe name.
pub const PIPE_PREFIX: &str = "KeyMate.Sdk.";

/// Pipe name used by KeyMate for a Windows session (each interactive session has its own server).
pub fn pipe_name_for_session(session_id: u32) -> String {
    format!("{PIPE_PREFIX}{session_id}")
}

/// Mouse buttons; also bit positions in [`Message::Pointer`]'s `buttons` (Left=1, Right=2, Middle=4, X1=8, X2=16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

impl Button {
    pub const ALL: [Button; 5] = [
        Button::Left,
        Button::Right,
        Button::Middle,
        Button::X1,
        Button::X2,
    ];

    /// Wire name (`"left"`, `"right"`, `"middle"`, `"x1"`, `"x2"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Button::Left => "left",
            Button::Right => "right",
            Button::Middle => "middle",
            Button::X1 => "x1",
            Button::X2 => "x2",
        }
    }

    /// Zero-based index (the bit number in a buttons mask).
    pub const fn index(self) -> u32 {
        self as u32
    }

    /// Bit of this button in a buttons mask.
    pub const fn bit(self) -> i32 {
        1 << self as u32
    }

    pub fn from_index(i: usize) -> Option<Button> {
        Button::ALL.get(i).copied()
    }

    /// Parses like `JsonStringEnumConverter`: case-insensitive name, or the numeric value.
    fn from_json(v: &Value) -> Option<Button> {
        match v {
            Value::String(s) => Button::ALL
                .iter()
                .copied()
                .find(|b| b.as_str().eq_ignore_ascii_case(s.trim()))
                .or_else(|| {
                    s.trim()
                        .parse::<i64>()
                        .ok()
                        .and_then(|n| usize::try_from(n).ok())
                        .and_then(Button::from_index)
                }),
            Value::Number(n) => n
                .as_i64()
                .and_then(|n| usize::try_from(n).ok())
                .and_then(Button::from_index),
            _ => None,
        }
    }
}

/// Per-user modifier/lock state bits carried by key events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers(pub i32);

impl Modifiers {
    pub const NONE: Modifiers = Modifiers(0);
    pub const SHIFT: Modifiers = Modifiers(1);
    pub const CONTROL: Modifiers = Modifiers(2);
    pub const ALT: Modifiers = Modifiers(4);
    pub const WINDOWS: Modifiers = Modifiers(8);
    pub const CAPS_LOCK: Modifiers = Modifiers(16);

    pub const fn contains(self, other: Modifiers) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Modifiers {
    type Output = Modifiers;
    fn bitor(self, rhs: Modifiers) -> Modifiers {
        Modifiers(self.0 | rhs.0)
    }
}

/// A KeyMate user (profile) as shown to SDK clients: no device or input history.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct SdkUser {
    pub id: String,
    pub name: String,
    pub color: String,
}

impl SdkUser {
    pub fn new(id: impl Into<String>, name: impl Into<String>, color: impl Into<String>) -> Self {
        SdkUser {
            id: id.into(),
            name: name.into(),
            color: color.into(),
        }
    }
}

/// Server → client after a successful hello.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Welcome {
    pub protocol: i32,
    pub server_pid: i32,
    pub session: i32,
    pub routing: bool,
    pub client_id: i32,
    pub client_pid: i32,
}

/// A user's pointer in physical screen pixels (sent while over one of the client's windows or captured by it).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pointer {
    pub user: Option<String>,
    pub x: f64,
    pub y: f64,
    pub buttons: i32,
    pub inside: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ButtonEvent {
    pub user: Option<String>,
    pub button: Button,
    pub down: bool,
    pub x: f64,
    pub y: f64,
}

/// Wheel delta in WHEEL_DELTA units (120 per notch); positive = away from the user / to the right.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WheelEvent {
    pub user: Option<String>,
    pub delta: i32,
    pub horizontal: bool,
    pub x: f64,
    pub y: f64,
}

/// A key of this user's keyboard. `vk` is side-specific for Shift/Ctrl/Alt (0xA0..0xA5); `text` holds the printable
/// character(s) produced with this user's own modifier/Caps state (None for non-text keys).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyEvent {
    pub user: Option<String>,
    pub vk: i32,
    pub scan: i32,
    pub down: bool,
    pub repeat: bool,
    pub extended: bool,
    pub mods: i32,
    pub text: Option<String>,
}

impl KeyEvent {
    /// `mods` as flags.
    pub fn modifiers(&self) -> Modifiers {
        Modifiers(self.mods)
    }
}

/// One protocol message.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// Client → server, first message. `pid` is informational: KeyMate uses the pipe's OS-reported client PID.
    Hello {
        protocol: i32,
        app: Option<String>,
        pid: i32,
        claim: bool,
    },
    /// Client → server: the app handles KeyMate per-user input itself in its windows.
    Claim {
        enabled: bool,
    },
    Ping {
        id: i64,
    },
    Pong {
        id: i64,
    },
    Bye,
    Welcome(Welcome),
    /// Connection refused (version, session, policy). The server closes the pipe afterwards.
    Denied {
        reason: Option<String>,
    },
    /// Whether KeyMate's shared-desktop routing is active.
    State {
        routing: bool,
    },
    Users {
        users: Vec<SdkUser>,
    },
    Pointer(Pointer),
    Button(ButtonEvent),
    Wheel(WheelEvent),
    Key(KeyEvent),
    /// The user's keyboard target entered (`has = true`) or left one of the client's windows.
    Focus {
        user: Option<String>,
        has: bool,
    },
    /// A well-formed message of a type unknown to this protocol version. Never sent.
    Unknown {
        kind: String,
    },
}

impl Message {
    /// The `"t"` discriminator.
    pub fn kind(&self) -> &str {
        match self {
            Message::Hello { .. } => "hello",
            Message::Claim { .. } => "claim",
            Message::Ping { .. } => "ping",
            Message::Pong { .. } => "pong",
            Message::Bye => "bye",
            Message::Welcome(_) => "welcome",
            Message::Denied { .. } => "denied",
            Message::State { .. } => "state",
            Message::Users { .. } => "users",
            Message::Pointer(_) => "pointer",
            Message::Button(_) => "button",
            Message::Wheel(_) => "wheel",
            Message::Key(_) => "key",
            Message::Focus { .. } => "focus",
            Message::Unknown { kind } => kind,
        }
    }
}

const KNOWN_TYPES: [&str; 14] = [
    "hello", "claim", "ping", "pong", "bye", "welcome", "denied", "state", "users", "pointer",
    "button", "wheel", "key", "focus",
];

/// Protocol errors (`InvalidDataException` / `EndOfStreamException` in C#).
#[derive(Debug)]
pub enum ProtocolError {
    /// Malformed frame or message.
    InvalidData(String),
    /// The stream ended inside a frame.
    EndOfStream(&'static str),
    /// Transport failure.
    Io(io::Error),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::InvalidData(m) => f.write_str(m),
            ProtocolError::EndOfStream(m) => f.write_str(m),
            ProtocolError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ProtocolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ProtocolError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ProtocolError {
    fn from(e: io::Error) -> Self {
        ProtocolError::Io(e)
    }
}

impl From<ProtocolError> for io::Error {
    fn from(e: ProtocolError) -> Self {
        match e {
            ProtocolError::Io(e) => e,
            ProtocolError::InvalidData(m) => io::Error::new(io::ErrorKind::InvalidData, m),
            ProtocolError::EndOfStream(m) => io::Error::new(io::ErrorKind::UnexpectedEof, m),
        }
    }
}

fn invalid(m: impl Into<String>) -> ProtocolError {
    ProtocolError::InvalidData(m.into())
}

// ------------------------------------------------------------------ serialization

/// Compact JSON writer producing `System.Text.Json` bytes.
pub(crate) struct JsonOut {
    buf: Vec<u8>,
    first: bool,
}

impl JsonOut {
    pub(crate) fn new(kind: &str) -> JsonOut {
        let mut o = JsonOut {
            buf: Vec::with_capacity(96),
            first: true,
        };
        o.buf.push(b'{');
        o.str("t", kind);
        o
    }

    /// Starts with a 4-byte length placeholder so the result can become a frame without copying.
    pub(crate) fn framed(kind: &str) -> JsonOut {
        let mut o = JsonOut {
            buf: Vec::with_capacity(100),
            first: true,
        };
        o.buf.extend_from_slice(&[0, 0, 0, 0, b'{']);
        o.str("t", kind);
        o
    }

    fn name(&mut self, n: &str) {
        if !self.first {
            self.buf.push(b',');
        }
        self.first = false;
        self.buf.push(b'"');
        self.buf.extend_from_slice(n.as_bytes());
        self.buf.extend_from_slice(b"\":");
    }

    pub(crate) fn str(&mut self, n: &str, v: &str) -> &mut Self {
        self.name(n);
        // Serializing a &str cannot fail.
        let _ = write_net_compact(&mut self.buf, v);
        self
    }

    pub(crate) fn opt_str(&mut self, n: &str, v: Option<&str>) -> &mut Self {
        if let Some(v) = v {
            self.str(n, v);
        }
        self
    }

    pub(crate) fn int(&mut self, n: &str, v: i64) -> &mut Self {
        self.name(n);
        self.buf.extend_from_slice(v.to_string().as_bytes());
        self
    }

    pub(crate) fn num(&mut self, n: &str, v: f64) -> &mut Self {
        self.name(n);
        self.buf.extend_from_slice(format_net_double(v).as_bytes());
        self
    }

    pub(crate) fn bool(&mut self, n: &str, v: bool) -> &mut Self {
        self.name(n);
        self.buf
            .extend_from_slice(if v { b"true" } else { b"false" });
        self
    }

    pub(crate) fn users(&mut self, users: &[SdkUser]) -> &mut Self {
        self.name("users");
        self.buf.push(b'[');
        for (i, u) in users.iter().enumerate() {
            if i > 0 {
                self.buf.push(b',');
            }
            let mut inner = JsonOut {
                buf: std::mem::take(&mut self.buf),
                first: true,
            };
            inner.buf.push(b'{');
            inner
                .str("id", &u.id)
                .str("name", &u.name)
                .str("color", &u.color);
            inner.buf.push(b'}');
            self.buf = inner.buf;
        }
        self.buf.push(b']');
        self
    }

    pub(crate) fn finish(mut self) -> Vec<u8> {
        self.buf.push(b'}');
        self.buf
    }

    /// Finishes a [`JsonOut::framed`] writer: fills in the length prefix.
    pub(crate) fn finish_frame(self) -> Vec<u8> {
        let mut b = self.finish();
        let len = (b.len() - 4) as u32;
        b[..4].copy_from_slice(&len.to_le_bytes());
        b
    }
}

fn write_body(o: &mut JsonOut, m: &Message) {
    match m {
        Message::Hello {
            protocol,
            app,
            pid,
            claim,
        } => {
            o.int("protocol", *protocol as i64)
                .opt_str("app", app.as_deref())
                .int("pid", *pid as i64)
                .bool("claim", *claim);
        }
        Message::Claim { enabled } => {
            o.bool("enabled", *enabled);
        }
        Message::Ping { id } | Message::Pong { id } => {
            o.int("id", *id);
        }
        Message::Bye | Message::Unknown { .. } => {}
        Message::Welcome(w) => {
            o.int("protocol", w.protocol as i64)
                .int("serverPid", w.server_pid as i64)
                .int("session", w.session as i64)
                .bool("routing", w.routing)
                .int("clientId", w.client_id as i64)
                .int("clientPid", w.client_pid as i64);
        }
        Message::Denied { reason } => {
            o.opt_str("reason", reason.as_deref());
        }
        Message::State { routing } => {
            o.bool("routing", *routing);
        }
        Message::Users { users } => {
            o.users(users);
        }
        Message::Pointer(p) => {
            o.opt_str("user", p.user.as_deref())
                .num("x", p.x)
                .num("y", p.y)
                .int("buttons", p.buttons as i64)
                .bool("inside", p.inside);
        }
        Message::Button(b) => {
            o.opt_str("user", b.user.as_deref())
                .str("button", b.button.as_str())
                .bool("down", b.down)
                .num("x", b.x)
                .num("y", b.y);
        }
        Message::Wheel(w) => {
            o.opt_str("user", w.user.as_deref())
                .int("delta", w.delta as i64)
                .bool("horizontal", w.horizontal)
                .num("x", w.x)
                .num("y", w.y);
        }
        Message::Key(k) => {
            o.opt_str("user", k.user.as_deref())
                .int("vk", k.vk as i64)
                .int("scan", k.scan as i64)
                .bool("down", k.down)
                .bool("repeat", k.repeat)
                .bool("extended", k.extended)
                .int("mods", k.mods as i64)
                .opt_str("text", k.text.as_deref());
        }
        Message::Focus { user, has } => {
            o.opt_str("user", user.as_deref()).bool("has", *has);
        }
    }
}

/// Serializes a message to JSON (without the frame header).
pub fn serialize(message: &Message) -> Vec<u8> {
    let mut o = JsonOut::new(message.kind());
    write_body(&mut o, message);
    o.finish()
}

/// Serializes a message into a complete frame (header + JSON).
pub fn encode_frame(message: &Message) -> Result<Vec<u8>, ProtocolError> {
    let mut o = JsonOut::framed(message.kind());
    write_body(&mut o, message);
    let f = o.finish_frame();
    check_len(f.len() - 4)?;
    Ok(f)
}

fn check_len(n: usize) -> Result<(), ProtocolError> {
    if n == 0 || n > MAX_FRAME_BYTES {
        return Err(invalid(format!(
            "Frame payload must be 1..{MAX_FRAME_BYTES} bytes (was {n})."
        )));
    }
    Ok(())
}

/// Prefixes a JSON payload with its 4-byte little-endian length. Fails for empty or oversized payloads.
pub fn frame(payload: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    check_len(payload.len())?;
    let mut f = Vec::with_capacity(4 + payload.len());
    f.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    f.extend_from_slice(payload);
    Ok(f)
}

// ------------------------------------------------------------------ parsing

/// Case-insensitive property lookup (Web defaults: `PropertyNameCaseInsensitive = true`). Last match wins.
fn prop<'a>(o: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    o.iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

fn field_err(kind: &str, name: &str) -> ProtocolError {
    invalid(format!(
        "Malformed SDK message: invalid \"{name}\" in \"{kind}\"."
    ))
}

/// Integer field (Web defaults also accept numbers written as strings).
fn int_field<T: TryFrom<i64>>(
    o: &Map<String, Value>,
    kind: &str,
    name: &str,
) -> Result<T, ProtocolError> {
    let v = match prop(o, name) {
        None => 0,
        Some(Value::Number(n)) => n.as_i64().ok_or_else(|| field_err(kind, name))?,
        Some(Value::String(s)) => s.parse::<i64>().map_err(|_| field_err(kind, name))?,
        Some(_) => return Err(field_err(kind, name)),
    };
    T::try_from(v).map_err(|_| field_err(kind, name))
}

fn f64_field(o: &Map<String, Value>, kind: &str, name: &str) -> Result<f64, ProtocolError> {
    match prop(o, name) {
        None => Ok(0.0),
        Some(Value::Number(n)) => n.as_f64().ok_or_else(|| field_err(kind, name)),
        Some(Value::String(s)) => s
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| field_err(kind, name)),
        Some(_) => Err(field_err(kind, name)),
    }
}

fn bool_field(o: &Map<String, Value>, kind: &str, name: &str) -> Result<bool, ProtocolError> {
    match prop(o, name) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(field_err(kind, name)),
    }
}

fn str_field(
    o: &Map<String, Value>,
    kind: &str,
    name: &str,
) -> Result<Option<String>, ProtocolError> {
    match prop(o, name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(field_err(kind, name)),
    }
}

fn users_field(o: &Map<String, Value>) -> Result<Vec<SdkUser>, ProtocolError> {
    match prop(o, "users") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .filter(|v| !v.is_null())
            .map(|v| {
                let Value::Object(u) = v else {
                    return Err(field_err("users", "users"));
                };
                Ok(SdkUser {
                    id: str_field(u, "users", "id")?.unwrap_or_default(),
                    name: str_field(u, "users", "name")?.unwrap_or_default(),
                    color: str_field(u, "users", "color")?.unwrap_or_default(),
                })
            })
            .collect(),
        Some(_) => Err(field_err("users", "users")),
    }
}

/// Parses one JSON payload. Returns [`Message::Unknown`] for well-formed messages of a type this version does not
/// know; fails for malformed JSON or missing/invalid fields.
pub fn parse(payload: &[u8]) -> Result<Message, ProtocolError> {
    let value: Value = serde_json::from_slice(payload)
        .map_err(|e| invalid(format!("Malformed SDK message: {e}")))?;
    let Value::Object(o) = value else {
        return Err(invalid("Message is not a JSON object."));
    };
    let Some((first, t)) = o.iter().next() else {
        return Err(invalid("Message type \"t\" must be the first property."));
    };
    if first != "t" {
        return Err(invalid("Message type \"t\" must be the first property."));
    }
    let Value::String(kind) = t else {
        return Err(invalid("Message type must be a string."));
    };
    let k = kind.as_str();
    if !KNOWN_TYPES.contains(&k) {
        return Ok(Message::Unknown { kind: kind.clone() });
    }
    Ok(match k {
        "hello" => Message::Hello {
            protocol: int_field(&o, k, "protocol")?,
            app: str_field(&o, k, "app")?,
            pid: int_field(&o, k, "pid")?,
            claim: bool_field(&o, k, "claim")?,
        },
        "claim" => Message::Claim {
            enabled: bool_field(&o, k, "enabled")?,
        },
        "ping" => Message::Ping {
            id: int_field(&o, k, "id")?,
        },
        "pong" => Message::Pong {
            id: int_field(&o, k, "id")?,
        },
        "bye" => Message::Bye,
        "welcome" => Message::Welcome(Welcome {
            protocol: int_field(&o, k, "protocol")?,
            server_pid: int_field(&o, k, "serverPid")?,
            session: int_field(&o, k, "session")?,
            routing: bool_field(&o, k, "routing")?,
            client_id: int_field(&o, k, "clientId")?,
            client_pid: int_field(&o, k, "clientPid")?,
        }),
        "denied" => Message::Denied {
            reason: str_field(&o, k, "reason")?,
        },
        "state" => Message::State {
            routing: bool_field(&o, k, "routing")?,
        },
        "users" => Message::Users {
            users: users_field(&o)?,
        },
        "pointer" => Message::Pointer(Pointer {
            user: str_field(&o, k, "user")?,
            x: f64_field(&o, k, "x")?,
            y: f64_field(&o, k, "y")?,
            buttons: int_field(&o, k, "buttons")?,
            inside: bool_field(&o, k, "inside")?,
        }),
        "button" => Message::Button(ButtonEvent {
            user: str_field(&o, k, "user")?,
            button: match prop(&o, "button") {
                None => Button::Left,
                Some(v) => Button::from_json(v).ok_or_else(|| field_err(k, "button"))?,
            },
            down: bool_field(&o, k, "down")?,
            x: f64_field(&o, k, "x")?,
            y: f64_field(&o, k, "y")?,
        }),
        "wheel" => Message::Wheel(WheelEvent {
            user: str_field(&o, k, "user")?,
            delta: int_field(&o, k, "delta")?,
            horizontal: bool_field(&o, k, "horizontal")?,
            x: f64_field(&o, k, "x")?,
            y: f64_field(&o, k, "y")?,
        }),
        "key" => Message::Key(KeyEvent {
            user: str_field(&o, k, "user")?,
            vk: int_field(&o, k, "vk")?,
            scan: int_field(&o, k, "scan")?,
            down: bool_field(&o, k, "down")?,
            repeat: bool_field(&o, k, "repeat")?,
            extended: bool_field(&o, k, "extended")?,
            mods: int_field(&o, k, "mods")?,
            text: str_field(&o, k, "text")?,
        }),
        _ => Message::Focus {
            user: str_field(&o, k, "user")?,
            has: bool_field(&o, k, "has")?,
        },
    })
}

// ------------------------------------------------------------------ stream framing

/// Writes one frame. Callers must serialize concurrent writes on the same stream.
pub fn write_frame(stream: &mut impl Write, message: &Message) -> Result<(), ProtocolError> {
    let f = encode_frame(message)?;
    stream.write_all(&f)?;
    stream.flush()?;
    Ok(())
}

fn read_full(stream: &mut impl Read, buf: &mut [u8]) -> Result<usize, ProtocolError> {
    let mut got = 0;
    while got < buf.len() {
        match stream.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(got)
}

/// Reads one frame payload. `Ok(None)` on a clean end of stream at a frame boundary; `InvalidData` for an invalid
/// length; `EndOfStream` for a truncated frame.
pub fn read_frame(stream: &mut impl Read) -> Result<Option<Vec<u8>>, ProtocolError> {
    let mut header = [0u8; 4];
    match read_full(stream, &mut header)? {
        0 => return Ok(None),
        4 => {}
        _ => return Err(ProtocolError::EndOfStream("Truncated frame header.")),
    }
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 || length > MAX_FRAME_BYTES {
        return Err(invalid(format!("Invalid frame length {length}.")));
    }
    let mut payload = vec![0u8; length];
    if read_full(stream, &mut payload)? != length {
        return Err(ProtocolError::EndOfStream("Truncated frame payload."));
    }
    Ok(Some(payload))
}

/// Reads and parses one message; `Ok(None)` at end of stream.
pub fn read_message(stream: &mut impl Read) -> Result<Option<Message>, ProtocolError> {
    match read_frame(stream)? {
        None => Ok(None),
        Some(p) => parse(&p).map(Some),
    }
}

/// Normalizes raw-input generic modifier VKs to their left/right variants (`SdkServer.NormalizeVirtualKey`).
pub const fn normalize_virtual_key(vk: i32, scan: i32, e0: bool) -> i32 {
    match vk {
        0x10 => {
            if scan == 0x36 {
                0xA1
            } else {
                0xA0
            }
        }
        0x11 => {
            if e0 {
                0xA3
            } else {
                0xA2
            }
        }
        0x12 => {
            if e0 {
                0xA5
            } else {
                0xA4
            }
        }
        _ => vk,
    }
}
