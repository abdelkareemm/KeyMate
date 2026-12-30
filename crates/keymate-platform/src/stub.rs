//! Placeholder backend for operating systems without a native KeyMate backend yet.
//!
//! It has the same module tree and signatures as `keymate-win32` (and `keymate-macos`), so the app compiles
//! everywhere. Everything that needs the OS returns [`Error::Unsupported`] or an empty result, so the app starts,
//! shows its UI and explains that sharing is not available instead of crashing.

#![allow(clippy::unused_self, clippy::needless_pass_by_value)]

use std::sync::mpsc::SyncSender;

pub use crate::device::{device_id, DeviceKind, InputDevice, UNATTRIBUTED_POINTER_ID};
pub use crate::input::{RawPacket, RawPayload, ServiceEvent};
pub use crate::markers::*;

/// Error type of the stub backend.
#[derive(Debug)]
pub enum Error {
    /// This feature has no implementation on this operating system yet.
    Unsupported(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unsupported(what) => {
                write!(f, "{what} is not supported on {} yet", crate::OS_NAME)
            }
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Input service: delivers per-device packets. The stub never delivers any.
pub struct RawInputService(());

impl RawInputService {
    pub fn start(events: SyncSender<ServiceEvent>) -> Result<Self> {
        Self::start_with(Some(events))
    }

    pub fn start_with(_events: Option<SyncSender<ServiceEvent>>) -> Result<Self> {
        Err(Error::Unsupported("Per-device input"))
    }

    pub fn devices(&self) -> Vec<InputDevice> {
        Vec::new()
    }

    pub fn refresh_devices(&self) {}

    pub fn set_suppress_local(&self, _on: bool) {}

    pub fn hwnd(&self) -> isize {
        0
    }

    pub fn dropped_packets(&self) -> u64 {
        0
    }

    pub fn packets_read(&self) -> u64 {
        0
    }

    pub fn injected_handleless_dropped(&self) -> u64 {
        0
    }

    pub fn stop(self) {}
}

impl crate::InputServiceApi for RawInputService {
    fn devices(&self) -> Vec<InputDevice> {
        Vec::new()
    }
    fn refresh_devices(&self) {}
    fn set_suppress_local(&self, _on: bool) {}
    fn packets_read(&self) -> u64 {
        0
    }
    fn dropped_packets(&self) -> u64 {
        0
    }
}

pub mod clipboard {
    use std::sync::Arc;

    pub use crate::clipboard::{ClipboardSlotInfo, ClipboardStats};

    /// Per-person clipboard broker. The stub keeps nothing.
    pub struct ClipboardBroker(());

    impl ClipboardBroker {
        pub fn start() -> super::Result<ClipboardBroker> {
            Err(super::Error::Unsupported("Per-person clipboard"))
        }
        pub fn note_copy(&self, _user: &Arc<str>) {}
        pub fn note_click(&self, _user: &Arc<str>) {}
        pub fn request(&self, _user: &Arc<str>) -> Option<u64> {
            None
        }
        pub fn is_done(&self, _ticket: u64) -> bool {
            true
        }
        pub fn transfer(&self, _from: &str, _to: &Arc<str>) -> bool {
            false
        }
        pub fn clear_user(&self, _user: &str) {}
        pub fn slots(&self) -> Vec<ClipboardSlotInfo> {
            Vec::new()
        }
        pub fn stats(&self) -> ClipboardStats {
            ClipboardStats::default()
        }
    }
}

pub mod cursors {
    pub fn is_hidden() -> bool {
        false
    }
    pub fn hide_system_cursor() -> bool {
        false
    }
    pub fn restore_system_cursor() -> bool {
        true
    }
    pub fn restore_if_marker_present() -> bool {
        false
    }
}

pub mod desktop {
    pub use crate::geom::{DesktopWindow, Monitor, RectI};

    pub fn set_per_monitor_v2() -> bool {
        true
    }
    pub fn virtual_screen() -> RectI {
        RectI {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }
    pub fn monitors() -> Vec<Monitor> {
        let r = virtual_screen();
        vec![Monitor {
            bounds: r,
            work: r,
            primary: true,
        }]
    }
    pub fn enumerate_windows() -> Vec<DesktopWindow> {
        Vec::new()
    }
    pub fn move_window(_handle: isize, _bounds: RectI) -> super::Result<()> {
        Err(super::Error::Unsupported("Moving windows"))
    }
    pub fn window_at(_x: i32, _y: i32) -> isize {
        0
    }
}

pub mod util {
    use std::sync::OnceLock;
    use std::time::Instant;

    fn epoch() -> Instant {
        static E: OnceLock<Instant> = OnceLock::new();
        *E.get_or_init(Instant::now)
    }

    pub fn tick_ms() -> u64 {
        epoch().elapsed().as_millis() as u64
    }
    pub fn qpc() -> i64 {
        epoch().elapsed().as_nanos() as i64
    }
    pub fn qpc_freq() -> i64 {
        1_000_000_000
    }
    pub fn qpc_to_us(ticks: i64) -> f64 {
        ticks as f64 / 1000.0
    }
    pub fn root(h: isize) -> isize {
        h
    }
    pub fn window_pid(_h: isize) -> u32 {
        0
    }
    pub fn window_title(_h: isize) -> String {
        String::new()
    }
    pub fn class_name(_h: isize) -> String {
        String::new()
    }
    pub fn process_name(_pid: u32) -> String {
        String::new()
    }
}

pub mod router {
    use std::sync::Arc;

    use crate::geom::RectI;
    pub use crate::router::*;

    /// Starts routing on an input service. The stub cannot route.
    pub struct SharedDesktopRouter;

    impl SharedDesktopRouter {
        pub fn start(
            _service: &super::RawInputService,
            _opts: RouterOptions,
            _owner_of: OwnerOf,
            _sensitivity_of: SensitivityOf,
        ) -> super::Result<RouterHandle> {
            Err(super::Error::Unsupported("Shared-desktop routing"))
        }
    }

    pub fn double_click_ms(v: f64) -> u32 {
        if v > 0.0 {
            v as u32
        } else {
            500
        }
    }

    /// Never constructed by the stub; exists so the app's code type-checks.
    pub struct RouterHandle {
        opts: RouterOptions,
    }

    impl RouterHandle {
        pub fn configure(&self, _opts: RouterOptions) {}
        pub fn options(&self) -> RouterOptions {
            self.opts.clone()
        }
        pub fn start_routing(&self) {}
        pub fn stop_routing(&self) {}
        pub fn is_active(&self) -> bool {
            false
        }
        pub fn mouse_routing_active(&self) -> bool {
            false
        }
        pub fn keyboard_routing_active(&self) -> bool {
            false
        }
        pub fn clipboard(&self) -> Option<Arc<super::clipboard::ClipboardBroker>> {
            None
        }
        pub fn snapshot(&self) -> Vec<PointerSnapshot> {
            Vec::new()
        }
        pub fn stats(&self) -> RouterStats {
            RouterStats::default()
        }
        pub fn reset_latency_stats(&self) {}
        pub fn release_user(&self, _user: &str) {}
        pub fn place_user(&self, _user: &str, _x: f64, _y: f64) {}
        pub fn set_keyboard_target(&self, _user: &str, _hwnd: isize) {}
        pub fn post_text(&self, _user: &str, _text: &str) -> bool {
            false
        }
        pub fn coordinated_text_top(&self, _user: &str) -> isize {
            0
        }
        pub fn type_background(&self, _user: &str, _text: &str) -> bool {
            false
        }
        pub fn set_user_bounds(&self, _user: &str, _bounds: Option<RectI>) {}
        pub fn refresh_owners(&self) {}
        pub fn clamp_to_monitors(&self, x: f64, y: f64) -> (f64, f64) {
            (x, y)
        }
        pub fn status(&self) -> Option<String> {
            Some("Shared-desktop routing is not supported on this OS yet".into())
        }
        pub fn run_on_input_thread(&self, f: impl FnOnce() + Send + 'static) {
            f();
        }
        pub fn router_hwnd(&self) -> isize {
            0
        }
        pub fn stop(self) {}
    }

    pub mod seat {
        pub use crate::markers::SeatMouseButton;

        pub fn virtual_screen() -> (i32, i32, i32, i32) {
            (0, 0, 1920, 1080)
        }
        pub fn move_to(_seat: u8, _x: i32, _y: i32) -> bool {
            false
        }
        pub fn button(_seat: u8, _b: SeatMouseButton, _down: bool) -> bool {
            false
        }
        pub fn wheel(_seat: u8, _delta: i32, _horizontal: bool) -> bool {
            false
        }
        pub fn key_event(_seat: u8, _vk: u16, _up: bool) -> bool {
            false
        }
        pub fn type_char(_seat: u8, _c: char) -> bool {
            false
        }
    }
}

/// Status item (tray / menu bar). The stub shows nothing.
pub mod tray {
    pub use crate::tray::{MenuEntry, TrayCallback, TrayEvent};

    pub struct StatusItem(());

    impl StatusItem {
        /// `icon_rgba` is `size`×`size` straight RGBA.
        pub fn start(
            _tooltip: &str,
            _icon_rgba: Vec<u8>,
            _size: u32,
            _on_event: TrayCallback,
        ) -> super::Result<StatusItem> {
            Err(super::Error::Unsupported("The menu-bar icon"))
        }
        pub fn set_menu(&self, _menu: Vec<MenuEntry>) {}
        pub fn set_tooltip(&self, _tooltip: &str) {}
    }
}

/// Sleep / wake and session lock notifications. The stub never reports any.
pub mod power {
    pub use crate::power::{SystemCallback, SystemEvent};

    /// Starts watching; `on_event` runs on a backend thread and must not block for long.
    pub fn watch(_on_event: SystemCallback) -> super::Result<()> {
        Err(super::Error::Unsupported("Sleep and lock notifications"))
    }
}

/// Global emergency shortcut (Ctrl+Alt+F11 on Windows, Ctrl+Option+F11 on macOS).
pub mod hotkey {
    /// Starts listening; `on_press` runs on a backend thread.
    pub fn watch_emergency(_on_press: Box<dyn Fn() + Send + 'static>) -> super::Result<()> {
        Err(super::Error::Unsupported("The emergency shortcut"))
    }
}

/// Screen capture for agent seats and remote viewers.
pub mod capture {
    /// Top-down 32-bit BGRA pixels of `rect` (virtual-screen coordinates), `width*height*4` bytes.
    pub fn screen_bgra(_rect: crate::geom::RectI) -> super::Result<Vec<u8>> {
        Err(super::Error::Unsupported("Screen capture"))
    }
}
