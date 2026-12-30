//! Times H.264 decoding of an Annex-B file (one picture per access unit) and JPEG decoding of a frame made
//! from the first picture. `cargo run --release -p keymate-remote --example bench_decode -- stream.h264`

use std::time::Instant;

use keymate_remote::decode::{new_h264, split_nals};

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("path to an Annex-B .h264 file");
    let stream = std::fs::read(path).expect("read");
    let mut aus: Vec<Vec<u8>> = Vec::new();
    let mut has_slice = false;
    for nal in split_nals(&stream) {
        let t = nal[0] & 0x1F;
        if has_slice && matches!(t, 1 | 5 | 7 | 9) {
            has_slice = false;
            aus.push(Vec::new());
        }
        if aus.is_empty() {
            aus.push(Vec::new());
        }
        has_slice |= matches!(t, 1 | 5);
        let au = aus.last_mut().expect("au");
        au.extend_from_slice(&[0, 0, 0, 1]);
        au.extend_from_slice(nal);
    }
    let mut dec = new_h264().expect("decoder");
    let t0 = Instant::now();
    let mut pics = Vec::new();
    for au in &aus {
        pics.extend(dec.decode(au).expect("decode"));
    }
    let el = t0.elapsed().as_secs_f64();
    let p = &pics[0];
    println!(
        "{}: {} pictures {}x{} in {:.2}s = {:.0} fps ({:.1} ms each, including RGBA conversion)",
        dec.name(),
        pics.len(),
        p.width,
        p.height,
        el,
        pics.len() as f64 / el,
        el * 1000.0 / pics.len() as f64
    );
    let jpeg = jpeg_encoder_encode(&p.rgba, p.width, p.height);
    let t0 = Instant::now();
    for _ in 0..30 {
        keymate_remote::capture::decode_jpeg(&jpeg).expect("jpeg");
    }
    println!(
        "JPEG decode of the same picture: {:.1} ms each",
        t0.elapsed().as_secs_f64() * 1000.0 / 30.0
    );
}

fn jpeg_encoder_encode(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let enc = jpeg_encoder::Encoder::new(&mut out, 70);
    enc.encode(rgba, w as u16, h as u16, jpeg_encoder::ColorType::Rgba)
        .expect("encode");
    out
}
