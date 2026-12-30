//! Messages exchanged inside the encrypted channel.
//!
//! Every decrypted record starts with one type byte: [`KIND_CONTROL`] (JSON [`Msg`]) or
//! [`KIND_FRAME`] (binary [`FrameHeader`] followed by a JPEG image).

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// JSON control message record.
pub const KIND_CONTROL: u8 = 1;
/// Screen frame record.
pub const KIND_FRAME: u8 = 2;

/// What a remote person may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Permission {
    /// Watch the screen only.
    #[default]
    ViewOnly,
    /// Own pointer: move, click, scroll, drag. No keyboard.
    PointerOnly,
    /// Own pointer and keyboard.
    FullInput,
}

impl Permission {
    pub fn label(self) -> &'static str {
        match self {
            Permission::ViewOnly => "View only",
            Permission::PointerOnly => "Pointer only",
            Permission::FullInput => "Pointer and keyboard",
        }
    }

    pub fn allows_pointer(self) -> bool {
        self != Permission::ViewOnly
    }

    pub fn allows_keyboard(self) -> bool {
        self == Permission::FullInput
    }

    pub const ALL: [Permission; 3] = [
        Permission::ViewOnly,
        Permission::PointerOnly,
        Permission::FullInput,
    ];
}

/// Mouse buttons a remote person can press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// Input from the remote person. Pointer positions are normalised to the streamed screen (0..=1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Input {
    Move { x: f32, y: f32 },
    Button { button: Button, down: bool },
    Wheel { delta: i32, horizontal: bool },
    Key { vk: u16, down: bool },
    Text { text: String },
}

/// Control messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Msg {
    /// Client → host, first encrypted record (key confirmation).
    Hello {
        name: String,
        /// Newest protocol version the client speaks.
        version: u32,
        /// Oldest protocol version the client still speaks (absent from version 1 clients: same as `version`).
        #[serde(default)]
        min_version: u32,
        /// Client OS name ([`crate::keys::Os::name`]); absent from version 1 clients.
        #[serde(default)]
        os: String,
    },
    /// Host → client: accepted.
    Welcome {
        host: String,
        permission: Permission,
        color: Option<String>,
        /// Host OS name, so the viewer can match shortcut keys (⌘ on a Mac host, Ctrl on Windows).
        #[serde(default)]
        os: String,
        /// Negotiated protocol version (0 from version 1 hosts).
        #[serde(default)]
        version: u32,
    },
    /// Host → client: refused or ended (reason shown to the remote person).
    Denied {
        reason: String,
    },
    /// Host → client while waiting for the host person to approve.
    Waiting,
    /// Host → client: permission changed.
    Permission {
        permission: Permission,
    },
    /// Client → host.
    Input(Input),
    /// Client → host: frame `seq` was shown (flow control).
    Ack {
        seq: u64,
    },
    /// Either way: latency probe.
    Ping {
        t: u64,
    },
    Pong {
        t: u64,
    },
    /// Client → host (protocol version 3 and newer only; older hosts end the session on an unknown
    /// message): the size in pixels the viewer shows the picture at, so the host can downscale on the GPU.
    ViewSize {
        width: u16,
        height: u16,
    },
    /// Either way: orderly close.
    Bye {
        reason: String,
    },
}

/// Header of a frame record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub seq: u64,
    /// Encoded image size.
    pub width: u16,
    pub height: u16,
}

const FRAME_HEADER_LEN: usize = 1 + 8 + 2 + 2;

/// Encodes a control message record.
pub fn encode_msg(m: &Msg) -> Vec<u8> {
    let mut v = vec![KIND_CONTROL];
    // Serialising these plain enums cannot fail.
    v.extend(serde_json::to_vec(m).unwrap_or_default());
    v
}

/// Encodes a frame record.
pub fn encode_frame(h: FrameHeader, jpeg: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(FRAME_HEADER_LEN + jpeg.len());
    v.push(KIND_FRAME);
    v.extend_from_slice(&h.seq.to_le_bytes());
    v.extend_from_slice(&h.width.to_le_bytes());
    v.extend_from_slice(&h.height.to_le_bytes());
    v.extend_from_slice(jpeg);
    v
}

/// A decoded record.
#[derive(Debug, PartialEq)]
pub enum Record<'a> {
    Msg(Msg),
    Frame(FrameHeader, &'a [u8]),
}

