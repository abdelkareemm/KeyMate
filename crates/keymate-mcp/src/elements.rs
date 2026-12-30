//! Fast-path tools: read a window as a text accessibility tree and act on elements by ref.
//!
//! `snapshot` / `find` / `wait_for` read; `click_element` / `type_into` / `select_option` / `scroll_to` / `focus` act;
//! `batch` runs a list of any of the tools in one call. The seat backend (`Seat::ui`) answers `snapshot` with the
//! rendered tree and `act` with *how* the action was done: through a control pattern (`used` = invoke, toggle,
//! select, value, ...) or, when no pattern fits, as `pointer` / `keyboard` plus the element centre, in which case this
//! module performs it with the seat's own pointer and keyboard so the agent's pointer visibly moves there.

use super::{int, parse_combo, parse_hwnd, press_combo, schema, text, Seat, Server};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

const ELEMENT_TOOLS: [&str; 9] = [
    "snapshot",
    "find",
    "click_element",
    "type_into",
    "select_option",
    "scroll_to",
    "focus",
    "wait_for",
    "batch",
];

pub(crate) fn is_element_tool(n: &str) -> bool {
    ELEMENT_TOOLS.contains(&n)
}

/// Tools whose effect on the screen an `observe` option reports.
pub(crate) fn is_action(n: &str) -> bool {
    matches!(
        n,
        "click"
            | "drag"
            | "scroll"
            | "type_text"
            | "key"
            | "claim_window"
            | "click_element"
            | "type_into"
            | "select_option"
            | "scroll_to"
            | "focus"
    )
}

/// Copies the window-selection and size arguments of a snapshot request.
fn target_args(a: &Value) -> Value {
    let mut m = Map::new();
    if let Some(h) = a
        .get("hwnd")
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(parse_hwnd)))
    {
        m.insert("hwnd".into(), json!(h));
    }
    for k in ["process", "title"] {
        if let Some(v) = a.get(k).and_then(Value::as_str) {
            m.insert(k.into(), json!(v));
        }
    }
    for k in ["max_depth", "max_nodes", "timeout_ms"] {
        if let Some(v) = a.get(k).and_then(Value::as_u64) {
            m.insert(k.into(), json!(v));
        }
    }
    for k in ["include_offscreen", "bounds", "fresh"] {
        if let Some(v) = a.get(k).and_then(Value::as_bool) {
            m.insert(k.into(), json!(v));
        }
    }
    Value::Object(m)
}

fn with_op(mut t: Value, op: &str) -> Value {
    t["op"] = json!(op);
    t
}

fn need_ref(a: &Value) -> Result<&str, String> {
    a.get("ref")
        .and_then(Value::as_str)
        .filter(|r| !r.is_empty())
        .ok_or_else(|| "missing ref (an element ref like e12 from snapshot or find)".to_string())
}

fn used(v: &Value) -> &str {
    v.get("used").and_then(Value::as_str).unwrap_or("")
}

/// The seat focused the element itself (UIA focus): no pointer click is needed or wanted.
fn focused(v: &Value) -> bool {
    used(v) == "focus" || v.get("focused").and_then(Value::as_bool) == Some(true)
}

fn centre(v: &Value) -> Option<(i32, i32)> {
    Some((int(v, "x")?, int(v, "y")?))
}

impl<S: Seat> Server<S> {
    fn snap(&mut self, a: &Value) -> Result<Value, String> {
        let req = with_op(target_args(a), "snapshot");
        let v = self.seat.ui(&req)?;
        if v.get("text").is_some() {
            let mut t = target_args(a);
            if let Some(o) = t.as_object_mut() {
                o.remove("fresh"); // a one-shot flag, not part of the remembered target
            }
            if let Some(h) = v.get("hwnd") {
                t["hwnd"] = h.clone(); // later diffs read the same window
            }
            if a.get("name").is_none() && a.get("role").is_none() {
                self.last = Some((t, v["text"].as_str().unwrap_or("").to_string()));
            }
        }
        Ok(v)
    }

