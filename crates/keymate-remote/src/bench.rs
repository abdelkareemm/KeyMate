//! Loopback benchmark of the Remote Desktop stream: a real [`Host`] and a real viewer connection on this
//! computer, with a proxy between them that adds a round-trip delay and a bandwidth limit. Reports what the viewer
//! sees: frames per second, delivered bitrate, glass-to-glass latency (capture time on the host to the moment the
//! frame is decoded and handed to the UI) and frame-interval jitter.
//!
//! The host captures the real screen. Because a still desktop sends nothing, the benchmark sets
//! `KEYMATE_REMOTE_FORCE_FRAMES=1`, so every capture is sent, like a screen with moving content.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::client::{self, ClientEvent};
use crate::host::{now_ms, Host, HostConfig, SeatInput, SeatSink};
use crate::proto::Permission;

#[derive(Debug, Clone)]
pub struct BenchOpts {
    /// Measured seconds (after a short warm-up).
    pub seconds: u64,
    /// Simulated round-trip time added by the proxy, ms.
    pub rtt_ms: u32,
    /// Simulated bandwidth per direction in kbit/s; 0 = unlimited.
    pub bandwidth_kbps: u32,
    /// Codecs the viewer offers, best first (`"h264"`, `"jpeg"`).
    pub codecs: Vec<String>,
    pub max_width: i32,
    pub fps: u32,
    /// Size the viewer reports for its view (physical pixels); (0, 0) sends none.
    pub view: (u32, u32),
    /// Decode H.264 with the viewer's pipeline (the figures are then what reaches the UI), not just count arrivals.
    pub decode: bool,
    /// Host bitrate ceiling, kbit/s (0 = the host default).
    pub max_kbps: u32,
}

