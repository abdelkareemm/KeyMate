//! UI Automation for KeyMate, isolated in a killable worker process.
//!
//! UIA calls into another application's provider can block indefinitely (a hung app hangs its provider). KeyMate
//! therefore never calls UIA in-process: [`client::run`] spawns `KeyMate.AutomationHost.exe`, writes one JSON
//! [`WorkerRequest`] line to its stdin, reads one JSON [`WorkerResponse`] line, and kills the worker on timeout.
//! The worker only uses control patterns (Invoke, Toggle, SelectionItem, Scroll, Value) and **never calls
//! `SetFocus`**, so automation never moves the shared keyboard focus away from another user.
//! Control names and values never leave the worker (`Target.Name` is always empty in responses).

pub mod client;
pub mod protocol;
#[cfg(windows)]
pub mod worker;

pub use protocol::{Action, Target, WorkerRequest, WorkerResponse};

/// File name of the worker next to KeyMate.exe.
pub const WORKER_EXE: &str = "KeyMate.AutomationHost.exe";
/// Largest explicit value accepted for `SetValue` (1 MiB of UTF-16 code units, as in 0.2.0).
pub const MAX_VALUE_CHARS: usize = 1_048_576;
/// Largest request line the worker reads.
pub const MAX_REQUEST_CHARS: usize = 1_100_000;
/// Largest response line the client accepts.
pub const MAX_RESPONSE_CHARS: usize = 65_536;