    /// `observe` after an action: waits briefly for the screen to change, then reports a diff or the new tree.
    pub(crate) fn observe(&mut self, mode: &str, a: &Value) -> String {
        if mode == "none" || mode.is_empty() {
            return String::new();
        }
        let target = self
            .last
            .as_ref()
            .map(|(t, _)| t.clone())
            .unwrap_or_else(|| target_args(a));
        let old = self.last.as_ref().map(|(_, t)| t.clone());
        let limit = int(a, "observe_timeout_ms").unwrap_or(300).clamp(0, 5000) as u64;
        let t0 = Instant::now();
        // every look is fresh: UIA change events are not raised by every control, so a cached tree could hide the change
        let mut req = target;
        req["fresh"] = json!(true);
        loop {
            match self.snap(&req) {
                Ok(v) => {
                    let new = v["text"].as_str().unwrap_or("").to_string();
                    let d = old.as_ref().map(|o| keymate_ui::diff(o, &new));
                    let changed = d.as_ref().is_none_or(|d| !d.is_empty());
                    if changed || t0.elapsed() >= Duration::from_millis(limit) {
                        return match (mode, d) {
                            ("diff", Some(d)) if d.is_empty() => {
                                "Screen after: no visible change.".into()
                            }
                            ("diff", Some(d)) => format!("Screen after (diff):\n{d}"),
                            _ => format!("Screen after:\n{new}"),
                        };
                    }
                }
                Err(e) => {
                    if t0.elapsed() >= Duration::from_millis(limit) {
                        return format!("Screen after: unavailable ({e})");
                    }
                }
            }
            self.seat.pause_ms(5);
        }
    }

    fn act_ref(&mut self, a: &Value, action: &str, extra: Value) -> Result<Value, String> {
        let mut req = json!({"op": "act", "ref": need_ref(a)?, "action": action});
        if let Some(o) = extra.as_object() {
            for (k, v) in o {
                req[k] = v.clone();
            }
        }
        if let Some(m) = a.get("mode").and_then(Value::as_str) {
            req["mode"] = json!(m);
        }
        self.seat.ui(&req)
    }

    /// Moves the seat pointer to the element and clicks it (real input through the seat).
    fn pointer_click(&mut self, a: &Value, c: Option<(i32, i32)>) -> Result<(), String> {
        let (x, y) = c.ok_or("the element has no position")?;
        let settle = int(a, "settle_ms").unwrap_or(15).clamp(0, 500) as u64;
        self.seat.move_to(x, y)?;
        if settle > 0 {
            self.seat.pause_ms(settle);
        }
        let button = super::button(a)?;
        let count = int(a, "count").unwrap_or(1).clamp(1, 3) as u32;
        self.seat.click(button, count)
    }

