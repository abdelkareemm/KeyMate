//! Hardware video capture and H.264 encoding for the remote stream.
//!
//! [`H264Stream`] owns one worker thread that captures the screen on the GPU and encodes it to a
//! low-latency H.264 Annex-B elementary stream (Baseline/Main profile, no B-frames, SPS and PPS in
//! band with every IDR). The transport pulls [`EncodedFrame`]s with [`H264Stream::recv_timeout`] and
//! steers the encoder at run time with [`H264Stream::request_keyframe`],
//! [`H264Stream::set_bitrate_kbps`], [`H264Stream::set_fps`] and [`H264Stream::set_size`].
//!
//! * Windows: DXGI Desktop Duplication, D3D11 video processor (BGRA to NV12 and scaling on the GPU),
//!   Media Foundation H.264 encoder (hardware MFT, then the software MFT).
//! * macOS: ScreenCaptureKit to VideoToolbox, zero copy from the IOSurface.
//!
//! When [`H264Stream::start`] fails the caller keeps using the JPEG path in [`crate::capture`].

pub mod annexb;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod win;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::capture::ScreenRect;
use crate::{Error, Result};

/// Encoder settings; every field except `source` can also be changed while running.
#[derive(Debug, Clone)]
pub struct H264Config {
    /// Wanted screen area (virtual-screen pixels on Windows, display points on macOS). The backend
    /// captures one display; [`H264Stream::source`] reports the area it really covers.
    pub source: ScreenRect,
    /// Encoded size; 0 keeps the native size. Rounded down to even numbers and capped at native.
    pub width: u32,
    pub height: u32,
    /// Frames per second to aim for (1 to 120).
    pub fps: u32,
    pub bitrate_kbps: u32,
}

impl Default for H264Config {
    fn default() -> Self {
        H264Config {
            source: ScreenRect::default(),
            width: 0,
            height: 0,
            fps: 60,
            bitrate_kbps: 12_000,
        }
    }
}

/// One encoded access unit.
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    /// Annex-B H.264 (start codes, one access unit). IDR frames start with SPS and PPS.
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub width: u32,
    pub height: u32,
    /// Microseconds since the stream started (capture time).
    pub pts_us: u64,
    /// Milliseconds spent in colour conversion / scaling, and in the encoder, for this frame.
    pub capture_ms: f32,
    pub encode_ms: f32,
    /// Milliseconds the captured picture waited for its encode slot (frame pacing) before conversion.
    pub wait_ms: f32,
    /// Host Unix milliseconds when capture handed the picture over.
    pub capture_unix_ms: u64,
}

/// Running averages, refreshed about once a second.
#[derive(Debug, Clone, Default)]
pub struct H264Stats {
    pub fps: f32,
    pub kbps: f32,
    pub capture_ms: f32,
    pub encode_ms: f32,
    pub wait_ms: f32,
}

/// The newest [`H264Stats`] of any running stream in this process (benchmarks and logs read it).
pub fn last_stats() -> H264Stats {
    lock(&LAST_STATS).clone()
}

static LAST_STATS: Mutex<H264Stats> = Mutex::new(H264Stats {
    fps: 0.0,
    kbps: 0.0,
    capture_ms: 0.0,
    encode_ms: 0.0,
    wait_ms: 0.0,
});

/// Settings shared with the worker thread.
pub(crate) struct Control {
    pub bitrate_kbps: AtomicU32,
    pub fps: AtomicU32,
    pub width: AtomicU32,
    pub height: AtomicU32,
    pub idr: AtomicBool,
    pub stop: AtomicBool,
}

/// What a platform implements. It is created, polled and dropped on the worker thread.
pub(crate) trait Backend {
    fn name(&self) -> String;
    /// Screen area captured.
    fn source(&self) -> ScreenRect;
    /// Waits up to `wait` for a changed screen, encodes it and returns the access unit, or `None`
    /// when nothing changed.
    fn poll(&mut self, ctl: &Control, wait: Duration) -> Result<Option<EncodedFrame>>;
}

