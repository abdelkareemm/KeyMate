//! MCP (Model Context Protocol) server behind `KeyMate.exe --mcp` ([`cli::main`]).
//!
//! The server speaks newline-delimited JSON-RPC 2.0 on stdin/stdout. Every tool call goes to the running KeyMate
//! over its seat pipe, so the agent gets its own KeyMate seat: a coloured pointer and keyboard target that the
//! person at the PC approved, routed through the same router as physical mice and keyboards. The agent never
//! moves the shared Windows cursor directly.
//!
//! This module is transport-free: [`Server::handle`] maps one JSON-RPC message to at most one reply and uses a
//! [`Seat`] implementation, which [`cli`] backs with [`keymate_ipc::SeatClient`] and tests back with a fake.

pub mod cli;
mod elements;
mod remote_seat;
mod winmgmt;

use keymate_ipc::seat::{base64_encode, SeatButton, SeatRect, SeatStatus, SeatWindow};
use serde_json::{json, Value};

/// Newest MCP protocol revision this server knows; older client revisions are echoed back.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
const KNOWN_PROTOCOLS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// What the tools need from KeyMate. Errors are human-readable sentences shown to the agent.
pub trait Seat {
    fn move_to(&mut self, x: i32, y: i32) -> Result<(), String>;
    fn button(&mut self, button: SeatButton, down: bool) -> Result<(), String>;
    fn click(&mut self, button: SeatButton, count: u32) -> Result<(), String>;
    fn wheel(&mut self, delta: i32, horizontal: bool) -> Result<(), String>;
    fn key(&mut self, vk: u16, down: bool) -> Result<(), String>;
    fn type_text(&mut self, text: &str) -> Result<(), String>;
    fn list_windows(&mut self) -> Result<Vec<SeatWindow>, String>;
    fn claim(&mut self, hwnd: i64) -> Result<(), String>;
    fn screenshot(
        &mut self,
        rect: Option<SeatRect>,
        max_width: Option<u32>,
    ) -> Result<(Vec<u8>, SeatRect, u32, u32), String>;
    fn status(&mut self) -> Result<SeatStatus, String>;
    /// Accessibility-tree request (`args.op` = `snapshot` or `act`); returns the backend's result object.
    fn ui(&mut self, _args: &Value) -> Result<Value, String> {
        Err("this seat cannot read window contents as text; use screenshot".into())
    }
    /// Window and app management (`args.op` = `activate`, `minimize`, `restore`, `open_url`, `launch`).
    fn window(&mut self, _args: &Value) -> Result<Value, String> {
        Err("this seat cannot manage windows or start apps".into())
    }
    /// Pause between drag steps (real sleep in the binary, nothing in tests).
    fn pause_ms(&mut self, _ms: u64) {}
}

/// Types `t` through the seat: whole chunks at full speed, or paced per character with `delay_ms` / `wpm`.
pub(crate) fn type_paced<S: Seat>(seat: &mut S, t: &str, a: &Value) -> Result<(), String> {
    let delay = a
        .get("delay_ms")
        .and_then(Value::as_u64)
        .or_else(|| {
            a.get("wpm")
                .and_then(Value::as_f64)
                .filter(|w| *w > 0.0)
                .map(|w| (12_000.0 / w).round() as u64)
        })
        .unwrap_or(0)
        .min(2000);
    if delay == 0 {
        for chunk in chunks(t, 2000) {
            seat.type_text(chunk)?;
        }
        return Ok(());
    }
    for (i, (at, c)) in t.char_indices().enumerate() {
        if i > 0 {
            seat.pause_ms(delay);
        }
        seat.type_text(&t[at..at + c.len_utf8()])?;
    }
    Ok(())
}

/// The JSON-RPC/MCP dispatcher.
pub struct Server<S: Seat> {
    pub seat: S,
    initialized: bool,
    /// Target arguments and rendered text of the latest snapshot (for `observe` diffs).
    pub(crate) last: Option<(Value, String)>,
}

impl<S: Seat> Server<S> {
    pub fn new(seat: S) -> Server<S> {
        Server {
            seat,
            initialized: false,
            last: None,
        }
    }

    pub fn initialized(&self) -> bool {
        self.initialized
    }

