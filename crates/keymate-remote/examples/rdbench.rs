//! Local capture/encode benchmark.
//!
//! `cargo run --release -p keymate-remote --example rdbench [seconds] [width] [fps] [kbps] [out.h264]`
//!
//! Prints the old JPEG path's cost per frame, then runs the hardware H.264 pipeline for `seconds`
//! (move windows around while it runs: Desktop Duplication only delivers changed frames) and prints
//! capture, encode and size per frame. With `out.h264` the stream is saved for `ffplay`/`ffprobe`.
use keymate_remote::capture::{virtual_screen, Capturer};
use keymate_remote::h264::{annexb, H264Config, H264Stream};
use std::io::Write;
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let secs: u64 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(8);
    let width: u32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
    let fps: u32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(60);
    let kbps: u32 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(12_000);
    let out = a.get(5);

    let src = virtual_screen();
    println!("screen {}x{}", src.width, src.height);
    let mut c = Capturer::new();
    let (mut cap, mut jpg, mut bytes) = (0.0, 0.0, 0usize);
    let n = 30;
    for _ in 0..n {
        let t = Instant::now();
        let f = c.capture(src, 1600).unwrap();
        cap += t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let j = f.to_jpeg(70).unwrap();
        jpg += t.elapsed().as_secs_f64() * 1000.0;
        bytes += j.len();
    }
    println!(
        "old JPEG path (GDI 1600 wide): capture+scale {:.1} ms + jpeg {:.1} ms = {:.1} ms/frame ({:.0} fps max), {} KB/frame",
        cap / n as f64,
        jpg / n as f64,
        (cap + jpg) / n as f64,
        1000.0 * n as f64 / (cap + jpg),
        bytes / n / 1024
    );

    let height = if width == 0 {
        0
    } else {
        width * src.height as u32 / src.width.max(1) as u32
    };
    let vs = match H264Stream::start(H264Config {
        source: src,
        width,
        height,
        fps,
        bitrate_kbps: kbps,
    }) {
        Ok(v) => v,
        Err(e) => {
            println!("video pipeline unavailable: {e}");
            return;
        }
    };
    println!("encoder: {}", vs.backend_name());
    let mut file = out.map(|p| std::fs::File::create(p).unwrap());
    let (mut frames, mut keys, mut total, mut cms, mut ems) = (0u32, 0u32, 0usize, 0f32, 0f32);
    let (mut max_e, mut first_key_ok) = (0f32, None);
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        if let Some(f) = vs.recv_timeout(Duration::from_millis(100)) {
            if first_key_ok.is_none() {
                first_key_ok = Some(f.keyframe && annexb::has_param_sets(&f.data));
            }
            frames += 1;
            keys += f.keyframe as u32;
            total += f.data.len();
            cms += f.capture_ms;
            ems += f.encode_ms;
            max_e = max_e.max(f.encode_ms);
            if let Some(w) = file.as_mut() {
                w.write_all(&f.data).unwrap();
            }
        }
    }
    let el = t0.elapsed().as_secs_f32();
    let n = frames.max(1) as f32;
    println!(
        "H.264: {frames} frames in {el:.1}s = {:.1} fps, {keys} IDR, first frame IDR with SPS/PPS: {:?}",
        frames as f32 / el,
        first_key_ok
    );
    println!(
        "per frame: capture+convert {:.2} ms, encode {:.2} ms (max {:.1}), {:.1} KB, {:.0} kbit/s",
        cms / n,
        ems / n,
        max_e,
        total as f32 / n / 1024.0,
        total as f32 * 8.0 / 1000.0 / el
    );
    let s = vs.stats();
    println!("stats: {s:?}, last error: {:?}", vs.last_error());
}
