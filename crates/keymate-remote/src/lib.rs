//! KeyMate remote participants.
//!
//! A person on another computer on the same network joins the shared desktop as a *seat*: they see a
//! live, encrypted stream of the desktop and their mouse and keyboard become one more independent
//! KeyMate person (own coloured pointer, own keyboard target), routed through the same router paths
//! as a local device via the KeyMate seat API.
//!
//! * [`crypto`]: SPAKE2 pairing from a 6-digit code, HKDF-SHA256 key schedule, ChaCha20-Poly1305
//!   channel with implicit counter nonces (tampering, replay and reordering are rejected).
//! * [`proto`]: message types and framing.
//! * [`capture`]: GDI desktop capture (scaled) and JPEG encoding.
//! * [`host`]: listener, invites, approval, sessions, permission levels, kick.
//! * [`client`]: connection used by `KeyMate.Remote.exe`.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod capture;
pub mod client;
pub mod crypto;
pub mod host;
pub mod proto;

/// Default TCP port of the remote host.
pub const DEFAULT_PORT: u16 = 47411;

/// Protocol version exchanged in the encrypted hello.
pub const PROTOCOL_VERSION: u32 = 1;

/// Errors of the remote subsystem.
#[derive(Debug)]
pub enum Error {
    /// Socket or file error.
    Io(std::io::Error),
    /// Pairing failed: wrong code, or a peer that is not KeyMate.
    Pairing(&'static str),
    /// An encrypted message failed authentication (tampered, replayed, reordered, wrong key).
    Crypto,
    /// A malformed or oversized message.
    Protocol(String),
    /// The host refused the connection.
    Denied(String),
    /// A Windows API failed.
    Win32(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "network error: {e}"),
            Error::Pairing(m) => write!(f, "pairing failed: {m}"),
            Error::Crypto => f.write_str("a message failed authentication"),
            Error::Protocol(m) => write!(f, "protocol error: {m}"),
            Error::Denied(m) => write!(f, "the host refused the connection: {m}"),
            Error::Win32(api) => write!(f, "{api} failed"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// Result alias.
pub type Result<T> = std::result::Result<T, Error>;
