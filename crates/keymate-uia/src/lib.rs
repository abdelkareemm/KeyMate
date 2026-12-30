//! UI Automation for KeyMate, isolated in a killable worker process.
//!
//! UIA calls into another application's provider can block indefinitely (a hung app hangs its provider). KeyMate
//! therefore never calls UIA in-process: [`client::run`] spawns `KeyMate.exe --automation-host`, writes one JSON
//! [`WorkerRequest`] line to its stdin, reads one JSON [`WorkerResponse`] line, and kills the worker on timeout.
//! The worker only uses control patterns (Invoke, Toggle, SelectionItem, Scroll, Value) and **never calls
//! `SetFocus`**, so automation never moves the shared keyboard focus away from another user.
//! Control names and values never leave the worker (`Target.Name` is always empty in responses).

pub mod client;
pub mod host;
pub mod protocol;
pub mod session;
#[cfg(windows)]
pub mod session_worker;
#[cfg(windows)]
pub mod worker;

pub use protocol::{Action, Target, WorkerRequest, WorkerResponse};

/// Argument that turns `KeyMate.exe` into the automation worker ([`host::worker_main`]).
pub const WORKER_ARG: &str = "--automation-host";
/// Extra argument that makes the worker a long-lived AI-seat session ([`session_worker`]).
pub const SESSION_ARG: &str = "--session";
/// Development/test build of the worker; used only when the running executable is not KeyMate itself (tests).
pub const WORKER_EXE: &str = "KeyMate.AutomationHost.exe";
/// Largest explicit value accepted for `SetValue` (1 MiB of UTF-16 code units, as in 0.2.0).
pub const MAX_VALUE_CHARS: usize = 1_048_576;
/// Largest request line the worker reads.
pub const MAX_REQUEST_CHARS: usize = 1_100_000;
/// Largest response line the client accepts.
pub const MAX_RESPONSE_CHARS: usize = 65_536;
