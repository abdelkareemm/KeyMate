//! Where the host's video comes from: a [`VideoSource`] captures and encodes the screen, the session
//! machinery in [`crate::host`] only moves finished frames (queueing, pacing, congestion control).
//!
//! * [`default_source`] is the single place that picks a source for a viewer: the hardware H.264 encoder
//!   when the viewer can decode it, otherwise [`JpegSource`].
//! * Tests and the loopback benchmark plug their own source in through `HostConfig::video`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::capture::{self, Capturer, ScreenRect};
use crate::proto::Codec;
use crate::Result;

/// One encoded picture.
pub struct EncodedFrame {
    pub codec: Codec,
    /// Decodable on its own (always true for JPEG).
    pub keyframe: bool,
    pub width: u16,
    pub height: u16,
    /// Host Unix milliseconds when the screen was captured.
    pub capture_ms: u64,
    /// JPEG image, or one H.264 Annex-B access unit (SPS/PPS in front of keyframes).
    pub data: Vec<u8>,
}

/// Captures and encodes the screen for one session. Owned and driven by a single thread.
pub trait VideoSource: Send {
    /// Codec of the frames this source makes.
    fn codec(&self) -> Codec;

    /// The next frame, waiting at most `max_wait` for one to be due. `Ok(None)`: nothing new (the screen did
    /// not change, or the frame rate limit says wait). Must return within about `max_wait`, so the session
    /// stays responsive. A source that has nothing changed for a while should still emit a frame every
    /// ~2 s so a viewer that joined late is not left blank.
    fn next_frame(&mut self, max_wait: Duration) -> Result<Option<EncodedFrame>>;

    /// Target video bitrate in kbit/s, changed at runtime by congestion control.
    fn set_bitrate_kbps(&mut self, kbps: u32);

    /// Frame rate limit, changed at runtime.
    fn set_fps(&mut self, fps: u32);

    /// The next frame returned must be a keyframe.
    fn request_keyframe(&mut self);

    /// Size in pixels of the viewer's video area; the stream may be scaled to fit it.
    fn set_view_size(&mut self, _width: u32, _height: u32) {}

    /// The viewer draws its own pointer (protocol 3): leave that person's seat pointer out of the picture if the
    /// source can tell it apart. Default: ignored.
    fn set_omit_viewer_pointer(&mut self, _omit: bool) {}

    /// Screen area the frames show (pointer input from the viewer is mapped onto it).
    fn screen(&self) -> ScreenRect {
        capture::virtual_screen()
    }
}

/// Makes the source for a session: `codecs` are what the viewer can decode, best first (never empty).
pub type VideoFactory = Arc<dyn Fn(&[Codec], &VideoSettings) -> Box<dyn VideoSource> + Send + Sync>;

/// A [`VideoFactory`] that fits in `HostConfig`.
#[derive(Clone)]
pub struct VideoHook(pub VideoFactory);

impl std::fmt::Debug for VideoHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VideoHook")
    }
}

/// Host settings a source starts from.
#[derive(Debug, Clone, Copy)]
pub struct VideoSettings {
    pub max_width: i32,
    pub fps: u32,
    pub jpeg_quality: u8,
    pub bitrate_kbps: u32,
}

/// Picks the source for a viewer that can decode `codecs`. The H.264 encoder is added here.
/// Frame rate limit of the JPEG fallback.
pub const JPEG_MAX_FPS: u32 = 30;

pub fn default_source(codecs: &[Codec], s: &VideoSettings) -> Box<dyn VideoSource> {
    if codecs.contains(&Codec::H264) && std::env::var_os("KEYMATE_REMOTE_NO_H264").is_none() {
        match H264Source::new(s) {
            Ok(src) => {
                eprintln!("KeyMate remote: streaming H.264 via {}", src.backend_name());
                return Box::new(src);
            }
            // no hardware or software encoder, no capture permission: the viewer gets JPEG instead
            Err(e) => eprintln!("KeyMate remote: H.264 unavailable ({e}), streaming JPEG"),
        }
    }
    Box::new(JpegSource::new(s))
}

/// Codec the host streams to a viewer that listed `offered` (empty = a protocol 1/2 viewer: JPEG in legacy
/// records). Only codecs the host can produce are chosen.
pub fn choose_codec(offered: &[String], host_can: &[Codec]) -> Codec {
    offered
        .iter()
        .filter_map(|n| Codec::from_name(n))
        .find(|c| host_can.contains(c))
        .unwrap_or(Codec::Jpeg)
}

