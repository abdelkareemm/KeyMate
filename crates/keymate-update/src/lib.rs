//! KeyMate self-update.
//!
//! * [`version`]: which build is newer (build number baked in at compile time, semver as the fallback).
//! * [`manifest`]: the signed `latest.json`: Ed25519 signature check, parsing, asset choice per OS and architecture.
//! * [`http`]: HTTPS-only transport through the system `curl` (no TLS stack inside KeyMate, nothing but a generic
//!   `KeyMate-Updater` User-Agent is ever sent).
//! * [`check`] and [`download`]: find the newest release and fetch an asset, verifying size and SHA-256.
//! * [`swap`]: replace files or an app bundle with a rename-based journal that rolls back on any failure.
//! * [`apply`]: the detached `--apply-update` helper that waits for the app, swaps, and relaunches.
//! * [`updater`]: the background worker the app drives (periodic check, manual check, download).
//!
//! See docs/UPDATES.md.

pub mod apply;
pub mod b64;
pub mod check;
pub mod download;
pub mod http;
pub mod install;
pub mod manifest;
pub mod prefs;
pub mod swap;
pub mod updater;
pub mod version;

/// GitHub repository the releases come from.
pub const REPO: &str = "abdelkareemm/KeyMate";
/// The only identification the updater sends.
pub const USER_AGENT: &str = "KeyMate-Updater";
/// Ed25519 public key (32 raw bytes, base64) that every manifest must be signed with. The private half lives only in
/// the `UPDATE_SIGNING_KEY` GitHub Actions secret.
pub const PUBLIC_KEY_B64: &str = "iNHZ5ssj8aYXW0Qyh4jo3gSYIwDBet4gNCyWnJTkgCE=";

/// The embedded public key as bytes.
pub fn public_key() -> [u8; 32] {
    let v = b64::decode(PUBLIC_KEY_B64).expect("embedded key is valid base64");
    v.try_into().expect("embedded key is 32 bytes")
}

/// The updater's error type is a plain message: every error ends up in a status line or a log.
pub type Result<T> = std::result::Result<T, String>;
