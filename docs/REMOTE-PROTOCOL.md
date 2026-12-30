# Remote Desktop wire protocol

Source of truth: `crates/keymate-remote/src/proto.rs` (messages), `crypto.rs` (records on the wire),
`video.rs` (the host's video source seam). This document is what RD-ENCODE (host encode) and RD-VIEWER
(decode, render) build against.

## Layers

1. **TCP** (direct, or through the relay, which only forwards bytes). `TCP_NODELAY` on both ends.
2. **Handshake**: SPAKE2 with the 6-digit code, then HKDF keys, one per direction (see `REMOTE.md`).
3. **Encrypted records**: `u32 LE length | ChaCha20-Poly1305 ciphertext` (counter nonces, max 8 MiB).
4. **Plaintext record** = `kind: u8` + body.

| kind | name | body |
|------|------|------|
| 1 | `KIND_MSG` | one JSON `Msg` (serde externally tagged) |
| 2 | `KIND_FRAME` | legacy JPEG frame, protocol 1 and 2: `u64 seq, u16 w, u16 h` + JPEG |
| 3 | `KIND_VIDEO` | protocol 3 video: `VideoHeader` + payload |

## Versions

`Hello{version, min_version}` / `Welcome{version}`: both sides speak `min(highest)`; the host refuses a
viewer whose range does not overlap. Protocol 1/2 viewers only understand `KIND_FRAME` JPEG and `Ack`.
**New `Msg` variants must only be sent to a peer that negotiated version 3**, an old peer treats an unknown
variant as a protocol error and disconnects.

## Protocol 3 additions

### Codec negotiation
* `Hello.codecs: [string]`, what the viewer can decode, best first (`"h264"`, `"jpeg"`). Absent = JPEG only.
* `Welcome.codec: string`, what the host will stream. Empty = legacy JPEG in `KIND_FRAME` records.
* The host picks the first codec of the viewer's list it can produce (`video::choose_codec`).
* `SetCodec{codec}` (host -> viewer): the stream switches, the next record is a keyframe of the new codec.

### Video record (`KIND_VIDEO`, 31-byte header, little endian)

| offset | field |
|--------|-------|
| 0 | kind = 3 |
| 1 | `id: u64`, from 1, strictly increasing per connection; gaps = the host dropped frames |
| 9 | `capture_ms: u64`, host Unix milliseconds when the screen was captured |
| 17 | `sent_us: u64`, host Unix microseconds when the record was written to the socket |
| 25 | `width: u16`, `height: u16`, encoded picture size |
| 29 | `codec: u8` (0 JPEG, 1 H.264) |
| 30 | `flags: u8`, bit 0 = keyframe |
| 31 | payload |

Payload: a JPEG image, or **one H.264 Annex-B access unit** (start codes, SPS+PPS in front of every keyframe,
no B-frames, so decode order = display order). JPEG frames are always keyframes.

### Viewer -> host
* `RequestKeyframe`, the decoder lost sync (a delta was dropped, decode error) or just started. The host
  answers with a keyframe as soon as the encoder can make one.
* `ViewSize{width,height}`, pixels of the area the viewer draws the video in; sent after connecting and after
  every resize. The host may scale the stream down to it (never up).
* `Report`, delivery feedback every ~50 ms while video arrives. Replaces `Ack`:
  `last_id, bytes_total` (video payload bytes received so far), `frames`, `lost` (ids skipped in the interval),
  `interval_ms`, `delay_trend_us` (sum of arrival-gap minus send-gap over the interval's frames),
  `jitter_us`. The host derives delivery rate, bytes in flight and the queueing trend from it.
* `Ping{t}` / `Pong{t, host_ms}`: round trip; `host_ms` lets the pinger estimate the clock offset (glass-to-glass
  latency = present time - `capture_ms` - offset).

### Host behaviour (transport)
* A dedicated writer thread owns the socket. Control records (Pong, Welcome, permission, cursor) go first, video
  after, so input feedback never waits behind a frame. The reader thread handles `Ping`, `Report` and input
  without waiting for video.
* Video goes through a bounded queue. JPEG: the oldest frame is dropped. H.264: when the queue overflows the
  queue is cleared and the next frame is forced to be a keyframe (deltas are never sent without their reference).
* No ack per frame: the host sends while `bytes in flight < congestion window`, window =
  delivery rate x (min RTT + 40 ms), at least two frames.
* Congestion control (GCC/BBR-lite): decrease on rising `delay_trend_us` or `lost`, increase ~6 % per report
  otherwise, bounded by `max_bitrate_kbps`. It calls `VideoSource::set_bitrate_kbps` and `set_fps`.

## Contract for video sources (RD-ENCODE)

`video::VideoSource` (one per session, driven by one thread): `next_frame(max_wait) -> Option<EncodedFrame>`,
`set_bitrate_kbps`, `set_fps`, `request_keyframe`, `set_view_size`, `codec`. Register the encoder in
`video::default_source` and `video::host_codecs`. Frames carry `capture_ms`, `keyframe`, size and the payload as
specified above.

## Contract for viewers (RD-VIEWER)

`client::connect_with(.., ConnectOptions{codecs, wake, ..})` takes the decodable codecs; `ClientEvent::Negotiated(version)` reports the protocol both sides speak (a predicted local remote pointer is only drawn for >= `VIEW_SIZE_VERSION` = 3). JPEG is decoded in the client (`ClientEvent::Frame`).
H.264 access units arrive undecoded as `ClientEvent::Video{id, capture_ms, keyframe, width, height, data, ..}`
for the viewer's decoder. The viewer calls `InputSender::request_keyframe()` after a decode failure and
`InputSender::send_view_size(w, h)` (u16 pixels) on resize. The client sends `Report` itself.

## Cursor

With exactly one streaming viewer and that viewer at protocol 3, `host::omit_viewer_pointers()` is true: the app marks
the remote seats' overlay pointers `exclude_from_capture` (Windows `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`,
Windows 10 2004+; macOS `NSWindow.sharingType = .none`). The person at the host still sees the pointer, the
captured picture does not contain it, and the viewer draws a predicted pointer locally. On older Windows the call
fails and the pointer stays in the picture (a second, laggier pointer, cosmetic). **Limitation:** one capture serves
all viewers, so with two or more viewers (or any protocol 2 viewer) nothing is excluded and each viewer sees its own
seat pointer baked into the picture besides its local one. `PROTOCOL_VERSION` is 3, `MIN_PROTOCOL_VERSION` stays 1;
a protocol 2 viewer gets `KIND_FRAME` JPEG with a per-frame `Ack` and a host window of 3 frames.

## Benchmark

`cargo run --release -p keymate-e2e -- --remote-bench [seconds]` (or the portable
`cargo run --release -p keymate-remote --example remote_bench [seconds]`) starts a host and a viewer on this
computer behind a delay and bandwidth proxy and prints fps, bitrate, glass-to-glass latency (capture -> decoded)
and frame-interval jitter for jpeg and h264,jpeg at 0 ms / 40 ms RTT, free and 20 Mbit/s links. The host sends
every capture (`KEYMATE_REMOTE_FORCE_FRAMES=1`), as a screen with moving content would.

## Host H.264 encoder (`h264` module)

No wire changes. `video::H264Source` (picked by `default_source` when the viewer lists `h264`; `KEYMATE_REMOTE_NO_H264=1`
forces JPEG) wraps `h264::H264Stream`, a worker thread that captures and encodes and hands finished access units over a
bounded channel.

* Windows: DXGI Desktop Duplication (GPU texture, no cursor in the picture) -> D3D11 VideoProcessor (BGRA -> NV12,
  scaling to the viewer's size, on the GPU) -> Media Foundation H.264 MFT (hardware AMF/NVENC/QSV first, software MFT
  next; low latency, CBR, no B-frames). If neither starts, the host streams JPEG.
* macOS: ScreenCaptureKit (420v IOSurface scaled by the capture engine, `showsCursor = false`, queue depth 3) ->
  VideoToolbox hardware session (real time, no reordering, Main profile, average bit rate + 1.5x/s data-rate cap).
* Stream properties: Main profile, no B-frames, Annex-B with SPS/PPS in front of every IDR, BT.709 limited range
  (`yuv420p`, `tv`), IDR only on `request_keyframe()` (plus a safety IDR every 20 s and a repeat IDR after 2 s of
  stillness so a late joiner is never blank).
* Runtime controls: `set_bitrate_kbps`, `set_fps` (1..120, default 60), `set_view_size` (encode size = view size
  fitted into the screen's aspect, never above native; a size change restarts the encoder and sends an IDR).
* A still screen produces no frames (Desktop Duplication / ScreenCaptureKit only deliver changes).
* Local benchmark: `cargo run --release -p keymate-remote --example rdbench -- [secs] [width] [fps] [kbps] [out.h264]`
  prints capture+convert and encode ms per frame next to the old JPEG path.