    pub(crate) fn element_tool(&mut self, name: &str, a: &Value) -> Result<Vec<Value>, String> {
        let t0 = Instant::now();
        let r = ref_label(a);
        let ms = |t0: Instant| t0.elapsed().as_millis();
        match name {
            "snapshot" => {
                let v = self.snap(a)?;
                let mut t = v["text"].as_str().unwrap_or("").to_string();
                t.push_str(&format!(
                    "({} ms, {} nodes)",
                    ms(t0),
                    v["nodes"].as_u64().unwrap_or(0)
                ));
                Ok(vec![text(&t)])
            }
            "find" => {
                if a.get("name").is_none() && a.get("role").is_none() {
                    return Err("give name and/or role to search for".into());
                }
                let mut req = with_op(target_args(a), "snapshot");
                req["name"] = a.get("name").cloned().unwrap_or(Value::Null);
                req["role"] = a.get("role").cloned().unwrap_or(Value::Null);
                req["limit"] = json!(int(a, "limit").unwrap_or(25).clamp(1, 200));
                req["max_nodes"] =
                    json!(a.get("max_nodes").and_then(Value::as_u64).unwrap_or(3000));
                let v = self.seat.ui(&req)?;
                Ok(vec![text(v["text"].as_str().unwrap_or(""))])
            }
            "click_element" => {
                let v = self.act_ref(a, "click", json!({}))?;
                let c = centre(&v);
                if used(&v) == "pointer" && !focused(&v) {
                    self.pointer_click(a, c)?;
                } else if let Some((x, y)) = c {
                    let _ = self.seat.move_to(x, y); // show where it happened
                }
                Ok(vec![text(&format!("Clicked {r} ({}).", used_desc(&v)))])
            }
            "focus" => {
                let v = self.act_ref(a, "focus", json!({}))?;
                if focused(&v) {
                    if let Some((x, y)) = centre(&v) {
                        let _ = self.seat.move_to(x, y);
                    }
                } else {
                    self.pointer_click(a, centre(&v))?;
                }
                Ok(vec![text(&format!("Focused {r}."))])
            }
            "scroll_to" => {
                let v = self.act_ref(a, "scroll_to", json!({}))?;
                if let Some((x, y)) = centre(&v) {
                    let _ = self.seat.move_to(x, y);
                }
                Ok(vec![text(&format!("Scrolled {r} into view."))])
            }
            "select_option" => {
                let opt = a
                    .get("option")
                    .and_then(Value::as_str)
                    .ok_or("missing option (the visible text of the choice)")?;
                let v = self.act_ref(a, "select_option", json!({"value": opt}))?;
                if let Some((x, y)) = centre(&v) {
                    let _ = self.seat.move_to(x, y);
                }
                Ok(vec![text(&format!("Selected \"{opt}\" in {r}."))])
            }
            "type_into" => {
                let t = a
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or("missing text")?;
                let clear = a.get("clear").and_then(Value::as_bool).unwrap_or(false);
                let enter = a.get("enter").and_then(Value::as_bool).unwrap_or(false);
                let v = self.act_ref(a, "type", json!({"value": t, "clear": clear}))?;
                let how = used(&v).to_string();
                if how == "keyboard" || how == "pointer" || enter {
                    // real typing (or Enter) needs the element focused: click it with the seat pointer first
                    // (a field the seat focused through UIA needs no click, and none can land in a covering window)
                    if !focused(&v) {
                        let c = centre(&v);
                        self.pointer_click(&json!({"settle_ms": a.get("settle_ms")}), c)?;
                    }
                }
                if how == "keyboard" || how == "pointer" {
                    if clear {
                        // the host names its select-all combination (Command+A on macOS)
                        let all = v
                            .get("select_all")
                            .and_then(Value::as_str)
                            .unwrap_or("ctrl+a");
                        press_combo(&mut self.seat, &parse_combo(all)?)?;
                    }
                    super::type_paced(&mut self.seat, t, a)?;
                } else if let Some((x, y)) = centre(&v) {
                    let _ = self.seat.move_to(x, y);
                }
                if enter {
                    press_combo(&mut self.seat, &parse_combo("enter")?)?;
                }
                Ok(vec![text(&format!(
                    "Typed {} characters into {r}{}{}.",
                    t.chars().count(),
                    if clear { " (replacing its text)" } else { "" },
                    if enter { " and pressed Enter" } else { "" },
                ))])
            }
            "wait_for" => self.wait_for(a),
            "batch" => self.batch(a),
            _ => Err(format!("unknown tool: {name}")),
        }
    }