/// Decodes a decrypted record.
pub fn decode(rec: &[u8]) -> Result<Record<'_>> {
    match rec.first() {
        Some(&KIND_CONTROL) => serde_json::from_slice(&rec[1..])
            .map(Record::Msg)
            .map_err(|e| Error::Protocol(format!("bad control message: {e}"))),
        Some(&KIND_FRAME) if rec.len() >= FRAME_HEADER_LEN => {
            let seq = u64::from_le_bytes(rec[1..9].try_into().unwrap_or_default());
            let width = u16::from_le_bytes([rec[9], rec[10]]);
            let height = u16::from_le_bytes([rec[11], rec[12]]);
            Ok(Record::Frame(
                FrameHeader { seq, width, height },
                &rec[FRAME_HEADER_LEN..],
            ))
        }
        _ => Err(Error::Protocol("unknown record".into())),
    }
}

/// Windows virtual-key codes used by the viewer and host.
pub mod vk {
    pub const SHIFT: u16 = 0x10;
    pub const CONTROL: u16 = 0x11;
    pub const MENU: u16 = 0x12;
    pub const LWIN: u16 = 0x5B;
    pub const RWIN: u16 = 0x5C;
    pub const DELETE: u16 = 0x2E;

    /// Keys that a remote person may never send to a host running `host`: on Windows the Win key opens
    /// the host's Start menu for everyone (Ctrl+Alt+Del cannot be injected anyway). On a Mac the same
    /// virtual key is ⌘ Command, which every shortcut needs, so it is allowed there.
    pub fn is_blocked_on(host: crate::keys::Os, vk: u16) -> bool {
        host == crate::keys::Os::Windows && matches!(vk, LWIN | RWIN)
    }

    /// [`is_blocked_on`] for the OS this host runs.
    pub fn is_blocked(vk: u16) -> bool {
        is_blocked_on(crate::keys::Os::current(), vk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_round_trip() {
        for m in [
            Msg::Hello {
                name: "Ana".into(),
                version: 2,
                min_version: 1,
                os: "macOS".into(),
            },
            Msg::Input(Input::Move { x: 0.5, y: 0.25 }),
            Msg::Input(Input::Text {
                text: "héllo".into(),
            }),
            Msg::Welcome {
                host: "PC".into(),
                permission: Permission::FullInput,
                color: Some("#168BFF".into()),
                os: "Windows".into(),
                version: 2,
            },
            Msg::Ack { seq: 7 },
        ] {
            let e = encode_msg(&m);
            assert_eq!(decode(&e).unwrap(), Record::Msg(m));
        }
    }

    #[test]
    fn frame_round_trip() {
        let h = FrameHeader {
            seq: 99,
            width: 1600,
            height: 900,
        };
        let e = encode_frame(h, b"jpegbytes");
        assert_eq!(decode(&e).unwrap(), Record::Frame(h, b"jpegbytes"));
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(decode(&[]).is_err());
        assert!(decode(&[9, 1, 2]).is_err());
        assert!(decode(&[KIND_FRAME, 1]).is_err());
        assert!(decode(b"\x01{not json").is_err());
    }

    #[test]
    fn permissions() {
        assert!(!Permission::ViewOnly.allows_pointer());
        assert!(
            Permission::PointerOnly.allows_pointer() && !Permission::PointerOnly.allows_keyboard()
        );
        assert!(Permission::FullInput.allows_keyboard());
        use crate::keys::Os;
        assert!(vk::is_blocked_on(Os::Windows, vk::LWIN) && !vk::is_blocked_on(Os::Windows, 0x41));
        assert!(
            !vk::is_blocked_on(Os::MacOs, vk::LWIN),
            "Command must reach a Mac host"
        );
    }

    #[test]
    fn version_1_messages_still_decode() {
        // What a 0.3.0 build 28 viewer/host sends: no min_version / os / negotiated version fields.
        let hello = b"\x01{\"Hello\":{\"name\":\"Ana\",\"version\":1}}";
        match decode(hello).unwrap() {
            Record::Msg(Msg::Hello {
                version,
                min_version,
                os,
                ..
            }) => assert_eq!((version, min_version, os.as_str()), (1, 0, "")),
            other => panic!("{other:?}"),
        }
        let welcome =
            b"\x01{\"Welcome\":{\"host\":\"PC\",\"permission\":\"FullInput\",\"color\":null}}";
        assert!(matches!(
            decode(welcome).unwrap(),
            Record::Msg(Msg::Welcome { version: 0, .. })
        ));
    }
}
