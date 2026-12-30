//! Accessibility-tree tools for AI seats on macOS (AXUIElement): `snapshot` builds the pruned text tree of a window,
//! `act` performs an element action by ref. Same request/response shape as the Windows UI Automation session
//! (`crates/keymate-uia/src/session_worker.rs`). Needs the Accessibility permission; never moves focus itself: when no
//! AX action fits it answers `used:"pointer"` / `"keyboard"` with the element centre and the caller uses the seat.

use super::ax::{attr, perform};
use super::desktop::{window_info, WindowInfo};
use super::ffi::{self, CFTypeRef, Cf};
use keymate_ui::{Header, Node, Options, Rect};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

const MAX_RAW_NODES: usize = 2500;
const MAX_RAW_DEPTH: usize = 40;

#[derive(Default)]
struct Table {
    refs: HashMap<String, u32>,
    next: u32,
    /// ref -> retained AXUIElementRef (as usize so the table is Send)
    elems: HashMap<u32, usize>,
}

static TABLE: Mutex<Option<Table>> = Mutex::new(None);

fn err(m: impl Into<String>) -> Value {
    json!({"ok": false, "error": m.into()})
}

fn role_of(ax: &str) -> String {
    match ax {
        "AXButton" | "AXDisclosureTriangle" => "button",
        "AXCheckBox" => "checkbox",
        "AXRadioButton" => "radio",
        "AXTextField" | "AXTextArea" | "AXSearchField" | "AXSecureTextField" => "edit",
        "AXLink" => "link",
        "AXMenuItem" | "AXMenuBarItem" => "menuitem",
        "AXPopUpButton" | "AXComboBox" => "combobox",
        "AXSlider" => "slider",
        "AXStaticText" => "text",
        "AXImage" => "image",
        "AXRow" | "AXCell" => "listitem",
        "AXList" | "AXTable" | "AXOutline" => "list",
        "AXWebArea" => "document",
        "AXWindow" => "window",
        "AXToolbar" => "toolbar",
        "AXTabGroup" => "tab",
        other => {
            return other.trim_start_matches("AX").to_lowercase();
        }
    }
    .to_string()
}

fn actionable_role(role: &str, ax: &str) -> bool {
    matches!(
        role,
        "button" | "checkbox" | "radio" | "edit" | "link" | "menuitem" | "combobox" | "slider"
    ) || matches!(ax, "AXIncrementor" | "AXColorWell" | "AXDisclosureTriangle")
}

fn frame_of(el: CFTypeRef) -> Rect {
    let mut r = Rect::default();
    if let (Some(p), Some(s)) = (attr(el, "AXPosition"), attr(el, "AXSize")) {
        let mut pt = ffi::CGPoint::default();
        let mut sz = ffi::CGSize::default();
        // SAFETY: AXValue objects with matching out buffers.
        unsafe {
            ffi::AXValueGetValue(
                p.ptr(),
                ffi::kAXValueCGPointType,
                (&mut pt as *mut ffi::CGPoint).cast(),
            );
            ffi::AXValueGetValue(
                s.ptr(),
                ffi::kAXValueCGSizeType,
                (&mut sz as *mut ffi::CGSize).cast(),
            );
        }
        r = Rect {
            x: pt.x.round() as i32,
            y: pt.y.round() as i32,
            w: sz.width.round() as i32,
            h: sz.height.round() as i32,
        };
    }
    r
}

fn text_attr(el: CFTypeRef, name: &str) -> Option<String> {
    attr(el, name)
        .and_then(|v| ffi::string_of(v.ptr()))
        .filter(|s| !s.is_empty())
}