    fn wait_for(&mut self, a: &Value) -> Result<Vec<Value>, String> {
        let name = a
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let role = a
            .get("role")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let title = a
            .get("title_contains")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let url = a
            .get("url_contains")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if name.is_none() && role.is_none() && title.is_none() && url.is_none() {
            return Err(
                "give name/role (an element), title_contains or url_contains to wait for".into(),
            );
        }
        let gone = a.get("gone").and_then(Value::as_bool).unwrap_or(false);
        let timeout = int(a, "timeout_ms").unwrap_or(5000).clamp(0, 60_000) as u64;
        let t0 = Instant::now();
        let mut interval = 2u64; // a look takes ~20 ms: poll tightly at first, then ease off
        let mut last_err = String::new();
        let mut widen = false; // polls look at what is on screen; one last pass at the deadline looks everywhere
        let mut last_pass = false;
        loop {
            let mut req = with_op(target_args(a), "snapshot");
            if !widen {
                req["no_widen"] = json!(true);
            }
            // every poll reads the window again: not every control raises a UIA change event, and a look is cheap
            req["fresh"] = json!(true);
            req.as_object_mut().map(|m| m.remove("title")); // `title` selects the window; title_contains is the condition
            if let Some(t) = a.get("window_title").and_then(Value::as_str) {
                req["title"] = json!(t);
            }
            let want_element = name.is_some() || role.is_some();
            if want_element {
                req["name"] = json!(name);
                req["role"] = json!(role);
                req["limit"] = json!(1);
                req["max_nodes"] = json!(3000);
            } else {
                req["max_nodes"] = json!(1);
            }
            match self.seat.ui(&req) {
                Ok(v) => {
                    let found = if want_element {
                        v["matches"].as_u64().map(|n| n > 0).unwrap_or_else(|| {
                            !v["text"].as_str().unwrap_or("").starts_with("0 match")
                        })
                    } else {
                        true
                    };
                    let mut ok = if want_element { found != gone } else { true };
                    if let Some(t) = title {
                        ok &= v["title"]
                            .as_str()
                            .is_some_and(|x| x.to_lowercase().contains(&t.to_lowercase()));
                    }
                    if let Some(u) = url {
                        ok &= v["url"]
                            .as_str()
                            .is_some_and(|x| x.to_lowercase().contains(&u.to_lowercase()));
                    }
                    if ok {
                        let mut s = format!("Condition met after {} ms.", t0.elapsed().as_millis());
                        if want_element && !gone {
                            if let Some(t) = v["text"].as_str() {
                                s.push('\n');
                                s.push_str(t.trim_end());
                            }
                        }
                        return Ok(vec![text(&s)]);
                    }
                }
                Err(e) => last_err = e,
            }
            if t0.elapsed() >= Duration::from_millis(timeout) {
                if !last_pass {
                    last_pass = true;
                    widen = true;
                    continue;
                }
                return Err(format!(
                    "timed out after {timeout} ms waiting for the condition{}",
                    if last_err.is_empty() {
                        String::new()
                    } else {
                        format!(" (last error: {last_err})")
                    }
                ));
            }
            if interval > 0 {
                self.seat.pause_ms(interval);
            }
            if t0.elapsed() >= Duration::from_millis(400) {
                interval = (interval * 3 / 2).clamp(5, 60);
            }
        }
    }