    /// Handles one parsed message; `None` for notifications and responses.
    pub fn handle(&mut self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str);
        let Some(method) = method else {
            // a response from the client (we never send requests) or garbage
            return id.map(|id| rpc_error(id, -32600, "invalid request"));
        };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let id = id?; // notifications get no reply
        let result = match method {
            "initialize" => {
                self.initialized = true;
                let asked = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(PROTOCOL_VERSION);
                let version = if KNOWN_PROTOCOLS.contains(&asked) {
                    asked
                } else {
                    PROTOCOL_VERSION
                };
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "keymate", "title": "KeyMate seat", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS,
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_list() })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                if tool_list().iter().all(|t| t["name"] != name) {
                    Err((-32602, format!("unknown tool: {name}")))
                } else {
                    Ok(match self.call(name, &args) {
                        Ok(content) => json!({"content": content, "isError": false}),
                        Err(e) => json!({"content": [text(&e)], "isError": true}),
                    })
                }
            }
            "resources/list" => Ok(json!({"resources": []})),
            "prompts/list" => Ok(json!({"prompts": []})),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err((code, m)) => rpc_error(id, code, &m),
        })
    }

    /// Runs a tool; `Ok` is the MCP content array.
    pub fn call(&mut self, name: &str, a: &Value) -> Result<Vec<Value>, String> {
        let mut out = self.call_inner(name, a)?;
        if let Some(mode) = a.get("observe").and_then(Value::as_str) {
            if elements::is_action(name) {
                out.push(text(&self.observe(mode, a)));
            }
        }
        Ok(out)
    }

    fn call_inner(&mut self, name: &str, a: &Value) -> Result<Vec<Value>, String> {
        if elements::is_element_tool(name) {
            return self.element_tool(name, a);
        }
        if winmgmt::is_window_tool(name) {
            return self.window_tool(name, a);
        }
        let s = &mut self.seat;
        match name {
            "screenshot" => {
                let rect = match (int(a, "x"), int(a, "y"), int(a, "width"), int(a, "height")) {
                    (Some(x), Some(y), Some(w), Some(h)) if w > 0 && h > 0 => Some(SeatRect {
                        x,
                        y,
                        width: w,
                        height: h,
                    }),
                    (None, None, None, None) => None,
                    _ => return Err("give all of x, y, width and height (positive), or none for the whole screen".into()),
                };
                let max_w = int(a, "max_width").map(|w| w.clamp(64, 4096) as u32);
                let (png, r, w, h) = s.screenshot(rect, max_w.or(Some(1600)))?;
                let st = s.status().ok();
                let (mime, fmt) = if png.starts_with(&[0xFF, 0xD8]) {
                    ("image/jpeg", "JPEG")
                } else {
                    ("image/png", "PNG")
                };
                let mut note = format!(
                    "Captured screen rectangle x={} y={} width={} height={} as a {w}x{h} {fmt}. Screen coordinates: screen_x = {} + image_x * {:.4}, screen_y = {} + image_y * {:.4}.",
                    r.x, r.y, r.width, r.height, r.x, r.width as f64 / w as f64, r.y, r.height as f64 / h as f64
                );
                if let Some(st) = st {
                    note.push_str(&format!(
                        " Your pointer is at ({}, {}); your keyboard types into {}.",
                        st.x,
                        st.y,
                        if st.keyboard_target == 0 {
                            "nothing yet (click a window or claim_window)".to_string()
                        } else {
                            format!("\"{}\"", st.target_title)
                        }
                    ));
                }
                Ok(vec![
                    json!({"type": "image", "data": base64_encode(&png), "mimeType": mime}),
                    text(&note),
                ])
            }
            "move" => {
                let (x, y) = xy(a, "x", "y")?;
                s.move_to(x, y)?;
                Ok(vec![text(&format!("Moved your pointer to ({x}, {y})."))])
            }
            "click" => {
                let button = button(a)?;
                let count = int(a, "count").unwrap_or(1).clamp(1, 3) as u32;
                let at = match (int(a, "x"), int(a, "y")) {
                    (Some(x), Some(y)) => {
                        s.move_to(x, y)?;
                        s.pause_ms(8);
                        format!(" at ({x}, {y})")
                    }
                    (None, None) => String::new(),
                    _ => {
                        return Err(
                            "give both x and y, or neither to click where your pointer is".into(),
                        )
                    }
                };
                let raised = activate_first(s, a, false)?;
                s.click(button, count)?;
                let what = match count {
                    2 => "Double-clicked",
                    3 => "Triple-clicked",
                    _ => "Clicked",
                };
                Ok(vec![text(&format!(
                    "{what} {}{at}{raised}.",
                    button.as_str()
                ))])
            }
            "drag" => {
                let (fx, fy) = xy(a, "from_x", "from_y")?;
                let (tx, ty) = xy(a, "to_x", "to_y")?;
                let button = button(a)?;
                s.move_to(fx, fy)?;
                s.pause_ms(30);
                s.button(button, true)?;
                let steps = 12;
                let mut result = Ok(());
                for i in 1..=steps {
                    s.pause_ms(16);
                    let x = fx + (tx - fx) * i / steps;
                    let y = fy + (ty - fy) * i / steps;
                    if let Err(e) = s.move_to(x, y) {
                        result = Err(e);
                        break;
                    }
                }
                s.pause_ms(30);
                // always release, even when a move failed
                let up = s.button(button, false);
                result?;
                up?;
                Ok(vec![text(&format!(
                    "Dragged from ({fx}, {fy}) to ({tx}, {ty}) with the {} button.",
                    button.as_str()
                ))])
            }
            "scroll" => {
                let notches = int(a, "amount").unwrap_or(-3).clamp(-50, 50);
                let horizontal = a
                    .get("horizontal")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let (Some(x), Some(y)) = (int(a, "x"), int(a, "y")) {
                    s.move_to(x, y)?;
                    s.pause_ms(30);
                }
                s.wheel(notches * 120, horizontal)?;
                Ok(vec![text(&format!(
                    "Scrolled {} {} notch(es).",
                    match (horizontal, notches >= 0) {
                        (false, true) => "up",
                        (false, false) => "down",
                        (true, true) => "right",
                        (true, false) => "left",
                    },
                    notches.abs()
                ))])
            }
            "type_text" => {
                let t = a
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or("missing text")?;
                if t.is_empty() {
                    return Ok(vec![text("Nothing to type.")]);
                }
                let raised = activate_first(s, a, true)?;
                type_paced(s, t, a)?;
                Ok(vec![text(&format!(
                    "Typed {} characters into your keyboard target{raised}.",
                    t.chars().count()
                ))])
            }
            "key" => {
                let combo = a
                    .get("keys")
                    .and_then(Value::as_str)
                    .ok_or("missing keys")?;
                let repeat = int(a, "repeat").unwrap_or(1).clamp(1, 50);
                let vks = parse_combo(combo)?;
                let raised = activate_first(s, a, true)?;
                for _ in 0..repeat {
                    press_combo(s, &vks)?;
                }
                Ok(vec![text(&format!(
                    "Pressed {combo}{}{raised}.",
                    if repeat > 1 {
                        format!(" {repeat} times")
                    } else {
                        String::new()
                    }
                ))])
            }
            "list_windows" => {
                let list = s.list_windows()?;
                let rows: Vec<Value> = list
                    .iter()
                    .map(|w| {
                        json!({
                            "hwnd": w.hwnd,
                            "title": w.title,
                            "process": w.process,
                            "x": w.rect.x, "y": w.rect.y, "width": w.rect.width, "height": w.rect.height,
                            "typing": w.typing,
                        })
                    })
                    .collect();
                Ok(vec![text(
                    &serde_json::to_string_pretty(&rows).unwrap_or_default(),
                )])
            }
            "claim_window" => {
                let hwnd = a
                    .get("hwnd")
                    .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(parse_hwnd)))
                    .ok_or("missing hwnd (from list_windows)")?;
                s.claim(hwnd)?;
                Ok(vec![text(&format!(
                    "Your keyboard now types into window {hwnd}. Click inside it to pick a specific field."
                ))])
            }
            "status" => {
                let st = s.status()?;
                Ok(vec![text(
                    &serde_json::to_string_pretty(&json!({
                        "pointer": {"x": st.x, "y": st.y},
                        "keyboard_target": st.keyboard_target,
                        "keyboard_target_title": st.target_title,
                        "sharing": st.sharing,
                        "paused": st.paused,
                        "screen": {"x": st.screen.x, "y": st.screen.y, "width": st.screen.width, "height": st.screen.height},
                    }))
                    .unwrap_or_default(),
                )])
            }
            _ => Err(format!("unknown tool: {name}")),
        }
    }
}