fn build(el: CFTypeRef, elems: &mut Vec<usize>, depth: usize, count: &mut usize) -> Node {
    *count += 1;
    let ax = text_attr(el, "AXRole").unwrap_or_default();
    let role = role_of(&ax);
    let name = text_attr(el, "AXTitle")
        .or_else(|| text_attr(el, "AXDescription"))
        .or_else(|| text_attr(el, "AXPlaceholderValue"))
        .unwrap_or_default();
    let mut states = Vec::new();
    let mut value = None;
    if let Some(v) = attr(el, "AXValue") {
        if let Some(s) = ffi::string_of(v.ptr()) {
            value = Some(s).filter(|s| !s.is_empty());
        } else if matches!(role.as_str(), "checkbox" | "radio") {
            if ffi::bool_of(v.ptr()) == Some(true) {
                states.push("checked".to_string());
            }
        }
    }
    if ax == "AXSecureTextField" {
        value = None;
        states.push("password".into());
    }
    if attr(el, "AXEnabled").and_then(|v| ffi::bool_of(v.ptr())) == Some(false) {
        states.push("disabled".into());
    }
    if attr(el, "AXFocused").and_then(|v| ffi::bool_of(v.ptr())) == Some(true) {
        states.push("focused".into());
    }
    if attr(el, "AXSelected").and_then(|v| ffi::bool_of(v.ptr())) == Some(true) {
        states.push("selected".into());
    }
    // SAFETY: retain so the element outlives its parent's child array.
    let kept = unsafe { ffi::CFRetain(el) } as usize;
    let handle = elems.len();
    elems.push(kept);
    let mut children = Vec::new();
    if depth < MAX_RAW_DEPTH {
        if let Some(list) = attr(el, "AXChildren") {
            for c in ffi::array_items(list.ptr()) {
                if *count >= MAX_RAW_NODES {
                    break;
                }
                children.push(build(c, elems, depth + 1, count));
            }
        }
    }
    let rect = frame_of(el);
    Node {
        handle,
        actionable: actionable_role(&role, &ax),
        role,
        name,
        value,
        states,
        rect,
        offscreen: false,
        key: String::new(),
        ref_id: None,
        children,
    }
}

fn release_all(v: &[usize]) {
    for p in v {
        // SAFETY: each pointer was retained in `build`.
        unsafe { ffi::CFRelease(*p as CFTypeRef) };
    }
}

fn snapshot(req: &Value) -> Value {
    if !super::permissions::accessibility() {
        return err("KeyMate needs the macOS Accessibility permission to read windows; use screenshot instead");
    }
    let t0 = Instant::now();
    let hwnd = req["hwnd"].as_i64().unwrap_or(0) as isize;
    let Some(info) = window_info(hwnd) else {
        return err("no such window");
    };
    let Some(win) = super::ax::ax_window_of(&info) else {
        return err("that window exposes no accessibility tree; use screenshot instead");
    };
    let mut elems = Vec::new();
    let mut count = 0usize;
    let raw = build(win.ptr(), &mut elems, 0, &mut count);
    let title = if raw.name.is_empty() {
        info.title.clone()
    } else {
        raw.name.clone()
    };
    let opts = Options {
        max_depth: req["max_depth"].as_u64().unwrap_or(24) as usize,
        max_nodes: req["max_nodes"].as_u64().unwrap_or(400) as usize,
        include_offscreen: req["include_offscreen"].as_bool().unwrap_or(false),
    };
    let (mut root, stats) = keymate_ui::prune(raw, &opts);
    keymate_ui::assign_keys(&mut root);
    let mut g = TABLE.lock().unwrap_or_else(|p| p.into_inner());
    let t = g.get_or_insert_with(Table::default);
    release_all(&t.elems.drain().map(|(_, p)| p).collect::<Vec<_>>());
    let mut used = vec![false; elems.len()];
    keymate_ui::walk_mut(&mut root, &mut |n| {
        if !n.actionable {
            return;
        }
        t.next = t.next.max(1);
        let next = &mut t.next;
        let id = *t.refs.entry(n.key.clone()).or_insert_with(|| {
            let v = *next;
            *next += 1;
            v
        });
        n.ref_id = Some(id);
        if let Some(p) = elems.get(n.handle) {
            // SAFETY: take an extra retain for the table (the build-time one is released below).
            unsafe { ffi::CFRetain(*p as CFTypeRef) };
            t.elems.insert(id, *p);
            used[n.handle] = true;
        }
    });
    release_all(&elems);
    let header = Header {
        title: title.clone(),
        hwnd: hwnd as i64,
        process: String::new(),
        url: None,
    };
    let name = req["name"].as_str().filter(|s| !s.is_empty());
    let role = req["role"].as_str().filter(|s| !s.is_empty());
    let mut matches = 0usize;
    let text = if name.is_some() || role.is_some() {
        let hits = keymate_ui::find(
            &root,
            name,
            role,
            req["limit"].as_u64().unwrap_or(25) as usize,
        );
        matches = hits.len();
        let mut s = format!(
            "{} match(es) in window {:?} hwnd={}\n",
            hits.len(),
            title,
            hwnd
        );
        for h in hits {
            s.push_str(&keymate_ui::node_line(h));
            s.push('\n');
        }
        s
    } else {
        keymate_ui::render(&header, &root, &stats)
    };
    json!({"ok": true, "matches": matches, "text": text, "title": title, "hwnd": hwnd as i64, "nodes": stats.kept,
           "raw_nodes": count, "truncated": stats.truncated, "total_ms": t0.elapsed().as_millis() as u64})
}