    fn batch(&mut self, a: &Value) -> Result<Vec<Value>, String> {
        let steps = a
            .get("steps")
            .and_then(Value::as_array)
            .ok_or("missing steps (a list of {tool, ...arguments})")?;
        if steps.is_empty() || steps.len() > 60 {
            return Err("steps must hold 1 to 60 actions".into());
        }
        let t0 = Instant::now();
        let stop_on_error = a.get("continue_on_error").and_then(Value::as_bool) != Some(true);
        let mut lines = Vec::new();
        let mut failed = false;
        for (i, st) in steps.iter().enumerate() {
            let n = i + 1;
            let tool = st
                .get("tool")
                .or_else(|| st.get("action"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let t1 = Instant::now();
            // arguments sit next to "tool" or under "args"
            let mut args = match st.get("args") {
                Some(Value::Object(o)) => Value::Object(o.clone()),
                _ => {
                    let mut m = st.as_object().cloned().unwrap_or_default();
                    m.remove("tool");
                    m.remove("action");
                    Value::Object(m)
                }
            };
            if let Some(o) = args.as_object_mut() {
                o.remove("observe"); // one observation for the whole batch
                if matches!(tool, "snapshot" | "find") {
                    for k in ["bounds", "fresh"] {
                        // batch-level defaults for the reads in it
                        if let (false, Some(v)) = (o.contains_key(k), a.get(k)) {
                            o.insert(k.into(), v.clone());
                        }
                    }
                }
            }
            let res = match tool {
                "" => Err("step has no \"tool\"".to_string()),
                "batch" | "screenshot" => Err(format!("{tool} cannot run inside batch")),
                "wait" | "sleep" => {
                    let ms = int(&args, "ms").unwrap_or(100).clamp(0, 10_000) as u64;
                    self.seat.pause_ms(ms);
                    Ok(vec![text(&format!("Waited {ms} ms."))])
                }
                _ if !super::tool_list().iter().any(|t| t["name"] == tool) => {
                    Err(format!("unknown tool: {tool}"))
                }
                _ => self.call_inner(tool, &args),
            };
            match res {
                Ok(c) => {
                    let msg: Vec<&str> = c.iter().filter_map(|x| x["text"].as_str()).collect();
                    let mut m = msg.join(" ");
                    if m.len() > 400
                        && matches!(tool, "snapshot" | "find" | "list_windows" | "wait_for")
                    {
                        m = format!(
                            "{}... ({} chars)",
                            m.chars().take(300).collect::<String>().replace('\n', " | "),
                            m.len()
                        );
                    }
                    lines.push(format!(
                        "{n}. {tool}: ok ({} ms) {m}",
                        t1.elapsed().as_millis()
                    ));
                }
                Err(e) => {
                    lines.push(format!("{n}. {tool}: ERROR {e}"));
                    failed = true;
                    if stop_on_error {
                        lines.push(format!(
                            "Stopped at step {n}; {} step(s) not run.",
                            steps.len() - n
                        ));
                        break;
                    }
                }
            }
        }
        let mut out = format!(
            "{} step(s) in {} ms{}.\n{}",
            lines.iter().filter(|l| l.contains(": ok (")).count(),
            t0.elapsed().as_millis(),
            if failed { ", with errors" } else { "" },
            lines.join("\n")
        );
        if let Some(mode) = a.get("observe").and_then(Value::as_str) {
            out.push('\n');
            out.push_str(&self.observe(mode, a));
        }
        if failed && stop_on_error {
            // the agent still needs the per-step results: return them as the error text
            return Err(out);
        }
        Ok(vec![text(&out)])
    }
}

fn ref_label(a: &Value) -> String {
    a.get("ref")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_string()
}

fn used_desc(v: &Value) -> String {
    match used(v) {
        "pointer" => "with your pointer".into(),
        "" => "done".into(),
        u => format!("via {u}"),
    }
}

pub(crate) fn tool_defs() -> Vec<Value> {
    let r = json!({"type": "string", "description": "Element ref like e12 from the latest snapshot or find."});
    let observe = json!({"type": "string", "enum": ["none", "diff", "snapshot"], "description": "After the action, wait briefly for the screen to change and append what changed (diff) or the new tree (snapshot). Saves a separate snapshot call."});
    let target = |mut p: Value| {
        p["hwnd"] = json!({"type": ["integer", "string"], "description": "Window handle from list_windows (default: your keyboard target, else the foreground window)."});
        p["process"] = json!({"type": "string", "description": "Pick the window by process name (substring), e.g. chrome."});
        p["title"] =
            json!({"type": "string", "description": "Pick the window by title (substring)."});
        p
    };
    let n = |d: &str| json!({"type": "integer", "description": d});
    vec![
        json!({"name": "snapshot", "title": "Snapshot window as text",
            "description": "FASTEST way to see a window: a compact text accessibility tree (no pixels). Each interactable element has a ref like e12 with role, name, value, state and bounds; use the refs with click_element, type_into, select_option, scroll_to and focus. Invisible, offscreen and empty nodes are pruned. Browsers include the page URL. First call on a Chrome/Edge/Electron window can take ~1 s while the page builds its accessibility tree. Use screenshot only for canvas apps and games.",
            "inputSchema": schema(target(json!({"max_depth": n("Tree depth cap (default 24)."), "max_nodes": n("Node cap (default 400); raise it for long pages."), "include_offscreen": {"type": "boolean", "description": "Also list scrolled-out items."}, "bounds": {"type": "boolean", "description": "Print x,y,w,h of each element (default true); false saves tokens when you act by ref."}, "fresh": {"type": "boolean", "description": "Re-read the window instead of using the cached tree (cache is invalidated by UI events and expires after 2.5 s)."}})), &[]),
            "annotations": {"readOnlyHint": true}}),
        json!({"name": "find", "title": "Find elements",
            "description": "Search a window's tree by name text (case-insensitive substring of name or value) and/or role (button, edit, link, checkbox, ...) and return only the matches with refs. Cheaper than snapshot when you know what you want.",
            "inputSchema": schema(target(json!({"name": {"type": "string"}, "role": {"type": "string"}, "limit": n("Max matches (default 25)."), "bounds": {"type": "boolean", "description": "Print x,y,w,h of each match (default true)."}, "fresh": {"type": "boolean", "description": "Re-read the window instead of using the cached tree."}})), &[]),
            "annotations": {"readOnlyHint": true}}),
        json!({"name": "click_element", "title": "Click element",
            "description": "Click an element by ref. Uses its Invoke/Toggle/Select/Expand action when it has one (instant, works even when covered); otherwise clicks its centre with your own pointer. Your pointer moves to it either way.",
            "inputSchema": schema(json!({"ref": r, "button": {"type": "string", "enum": ["left", "right", "middle"]}, "count": n("1, 2 or 3 clicks (pointer clicks only)."), "mode": {"type": "string", "enum": ["auto", "pointer"], "description": "pointer = always a real click at the centre (e.g. to right-click or double-click)."}, "observe": observe}), &["ref"])}),
        json!({"name": "type_into", "title": "Type into element",
            "description": "Put text into an input by ref: sets its value directly when possible, otherwise focuses it and types with your keyboard. Works on windows that are covered by others and needs no earlier click. clear replaces the existing text; enter presses Enter afterwards (submit a search or form). Optional wpm or delay_ms paces the typing.",
            "inputSchema": schema(json!({"ref": r, "text": {"type": "string"}, "wpm": n("Optional typing speed in words per minute."), "delay_ms": n("Optional pause between characters (ms)."), "clear": {"type": "boolean"}, "enter": {"type": "boolean"}, "mode": {"type": "string", "enum": ["auto", "keyboard"], "description": "keyboard = always real key strokes."}, "observe": observe}), &["ref", "text"])}),
        json!({"name": "select_option", "title": "Select option",
            "description": "Choose an item of a dropdown/combo box/list by its visible text.",
            "inputSchema": schema(json!({"ref": r, "option": {"type": "string"}, "observe": observe}), &["ref", "option"])}),
        json!({"name": "scroll_to", "title": "Scroll element into view",
            "description": "Scroll an element (ref, e.g. one found with include_offscreen) into view.",
            "inputSchema": schema(json!({"ref": r, "observe": observe}), &["ref"])}),
        json!({"name": "focus", "title": "Focus element",
            "description": "Point your keyboard at an element by clicking it with your pointer (no side effects on buttons: use for inputs).",
            "inputSchema": schema(json!({"ref": r, "observe": observe}), &["ref"])}),
        json!({"name": "wait_for", "title": "Wait for a condition",
            "description": "Wait (polling, up to timeout_ms, default 5000) until an element matching name/role appears (or disappears with gone=true), or the window title / page URL contains a string. Returns as soon as it is true; use instead of fixed sleeps.",
            "inputSchema": schema(target(json!({"name": {"type": "string"}, "role": {"type": "string"}, "gone": {"type": "boolean", "description": "Wait for it to disappear."}, "title_contains": {"type": "string"}, "url_contains": {"type": "string"}, "timeout_ms": n("Default 5000, max 60000.")})), &[])}),
        json!({"name": "batch", "title": "Run several actions in one call",
            "description": "Run a list of steps with no model round trips: each step is {\"tool\": \"click_element\", \"ref\": \"e3\"}, {\"tool\": \"type_into\", \"ref\": \"e5\", \"text\": \"hi\", \"enter\": true}, {\"tool\": \"key\", \"keys\": \"ctrl+l\"}, {\"tool\": \"type_text\", ...}, {\"tool\": \"wait_for\", ...}, {\"tool\": \"wait\", \"ms\": 200}, or any other tool except screenshot. Stops at the first error and reports every step. Refs stay valid across steps unless a step changes the page; take a snapshot first and keep batches to one screen's worth. observe: diff|snapshot appends the screen state at the end. This is the main speed win.",
            "inputSchema": schema(json!({"steps": {"type": "array", "items": {"type": "object"}, "description": "Steps, each with a \"tool\" and that tool's arguments."}, "continue_on_error": {"type": "boolean"}, "bounds": {"type": "boolean", "description": "Default for the snapshot and find steps: print element bounds (default true)."}, "fresh": {"type": "boolean", "description": "Default for the snapshot and find steps: skip the tree cache."}, "observe": observe}), &["steps"])}),
    ]
}