const INSTRUCTIONS: &str = "FAST PATH: read windows as text, not pixels. Call snapshot to get a compact accessibility tree where every interactable element has a ref like e12 (role, name, value, state, bounds), then act on refs with click_element, type_into, select_option, scroll_to and focus, and chain several steps in ONE call with batch (stops at the first error, optionally returns a fresh snapshot or diff). Use wait_for instead of sleeping, find to look for one element without the whole tree, and the observe option (diff or snapshot) on any action to see its effect without another round trip. Pass bounds:false to snapshot/find to drop coordinates when you act by ref, and fresh:true to bypass the cached tree (wait_for and observe already see changes at once). Refs stay valid until the next snapshot; a stale-ref error means snapshot again. Use screenshot plus x/y tools only for canvas apps, games and anything snapshot cannot see. You control your own KeyMate seat on a shared Windows desktop: a separate coloured pointer and keyboard. People may be using the same desktop at the same time with their own pointers; they always come first. Coordinates are virtual-screen pixels (use screenshot to see them). If a window you need is covered or minimized, call activate_window (it also points your keyboard there and returns the title and page URL) instead of minimizing what is in front; open_url and launch start a page or an app and return its window handle. Typing goes to the window you last clicked or claimed; click_element, focus and type_into on a ref also retarget your keyboard to that element's window (even when it is covered, no earlier click needed), and wpm/delay_ms on type_text and type_into pace typing. If a tool says 'deferred' or 'paused', wait and try again later instead of retrying rapidly.";

pub(crate) fn text(s: &str) -> Value {
    json!({"type": "text", "text": s})
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// The opt-in `activate: true` of click / type_text / key: brings the window under the pointer (click) or the
/// keyboard target (typing) to the front first, waiting for a person who is using the foreground window (the host
/// answers `deferred` if they keep going). Returns a note for the reply.
pub(crate) fn activate_first<S: Seat>(
    s: &mut S,
    a: &Value,
    keyboard: bool,
) -> Result<&'static str, String> {
    if a.get("activate").and_then(Value::as_bool) != Some(true) {
        return Ok("");
    }
    let mut req = json!({"op": "focus"});
    if keyboard {
        req["keyboard"] = json!(true);
    }
    let r = s.window(&req)?;
    Ok(
        if r.get("activated").and_then(Value::as_bool) == Some(true) {
            " (brought its window to the front first)"
        } else {
            ""
        },
    )
}

pub(crate) fn int(a: &Value, key: &str) -> Option<i32> {
    let v = a.get(key)?;
    v.as_i64()
        .or_else(|| v.as_f64().map(|f| f.round() as i64))
        .map(|n| n.clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32)
}

fn xy(a: &Value, kx: &str, ky: &str) -> Result<(i32, i32), String> {
    match (int(a, kx), int(a, ky)) {
        (Some(x), Some(y)) => Ok((x, y)),
        _ => Err(format!("{kx} and {ky} are required")),
    }
}

