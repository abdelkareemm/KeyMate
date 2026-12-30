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
//! * [`video`]: the `VideoSource` seam between capture/encode (JPEG, H.264) and the session transport.
//! * [`capture`]: GDI desktop capture (scaled) and JPEG encoding.
//! * [`host`]: listener, invites, approval, sessions, permission levels, kick.
//! * [`client`]: connection used by the Remote Desktop page ([`viewer`]).

#![deny(unsafe_op_in_unsafe_fn)]

pub mod bench;
pub mod capture;
pub mod client;
pub mod crypto;
pub mod decode;
pub mod h264;
pub mod host;
pub mod keys;
pub mod nv12_gl;
pub mod proto;
pub mod relay;
pub mod transport;
pub mod video;
pub mod viewer;

/// Default TCP port of the remote host.
pub const DEFAULT_PORT: u16 = 47411;

/// Newest protocol version this build speaks (sent in the encrypted hello).
///
/// * 1: 0.3.0 builds up to 28 (Windows only).
/// * 2: adds the OS names in `Hello`/`Welcome` (shortcut-key matching between Windows and macOS), the
///   negotiated version in `Welcome`, and ⌘ Command (VK_LWIN) as an allowed key on Mac hosts.
pub const PROTOCOL_VERSION: u32 = 3;

/// First protocol version whose hosts understand [`proto::Msg::ViewSize`].
pub const VIEW_SIZE_VERSION: u32 = 3;

/// Oldest protocol version this build still accepts.
pub const MIN_PROTOCOL_VERSION: u32 = 1;

/// Picks the version both sides speak: the newest version in both `[client_min, client_max]` and
/// `[MIN_PROTOCOL_VERSION, PROTOCOL_VERSION]`, or `None` if the ranges do not overlap (the host then
/// refuses with a message telling the person which side to update). `client_min` 0 means a version 1
/// client that only speaks `client_max`.
pub fn negotiate(client_max: u32, client_min: u32) -> Option<u32> {
    let client_min = if client_min == 0 {
        client_max
    } else {
        client_min
    };
    let v = client_max.min(PROTOCOL_VERSION);
    (v >= client_min.max(MIN_PROTOCOL_VERSION) && client_min <= client_max).then_some(v)
}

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
    /// An OS API failed (Windows or macOS; the name is kept for compatibility).
    Win32(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // macOS Local Network privacy fails LAN connections with EHOSTUNREACH until KeyMate is allowed
            Error::Io(e) if cfg!(target_os = "macos") && e.raw_os_error() == Some(65) => write!(
                f,
                "network error: {e}. If the other computer is on this network, allow KeyMate in System \
                 Settings → Privacy & Security → Local Network"
            ),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_negotiation() {
        assert_eq!(
            negotiate(PROTOCOL_VERSION, MIN_PROTOCOL_VERSION),
            Some(PROTOCOL_VERSION)
        );
        assert_eq!(negotiate(1, 0), Some(1), "build 28 viewers keep working");
        assert_eq!(
            negotiate(PROTOCOL_VERSION + 5, 1),
            Some(PROTOCOL_VERSION),
            "newer viewer"
        );
        assert_eq!(
            negotiate(PROTOCOL_VERSION + 5, PROTOCOL_VERSION + 1),
            None,
            "too new"
        );
        assert_eq!(negotiate(0, 0), None);
        assert_eq!(negotiate(3, 5), None, "nonsense range");
    }
}
