//! OS-independent parts of the macOS backend. Nothing here calls macOS, so it is tested on every host.

pub mod arbiter;
pub mod hidconv;
pub mod ids;
pub mod kbmatch;
pub mod keyroute;
pub mod plist;