/// Codecs [`default_source`] can produce on this host, best first.
pub fn host_codecs() -> Vec<Codec> {
    if cfg!(any(windows, target_os = "macos")) {
        vec![Codec::H264, Codec::Jpeg]
    } else {
        vec![Codec::Jpeg]
    }
}

/// Longest side the H.264 stream is encoded at until the viewer says otherwise.
/// A viewer showing the picture larger than this really wants the native size; anything between the default box and
/// this is encoded at the box (the hardware encoder keeps 60 fps there).
const NATIVE_VIEW_WIDTH: u32 = 3200;
const NATIVE_VIEW_HEIGHT: u32 = 1900;
const DEFAULT_BOX: u32 = 2560;

/// Hardware H.264: GPU screen capture straight into the platform encoder ([`crate::h264`]).
pub struct H264Source {
    stream: crate::h264::H264Stream,
    last_emit: Instant,
    screen: ScreenRect,
}

impl H264Source {
    pub fn new(s: &VideoSettings) -> Result<H264Source> {
        let stream = crate::h264::H264Stream::start(crate::h264::H264Config {
            source: capture::virtual_screen(),
            // until the viewer reports its view size: at most 2560 wide (1440p), not a 4K or 5K desktop
            width: DEFAULT_BOX,
            height: DEFAULT_BOX,
            fps: s.fps.clamp(1, 120),
            bitrate_kbps: s.bitrate_kbps.max(500),
        })?;
        let screen = stream.source();
        Ok(H264Source {
            stream,
            last_emit: Instant::now(),
            screen,
        })
    }

    /// The encoder behind this source, for logs.
    pub fn backend_name(&self) -> String {
        self.stream.backend_name()
    }
}

impl VideoSource for H264Source {
    fn codec(&self) -> Codec {
        Codec::H264
    }

    fn next_frame(&mut self, max_wait: Duration) -> Result<Option<EncodedFrame>> {
        match self.stream.recv_timeout(max_wait) {
            Some(f) => {
                self.last_emit = Instant::now();
                Ok(Some(EncodedFrame {
                    codec: Codec::H264,
                    keyframe: f.keyframe,
                    width: f.width as u16,
                    height: f.height as u16,
                    capture_ms: if f.capture_unix_ms != 0 {
                        f.capture_unix_ms
                    } else {
                        now_ms().saturating_sub(f.encode_ms as u64)
                    },
                    data: f.data,
                }))
            }
            None => {
                // a still screen produces no frames: repeat the picture every ~2 s as a keyframe, so a
                // viewer that joined late (or lost one) is never left blank
                if self.last_emit.elapsed() >= Duration::from_secs(2) {
                    self.last_emit = Instant::now();
                    self.stream.request_keyframe();
                }
                Ok(None)
            }
        }
    }

    fn set_bitrate_kbps(&mut self, kbps: u32) {
        self.stream.set_bitrate_kbps(kbps.max(300));
    }

    fn set_fps(&mut self, fps: u32) {
        self.stream.set_fps(fps);
    }

    fn request_keyframe(&mut self) {
        self.stream.request_keyframe();
    }

    fn set_view_size(&mut self, width: u32, height: u32) {
        // the viewer's picture size: encode that (never below 960x540); a viewer showing more than the default
        // box wants the native size
        if width > NATIVE_VIEW_WIDTH || height > NATIVE_VIEW_HEIGHT {
            self.stream.set_size(0, 0);
        } else {
            self.stream.set_size(
                width.clamp(960, DEFAULT_BOX),
                height.clamp(540, DEFAULT_BOX),
            );
        }
    }

    fn screen(&self) -> ScreenRect {
        self.screen
    }
}

pub fn now_ms() -> u64 {
    crate::host::now_ms()
}

/// Screen capture plus baseline JPEG, with the quality following the target bitrate.
pub struct JpegSource {
    capturer: Capturer,
    max_width: i32,
    cfg_max_width: i32,
    fps: u32,
    quality: u8,
    bitrate_kbps: u32,
    last_fp: u64,
    last_capture: Instant,
    last_emit: Instant,
    force: bool,
    /// Benchmarks: send every capture even when the screen did not change.
    always: bool,
}