struct Info {
    name: String,
    last_error: String,
    source: ScreenRect,
}

/// The capture and encode pipeline.
pub struct H264Stream {
    rx: Receiver<EncodedFrame>,
    ctl: Arc<Control>,
    info: Arc<Mutex<Info>>,
    stats: Arc<Mutex<H264Stats>>,
    thread: Option<JoinHandle<()>>,
}

fn make_backend(cfg: &H264Config) -> Result<Box<dyn Backend>> {
    #[cfg(windows)]
    {
        win::WinBackend::new(cfg).map(|b| Box::new(b) as Box<dyn Backend>)
    }
    #[cfg(target_os = "macos")]
    {
        mac::MacBackend::new(cfg).map(|b| Box::new(b) as Box<dyn Backend>)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = cfg;
        Err(Error::Win32("hardware video is not available on this OS"))
    }
}

impl H264Stream {
    /// Starts capturing and encoding. Fails (without leaving a thread behind) when no encoder or
    /// capture path is available; the caller then streams JPEG instead.
    pub fn start(cfg: H264Config) -> Result<H264Stream> {
        let ctl = Arc::new(Control {
            bitrate_kbps: AtomicU32::new(cfg.bitrate_kbps.clamp(100, 200_000)),
            fps: AtomicU32::new(cfg.fps.clamp(1, 120)),
            width: AtomicU32::new(cfg.width),
            height: AtomicU32::new(cfg.height),
            idr: AtomicBool::new(true),
            stop: AtomicBool::new(false),
        });
        let info = Arc::new(Mutex::new(Info {
            name: String::new(),
            last_error: String::new(),
            source: cfg.source,
        }));
        let stats = Arc::new(Mutex::new(H264Stats::default()));
        let (tx, rx) = mpsc::sync_channel::<EncodedFrame>(8);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();
        let thread = {
            let (ctl, info, stats) = (ctl.clone(), info.clone(), stats.clone());
            std::thread::Builder::new()
                .name("KeyMate Remote Video".into())
                .spawn(move || worker(cfg, ctl, info, stats, tx, ready_tx))
                .map_err(Error::Io)?
        };
        match ready_rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Ok(())) => Ok(H264Stream {
                rx,
                ctl,
                info,
                stats,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                ctl.stop.store(true, Ordering::Relaxed);
                Err(Error::Win32("video encoder start timed out"))
            }
        }
    }

    /// Next encoded frame, or `None` after `timeout`.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<EncodedFrame> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// The next frame will be an IDR (viewer joined, lost a packet, resized).
    pub fn request_keyframe(&self) {
        self.ctl.idr.store(true, Ordering::Relaxed);
    }

    pub fn set_bitrate_kbps(&self, kbps: u32) {
        self.ctl
            .bitrate_kbps
            .store(kbps.clamp(100, 200_000), Ordering::Relaxed);
    }

    pub fn set_fps(&self, fps: u32) {
        self.ctl.fps.store(fps.clamp(1, 120), Ordering::Relaxed);
    }

    /// Encode at (at most) this size; the viewer's view size. 0 keeps the native size.
    pub fn set_size(&self, width: u32, height: u32) {
        self.ctl.width.store(width, Ordering::Relaxed);
        self.ctl.height.store(height, Ordering::Relaxed);
    }

    /// Screen area being streamed (use it to map the viewer's pointer positions).
    pub fn source(&self) -> ScreenRect {
        lock(&self.info).source
    }

    /// Which encoder runs, e.g. "AMD H.264 Encoder MFT (hardware)".
    pub fn backend_name(&self) -> String {
        lock(&self.info).name.clone()
    }

    /// The last pipeline error (display change, secure desktop...); the pipeline rebuilds itself.
    pub fn last_error(&self) -> String {
        lock(&self.info).last_error.clone()
    }

    pub fn stats(&self) -> H264Stats {
        lock(&self.stats).clone()
    }
}

