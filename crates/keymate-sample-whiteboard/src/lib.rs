//! KeyMate Whiteboard sample: a KeyMate-aware app where every user has their own cursor, pen and caret.
//!
//! `board` is the platform-free model; `main.rs` is the Win32/GDI shell. KeyMate is reached through the SDK\n//! client in `keymate-ipc` (protocol v1), configured by [`client_options`].

pub mod board;

pub const APP_NAME: &str = "KeyMate Whiteboard sample";
pub const LOCAL_USER: &str = "local";
/// Environment override for the SDK pipe name (without `\\.\pipe\`), used by tests and demos.
pub const PIPE_ENV: &str = "KEYMATE_SDK_PIPE";

/// SDK client options for the sample: claims input in its own window, default per-session pipe unless
/// [`PIPE_ENV`] names another one.
pub fn client_options() -> keymate_ipc::KeyMateClientOptions {
    let mut o = keymate_ipc::KeyMateClientOptions {
        app_name: APP_NAME.into(),
        claim_input: true,
        ..Default::default()
    };
    if let Some(p) = std::env::var(PIPE_ENV)
        .ok()
        .filter(|p| !p.trim().is_empty())
    {
        o.pipe_name = p;
    }
    o
}

pub const STATUS_LOCAL: &str =
    "KeyMate is not running — using this PC's mouse and keyboard. Start KeyMate and enable the SDK to collaborate.";
pub const STATUS_ROUTING: &str = "Connected to KeyMate — every user has their own cursor, pen and caret here. Click to type, drag to draw, Ctrl+Z undoes your own last item.";
pub const STATUS_IDLE: &str =
    "Connected to KeyMate — start shared-desktop routing to let everyone use this board at once.";

/// Status line for the bottom bar.
pub fn status_text(connected: bool, routing: bool, denial: Option<&str>) -> String {
    match (connected, routing, denial) {
        (true, true, _) => STATUS_ROUTING.to_string(),
        (true, false, _) => STATUS_IDLE.to_string(),
        (false, _, Some(why)) => {
            format!("KeyMate refused the connection: {why} — using this PC's mouse and keyboard.")
        }
        (false, _, None) => STATUS_LOCAL.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lines() {
        assert_eq!(status_text(false, false, None), STATUS_LOCAL);
        assert_eq!(status_text(true, true, None), STATUS_ROUTING);
        assert_eq!(status_text(true, false, Some("x")), STATUS_IDLE);
        assert!(status_text(false, true, Some("policy"))
            .starts_with("KeyMate refused the connection: policy"));
    }
}
