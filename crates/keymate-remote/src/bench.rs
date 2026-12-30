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
}

impl BenchResult {
    pub fn line(&self, o: &BenchOpts) -> String {
        format!(
            "{:<5} rtt {:>3} ms  link {:>6}  ->  {:>5.1} fps  {:>7.0} kbit/s  {:>6.1} kB/frame  latency p50 {:>5.0} / p95 {:>5.0} ms  jitter {:>5.1} ms",
            self.codec,
            o.rtt_ms,
            if o.bandwidth_kbps == 0 { "free".to_string() } else { format!("{} k", o.bandwidth_kbps) },
            self.fps,
            self.kbps,
            self.avg_frame_kb,
            self.latency_p50_ms,
            self.latency_p95_ms,
            self.jitter_ms
        )
    }
}

struct Discard;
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
    std::thread::spawn(move || {
        let mut link_free = Instant::now();
        while let Ok((arrived, chunk)) = rx.recv() {
            let start = arrived.max(link_free);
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
    let _motion = Motion::start();
    let cfg = HostConfig {
        port: 0,
        bind: Ipv4Addr::LOCALHOST.into(),
        max_width: o.max_width,
        fps: o.fps,
        approval_timeout: Duration::from_secs(20),
        ..HostConfig::default()
    };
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

    let warmup = Instant::now() + Duration::from_secs(2);
    let mut start: Option<Instant> = None;
    let mut end = Instant::now() + Duration::from_secs(o.seconds + 30);
    let (mut frames, mut bytes) = (0u64, 0u64);
    let mut last: Option<Instant> = None;
    let mut gaps: Vec<f64> = Vec::new();
    let mut lat: Vec<f64> = Vec::new();
    let mut codec = String::from("jpeg");
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let ev = match conn.events.recv_timeout(left) {
            Ok(e) => e,
            Err(_) => break,
        };
        if std::env::var_os("KEYMATE_BENCH_TRACE").is_some() {
            match &ev {
                ClientEvent::Frame { .. } => eprintln!("frame"),
                ClientEvent::Video { keyframe, data, .. } => {
                    eprintln!("video key={keyframe} {}", data.len())
                }
                other => eprintln!("{other:?}"),
            }
        }
        let now = Instant::now();
        let (size, cap_ms, c) = match ev {
            ClientEvent::Frame {
                bytes, capture_ms, ..
            } => (bytes, capture_ms, "jpeg"),
            ClientEvent::Video {
                data, capture_ms, ..
            } => (data.len(), capture_ms, "h264"),
            ClientEvent::Closed(r) => return Err(format!("closed: {r}")),
            _ => continue,
        };
        if now < warmup {
            continue;
        }
        codec = c.to_string();
        if start.is_none() {
            start = Some(now);
            end = now + Duration::from_secs(o.seconds);
        }
        frames += 1;
        bytes += size as u64;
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
    })
}

/// The standard matrix: both codecs (when available) at 0 ms and 40 ms RTT, on a free link and on a 20 Mbit/s one.
pub fn run_matrix(seconds: u64) -> Vec<(BenchOpts, Result<BenchResult, String>)> {
    let mut out = Vec::new();
    for codecs in [vec!["jpeg"], vec!["h264", "jpeg"]] {
        for (rtt, bw) in [(0, 0), (40, 0), (40, 20_000)] {
            let o = BenchOpts {
                seconds,
                rtt_ms: rtt,
                bandwidth_kbps: bw,
                codecs: codecs.iter().map(|s| s.to_string()).collect(),
                ..BenchOpts::default()
            };
            let r = run(&o);
            out.push((o, r));
        }
    }
    out
}

/// Moving content for the capture: a 640x360 click-through window in the bottom-right corner that repaints a
/// scrolling pattern about 60 times a second (Desktop Duplication only delivers frames when the screen changes,
/// and the real desktop is usually still). Dropping the returned value closes the window. No-op off Windows.
pub struct Motion {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Motion {
    pub fn start() -> Motion {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let s2 = stop.clone();
        let thread = std::thread::spawn(move || motion_loop(&s2));
        Motion {
            stop,
            thread: Some(thread),
        }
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
fn motion_loop(_: &std::sync::atomic::AtomicBool) {}

#[cfg(windows)]
fn motion_loop(stop: &std::sync::atomic::AtomicBool) {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Graphics::Gdi::{
        GetDC, ReleaseDC, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetSystemMetrics, ShowWindow, SM_CXSCREEN, SM_CYSCREEN,
        SW_SHOWNOACTIVATE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        WS_POPUP,
    };
    const W: i32 = 640;
    const H: i32 = 360;
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // SAFETY: plain Win32 calls on a window and DC created and released here.
    unsafe {
        let x = GetSystemMetrics(SM_CXSCREEN) - W;
        let y = GetSystemMetrics(SM_CYSCREEN) - H - 48;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
            class.as_ptr(),
            null(),
            WS_POPUP,
            x,
            y,
            W,
            H,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: W,
            biHeight: -H,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut px = vec![0u32; (W * H) as usize];
        let mut t = 0u32;
        let mut rng = 0x9E37_79B9u32;
        while !stop.load(std::sync::atomic::Ordering::Acquire) {
            for (i, p) in px.iter_mut().enumerate() {
                let (cx, cy) = ((i as u32) % W as u32, (i as u32) / W as u32);
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (rng >> 30) & 1; // a hint of noise
                let r = (cx.wrapping_add(t * 5) & 255) | noise;
                let g = (cy.wrapping_add(t * 3) & 255) | noise;
                let b = ((cx ^ cy).wrapping_add(t * 7) & 255) | noise;
                *p = (r << 16) | (g << 8) | b;
            }
            let dc = GetDC(hwnd);
            StretchDIBits(
                dc,
                0,
                0,
                W,
                H,
                0,
                0,
                W,
                H,
                px.as_ptr().cast(),
                &bi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            ReleaseDC(hwnd, dc);
            t = t.wrapping_add(1);
            std::thread::sleep(Duration::from_millis(8));
        }
        DestroyWindow(hwnd);
    }
}
