//! Tiny anti-aliased software rasterizer producing premultiplied BGRA pixels for
//! `UpdateLayeredWindow`. Every primitive evaluates a signed distance per pixel inside its
//! bounding box, which is plenty for cursor-sized bitmaps and incremental ink segments.

/// Straight (non-premultiplied) colour with alpha in 0..=1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const WHITE: Rgba = Rgba::rgb(255, 255, 255);
    pub const BLACK: Rgba = Rgba::rgb(0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: 1.0,
        }
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self {
            a: a.clamp(0.0, 1.0),
            ..self
        }
    }

    /// Parses `#RRGGBB`; anything else yields `None`.
    pub fn parse_hex(s: &str) -> Option<Self> {
        let s = s.trim();
        let h = s.strip_prefix('#')?;
        if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(h, 16).ok()?;
        Some(Self::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
    }

    /// Relative luminance (WCAG 2.x).
    pub fn luminance(self) -> f32 {
        fn ch(c: f32) -> f32 {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * ch(self.r) + 0.7152 * ch(self.g) + 0.0722 * ch(self.b)
    }
}

/// A BGRA premultiplied pixel buffer (`0xAARRGGBB` per `u32`, top-down rows).
#[derive(Clone, Debug)]
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub px: Vec<u32>,
}

#[inline]
fn coverage(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
    };
    let (cx, cy) = (ax + t * dx - px, ay + t * dy - py);
    (cx * cx + cy * cy).sqrt()
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            px: vec![0; width * height],
        }
    }

    pub fn clear(&mut self) {
        self.px.fill(0);
    }

    pub fn resize(&mut self, width: usize, height: usize) {
        self.width = width;
        self.height = height;
        self.px.clear();
        self.px.resize(width * height, 0);
    }

    /// Alpha of the pixel (0..=255), for tests and hit checks.
    pub fn alpha_at(&self, x: usize, y: usize) -> u8 {
        self.px
            .get(y * self.width + x)
            .map_or(0, |p| (p >> 24) as u8)
    }

    /// Source-over blend of `color` scaled by `cov` into one pixel.
    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, color: Rgba, cov: f32) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height || cov <= 0.0 {
            return;
        }
        let a = (color.a * cov).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let i = y as usize * self.width + x as usize;
        let d = self.px[i];
        let inv = 1.0 - a;
        let da = ((d >> 24) & 0xFF) as f32;
        let dr = ((d >> 16) & 0xFF) as f32;
        let dg = ((d >> 8) & 0xFF) as f32;
        let db = (d & 0xFF) as f32;
        let na = (a * 255.0 + da * inv).round().min(255.0) as u32;
        let nr = (color.r * a * 255.0 + dr * inv).round().min(255.0) as u32;
        let ng = (color.g * a * 255.0 + dg * inv).round().min(255.0) as u32;
        let nb = (color.b * a * 255.0 + db * inv).round().min(255.0) as u32;
        self.px[i] = (na << 24) | (nr << 16) | (ng << 8) | nb;
    }

    /// Removes coverage (used by the eraser on persistent ink).
    pub fn erase_circle(&mut self, cx: f32, cy: f32, r: f32) {
        let (x0, y0, x1, y1) = self.bbox(cx - r - 1.0, cy - r - 1.0, cx + r + 1.0, cy + r + 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt() - r;
                let keep = 1.0 - coverage(d);
                let i = y as usize * self.width + x as usize;
                let p = self.px[i];
                let s = |v: u32| ((v as f32) * keep).round() as u32;
                self.px[i] = (s(p >> 24 & 0xFF) << 24)
                    | (s(p >> 16 & 0xFF) << 16)
                    | (s(p >> 8 & 0xFF) << 8)
                    | s(p & 0xFF);
            }
        }
    }

    fn bbox(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> (i32, i32, i32, i32) {
        let cl = |v: f32, max: usize| (v.floor() as i32).clamp(0, max as i32);
        (
            cl(x0, self.width),
            cl(y0, self.height),
            cl(x1 + 1.0, self.width),
            cl(y1 + 1.0, self.height),
        )
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: Rgba) {
        let (x0, y0, x1, y1) = self.bbox(cx - r - 1.0, cy - r - 1.0, cx + r + 1.0, cy + r + 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt() - r;
                self.blend(x, y, color, coverage(d));
            }
        }
    }

    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, width: f32, color: Rgba) {
        let o = r + width / 2.0 + 1.0;
        let (x0, y0, x1, y1) = self.bbox(cx - o, cy - o, cx + o, cy + o);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = (((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt()
                    - r)
                    .abs()
                    - width / 2.0;
                self.blend(x, y, color, coverage(d));
            }
        }
    }

    /// Round-capped line.
    pub fn line(&mut self, ax: f32, ay: f32, bx: f32, by: f32, width: f32, color: Rgba) {
        let h = width / 2.0 + 1.0;
        let (x0, y0, x1, y1) = self.bbox(
            ax.min(bx) - h,
            ay.min(by) - h,
            ax.max(bx) + h,
            ay.max(by) + h,
        );
        for y in y0..y1 {
            for x in x0..x1 {
                let d =
                    dist_to_segment(x as f32 + 0.5, y as f32 + 0.5, ax, ay, bx, by) - width / 2.0;
                self.blend(x, y, color, coverage(d));
            }
        }
    }

    pub fn rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Rgba) {
        let r = r.min(w / 2.0).min(h / 2.0);
        let (x0, y0, x1, y1) = self.bbox(x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0);
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0 - r, h / 2.0 - r);
        for py in y0..y1 {
            for px in x0..x1 {
                let qx = (px as f32 + 0.5 - cx).abs() - hw;
                let qy = (py as f32 + 0.5 - cy).abs() - hh;
                let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
                let d = outside + qx.max(qy).min(0.0) - r;
                self.blend(px, py, color, coverage(d));
            }
        }
    }

    /// Fills a closed polygon (even-odd) with an optional outline drawn centred on its edges.
    pub fn polygon(&mut self, pts: &[(f32, f32)], fill: Rgba, outline: Option<(Rgba, f32)>) {
        if pts.len() < 3 {
            return;
        }
        let ow = outline.map_or(0.0, |o| o.1);
        let (mut mnx, mut mny, mut mxx, mut mxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in pts {
            mnx = mnx.min(x);
            mny = mny.min(y);
            mxx = mxx.max(x);
            mxy = mxy.max(y);
        }
        let pad = ow + 1.5;
        let (x0, y0, x1, y1) = self.bbox(mnx - pad, mny - pad, mxx + pad, mxy + pad);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let mut inside = false;
                let mut dmin = f32::MAX;
                let mut j = pts.len() - 1;
                for i in 0..pts.len() {
                    let (xi, yi) = pts[i];
                    let (xj, yj) = pts[j];
                    if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi {
                        inside = !inside;
                    }
                    dmin = dmin.min(dist_to_segment(px, py, xi, yi, xj, yj));
                    j = i;
                }
                let sd = if inside { -dmin } else { dmin };
                if let Some((oc, w)) = outline {
                    // Outline sits outside the fill so the fill colour keeps its full area.
                    let fill_cov = coverage(sd + w * 0.5);
                    let outer_cov = coverage(sd - w * 0.5);
                    self.blend(x, y, oc, outer_cov);
                    self.blend(x, y, fill, fill_cov);
                } else {
                    self.blend(x, y, fill, coverage(sd));
                }
            }
        }
    }

    /// Paints an 8-bit coverage mask (e.g. rendered text) in `color` with its top-left at (x, y).
    pub fn mask(&mut self, x: i32, y: i32, mask: &Mask, color: Rgba) {
        for my in 0..mask.height {
            for mx in 0..mask.width {
                let c = mask.data[my * mask.width + mx];
                if c != 0 {
                    self.blend(x + mx as i32, y + my as i32, color, c as f32 / 255.0);
                }
            }
        }
    }
}