pub(crate) fn button(a: &Value) -> Result<SeatButton, String> {
    match a.get("button").and_then(Value::as_str) {
        None => Ok(SeatButton::Left),
        Some(b) => SeatButton::parse(b)
            .ok_or_else(|| format!("unknown button {b}: use left, right or middle")),
    }
}

pub(crate) fn parse_hwnd(s: &str) -> Option<i64> {
    let s = s.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => i64::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

/// Splits at char boundaries into pieces of at most `n` chars.
pub(crate) fn chunks(s: &str, n: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut count = 0;
    for (i, _) in s.char_indices() {
        if count == n {
            out.push(&s[start..i]);
            start = i;
            count = 0;
        }
        count += 1;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Virtual-key code for a key name (case-insensitive).
pub fn vk_of(name: &str) -> Option<u16> {
    let n = name.trim().to_ascii_lowercase();
    if n.len() == 1 {
        let c = n.as_bytes()[0];
        return match c {
            b'a'..=b'z' => Some(u16::from(c.to_ascii_uppercase())),
            b'0'..=b'9' => Some(u16::from(c)),
            b';' => Some(0xBA),
            b'=' => Some(0xBB),
            b',' => Some(0xBC),
            b'-' => Some(0xBD),
            b'.' => Some(0xBE),
            b'/' => Some(0xBF),
            b'`' => Some(0xC0),
            b'[' => Some(0xDB),
            b'\\' => Some(0xDC),
            b']' => Some(0xDD),
            b'\'' => Some(0xDE),
            _ => None,
        };
    }
    if let Some(f) = n.strip_prefix('f') {
        if let Ok(k) = f.parse::<u16>() {
            if (1..=24).contains(&k) {
                return Some(0x70 + k - 1);
            }
        }
    }
    Some(match n.as_str() {
        "enter" | "return" => 0x0D,
        "tab" => 0x09,
        "esc" | "escape" => 0x1B,
        "backspace" | "back" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" | "ins" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" | "prior" => 0x21,
        "pagedown" | "pgdn" | "next" => 0x22,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "space" | "spacebar" => 0x20,
        "ctrl" | "control" => 0x11,
        "shift" => 0x10,
        "alt" | "menu" | "option" => 0x12,
        "win" | "windows" | "meta" | "super" | "cmd" | "command" => 0x5B,
        "apps" | "contextmenu" => 0x5D,
        "capslock" => 0x14,
        "printscreen" | "prtsc" => 0x2C,
        "plus" => 0xBB,
        "minus" => 0xBD,
        "comma" => 0xBC,
        "period" | "dot" => 0xBE,
        _ => return None,
    })
}

fn is_modifier(vk: u16) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B)
}

/// Parses "ctrl+shift+s", "Enter", "alt+f4". Modifiers first, exactly one main key (or a lone modifier).
pub fn parse_combo(combo: &str) -> Result<Vec<u16>, String> {
    let parts: Vec<&str> = combo
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() || parts.len() > 5 {
        return Err(format!("cannot read key combination \"{combo}\""));
    }
    let mut vks = Vec::new();
    for p in &parts {
        let vk = vk_of(p).ok_or_else(|| {
            format!("unknown key \"{p}\" (try names like enter, tab, ctrl, a, f5)")
        })?;
        if vks.contains(&vk) {
            return Err(format!("\"{p}\" appears twice"));
        }
        vks.push(vk);
    }
    let mains = vks.iter().filter(|v| !is_modifier(**v)).count();
    if mains > 1 {
        return Err("press one main key at a time (for text use type_text)".into());
    }
    // modifiers first, main key last
    vks.sort_by_key(|v| !is_modifier(*v));
    Ok(vks)
}

/// Down in order, up in reverse; releases everything pressed even when one step fails.
pub fn press_combo(s: &mut impl Seat, vks: &[u16]) -> Result<(), String> {
    let mut down = Vec::new();
    let mut result = Ok(());
    for vk in vks {
        match s.key(*vk, true) {
            Ok(()) => down.push(*vk),
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    for vk in down.iter().rev() {
        let r = s.key(*vk, false);
        if result.is_ok() {
            result = r;
        }
    }
    result
}

pub(crate) fn schema(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

/// The tools, with JSON Schemas.
pub fn tool_list() -> Vec<Value> {
    let num = |d: &str| json!({"type": "integer", "description": d});
    let button = json!({"type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button (default left)."});
    let activate = json!({"type": "boolean", "description": "Bring the window to the front first (default false). Use it when your keys or clicks do not arrive, e.g. on a Mac, where apps in the background ignore typing. Waits while a person is using the foreground window and answers 'deferred' if they keep going."});
    let mut v = vec![
        json!({"name": "screenshot", "title": "Screenshot",
            "description": "Capture the shared desktop (or a rectangle of it) as a PNG, with the mapping from image pixels to screen coordinates and where your pointer and keyboard are.",
            "inputSchema": schema(json!({"x": num("Left edge in screen pixels."), "y": num("Top edge."), "width": num("Width."), "height": num("Height."), "max_width": num("Downscale the image to at most this width (default 1600).")}), &[]),
            "annotations": {"readOnlyHint": true}}),
        json!({"name": "move", "title": "Move pointer",
            "description": "Move your own KeyMate pointer (not the other people's) to screen coordinates. Hovering works like a real mouse.",
            "inputSchema": schema(json!({"x": num("Screen x."), "y": num("Screen y.")}), &["x", "y"])}),
        json!({"name": "click", "title": "Click",
            "description": "Click with your pointer, optionally moving to (x, y) first. Clicking a window also points your keyboard at it. Waits briefly if a person is using that window.",
            "inputSchema": schema(json!({"x": num("Screen x (optional)."), "y": num("Screen y (optional)."), "button": button, "count": num("1 = click, 2 = double-click, 3 = triple-click."), "activate": activate.clone()}), &[])}),
        json!({"name": "drag", "title": "Drag",
            "description": "Press at (from_x, from_y), move to (to_x, to_y) and release.",
            "inputSchema": schema(json!({"from_x": num("Start x."), "from_y": num("Start y."), "to_x": num("End x."), "to_y": num("End y."), "button": button}), &["from_x", "from_y", "to_x", "to_y"])}),
        json!({"name": "scroll", "title": "Scroll",
            "description": "Scroll the mouse wheel where your pointer is (or at x, y). Positive amount scrolls up (or right), negative down (or left).",
            "inputSchema": schema(json!({"amount": num("Wheel notches, default -3 (down)."), "horizontal": {"type": "boolean"}, "x": num("Screen x (optional)."), "y": num("Screen y (optional).")}), &[])}),
        json!({"name": "type_text", "title": "Type text",
            "description": "Type Unicode text into your keyboard target (the window you last clicked or claimed), without disturbing other people's typing.",
            "inputSchema": schema(json!({"text": {"type": "string"}, "wpm": json!({"type":"integer","description":"Optional typing speed in words per minute (5 characters per word); default is as fast as the target accepts."}), "delay_ms": json!({"type":"integer","description":"Optional pause between characters in milliseconds (overrides wpm)."}), "activate": activate.clone()}), &["text"])}),
        json!({"name": "key", "title": "Press keys",
            "description": "Press a key or combination on your keyboard, e.g. \"enter\", \"tab\", \"ctrl+s\", \"ctrl+shift+t\", \"alt+f4\", \"down\".",
            "inputSchema": schema(json!({"keys": {"type": "string"}, "repeat": num("Press it this many times (default 1)."), "activate": activate}), &["keys"])}),
        json!({"name": "list_windows", "title": "List windows",
            "description": "List visible top-level windows with handle, title, process, rectangle and which person's keyboard types into each.",
            "inputSchema": schema(json!({}), &[]),
            "annotations": {"readOnlyHint": true}}),
        json!({"name": "claim_window", "title": "Claim window",
            "description": "Point your keyboard at a window (hwnd from list_windows) without clicking it.",
            "inputSchema": schema(json!({"hwnd": {"type": ["integer", "string"], "description": "Window handle."}}), &["hwnd"])}),
        json!({"name": "status", "title": "Seat status",
            "description": "Where your pointer is, what your keyboard types into, whether sharing runs and whether you are paused.",
            "inputSchema": schema(json!({}), &[]),
            "annotations": {"readOnlyHint": true}}),
    ];
    v.extend(elements::tool_defs());
    v.extend(winmgmt::tool_defs());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        log: Vec<String>,
        fail_move_after: Option<usize>,
        moves: usize,
        /// snapshot texts served in order (last one repeats)
        shots: Vec<String>,
        shot_n: usize,
        /// refs the fake knows; anything else is stale
        refs: Vec<&'static str>,
    }

    impl Seat for Fake {
        fn move_to(&mut self, x: i32, y: i32) -> Result<(), String> {
            self.moves += 1;
            if self.fail_move_after.is_some_and(|n| self.moves > n) {
                return Err("paused".into());
            }
            self.log.push(format!("move {x},{y}"));
            Ok(())
        }
        fn button(&mut self, b: SeatButton, down: bool) -> Result<(), String> {
            self.log.push(format!(
                "{} {}",
                b.as_str(),
                if down { "down" } else { "up" }
            ));
            Ok(())
        }
        fn click(&mut self, b: SeatButton, count: u32) -> Result<(), String> {
            self.log.push(format!("click {} x{count}", b.as_str()));
            Ok(())
        }
        fn wheel(&mut self, d: i32, h: bool) -> Result<(), String> {
            self.log.push(format!("wheel {d} {h}"));
            Ok(())
        }
        fn key(&mut self, vk: u16, down: bool) -> Result<(), String> {
            self.log
                .push(format!("key {vk:#x} {}", if down { "down" } else { "up" }));
            if vk == 0x2E && down {
                return Err("refused".into());
            }
            Ok(())
        }
        fn type_text(&mut self, t: &str) -> Result<(), String> {
            self.log.push(format!("type {}", t.chars().count()));
            Ok(())
        }
        fn list_windows(&mut self) -> Result<Vec<SeatWindow>, String> {
            Ok(vec![SeatWindow {
                hwnd: 42,
                title: "Notepad".into(),
                process: "notepad.exe".into(),
                rect: SeatRect {
                    x: 1,
                    y: 2,
                    width: 3,
                    height: 4,
                },
                typing: Some("Alice".into()),
            }])
        }
        fn claim(&mut self, h: i64) -> Result<(), String> {
            self.log.push(format!("claim {h}"));
            Ok(())
        }
        fn screenshot(
            &mut self,
            rect: Option<SeatRect>,
            max_width: Option<u32>,
        ) -> Result<(Vec<u8>, SeatRect, u32, u32), String> {
            self.log.push(format!("shot {rect:?} {max_width:?}"));
            Ok((
                vec![0x89, b'P', b'N', b'G'],
                SeatRect {
                    x: 0,
                    y: 0,
                    width: 3200,
                    height: 1800,
                },
                1600,
                900,
            ))
        }
        fn window(&mut self, args: &Value) -> Result<Value, String> {
            self.log.push(format!("window {}", args));
            if args["title"] == "busy" {
                return Err("deferred: a person is using the foreground window".into());
            }
            Ok(json!({"hwnd": 77, "title": "Docs", "process": "chrome"}))
        }
        fn ui(&mut self, args: &Value) -> Result<Value, String> {
            self.log.push(format!("ui {}", args));
            match args["op"].as_str() {
                Some("snapshot") => {
                    let i = self.shot_n.min(self.shots.len().saturating_sub(1));
                    self.shot_n += 1;
                    let t = self.shots.get(i).cloned().unwrap_or_else(|| {
                        "window \"W\" hwnd=9\n[e1] button \"OK\" @0,0 10x10\n".into()
                    });
                    let matches = if args["name"].is_null() && args["role"].is_null() {
                        0
                    } else {
                        t.matches("OK").count()
                    };
                    Ok(
                        json!({"ok": true, "text": t, "title": "W", "hwnd": 9, "nodes": 2, "matches": matches}),
                    )
                }
                Some("act") => {
                    let r = args["ref"].as_str().unwrap_or("");
                    if !self.refs.contains(&r) {
                        return Err(format!(
                            "ref {r} is not in the latest snapshot; take a new snapshot"
                        ));
                    }
                    let used = match (args["action"].as_str(), r) {
                        (Some("click"), "e1") => "invoke",
                        (Some("type"), "e3") => "value",
                        _ => "pointer",
                    };
                    Ok(json!({"ok": true, "used": used, "x": 50, "y": 60}))
                }
                _ => Err("bad op".into()),
            }
        }
        fn status(&mut self) -> Result<SeatStatus, String> {
            Ok(SeatStatus {
                x: 5,
                y: 6,
                ..SeatStatus::default()
            })
        }
    }

    fn fake() -> Server<Fake> {
        Server::new(Fake {
            refs: vec!["e1", "e2", "e3"],
            ..Fake::default()
        })
    }

    fn text_of(r: &Value) -> String {
        r["result"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn window_tools_are_listed_and_work_alone_and_in_batch() {
        let names: Vec<String> = tool_list()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for n in winmgmt::WINDOW_TOOLS {
            assert!(names.iter().any(|x| x == n), "{n}");
        }
        assert!(INSTRUCTIONS.contains("activate_window"));
        let mut s = Server::new(Fake::default());
        let r = call(&mut s, "activate_window", json!({"hwnd": "0x4D"}));
        assert!(s.seat.log[0].contains("\"hwnd\":77"), "{:?}", s.seat.log);
        let t = text_of(&r);
        assert!(t.contains("Docs") && t.contains("77"), "{t}");
        // browsers get their URL from a one-node snapshot
        assert!(s
            .seat
            .log
            .iter()
            .any(|l| l.starts_with("ui ") && l.contains("max_nodes")));
        let r = call(&mut s, "activate_window", json!({"title": "busy"}));
        assert!(text_of(&r).contains("deferred") || r["result"]["isError"] == true);
        let r = call(&mut s, "open_url", json!({"url": "javascript:alert(1)"}));
        assert!(r["result"]["isError"] == true, "{r}");
        let r = call(&mut s, "activate_window", json!({}));
        assert!(r["result"]["isError"] == true);
        let r = call(
            &mut s,
            "batch",
            json!({"steps": [{"tool": "open_url", "url": "https://example.com"}, {"tool": "launch", "app": "notepad"}]}),
        );
        assert!(text_of(&r).contains("2 step(s)"), "{}", text_of(&r));
    }

    #[test]
    fn element_tools_are_listed_with_schemas() {
        let names: Vec<String> = tool_list()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for n in [
            "snapshot",
            "find",
            "click_element",
            "type_into",
            "select_option",
            "scroll_to",
            "focus",
            "wait_for",
            "batch",
        ] {
            assert!(names.iter().any(|x| x == n), "{n}");
        }
        let mut u = names.clone();
        u.sort();
        u.dedup();
        assert_eq!(u.len(), names.len(), "duplicate tool names");
        assert!(INSTRUCTIONS.contains("snapshot") && INSTRUCTIONS.contains("batch"));
    }

    #[test]
    fn snapshot_and_pattern_click_without_pointer_click() {
        let mut s = fake();
        let r = call(&mut s, "snapshot", json!({"hwnd": "0x9"}));
        assert_eq!(r["result"]["isError"], false);
        assert!(text_of(&r).contains("[e1] button"));
        assert!(s.seat.log[0].contains("\"hwnd\":9") && s.seat.log[0].contains("snapshot"));
        s.seat.log.clear();
        let r = call(&mut s, "click_element", json!({"ref": "e1"}));
        assert!(text_of(&r).contains("via invoke"));
        // pattern used: pointer only moves, no mouse click is sent
        assert!(s.seat.log.iter().any(|l| l == "move 50,60"));
        assert!(!s.seat.log.iter().any(|l| l.starts_with("click")));
        s.seat.log.clear();
        let r = call(&mut s, "click_element", json!({"ref": "e2"}));
        assert!(text_of(&r).contains("with your pointer"));
        assert!(s.seat.log.iter().any(|l| l == "click left x1"));
    }

    #[test]
    fn stale_ref_is_a_clear_error() {
        let mut s = fake();
        let r = call(&mut s, "click_element", json!({"ref": "e99"}));
        assert_eq!(r["result"]["isError"], true);
        assert!(text_of(&r).contains("take a new snapshot"));
        let r = call(&mut s, "click_element", json!({}));
        assert_eq!(r["result"]["isError"], true);
        assert!(text_of(&r).contains("missing ref"));
    }

    #[test]
    fn type_into_sets_value_or_types() {
        let mut s = fake();
        call(
            &mut s,
            "type_into",
            json!({"ref": "e3", "text": "hello", "enter": true}),
        );
        // value pattern: no typing, but Enter needs focus (click) then enter
        assert!(!s.seat.log.iter().any(|l| l.starts_with("type ")));
        assert!(s.seat.log.iter().any(|l| l == "key 0xd down"));
        s.seat.log.clear();
        call(
            &mut s,
            "type_into",
            json!({"ref": "e2", "text": "hello", "clear": true}),
        );
        let l = s.seat.log.join(",");
        assert!(
            l.contains("click left x1") && l.contains("key 0x41 down") && l.contains("type 5"),
            "{l}"
        );
    }

    #[test]
    fn batch_runs_steps_and_stops_at_first_error() {
        let mut s = fake();
        let r = call(
            &mut s,
            "batch",
            json!({"steps": [
                {"tool": "click_element", "ref": "e1"},
                {"tool": "type_text", "text": "ab"},
                {"tool": "key", "keys": "enter"},
                {"tool": "wait", "ms": 1},
                {"tool": "click_element", "ref": "gone"},
                {"tool": "type_text", "text": "never"},
            ]}),
        );
        assert_eq!(r["result"]["isError"], true);
        let t = text_of(&r);
        assert!(
            t.contains("1. click_element: ok")
                && t.contains("3. key: ok")
                && t.contains("4. wait: ok"),
            "{t}"
        );
        assert!(
            t.contains("5. click_element: ERROR")
                && t.contains("Stopped at step 5; 1 step(s) not run."),
            "{t}"
        );
        assert!(!s.seat.log.iter().any(|l| l == "type 5"));
        // success path with a final diff
        let mut s = fake();
        s.seat.shots = vec![
            "window \"W\"\n[e1] button \"OK\"\n".into(),
            "window \"W\"\n[e1] button \"OK\"\ntext \"Saved\"\n".into(),
        ];
        call(&mut s, "snapshot", json!({}));
        let r = call(
            &mut s,
            "batch",
            json!({"observe": "diff", "steps": [{"tool": "click_element", "args": {"ref": "e1"}}]}),
        );
        assert_eq!(r["result"]["isError"], false);
        let t = text_of(&r);
        assert!(t.contains("+ text \"Saved\""), "{t}");
        for bad in [
            json!({"steps": []}),
            json!({"steps": [{"tool": "batch"}]}),
            json!({"steps": [{"tool": "nope"}]}),
        ] {
            let r = call(&mut fake(), "batch", bad);
            assert_eq!(r["result"]["isError"], true);
        }
        let r = call(
            &mut fake(),
            "batch",
            json!({"continue_on_error": true, "steps": [{"tool": "click_element", "ref": "x"}, {"tool": "type_text", "text": "z"}]}),
        );
        assert_eq!(r["result"]["isError"], false);
        assert!(text_of(&r).contains("2. type_text: ok"));
    }

    #[test]
    fn observe_option_appends_snapshot() {
        let mut s = fake();
        let r = call(
            &mut s,
            "click_element",
            json!({"ref": "e1", "observe": "snapshot", "observe_timeout_ms": 0}),
        );
        assert!(text_of(&r).contains("Screen after:"));
    }

    #[test]
    fn wait_for_times_out_and_succeeds() {
        let mut s = fake();
        let r = call(&mut s, "wait_for", json!({"name": "OK", "timeout_ms": 50}));
        assert_eq!(r["result"]["isError"], false);
        assert!(text_of(&r).contains("Condition met"));
        let r = call(
            &mut s,
            "wait_for",
            json!({"name": "OK", "gone": true, "timeout_ms": 30}),
        );
        assert_eq!(r["result"]["isError"], true);
        assert!(text_of(&r).contains("timed out"));
        let r = call(&mut s, "wait_for", json!({}));
        assert_eq!(r["result"]["isError"], true);
    }

    fn call(s: &mut Server<Fake>, name: &str, args: Value) -> Value {
        s.handle(&json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": name, "arguments": args}}))
            .unwrap()
    }

    #[test]
    fn initialize_and_list() {
        let mut s = Server::new(Fake::default());
        let r = s
            .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}))
            .unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(r["result"]["serverInfo"]["name"], "keymate");
        assert!(r["result"]["capabilities"]["tools"].is_object());
        let r = s.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "1999-01-01"}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert!(s
            .handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .is_none());
        let r = s
            .handle(&json!({"jsonrpc": "2.0", "id": "a", "method": "tools/list"}))
            .unwrap();
        let names: Vec<&str> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for n in [
            "screenshot",
            "move",
            "click",
            "drag",
            "scroll",
            "type_text",
            "key",
            "list_windows",
            "claim_window",
        ] {
            assert!(names.contains(&n), "{n}");
        }
        for t in r["result"]["tools"].as_array().unwrap() {
            assert_eq!(t["inputSchema"]["type"], "object");
        }
        let r = s
            .handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "bogus"}))
            .unwrap();
        assert_eq!(r["error"]["code"], -32601);
        let r = call(&mut s, "nope", json!({}));
        assert_eq!(r["error"]["code"], -32602);
        assert_eq!(
            s.handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}))
                .unwrap()["result"],
            json!({})
        );
    }

    #[test]
    fn tools_drive_the_seat() {
        let mut s = Server::new(Fake::default());
        let r = call(&mut s, "click", json!({"x": 10, "y": 20, "count": 2}));
        assert_eq!(r["result"]["isError"], false);
        assert_eq!(s.seat.log, ["move 10,20", "click left x2"]);
        s.seat.log.clear();
        call(
            &mut s,
            "drag",
            json!({"from_x": 0, "from_y": 0, "to_x": 120, "to_y": 60, "button": "right"}),
        );
        assert_eq!(s.seat.log.first().unwrap(), "move 0,0");
        assert_eq!(s.seat.log[1], "right down");
        assert_eq!(s.seat.log.last().unwrap(), "right up");
        assert!(s.seat.log.contains(&"move 120,60".to_string()));
        s.seat.log.clear();
        call(&mut s, "scroll", json!({"amount": 2}));
        call(&mut s, "type_text", json!({"text": "héllo"}));
        call(&mut s, "claim_window", json!({"hwnd": "0x2A"}));
        assert_eq!(s.seat.log, ["wheel 240 false", "type 5", "claim 42"]);
        let r = call(&mut s, "screenshot", json!({}));
        let c = &r["result"]["content"];
        assert_eq!(c[0]["type"], "image");
        assert_eq!(c[0]["mimeType"], "image/png");
        assert!(c[1]["text"].as_str().unwrap().contains("image_x * 2.0000"));
        let r = call(&mut s, "screenshot", json!({"x": 1}));
        assert_eq!(r["result"]["isError"], true);
        let r = call(&mut s, "list_windows", json!({}));
        assert!(r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Notepad"));
        let r = call(&mut s, "click", json!({"button": "side"}));
        assert_eq!(r["result"]["isError"], true);
    }

    #[test]
    fn drag_releases_when_a_move_fails() {
        let mut s = Server::new(Fake {
            fail_move_after: Some(3),
            ..Fake::default()
        });
        let r = call(
            &mut s,
            "drag",
            json!({"from_x": 0, "from_y": 0, "to_x": 9, "to_y": 9}),
        );
        assert_eq!(r["result"]["isError"], true);
        assert_eq!(s.seat.log.last().unwrap(), "left up");
    }

    #[test]
    fn key_combos() {
        assert_eq!(parse_combo("ctrl+s").unwrap(), [0x11, 0x53]);
        assert_eq!(parse_combo("S + Ctrl + Shift").unwrap(), [0x11, 0x10, 0x53]);
        assert_eq!(parse_combo("enter").unwrap(), [0x0D]);
        assert_eq!(parse_combo("alt+F4").unwrap(), [0x12, 0x73]);
        assert_eq!(parse_combo("shift").unwrap(), [0x10]);
        assert!(parse_combo("a+b").is_err());
        assert!(parse_combo("ctrl+ctrl").is_err());
        assert!(parse_combo("hyper+x").is_err());
        assert!(parse_combo("").is_err());
        assert_eq!(vk_of("f24"), Some(0x87));
        assert_eq!(vk_of("f25"), None);
        let mut s = Server::new(Fake::default());
        call(&mut s, "key", json!({"keys": "ctrl+shift+t"}));
        assert_eq!(
            s.seat.log,
            [
                "key 0x11 down",
                "key 0x10 down",
                "key 0x54 down",
                "key 0x54 up",
                "key 0x10 up",
                "key 0x11 up"
            ]
        );
        // a refused key still releases the modifiers already down
        s.seat.log.clear();
        let r = call(&mut s, "key", json!({"keys": "ctrl+delete"}));
        assert_eq!(r["result"]["isError"], true);
        assert_eq!(
            s.seat.log,
            ["key 0x11 down", "key 0x2e down", "key 0x11 up"]
        );
    }

    #[test]
    fn chunking_respects_chars() {
        assert_eq!(chunks("abcde", 2), ["ab", "cd", "e"]);
        assert_eq!(chunks("ééé", 2), ["éé", "é"]);
        assert!(chunks("", 3).is_empty());
        assert_eq!(parse_hwnd("123"), Some(123));
        assert_eq!(parse_hwnd("0xff"), Some(255));
    }
}
