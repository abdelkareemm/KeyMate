//! `cargo run --release -p keymate-remote --example net_viewer <host[:port]> <code> [seconds] [view_w view_h]`:
//! a headless viewer against a real host on the network (another computer). Decodes H.264 exactly like the
//! Remote Desktop page and prints, once a second: frames arrived and decoded, delivered bitrate, keyframes, round
//! trip, and glass-to-glass latency (host capture to decoded here, corrected by the clock offset measured from the
//! pings), then a summary. Move things on the host's screen while it runs: a still screen sends almost nothing.
use std::sync::Arc;
use std::time::{Duration, Instant};

use keymate_remote::client::{self, ClientEvent};
use keymate_remote::host::now_ms;

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v.get(((v.len() as f64 - 1.0) * p) as usize)
        .copied()
        .unwrap_or(0.0)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (Some(addr), Some(code)) = (a.get(1), a.get(2)) else {
        eprintln!("usage: net_viewer <host[:port]> <code> [seconds] [view_w view_h]");
        std::process::exit(2);
    };
    let seconds: u64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(20);
    let view: (u16, u16) = (
        a.get(4).and_then(|s| s.parse().ok()).unwrap_or(1600),
        a.get(5).and_then(|s| s.parse().ok()).unwrap_or(1000),
    );
    let conn = match client::connect_with(
        addr,
        code,
        "Claude Remote bench",
        Duration::from_secs(10),
        client::ConnectOptions::with_codecs(&["h264".into(), "jpeg".into()]),
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("connect failed: {e}");
            std::process::exit(1);
        }
    };
    println!("paired; waiting for the host to accept");
    let input = conn.input.clone();
    let pipe = keymate_remote::decode::H264Pipeline::new(
        Arc::new(|| {}),
        Arc::new(move || {
            let _ = input.request_keyframe();
        }),
        true,
    );
    let mut started: Option<Instant> = None;
    let mut tick = Instant::now();
    let (mut arr, mut dec, mut bytes, mut keys) = (0u32, 0u32, 0u64, 0u32);
    let (mut t_arr, mut t_dec, mut t_bytes) = (0u64, 0u64, 0u64);
    let mut lat_arr: Vec<f64> = Vec::new();
    let mut lat_dec: Vec<f64> = Vec::new();
    let mut all_dec: Vec<f64> = Vec::new();
    let mut dec_ms: Vec<f64> = Vec::new();
    let mut gaps: Vec<f64> = Vec::new();
    let mut last_dec: Option<Instant> = None;
    let mut rtt = 0u32;
    let mut size = (0usize, 0usize);
    let mut codec = "?";
    let corrected = |cap: u64| -> Option<f64> {
        let off = conn.input.clock_offset_ms()?;
        (cap > 0).then(|| (now_ms() as i64 + off - cap as i64) as f64)
    };
    loop {
        if started.is_some_and(|s| s.elapsed() >= Duration::from_secs(seconds)) {
            break;
        }
        let ev = conn.events.recv_timeout(Duration::from_millis(1));
        match ev {
            Ok(ClientEvent::Waiting) => println!("waiting for approval"),
            Ok(ClientEvent::Welcome { host, os, .. }) => {
                println!("accepted by {host} ({os:?})");
                started = Some(Instant::now());
                tick = Instant::now();
            }
            Ok(ClientEvent::Negotiated(v)) => {
                println!("protocol {v}");
                if v >= keymate_remote::VIEW_SIZE_VERSION {
                    let _ = conn.input.send_view_size(view.0, view.1);
                }
            }
            Ok(ClientEvent::Latency(ms)) => rtt = ms,
            Ok(ClientEvent::Video {
                capture_ms,
                keyframe,
                width,
                height,
                data,
                ..
            }) => {
                codec = "h264";
                size = (width, height);
                arr += 1;
                bytes += data.len() as u64;
                keys += keyframe as u32;
                if let Some(l) = corrected(capture_ms) {
                    lat_arr.push(l);
                }
                pipe.push(data, keyframe, capture_ms);
            }
            Ok(ClientEvent::Frame {
                width,
                height,
                bytes: b,
                capture_ms,
                ..
            }) => {
                codec = "jpeg";
                size = (width, height);
                arr += 1;
                dec += 1;
                bytes += b as u64;
                if let Some(l) = corrected(capture_ms) {
                    lat_dec.push(l);
                }
            }
            Ok(ClientEvent::Closed(r)) => {
                println!("closed: {r}");
                break;
            }
            Ok(_) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
        if let Some(d) = pipe.take() {
            dec += 1;
            dec_ms.push(d.decode_ms as f64);
            let now = Instant::now();
            if let Some(l) = last_dec {
                gaps.push((now - l).as_secs_f64() * 1000.0);
            }
            last_dec = Some(now);
            if let Some(l) = corrected(d.capture_ms) {
                lat_dec.push(l);
            }
        }
        if started.is_some() && tick.elapsed() >= Duration::from_secs(1) {
            let s = tick.elapsed().as_secs_f64();
            println!(
                "{codec} {}x{}  arrived {:>5.1} fps  decoded {:>5.1} fps  {:>6.0} kbit/s  keys {keys}  rtt {rtt:>3} ms  latency arrive p50 {:>4.0}  decoded p50 {:>4.0} p95 {:>4.0} ms  clock offset {:?}",
                size.0,
                size.1,
                arr as f64 / s,
                dec as f64 / s,
                bytes as f64 * 8.0 / 1000.0 / s,
                pct(&mut lat_arr, 0.5),
                pct(&mut lat_dec, 0.5),
                pct(&mut lat_dec, 0.95),
                conn.input.clock_offset_ms(),
            );
            t_arr += arr as u64;
            t_dec += dec as u64;
            t_bytes += bytes;
            all_dec.append(&mut lat_dec);
            lat_arr.clear();
            (arr, dec, bytes, keys) = (0, 0, 0, 0);
            tick = Instant::now();
        }
    }
    let secs = started.map_or(0.001, |s| s.elapsed().as_secs_f64());
    let mean = gaps.iter().sum::<f64>() / gaps.len().max(1) as f64;
    println!(
        "SUMMARY {codec} {}x{}: arrived {:.1} fps, decoded {:.1} fps, {:.0} kbit/s, latency p50 {:.0} / p95 {:.0} ms, decode p50 {:.1} ms, frame gap mean {:.1} p95 {:.1} max {:.1} ms, rtt {rtt} ms",
        size.0,
        size.1,
        t_arr as f64 / secs,
        t_dec as f64 / secs,
        t_bytes as f64 * 8.0 / 1000.0 / secs,
        pct(&mut all_dec, 0.5),
        pct(&mut all_dec, 0.95),
        pct(&mut dec_ms, 0.5),
        mean,
        pct(&mut gaps.clone(), 0.95),
        gaps.iter().cloned().fold(0.0, f64::max),
    );
    conn.input.disconnect();
}
