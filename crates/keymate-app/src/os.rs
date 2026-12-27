//! The OS backend the app talks to. Every backend exposes the same module paths and signatures
//! (see crates/keymate-platform and docs/rust/PLATFORM.md): `keymate-win32` on Windows, the stub elsewhere until
//! the macOS backend lands.

#[cfg(all(windows, feature = "router"))]
pub use keymate_win32::*;

#[cfg(target_os = "macos")]
pub use keymate_macos::*;

#[cfg(not(any(windows, target_os = "macos")))]
pub use keymate_platform::stub::*;