impl JpegSource {
    pub fn new(s: &VideoSettings) -> JpegSource {
        JpegSource {
            capturer: Capturer::new(),
            max_width: s.max_width,
            cfg_max_width: s.max_width,
            fps: s.fps.clamp(1, JPEG_MAX_FPS),
            quality: s.jpeg_quality.clamp(20, 90),
            bitrate_kbps: s.bitrate_kbps,
            last_fp: 0,
            last_capture: Instant::now() - Duration::from_secs(10),
            last_emit: Instant::now() - Duration::from_secs(10),
            force: true,
            always: std::env::var_os("KEYMATE_REMOTE_FORCE_FRAMES").is_some(),
        }
    }

    /// Moves the JPEG quality toward the size that fits the bitrate at the current frame rate.
    fn adapt(&mut self, len: usize) {
        if self.bitrate_kbps == 0 {
            return;
        }
        let target = (self.bitrate_kbps as f64 * 1000.0 / 8.0 / self.fps.max(1) as f64).max(4000.0);
        let ratio = len as f64 / target;
        let q = self.quality as i32;
        let q = if ratio > 1.1 {
            q - (3.0 + 20.0 * (ratio - 1.1).min(1.0)) as i32
        } else if ratio < 0.7 {
            q + 2
        } else {
            q
        };
        self.quality = q.clamp(25, 90) as u8;
    }
}

impl VideoSource for JpegSource {
    fn codec(&self) -> Codec {
        Codec::Jpeg
    }

    fn next_frame(&mut self, max_wait: Duration) -> Result<Option<EncodedFrame>> {
        let interval = Duration::from_micros(1_000_000 / self.fps as u64);
        let due = self.last_capture + interval;
        let now = Instant::now();
        if now < due {
            let wait = (due - now).min(max_wait);
            std::thread::sleep(wait);
            if Instant::now() < due {
                return Ok(None);
            }
        }
        self.last_capture = Instant::now();
        let src = capture::virtual_screen();
        let capture_ms = now_ms();
        // the secure desktop (UAC prompt, lock screen) cannot be captured: report nothing and try again
        let Ok(frame) = self.capturer.capture(src, self.max_width) else {
            return Ok(None);
        };
        let fp = frame.fingerprint();
        let stale = self.last_emit.elapsed() >= Duration::from_secs(2);
        if fp == self.last_fp && !stale && !self.force && !self.always {
            return Ok(None);
        }
        let data = frame.to_jpeg(self.quality)?;
        self.last_fp = fp;
        self.last_emit = Instant::now();
        self.force = false;
        self.adapt(data.len());
        Ok(Some(EncodedFrame {
            codec: Codec::Jpeg,
            keyframe: true,
            width: frame.width as u16,
            height: frame.height as u16,
            capture_ms,
            data,
        }))
    }

    fn set_bitrate_kbps(&mut self, kbps: u32) {
        self.bitrate_kbps = kbps;
    }

    fn set_fps(&mut self, fps: u32) {
        // every JPEG frame is a full CPU encode: more than 30 fps costs a core and the link
        self.fps = fps.clamp(1, JPEG_MAX_FPS);
    }

    fn request_keyframe(&mut self) {
        self.force = true;
    }

    fn set_view_size(&mut self, width: u32, height: u32) {
        let _ = height;
        // never upscale, and keep enough pixels to read text
        self.max_width = (width as i32).clamp(640, self.cfg_max_width.max(640));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_choice_prefers_the_viewers_order_among_what_the_host_can_make() {
        let both = [Codec::H264, Codec::Jpeg];
        assert_eq!(
            choose_codec(&["h264".into(), "jpeg".into()], &both),
            Codec::H264
        );
        assert_eq!(
            choose_codec(&["jpeg".into(), "h264".into()], &both),
            Codec::Jpeg
        );
        assert_eq!(choose_codec(&["h264".into()], &[Codec::Jpeg]), Codec::Jpeg);
        assert_eq!(choose_codec(&[], &both), Codec::Jpeg, "old viewers");
        assert_eq!(choose_codec(&["av1".into()], &both), Codec::Jpeg);
    }

    #[test]
    fn jpeg_quality_follows_the_bitrate() {
        let mut s = JpegSource::new(&VideoSettings {
            max_width: 1600,
            fps: 30,
            jpeg_quality: 70,
            bitrate_kbps: 4000,
        });
        // 4000 kbit/s at 30 fps = 16.7 kB per frame; 100 kB frames must lower the quality, tiny ones raise it
        let q = s.quality;
        s.adapt(100_000);
        assert!(s.quality < q);
        let q = s.quality;
        s.adapt(2_000);
        assert!(s.quality > q);
    }
}