impl Drop for H264Stream {
    fn drop(&mut self) {
        self.ctl.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn publish(info: &Mutex<Info>, b: &dyn Backend) {
    let mut g = lock(info);
    g.name = b.name();
    g.source = b.source();
}

fn worker(
    cfg: H264Config,
    ctl: Arc<Control>,
    info: Arc<Mutex<Info>>,
    stats: Arc<Mutex<H264Stats>>,
    tx: SyncSender<EncodedFrame>,
    ready: mpsc::Sender<Result<()>>,
) {
    let mut backend = match make_backend(&cfg) {
        Ok(b) => {
            publish(&info, b.as_ref());
            let _ = ready.send(Ok(()));
            b
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let mut window = (Instant::now(), 0u32, 0usize, 0f32, 0f32, 0f32);
    while !ctl.stop.load(Ordering::Relaxed) {
        match backend.poll(&ctl, Duration::from_millis(50)) {
            Ok(Some(f)) => {
                window.1 += 1;
                window.2 += f.data.len();
                window.3 += f.capture_ms;
                window.4 += f.encode_ms;
                window.5 += f.wait_ms;
                match tx.try_send(f) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        // The transport is behind: a gap would corrupt the P-frame chain, so the
                        // next frame restarts it with an IDR.
                        ctl.idr.store(true, Ordering::Relaxed);
                    }
                    Err(TrySendError::Disconnected(_)) => return,
                }
            }
            Ok(None) => {}
            Err(e) => {
                lock(&info).last_error = e.to_string();
                // Desktop switch (UAC, lock screen), display change, device removed: rebuild.
                drop(backend);
                loop {
                    if ctl.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                    if let Ok(b) = make_backend(&cfg) {
                        publish(&info, b.as_ref());
                        ctl.idr.store(true, Ordering::Relaxed);
                        backend = b;
                        break;
                    }
                }
            }
        }
        let el = window.0.elapsed().as_secs_f32();
        if el >= 1.0 {
            let n = window.1.max(1) as f32;
            let st = H264Stats {
                fps: window.1 as f32 / el,
                kbps: window.2 as f32 * 8.0 / 1000.0 / el,
                capture_ms: window.3 / n,
                encode_ms: window.4 / n,
                wait_ms: window.5 / n,
            };
            *lock(&LAST_STATS) = st.clone();
            *lock(&stats) = st;
            window = (Instant::now(), 0, 0, 0.0, 0.0, 0.0);
        }
    }
}

/// Size to encode: the requested size fitted inside the native one (aspect kept), even numbers.
pub fn fit_size(native: (u32, u32), want: (u32, u32)) -> (u32, u32) {
    let (nw, nh) = (native.0.max(2), native.1.max(2));
    let (ww, wh) = want;
    if ww == 0 || wh == 0 || (ww >= nw && wh >= nh) {
        return (nw & !1, nh & !1);
    }
    // fit inside want x want-height, keeping the native aspect
    let scale = (ww as f64 / nw as f64).min(wh as f64 / nh as f64).min(1.0);
    let w = ((nw as f64 * scale) as u32).max(16) & !1;
    let h = ((nh as f64 * scale) as u32).max(16) & !1;
    (w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_aspect_and_caps_at_native() {
        assert_eq!(fit_size((3024, 1964), (0, 0)), (3024, 1964));
        assert_eq!(fit_size((3024, 1964), (5000, 4000)), (3024, 1964));
        assert_eq!(fit_size((3840, 2160), (1920, 1080)), (1920, 1080));
        let (w, h) = fit_size((3024, 1964), (1600, 1600));
        assert!(
            w <= 1600 && w % 2 == 0 && h % 2 == 0 && (w as f64 / h as f64 - 1.5397).abs() < 0.01
        );
        assert_eq!(fit_size((1001, 501), (0, 0)), (1000, 500));
    }
}