fn act(req: &Value) -> Value {
    let label = req["ref"].as_str().unwrap_or("");
    let Some(id) = keymate_ui::parse_ref(label) else {
        return err(format!("{label:?} is not an element ref like e12"));
    };
    let ptr = {
        let g = TABLE.lock().unwrap_or_else(|p| p.into_inner());
        g.as_ref().and_then(|t| t.elems.get(&id).copied())
    };
    let Some(ptr) = ptr else {
        return err(format!(
            "ref e{id} is not in the latest snapshot; take a new snapshot (refs only live until the next snapshot)"
        ));
    };
    let el = ptr as CFTypeRef;
    let rect = frame_of(el);
    if rect.w <= 0 {
        return err(format!(
            "e{id} is gone from the screen; take a new snapshot"
        ));
    }
    let (x, y) = rect.centre();
    let reply = |used: &str| json!({"ok": true, "used": used, "x": x, "y": y});
    match req["action"].as_str().unwrap_or("click") {
        "click" => {
            if req["mode"].as_str() != Some("pointer") && perform(el, "AXPress") {
                reply("press")
            } else {
                reply("pointer")
            }
        }
        "scroll_to" => {
            if perform(el, "AXScrollToVisible") {
                reply("scroll_item")
            } else {
                err(format!(
                    "e{id} cannot be scrolled into view; scroll its container with the scroll tool"
                ))
            }
        }
        "focus" => reply("pointer"),
        "type" => {
            if super::ax::role(el) == "AXSecureTextField" {
                return err("password fields are excluded from automation");
            }
            let text = req["value"].as_str().unwrap_or("");
            if req["mode"].as_str() != Some("keyboard") {
                let cur = if req["clear"].as_bool().unwrap_or(false) {
                    String::new()
                } else {
                    text_attr(el, "AXValue").unwrap_or_default()
                };
                if super::ax::set_text_value(el, &format!("{cur}{text}")) {
                    return reply("value");
                }
            }
            // the seat clears the field by selecting all with this combination before typing (macOS: Command+A)
            let mut v = reply("keyboard");
            v["select_all"] = json!("cmd+a");
            v
        }
        "select_option" => err(
            "select_option is not supported on macOS yet; click the control, then click the option",
        ),
        other => err(format!("unknown element action {other:?}")),
    }
}

/// Entry point used by the app for `SeatRequest::Ui`.
pub fn request(req: &Value) -> Result<Value, String> {
    let v = match req["op"].as_str().unwrap_or("") {
        "snapshot" => snapshot(req),
        "act" => act(req),
        other => err(format!("unknown ui op {other:?}")),
    };
    if v["ok"].as_bool() == Some(false) {
        return Err(v["error"]
            .as_str()
            .unwrap_or("accessibility request failed")
            .to_string());
    }
    Ok(v)
}

#[allow(dead_code)]
fn _unused(_: &WindowInfo, _: Cf) {}
