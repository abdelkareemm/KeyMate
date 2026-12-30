//! Messages exchanged inside the encrypted channel.
//!
//! Every decrypted record starts with one type byte: [`KIND_CONTROL`] (JSON [`Msg`]) or
//! [`KIND_FRAME`] (binary [`FrameHeader`] followed by a JPEG image, protocol 1 and 2) or [`KIND_VIDEO`]
//! (binary [`VideoHeader`] followed by a JPEG image or an H.264 access unit, protocol 3).
//! `docs/REMOTE-PROTOCOL.md` is the specification.

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// JSON control message record.
pub const KIND_CONTROL: u8 = 1;
/// Screen frame record.
pub const KIND_FRAME: u8 = 2;
/// Video record (protocol 3): [`VideoHeader`] then the encoded payload.
pub const KIND_VIDEO: u8 = 3;

/// Video codecs a stream can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    /// One baseline JPEG per frame; every frame is a keyframe. Understood by every peer.
    Jpeg,
    /// H.264 Annex-B access units (SPS/PPS in front of every keyframe), no B-frames.
    H264,
}

impl Codec {
    /// Name used in `Hello.codecs`, `Welcome.codec` and `SetCodec`.
    pub fn name(self) -> &'static str {
        match self {
            Codec::Jpeg => "jpeg",
            Codec::H264 => "h264",
        }
    }

    pub fn from_name(name: &str) -> Option<Codec> {
        match name {
            "jpeg" => Some(Codec::Jpeg),
            "h264" => Some(Codec::H264),
            _ => None,
        }
    }

    fn wire(self) -> u8 {
        match self {
            Codec::Jpeg => 0,
            Codec::H264 => 1,
        }
    }

    fn from_wire(b: u8) -> Option<Codec> {
        match b {
            0 => Some(Codec::Jpeg),
            1 => Some(Codec::H264),
            _ => None,
        }
    }
}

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
        /// Video codecs the client can decode, best first (protocol 3; absent = JPEG only).
        #[serde(default)]
        codecs: Vec<String>,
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
        /// Codec the host will stream (protocol 3; empty = JPEG in legacy `KIND_FRAME` records).
        #[serde(default)]
        codec: String,
    },
    /// Host → client: refused or ended (reason shown to the remote person).
    Denied { reason: String },
    /// Host → client while waiting for the host person to approve.
    Waiting,
    /// Host → client: permission changed.
    Permission { permission: Permission },
    /// Client → host.
    Input(Input),
    /// Client → host: frame `seq` was shown (flow control).
    Ack { seq: u64 },
    /// Either way: latency probe.
    Ping { t: u64 },
    Pong {
        t: u64,
        /// Sender's Unix milliseconds when it answered (protocol 3), so the pinger can estimate the clock offset
        /// between both computers; 0 from older peers.
        #[serde(default)]
        host_ms: u64,
    },
    /// Client → host (protocol version 3 and newer only; older hosts end the session on an unknown
    /// message): the size in pixels the viewer shows the picture at, so the host can downscale on the GPU.
    ViewSize { width: u16, height: u16 },
    /// Client → host (protocol 3): send a keyframe now (decoder lost sync, or the video was just opened).
    RequestKeyframe,
    /// Client → host (protocol 3): delivery feedback, every ~50 ms while video arrives (replaces `Ack`).
    Report(Report),
    /// Host → client (protocol 3): the stream continues in another codec (the next record is a keyframe).
    SetCodec { codec: String },
    /// Either way: orderly close.
    Bye { reason: String },
}

/// Delivery feedback of the viewer (protocol 3), the input of the host's congestion control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Report {
    /// Newest video frame id received.
    pub last_id: u64,
    /// Video payload bytes received since the connection began (not just this interval).
    pub bytes_total: u64,
    /// Frames received in this interval.
    pub frames: u32,
    /// Frame ids skipped in this interval (the host dropped them; TCP itself loses nothing).
    pub lost: u32,
    /// Interval length in milliseconds (viewer clock).
    pub interval_ms: u32,
    /// Sum over this interval's frames of (arrival gap − send gap) in microseconds: positive = the path queues
    /// more and more, negative = a queue drains.
    pub delay_trend_us: i32,
    /// Mean absolute deviation of the same per-frame values in microseconds.
    pub jitter_us: u32,
    /// Smallest (arrival − `sent_us`) of this interval's frames in microseconds, viewer clock minus host clock (so
    /// it carries the clock offset; only its changes matter). A queue on the path raises it; Wi-Fi stalls that
    /// delay a few frames do not. Absent from older viewers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_delay_us: Option<i64>,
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