/// 8-bit coverage bitmap.
#[derive(Clone, Debug, Default)]
pub struct Mask {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circle_covers_centre_not_corner() {
        let mut c = Canvas::new(20, 20);
        c.fill_circle(10.0, 10.0, 5.0, Rgba::rgb(255, 0, 0));
        assert_eq!(c.alpha_at(10, 10), 255);
        assert_eq!(c.alpha_at(0, 0), 0);
        let p = c.px[10 * 20 + 10];
        assert_eq!((p >> 16) & 0xFF, 255);
        assert_eq!(p & 0xFFFF, 0);
    }

    #[test]
    fn premultiplied_half_alpha() {
        let mut c = Canvas::new(4, 4);
        c.blend(1, 1, Rgba::rgb(200, 100, 0).with_alpha(0.5), 1.0);
        let p = c.px[5];
        assert_eq!(p >> 24, 128);
        assert_eq!((p >> 16) & 0xFF, 100);
        assert!(
            ((p >> 16) & 0xFF) <= p >> 24,
            "premultiplied channels never exceed alpha"
        );
    }

    #[test]
    fn polygon_outline_surrounds_fill() {
        let mut c = Canvas::new(40, 40);
        c.polygon(
            &[(10.0, 10.0), (30.0, 10.0), (30.0, 30.0), (10.0, 30.0)],
            Rgba::rgb(0, 0, 255),
            Some((Rgba::WHITE, 2.0)),
        );
        let centre = c.px[20 * 40 + 20];
        assert_eq!(centre & 0xFF, 255);
        assert_eq!((centre >> 16) & 0xFF, 0);
        let edge = c.px[20 * 40 + 9];
        assert!(
            (edge >> 16) & 0xFF > 200,
            "white outline just outside the fill"
        );
        assert_eq!(c.alpha_at(2, 2), 0);
    }

    #[test]
    fn erase_removes_coverage() {
        let mut c = Canvas::new(30, 30);
        c.line(0.0, 15.0, 30.0, 15.0, 6.0, Rgba::BLACK);
        assert!(c.alpha_at(15, 15) > 200);
        c.erase_circle(15.0, 15.0, 6.0);
        assert_eq!(c.alpha_at(15, 15), 0);
        assert!(c.alpha_at(2, 15) > 200);
    }

    #[test]
    fn parse_and_luminance() {
        assert_eq!(Rgba::parse_hex("#FFFFFF"), Some(Rgba::WHITE));
        assert!(Rgba::parse_hex("FFFFFF").is_none());
        assert!(Rgba::parse_hex("#GG0000").is_none());
        assert!((Rgba::WHITE.luminance() - 1.0).abs() < 1e-4);
        assert!(Rgba::BLACK.luminance().abs() < 1e-6);
    }
}
