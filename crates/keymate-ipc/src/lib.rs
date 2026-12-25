//! KeyMate local SDK protocol (port of `KeyMate.Sdk` and the app's `SdkServer`).
//!
//! - [`protocol`]: length-prefixed UTF-8 JSON frames and the message set (platform independent).
//! - [`server`]: the app-side server that forwards each user's pointer, buttons, wheel and keys to KeyMate-aware apps.
//! - [`client`]: the client used by KeyMate-aware apps.
//! - [`seat`], [`seat_server`], [`seat_client`]: external seats (AI agents, remote participants) with their own
//!   pointer and keyboard.
//!
//! Named pipes are used directly through `windows-sys` with overlapped I/O; there is no async runtime.
#![deny(unsafe_op_in_unsafe_fn)]

pub mod protocol;
pub mod seat;

#[cfg(windows)]
pub mod client;
#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
pub mod seat_client;
#[cfg(windows)]
pub mod seat_server;
#[cfg(windows)]
pub mod server;

pub use protocol::{
    Button, ButtonEvent, KeyEvent, Message, Modifiers, Pointer, ProtocolError, SdkUser, Welcome,
    WheelEvent, MAX_FRAME_BYTES, PROTOCOL_VERSION,
};

#[cfg(windows)]
pub use client::{ClientEvent, KeyMateClient, KeyMateClientOptions, RawConnection};
#[cfg(windows)]
pub use seat_client::{SeatClient, SeatError};
#[cfg(windows)]
pub use seat_server::{SeatHandler, SeatPeer, SeatServer};
#[cfg(windows)]
pub use server::{
    InputPacket, PacketKind, PointerUpdate, SdkClientInfo, SdkServer, SdkServerOptions,
    ServerEvent, WindowSystem,
};
