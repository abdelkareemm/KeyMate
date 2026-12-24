// App icon, drawn with the overlay rasterizer so the .ico (build.rs), the window icon and the tray
// icon are always the same artwork: a rounded accent tile with two pointers, one per person.
// This file is also `include!`d by build.rs, so it may only use `keymate_overlay`.

/// Straight-alpha RGBA pixels, row-major, `size * size * 4` bytes.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    use keymate_overlay::{Canvas, Rgba};
    let s = size as f32;
    let mut c = Canvas::new(size as usize, size as usize);
    let inset = (s * 0.04).max(0.5);
    c.rounded_rect(
        inset,
        inset,
        s - 2.0 * inset,
        s - 2.0 * inset,
        s * 0.22,
        Rgba::rgb(0x24, 0x59, 0xD3),
    );
    // Arrow pointer outline in unit coordinates (tip at origin), scaled into the tile.
    let arrow: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 0.74),
        (0.18, 0.57),
        (0.30, 0.84),
        (0.42, 0.79),
        (0.30, 0.52),
        (0.54, 0.52),
    ];
    let draw = |c: &mut Canvas, ox: f32, oy: f32, k: f32, fill: Rgba, edge: Rgba| {
        let pts: Vec<(f32, f32)> = arrow
            .iter()
            .map(|(x, y)| (ox + x * k * s, oy + y * k * s))
            .collect();
        c.polygon(&pts, fill, Some((edge, (s * 0.035).max(0.8))));
    };
    // Second person's pointer (behind), then the first.
    draw(
        &mut c,
        s * 0.50,
        s * 0.30,
        0.52,
        Rgba::rgb(0x7E, 0xE0, 0xB8),
        Rgba::rgb(0x0E, 0x2A, 0x6B),
    );
    draw(
        &mut c,
        s * 0.20,
        s * 0.16,
        0.62,
        Rgba::WHITE,
        Rgba::rgb(0x0E, 0x2A, 0x6B),
    );
    let mut out = Vec::with_capacity(c.px.len() * 4);
    for p in &c.px {
        let a = (p >> 24) & 0xFF;
        let un = |v: u32| {
            if a == 0 {
                0
            } else {
                ((v * 255 + a / 2) / a).min(255) as u8
            }
        };
        out.extend_from_slice(&[
            un((p >> 16) & 0xFF),
            un((p >> 8) & 0xFF),
            un(p & 0xFF),
            a as u8,
        ]);
    }
    out
}

/// A Windows .ico holding 32-bit DIB images of the given sizes (used by build.rs, which includes this file).
#[allow(dead_code)]
pub fn ico_bytes(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes
        .iter()
        .map(|&n| {
            let rgba = icon_rgba(n);
            let mut d = Vec::new();
            let mask_row = (n.div_ceil(32) * 4) as usize;
            for v in [40u32, n, n * 2] {
                d.extend_from_slice(&v.to_le_bytes());
            }
            d.extend_from_slice(&1u16.to_le_bytes());
            d.extend_from_slice(&32u16.to_le_bytes());
            for _ in 0..6 {
                d.extend_from_slice(&0u32.to_le_bytes());
            }
            for y in (0..n as usize).rev() {
                for x in 0..n as usize {
                    let i = (y * n as usize + x) * 4;
                    d.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
                }
            }
            d.extend(std::iter::repeat_n(0u8, mask_row * n as usize));
            d
        })
        .collect();
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (n, img) in sizes.iter().zip(&images) {
        let b = if *n >= 256 { 0 } else { *n as u8 };
        out.extend_from_slice(&[b, b, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(img.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += img.len() as u32;
    }
    for img in images {
        out.extend(img);
    }
    out
}
