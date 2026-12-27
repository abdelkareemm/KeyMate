//! KeyMate core: the per-user input model, configuration persistence and collaboration policy.
//!
//! This crate is pure Rust with no operating-system calls on the event path and no input logging. It is a
//! port of `KeyMate.Core` (C#) plus the pure logic from `KeyMate.App/Features.cs` and `RoutingSettings.cs`.
//! JSON written by this crate is byte-compatible with the C# `System.Text.Json` output, so configuration
//! files are interchangeable between the two implementations.
#![forbid(unsafe_code)]

pub mod backend;
pub mod clipboard;
pub mod config;
pub mod conflict;
pub mod diagnostics;
pub mod drag;
pub mod engine;
mod error;
pub mod json;
pub mod keycodes;
pub mod layouts;
pub mod maps;
pub mod model;
pub mod ownership;
pub mod palettes;
pub mod portability;
pub mod presets;
pub mod routing;
pub mod rules;
pub mod shortcuts;
pub mod time;

pub use error::{Error, Result};
pub use maps::StrMap;
pub use model::*;