/// Header of a video record (protocol 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoHeader {
    /// Strictly increasing from 1 per connection (gaps mean dropped frames).
    pub id: u64,
    /// Host Unix milliseconds when the screen was captured.
    pub capture_ms: u64,
    /// Host Unix microseconds when the record was written to the socket.
    pub sent_us: u64,
    /// Encoded picture size.
    pub width: u16,
    pub height: u16,
    pub codec: Codec,
    /// Decodable without earlier frames.
    pub keyframe: bool,
}

const VIDEO_HEADER_LEN: usize = 1 + 8 + 8 + 8 + 2 + 2 + 1 + 1;

/// Writes the send time into an encoded video record (the writer thread stamps it right before the socket write).
pub fn stamp_sent_us(record: &mut [u8], us: u64) {
    if record.first() == Some(&KIND_VIDEO) && record.len() >= VIDEO_HEADER_LEN {
        record[17..25].copy_from_slice(&us.to_le_bytes());
    }
}

/// Encodes a video record.
pub fn encode_video(h: &VideoHeader, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(VIDEO_HEADER_LEN + payload.len());
    v.push(KIND_VIDEO);
    v.extend_from_slice(&h.id.to_le_bytes());
    v.extend_from_slice(&h.capture_ms.to_le_bytes());
    v.extend_from_slice(&h.sent_us.to_le_bytes());
    v.extend_from_slice(&h.width.to_le_bytes());
    v.extend_from_slice(&h.height.to_le_bytes());
    v.push(h.codec.wire());
    v.push(h.keyframe as u8);
    v.extend_from_slice(payload);
    v
}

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
    Video(VideoHeader, &'a [u8]),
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
        Some(&KIND_VIDEO) if rec.len() >= VIDEO_HEADER_LEN => {
            let u64_at =
                |i: usize| u64::from_le_bytes(rec[i..i + 8].try_into().unwrap_or_default());
            let codec = Codec::from_wire(rec[29])
                .ok_or_else(|| Error::Protocol("unknown video codec".into()))?;
            Ok(Record::Video(
                VideoHeader {
                    id: u64_at(1),
                    capture_ms: u64_at(9),
                    sent_us: u64_at(17),
                    width: u16::from_le_bytes([rec[25], rec[26]]),
                    height: u16::from_le_bytes([rec[27], rec[28]]),
                    codec,
                    keyframe: rec[30] & 1 != 0,
                },
                &rec[VIDEO_HEADER_LEN..],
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
                codecs: vec!["h264".into(), "jpeg".into()],
            },
            Msg::RequestKeyframe,
            Msg::ViewSize {
                width: 1280,
                height: 720,
            },
            Msg::Report(Report {
                last_id: 5,
                bytes_total: 99,
                frames: 3,
                lost: 1,
                interval_ms: 50,
                delay_trend_us: -120,
                jitter_us: 40,
                min_delay_us: Some(-7),
            }),
            Msg::Pong { t: 1, host_ms: 2 },
            Msg::Input(Input::Move { x: 0.5, y: 0.25 }),
            Msg::Input(Input::Text {
                text: "héllo".into(),
            }),
            Msg::Welcome {
                host: "PC".into(),
                permission: Permission::FullInput,
                color: Some("#168BFF".into()),
                os: "Windows".into(),
                version: 3,
                codec: "h264".into(),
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
    fn video_round_trip() {
        let h = VideoHeader {
            id: 7,
            capture_ms: 1_700_000_000_123,
            sent_us: 1_700_000_000_456_789,
            width: 1920,
            height: 1080,
            codec: Codec::H264,
            keyframe: true,
        };
        let e = encode_video(&h, b"nal");
        assert_eq!(decode(&e).unwrap(), Record::Video(h, b"nal"));
        let mut bad = e.clone();
        bad[29] = 9;
        assert!(decode(&bad).is_err(), "unknown codec");
        assert!(decode(&e[..20]).is_err(), "short header");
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
        // protocol 2 Pong and Hello carry none of the protocol 3 fields
        assert!(matches!(
            decode(b"\x01{\"Pong\":{\"t\":5}}").unwrap(),
            Record::Msg(Msg::Pong { t: 5, host_ms: 0 })
        ));
        match decode(
            b"\x01{\"Hello\":{\"name\":\"A\",\"version\":2,\"min_version\":1,\"os\":\"Windows\"}}",
        )
        .unwrap()
        {
            Record::Msg(Msg::Hello { codecs, .. }) => assert!(codecs.is_empty()),
            other => panic!("{other:?}"),
        }
    }
}
