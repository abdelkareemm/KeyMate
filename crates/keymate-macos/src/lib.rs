//! KeyMate macOS backend.
//!
//! Same module tree and signatures as `keymate-win32` (see `keymate-platform::stub` and
//! `artifacts/swarm-requests.md`), so the app selects it with one line in `crates/keymate-app/src/os.rs`.
//!
//! * [`logic`] is pure Rust (attribution ids, the pointer arbiter, keyboard matching, LaunchAgent plists). It builds and
//!   is unit-tested on every OS.
//! * Everything that touches macOS (IOHIDManager, CGEventTap, CGEvent injection, AppKit overlays, Accessibility,
//!   NSPasteboard, NSStatusItem) is compiled only for `target_os = "macos"`, so on Windows the crate is just `logic`.
//!
//! The honest design notes, permissions and limits are in `docs/MACOS.md`.

pub mod logic;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
