//! Compile-time contract for OS backends. Each backend implements these on its concrete types
//! (`keymate_win32::RawInputService`, `keymate_win32::router::RouterHandle`, and the macOS equivalents), so a
//! missing or mismatched method is a build error on that OS rather than a surprise at run time. The app calls the
//! concrete types directly (no dynamic dispatch on input paths); the traits also let tests drive a fake backend.

use crate::device::InputDevice;
use crate::geom::RectI;
use crate::router::{PointerSnapshot, RouterOptions, RouterStats};

/// The input service: one thread that reads every keyboard and pointer and attributes it to a device.
pub trait InputServiceApi {
    fn devices(&self) -> Vec<InputDevice>;
    fn refresh_devices(&self);
    /// While on, local physical input is swallowed (remote-only sessions).
    fn set_suppress_local(&self, on: bool);
    fn packets_read(&self) -> u64;
    fn dropped_packets(&self) -> u64;
}

/// The shared-desktop router attached to an input service.
pub trait RouterApi {
    fn configure(&self, opts: RouterOptions);
    fn options(&self) -> RouterOptions;
    fn start_routing(&self);
    fn stop_routing(&self);
    fn is_active(&self) -> bool;
    fn mouse_routing_active(&self) -> bool;
    fn keyboard_routing_active(&self) -> bool;
    fn snapshot(&self) -> Vec<PointerSnapshot>;
    fn stats(&self) -> RouterStats;
    fn reset_latency_stats(&self);
    fn release_user(&self, user: &str);
    fn place_user(&self, user: &str, x: f64, y: f64);
    fn set_keyboard_target(&self, user: &str, window: isize);
    fn post_text(&self, user: &str, text: &str) -> bool;
    fn set_user_bounds(&self, user: &str, bounds: Option<RectI>);
    fn refresh_owners(&self);
    fn clamp_to_monitors(&self, x: f64, y: f64) -> (f64, f64);
    fn status(&self) -> Option<String>;
}