impl Default for BenchOpts {
    fn default() -> Self {
        BenchOpts {
            seconds: 8,
            rtt_ms: 0,
            bandwidth_kbps: 0,
            codecs: vec!["jpeg".into()],
            max_width: 1600,
            fps: 30,
            view: (0, 0),
            decode: false,
            max_kbps: 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct BenchResult {
    pub frames: u64,
    pub fps: f64,
    pub kbps: f64,
    pub avg_frame_kb: f64,
    /// Capture to presented, milliseconds (0 when the host does not send capture times).
    pub latency_p50_ms: f64,
    pub latency_p95_ms: f64,
    /// Standard deviation of the frame interval, ms.
    pub jitter_ms: f64,
    pub codec: String,
    /// Frames per second the animated source really presented.
    pub source_fps: f64,
    /// Encoded size and the host's mean per-stage times (ms): wait for pacing, convert, encode.
    pub size: (u32, u32),
    pub host_stages: (f32, f32, f32),
    /// Latency when the access unit arrived (before decoding), p50.
    pub arrive_p50_ms: f64,
}

impl BenchResult {
    pub fn line(&self, o: &BenchOpts) -> String {
        format!(
            "{:<5} rtt {:>3} ms  link {:>6}  ->  {:>5.1} fps  {:>7.0} kbit/s  {:>6.1} kB/frame  latency p50 {:>5.0} / p95 {:>5.0} ms  jitter {:>5.1} ms  src {:>4.1} fps  {}x{}  host wait/conv/enc {:.1}/{:.1}/{:.1} ms  arrive p50 {:.0} ms",
            self.codec,
            o.rtt_ms,
            if o.bandwidth_kbps == 0 { "free".to_string() } else { format!("{} k", o.bandwidth_kbps) },
            self.fps,
            self.kbps,
            self.avg_frame_kb,
            self.latency_p50_ms,
            self.latency_p95_ms,
            self.jitter_ms,
            self.source_fps,
            self.size.0,
            self.size.1,
            self.host_stages.0,
            self.host_stages.1,
            self.host_stages.2,
            self.arrive_p50_ms
        )
    }
}

pub struct Discard;
impl SeatSink for Discard {
    fn apply(&mut self, _: &SeatInput) -> Result<(), String> {
        Ok(())
    }
}

/// Forwards bytes between two sockets with a one-way delay and a bandwidth limit (a bottleneck link with a
/// 256 kB buffer in front of it).
fn pipe(mut src: TcpStream, mut dst: TcpStream, delay: Duration, kbps: u32) {
    let (tx, rx) = mpsc::sync_channel::<(Instant, Vec<u8>)>(16);
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match src.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send((Instant::now(), buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    });
    // KEYMATE_BENCH_JITTER_MS=n: Wi-Fi like stalls, the link stops for up to n ms (order kept), on average every
    // KEYMATE_BENCH_JITTER_EVERY_MS (default 200 ms)
    let env = |k: &str, d: u64| -> u64 {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let jitter_ms = env("KEYMATE_BENCH_JITTER_MS", 0);
    let every_ms = env("KEYMATE_BENCH_JITTER_EVERY_MS", 200).max(2);
    std::thread::spawn(move || {
        let mut link_free = Instant::now();
        let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_stall = Instant::now();
        while let Ok((arrived, chunk)) = rx.recv() {
            let mut start = arrived.max(link_free);
            if jitter_ms > 0 && start >= next_stall {
                rng = rng
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                start += Duration::from_millis((rng >> 33) % jitter_ms);
                rng = rng
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                next_stall = start + Duration::from_millis(every_ms / 2 + (rng >> 33) % every_ms);
            }
            let tx_time = if kbps == 0 {
                Duration::ZERO
            } else {
                Duration::from_secs_f64(chunk.len() as f64 * 8.0 / (kbps as f64 * 1000.0))
            };
            link_free = start + tx_time;
            let release = link_free + delay;
            let now = Instant::now();
            if release > now {
                std::thread::sleep(release - now);
            }
            if dst.write_all(&chunk).is_err() {
                break;
            }
        }
        let _ = dst.shutdown(std::net::Shutdown::Both);
    });
}

fn proxy(target: SocketAddr, one_way: Duration, kbps: u32) -> SocketAddr {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("proxy bind");
    let addr = l.local_addr().expect("proxy addr");
    std::thread::spawn(move || {
        while let Ok((a, _)) = l.accept() {
            let Ok(b) = TcpStream::connect(target) else {
                continue;
            };
            let _ = a.set_nodelay(true);
            let _ = b.set_nodelay(true);
            if let (Ok(a2), Ok(b2)) = (a.try_clone(), b.try_clone()) {
                pipe(a, b2, one_way, kbps);
                pipe(b, a2, one_way, kbps);
            }
        }
    });
    addr
}

pub fn run(o: &BenchOpts) -> Result<BenchResult, String> {
    std::env::set_var("KEYMATE_REMOTE_FORCE_FRAMES", "1");
    let motion = Motion::start();
    let mut cfg = HostConfig {
        port: 0,
        bind: Ipv4Addr::LOCALHOST.into(),
        max_width: o.max_width,
        fps: o.fps,
        approval_timeout: Duration::from_secs(20),
        ..HostConfig::default()
    };
    if o.max_kbps > 0 {
        cfg.max_bitrate_kbps = o.max_kbps;
    }
    let host = Host::start(
        cfg,
        Arc::new(|_: &str| Ok(Box::new(Discard) as Box<dyn SeatSink>)),
    )
    .map_err(|e| e.to_string())?;
    let target: SocketAddr = (Ipv4Addr::LOCALHOST, host.port()).into();
    let addr = proxy(
        target,
        Duration::from_millis(o.rtt_ms as u64 / 2),
        o.bandwidth_kbps,
    );
    let inv = host.invite(Permission::ViewOnly);
    let conn = client::connect_with(
        &addr.to_string(),
        &inv.code,
        "bench",
        Duration::from_secs(10),
        client::ConnectOptions::with_codecs(&o.codecs),
    )
    .map_err(|e| e.to_string())?;
    let until = Instant::now() + Duration::from_secs(20);
    let id = loop {
        if let Some(p) = host.pending().into_iter().next() {
            break p.id;
        }
        if Instant::now() > until {
            return Err("no pending connection".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    host.approve(id, Permission::ViewOnly);

    let warmup = Instant::now() + Duration::from_secs(3);
    let mut start: Option<Instant> = None;
    let mut end = Instant::now() + Duration::from_secs(o.seconds + 30);
    let (mut frames, mut bytes, mut arrived) = (0u64, 0u64, 0u64);
    let mut last: Option<Instant> = None;
    let mut gaps: Vec<f64> = Vec::new();
    let mut lat: Vec<f64> = Vec::new();
    let mut arr_lat: Vec<f64> = Vec::new();
    let mut codec = String::from("jpeg");
    let mut pipeline: Option<crate::decode::H264Pipeline> = None;
    let mut src0 = (Instant::now(), 0u64);
    let mut size = (0u32, 0u32);
    let mut stages = Vec::new();
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let wait = if o.decode && pipeline.is_some() {
            left.min(Duration::from_millis(1))
        } else {
            left
        };
        let mut shown: Option<(usize, u64)> = None;
        if std::env::var_os("KEYMATE_BENCH_TRACE").is_some() {
            static T: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = T.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if n % 400 == 0 {
                eprintln!(
                    "loop {n} t {:.2} frames {frames} arrived {arrived} {:?}",
                    start.map_or(0.0, |s| s.elapsed().as_secs_f32()),
                    crate::h264::last_stats()
                );
            }
        }
        let mut ev = match conn.events.recv_timeout(wait) {
            Ok(e) => Some(e),
            Err(mpsc::RecvTimeoutError::Timeout) if o.decode && pipeline.is_some() => None,
            Err(_) => break,
        };
        if let Some(ClientEvent::Negotiated(_)) = ev {
            if o.view != (0, 0) {
                let _ = conn.input.send_view_size(o.view.0 as u16, o.view.1 as u16);
            }
        }
        if let Some(ClientEvent::Video {
            capture_ms,
            keyframe,
            data,
            width,
            height,
            ..
        }) = ev.take_if(|e| matches!(e, ClientEvent::Video { .. }) && o.decode)
        {
            size = (width as u32, height as u32);
            let p = pipeline.get_or_insert_with(|| {
                let input = conn.input.clone();
                crate::decode::H264Pipeline::new(
                    Arc::new(|| {}),
                    Arc::new(move || {
                        let _ = input.request_keyframe();
                    }),
                    true,
                )
            });
            let now = Instant::now();
            if now >= warmup {
                arrived += 1;
                if capture_ms > 0 {
                    arr_lat.push(now_ms().saturating_sub(capture_ms) as f64);
                }
            }
            p.push(data, keyframe, capture_ms);
        }
        if let Some(d) = pipeline.as_ref().and_then(|p| p.take()) {
            shown = Some((d.bytes, d.capture_ms));
        }
        let now = Instant::now();
        let (sz, cap_ms, c) = if let Some((b, cm)) = shown {
            (b, cm, "h264")
        } else {
            match ev {
                Some(ClientEvent::Frame {
                    bytes, capture_ms, ..
                }) => (bytes, capture_ms, "jpeg"),
                Some(ClientEvent::Video {
                    data,
                    capture_ms,
                    width,
                    height,
                    ..
                }) => {
                    size = (width as u32, height as u32);
                    if now >= warmup {
                        arrived += 1;
                        if capture_ms > 0 {
                            arr_lat.push(now_ms().saturating_sub(capture_ms) as f64);
                        }
                    }
                    (data.len(), capture_ms, "h264")
                }
                Some(ClientEvent::Closed(r)) => return Err(format!("closed: {r}")),
                _ => continue,
            }
        };
        if now < warmup {
            src0 = (now, motion.presents());
            continue;
        }
        codec = c.to_string();
        if start.is_none() {
            start = Some(now);
            end = now + Duration::from_secs(o.seconds);
        }
        stages.push(crate::h264::last_stats());
        frames += 1;
        bytes += sz as u64;
        if let Some(l) = last {
            gaps.push((now - l).as_secs_f64() * 1000.0);
        }
        last = Some(now);
        if cap_ms > 0 {
            lat.push(now_ms().saturating_sub(cap_ms) as f64);
        }
    }
    let Some(start) = start else {
        return Err("no frames arrived".into());
    };
    let source_fps =
        (motion.presents() - src0.1) as f64 / src0.0.elapsed().as_secs_f64().max(0.001);
    let _ = arrived;
    let n = stages.len().max(1) as f32;
    let host_stages = (
        stages.iter().map(|s| s.wait_ms).sum::<f32>() / n,
        stages.iter().map(|s| s.capture_ms).sum::<f32>() / n,
        stages.iter().map(|s| s.encode_ms).sum::<f32>() / n,
    );
    let secs = (last.unwrap_or(start) - start).as_secs_f64().max(0.001);
    conn.input.disconnect();
    host.stop_all("bench done");
    let pct = |v: &mut Vec<f64>, p: f64| {
        v.sort_by(|a, b| a.total_cmp(b));
        v.get(((v.len() as f64 - 1.0) * p) as usize)
            .copied()
            .unwrap_or(0.0)
    };
    let mean = gaps.iter().sum::<f64>() / gaps.len().max(1) as f64;
    let var = gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / gaps.len().max(1) as f64;
    Ok(BenchResult {
        frames,
        fps: (frames.saturating_sub(1)) as f64 / secs,
        kbps: bytes as f64 * 8.0 / 1000.0 / secs,
        avg_frame_kb: bytes as f64 / 1000.0 / frames.max(1) as f64,
        latency_p50_ms: pct(&mut lat.clone(), 0.5),
        latency_p95_ms: pct(&mut lat, 0.95),
        jitter_ms: var.sqrt(),
        codec,
        source_fps,
        size,
        host_stages,
        arrive_p50_ms: pct(&mut arr_lat, 0.5),
    })
}

/// The standard matrix: both codecs (when available) at 0 ms and 40 ms RTT, on a free link and on a 20 Mbit/s one,
/// with the viewer showing the picture at 2560x1440 and decoding H.264 like the app does; plus H.264 at 1080p.
pub fn run_matrix(seconds: u64) -> Vec<(BenchOpts, Result<BenchResult, String>)> {
    let mut out = Vec::new();
    for (codecs, view) in [
        (vec!["jpeg"], (2560, 1440)),
        (vec!["h264", "jpeg"], (2560, 1440)),
        (vec!["h264", "jpeg"], (1920, 1080)),
    ] {
        for (rtt, bw) in [(0, 0), (40, 0), (40, 20_000)] {
            let o = BenchOpts {
                seconds,
                rtt_ms: rtt,
                bandwidth_kbps: bw,
                codecs: codecs.iter().map(|s| s.to_string()).collect(),
                fps: 60,
                view,
                decode: true,
                ..BenchOpts::default()
            };
            let r = run(&o);
            out.push((o, r));
        }
    }
    out
}

/// Moving content for the capture: a click-through window in the bottom-right corner with a DXGI flip-model swap
/// chain presented with vsync, so the desktop really changes once per monitor refresh (Desktop Duplication only
/// delivers frames when the screen changes, and the real desktop is usually still). Dropping the returned value
/// closes the window. No-op off Windows.
pub struct Motion {
    stop: Arc<std::sync::atomic::AtomicBool>,
    presents: Arc<std::sync::atomic::AtomicU64>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Motion {
    pub fn start() -> Motion {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let presents = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (s2, p2) = (stop.clone(), presents.clone());
        let thread = std::thread::spawn(move || motion_loop(&s2, &p2));
        Motion {
            stop,
            presents,
            thread: Some(thread),
        }
    }

    /// Frames presented so far (the source's real frame rate is the difference over time).
    pub fn presents(&self) -> u64 {
        self.presents.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Drop for Motion {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(not(windows))]
fn motion_loop(_: &std::sync::atomic::AtomicBool, _: &std::sync::atomic::AtomicU64) {}

#[cfg(windows)]
fn motion_loop(stop: &std::sync::atomic::AtomicBool, presents: &std::sync::atomic::AtomicU64) {
    use std::sync::atomic::Ordering::{Acquire, Relaxed};
    use windows::core::Interface;
    use windows::Win32::Foundation::{HMODULE, HWND};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, GetSystemMetrics, PeekMessageW,
        ShowWindow, TranslateMessage, MSG, PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };
    const W: u32 = 960;
    const H: u32 = 540;
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // SAFETY: plain Win32 / D3D11 calls on objects created and released here.
    unsafe {
        let x = GetSystemMetrics(SM_CXSCREEN) - W as i32;
        let y = GetSystemMetrics(SM_CYSCREEN) - H as i32 - 48;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
            class.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            x,
            y,
            W as i32,
            H as i32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let setup = || -> windows::core::Result<_> {
            let mut dev = None;
            let mut ctx = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )?;
            let dev = dev.ok_or_else(windows::core::Error::empty)?;
            let ctx = ctx.ok_or_else(windows::core::Error::empty)?;
            let factory: IDXGIFactory2 = dev.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: W,
                Height: H,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            let sc = factory.CreateSwapChainForHwnd(&dev, HWND(hwnd), &desc, None, None)?;
            let back: ID3D11Texture2D = sc.GetBuffer(0)?;
            Ok((ctx, sc, back))
        };
        if let Ok((ctx, sc, back)) = setup() {
            let mut px = vec![0u32; (W * H) as usize];
            let mut t = 0u32;
            let mut rng = 0x9E37_79B9u32;
            let mut msg: MSG = std::mem::zeroed();
            while !stop.load(Acquire) {
                // a scrolling pattern with a little noise, so every frame differs and costs bits
                for (i, p) in px.iter_mut().enumerate() {
                    let (cx, cy) = ((i as u32) % W, (i as u32) / W);
                    rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = (rng >> 30) & 1;
                    let r = (cx.wrapping_add(t * 5) & 255) | noise;
                    let g = (cy.wrapping_add(t * 3) & 255) | noise;
                    let b = ((cx ^ cy).wrapping_add(t * 7) & 255) | noise;
                    *p = (r << 16) | (g << 8) | b | 0xFF00_0000;
                }
                ctx.UpdateSubresource(&back, 0, None, px.as_ptr().cast(), W * 4, 0);
                // vsync-paced: blocks until the next refresh
                if sc.Present(1, DXGI_PRESENT(0)).is_err() {
                    break;
                }
                presents.fetch_add(1, Relaxed);
                t = t.wrapping_add(1);
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        DestroyWindow(hwnd);
    }
}
