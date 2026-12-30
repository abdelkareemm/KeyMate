//! Window and app management tools: `activate_window`, `minimize_window`, `restore_window`, `open_url`, `launch`.
//! The seat backend (`Seat::window`) does the work on the shared desktop; this module validates arguments,
//! builds the request and renders the answer (including the page URL of browsers, so no extra snapshot is needed).

use super::{int, parse_hwnd, schema, text, Seat, Server};
use serde_json::{json, Value};

pub(crate) const WINDOW_TOOLS: [&str; 5] = [
    "activate_window",
    "minimize_window",
    "restore_window",
    "open_url",
    "launch",
];

pub(crate) fn is_window_tool(n: &str) -> bool {
    WINDOW_TOOLS.contains(&n)
}

/// Processes whose window title is not enough: their page URL is read from the accessibility tree.
const BROWSERS: [&str; 7] = [
    "chrome", "msedge", "firefox", "brave", "opera", "vivaldi", "safari",
];

pub(crate) fn is_browser(process: &str) -> bool {
    let p = process.to_lowercase();
    BROWSERS.iter().any(|b| p.contains(b))
}

pub(crate) use keymate_ipc::seat::{validate_app, validate_url};

fn hwnd_arg(a: &Value) -> Option<i64> {
    a.get("hwnd")
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(parse_hwnd)))
}

pub(crate) fn tool_defs() -> Vec<Value> {
    let target = |mut p: Value| {
        p["hwnd"] = json!({"type": ["integer", "string"], "description": "Window handle from list_windows."});
        p["title"] = json!({"type": "string", "description": "Pick the window by title (substring), minimized ones included."});
        p["process"] = json!({"type": "string", "description": "Pick the window by process name (substring), e.g. chrome."});
        p
    };
    vec![
        json!({"name": "activate_window", "title": "Bring a window to the front",
            "description": "Restore a window if it is minimized, bring it to the foreground and point your keyboard at it. Use this when a window is covered (list_windows shows it but clicks land on the window above) instead of minimizing the windows in front. Returns the window's title and, for browsers, the page URL. Answers 'deferred' without changing anything when a person used the current foreground window in the last moments; try again shortly.",
            "inputSchema": schema(target(json!({})), &[])}),
        json!({"name": "minimize_window", "title": "Minimize a window",
            "description": "Minimize a window. Prefer activate_window on the one you need; minimizing other people's windows disturbs them.",
            "inputSchema": schema(target(json!({})), &[])}),
        json!({"name": "restore_window", "title": "Restore a minimized window",
            "description": "Restore a minimized or maximized window to its normal size without bringing it to the front (use activate_window for that).",
            "inputSchema": schema(target(json!({})), &[])}),
        json!({"name": "open_url", "title": "Open a web address",
            "description": "Open an http:// or https:// address in a browser on the shared desktop, as a person at the PC would, and return the new window's handle once it is up. Other schemes (file:, javascript:, ...) are refused.",
            "inputSchema": schema(json!({"url": {"type": "string"}, "browser": {"type": "string", "description": "Browser process name, e.g. chrome or msedge (default: the system default browser)."}}), &["url"])}),
        json!({"name": "launch", "title": "Start an app",
            "description": "Start an installed app by name (a running program's name from list_windows, or a Start-menu app such as \"Notepad\"), wait for its window and return the handle. Arbitrary paths and command lines are refused.",
            "inputSchema": schema(json!({"app": {"type": "string", "description": "App name, e.g. notepad, calc, Visual Studio Code."}}), &["app"])}),
    ]
}

impl<S: Seat> Server<S> {
    pub(crate) fn window_tool(&mut self, name: &str, a: &Value) -> Result<Vec<Value>, String> {
        let mut req = json!({});
        match name {
            "open_url" => {
                let url = a.get("url").and_then(Value::as_str).ok_or("missing url")?;
                req["op"] = json!("open_url");
                req["url"] = json!(validate_url(url)?);
                if let Some(b) = a.get("browser").and_then(Value::as_str) {
                    req["browser"] = json!(validate_app(b)?);
                }
            }
            "launch" => {
                let app = a.get("app").and_then(Value::as_str).ok_or("missing app")?;
                req["op"] = json!("launch");
                req["app"] = json!(validate_app(app)?);
            }
            _ => {
                req["op"] = json!(name.trim_end_matches("_window"));
                if let Some(h) = hwnd_arg(a) {
                    req["hwnd"] = json!(h);
                }
                for k in ["title", "process"] {
                    if let Some(v) = a.get(k).and_then(Value::as_str).filter(|v| !v.is_empty()) {
                        req[k] = json!(v);
                    }
                }
                if req.get("hwnd").is_none()
                    && req.get("title").is_none()
                    && req.get("process").is_none()
                {
                    return Err("give hwnd (from list_windows), title or process".into());
                }
            }
        }
        let v = self.seat.window(&req)?;
        let hwnd = v["hwnd"].as_i64().unwrap_or(0);
        let title = v["title"].as_str().unwrap_or("");
        let process = v["process"].as_str().unwrap_or("");
        let mut url = v["url"].as_str().map(str::to_string);
        if url.is_none()
            && matches!(name, "activate_window" | "open_url" | "launch")
            && is_browser(process)
        {
            // best effort: the page URL comes with a one-node snapshot
            if let Ok(s) = self
                .seat
                .ui(&json!({"op": "snapshot", "hwnd": hwnd, "max_nodes": 1}))
            {
                url = s["url"].as_str().map(str::to_string);
            }
        }
        let what = match name {
            "activate_window" => "Brought to the front and pointed your keyboard at",
            "minimize_window" => "Minimized",
            "restore_window" => "Restored",
            "open_url" => "Opened",
            _ => "Started",
        };
        let mut out = format!("{what} window {hwnd} \"{title}\" ({process})");
        if let Some(u) = url {
            out.push_str(&format!(" at {u}"));
        }
        if let Some(ms) = int(&v, "waited_ms") {
            out.push_str(&format!(" after {ms} ms"));
        }
        out.push('.');
        Ok(vec![text(&out)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_are_recognised() {
        assert!(is_browser("msedge") && is_browser("Chrome") && !is_browser("code"));
    }
}
