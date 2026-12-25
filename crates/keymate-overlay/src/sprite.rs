//! Pure cursor sprite composition: shape, outline, press ring, click ripple, trail and label.
//! Kept free of Win32 so it can be unit-tested and timed in isolation.

use crate::raster::{Canvas, Mask, Rgba};

/// Pointer shapes; names and order mirror the configuration schema (`CursorShape`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Shape {
    #[default]
    Pointer,
    Text,
    Resize,
    Dragging,
    Crosshair,
    Busy,
    Forbidden,
    Drawing,
}

impl Shape {
    pub const ALL: [Shape; 8] = [
        Shape::Pointer,
        Shape::Text,
        Shape::Resize,
        Shape::Dragging,
        Shape::Crosshair,
        Shape::Busy,
        Shape::Forbidden,
        Shape::Drawing,
    ];

    /// Case-insensitive parse of the schema name; unknown names fall back to `Pointer`.
    pub fn parse(s: &str) -> Shape {
        Shape::ALL
            .into_iter()
            .find(|v| v.name().eq_ignore_ascii_case(s.trim()))
            .unwrap_or_default()
    }

    pub fn name(self) -> &'static str {
        match self {
            Shape::Pointer => "Pointer",
            Shape::Text => "Text",
            Shape::Resize => "Resize",
            Shape::Dragging => "Dragging",
            Shape::Crosshair => "Crosshair",
            Shape::Busy => "Busy",
            Shape::Forbidden => "Forbidden",
            Shape::Drawing => "Drawing",
        }
    }

    /// Whether the hotspot is the tip (top-left) rather than the centre.
    pub fn tip_hotspot(self) -> bool {
        matches!(self, Shape::Pointer)
    }
}

/// Appearance of one person's pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct CursorStyle {
    pub color: Rgba,
    /// Logical (96-DPI) size in pixels; scaled per monitor.
    pub size: f32,
    pub shape: Shape,
    pub outline: bool,
    /// Empty string hides the label.
    pub label: String,
    pub trail: bool,
    pub click_indicator: bool,
}

impl Default for CursorStyle {
    fn default() -> Self {
        Self {
            color: Rgba::rgb(0x16, 0x8B, 0xFF),
            size: 26.0,
            shape: Shape::Pointer,
            outline: true,
            label: String::new(),
            trail: false,
            click_indicator: true,
        }
    }
}

/// A rendered sprite plus where the pointer hotspot sits inside it.
#[derive(Clone, Debug)]
pub struct Sprite {
    pub canvas: Canvas,
    pub hot_x: i32,
    pub hot_y: i32,
}

/// Dynamic state that changes the sprite (not just its position).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpriteState {
    pub pressed: bool,
    /// 0..1 progress of the release ripple, if one is animating.
    pub ripple: Option<f32>,
    /// Trail points relative to the hotspot with their age in 0..1 (1 = expired).
    pub trail: Vec<(f32, f32, f32)>,
    /// 0..1 progress of the "find my pointer" pulse, if one is animating.
    pub locate: Option<f32>,
}

/// Outer radius of the find-my-pointer pulse at its start, in multiples of the cursor size.
pub const LOCATE_REACH: f32 = 3.4;

/// Ring radius at progress `k` (0..1): from `LOCATE_REACH` down to just around the cursor.
fn locate_radius(s: f32, k: f32) -> f32 {
    s * (LOCATE_REACH - 0.15 - (LOCATE_REACH - 0.85) * k)
}

pub fn outline_color(fill: Rgba) -> Rgba {
    if fill.luminance() > 0.6 {
        Rgba::rgb(0x1A, 0x1C, 0x21)
    } else {
        Rgba::WHITE
    }
}

/// Text colour with the better contrast on `fill`.
pub fn label_text_color(fill: Rgba) -> Rgba {
    let l = fill.luminance();
    let on_white = 1.05 / (l + 0.05);
    let on_black = (l + 0.05) / 0.05;
    if on_white >= on_black.min(4.5) || on_white >= 3.0 {
        Rgba::WHITE
    } else {
        Rgba::rgb(0x10, 0x12, 0x16)
    }
}

/// Composes a sprite at `scale` (monitor DPI / 96).
pub fn render(
    style: &CursorStyle,
    scale: f32,
    state: &SpriteState,
    label: Option<&Mask>,
) -> Sprite {
    let s = (style.size.clamp(12.0, 128.0) * scale).max(8.0);
    let ow = if style.outline {
        (1.6 * scale).max(1.0)
    } else {
        0.0
    };
    let effect = if style.click_indicator { s * 0.95 } else { 0.0 };
    // The canvas only needs to hold the current (shrinking) outer ring.
    let reach = state.locate.map_or(0.0, |t| {
        locate_radius(s, t.clamp(0.0, 1.0)) + 6.0 * scale + 2.0
    });
    let pad = (3.0 * scale + ow).ceil().max(effect).max(reach);
    // Extent of the trail relative to the hotspot.
    let (mut tx0, mut ty0, mut tx1, mut ty1) = (0f32, 0f32, 0f32, 0f32);
    for &(x, y, _) in &state.trail {
        tx0 = tx0.min(x);
        ty0 = ty0.min(y);
        tx1 = tx1.max(x);
        ty1 = ty1.max(y);
    }
    let tip = style.shape.tip_hotspot();
    let (shape_l, shape_t, shape_r, shape_b) = if tip {
        (0.0, 0.0, 0.62 * s, s)
    } else {
        (-0.5 * s, -0.5 * s, 0.5 * s, 0.5 * s)
    };
    let (label_x, label_y) = if tip {
        (0.52 * s, 0.78 * s)
    } else {
        (0.42 * s, 0.42 * s)
    };
    let (lw, lh) = label.map_or((0.0, 0.0), |m| {
        (m.width as f32 + 14.0 * scale, m.height as f32 + 6.0 * scale)
    });
    let left = (shape_l.min(tx0) - pad).floor();
    let top = (shape_t.min(ty0) - pad).floor();
    let right = (shape_r.max(tx1).max(label_x + lw) + pad).ceil();
    let bottom = (shape_b.max(ty1).max(label_y + lh) + pad).ceil();
    let width = (right - left).max(1.0) as usize;
    let height = (bottom - top).max(1.0) as usize;
    let mut canvas = Canvas::new(width, height);
    let hx = -left;
    let hy = -top;
    let color = style.color;
    let oc = outline_color(color);

    // Trail: fading dots, oldest first so newer ones sit on top.
    if style.trail && !state.trail.is_empty() {
        let r = (s * 0.16).max(2.0);
        for &(x, y, age) in &state.trail {
            let fade = (1.0 - age).clamp(0.0, 1.0);
            canvas.fill_circle(
                hx + x,
                hy + y,
                r * (0.45 + 0.55 * fade),
                color.with_alpha(0.55 * fade),
            );
        }
    }

    // Find-my-pointer: a soft halo plus two rings that shrink onto the hotspot.
    if let Some(t) = state.locate {
        let t = t.clamp(0.0, 1.0);
        let fade = if t > 0.8 { (1.0 - t) / 0.2 } else { 1.0 };
        canvas.fill_circle(hx, hy, s * 0.9, color.with_alpha(0.18 * fade));
        for (lag, alpha) in [(0.0f32, 0.95f32), (0.22, 0.6)] {
            if t < lag {
                continue;
            }
            let k = ((t - lag) / (1.0 - lag)).clamp(0.0, 1.0);
            let r = locate_radius(s, k);
            let w = (3.5 * scale) * (1.0 - 0.5 * k);
            canvas.ring(
                hx,
                hy,
                r + w,
                w + 2.0 * scale,
                oc.with_alpha(0.55 * alpha * fade),
            );
            canvas.ring(hx, hy, r, w, color.with_alpha(alpha * fade));
        }
    }

    if style.click_indicator {
        if let Some(t) = state.ripple {
            let t = t.clamp(0.0, 1.0);
            let r = s * (0.3 + 0.6 * t);
            canvas.ring(
                hx,
                hy,
                r,
                (2.5 * scale) * (1.0 - t * 0.6),
                color.with_alpha(0.9 * (1.0 - t)),
            );
        }
        if state.pressed {
            canvas.fill_circle(hx, hy, s * 0.42, color.with_alpha(0.22));
            canvas.ring(hx, hy, s * 0.42, 2.0 * scale, color.with_alpha(0.95));
        }
    }

    draw_shape(
        &mut canvas,
        style.shape,
        hx,
        hy,
        s,
        color,
        style.outline.then_some((oc, ow)),
    );

    if let Some(m) = label {
        let (x, y) = (hx + label_x, hy + label_y);
        if style.outline {
            canvas.rounded_rect(
                x - ow,
                y - ow,
                lw + 2.0 * ow,
                lh + 2.0 * ow,
                lh / 2.0 + ow,
                oc.with_alpha(0.9),
            );
        }
        canvas.rounded_rect(x, y, lw, lh, lh / 2.0, color);
        canvas.mask(
            (x + 7.0 * scale).round() as i32,
            (y + 3.0 * scale).round() as i32,
            m,
            label_text_color(color),
        );
    }
    Sprite {
        canvas,
        hot_x: hx.round() as i32,
        hot_y: hy.round() as i32,
    }
}

fn arrow_head(
    c: &mut Canvas,
    tip: (f32, f32),
    dir: (f32, f32),
    len: f32,
    color: Rgba,
    outline: Option<(Rgba, f32)>,
) {
    let n = (dir.0 * dir.0 + dir.1 * dir.1).sqrt().max(1e-6);
    let (dx, dy) = (dir.0 / n, dir.1 / n);
    let (bx, by) = (tip.0 - dx * len, tip.1 - dy * len);
    let (px, py) = (-dy * len * 0.62, dx * len * 0.62);
    c.polygon(
        &[tip, (bx + px, by + py), (bx - px, by - py)],
        color,
        outline,
    );
}

fn stroked_line(
    c: &mut Canvas,
    a: (f32, f32),
    b: (f32, f32),
    w: f32,
    color: Rgba,
    outline: Option<(Rgba, f32)>,
) {
    if let Some((oc, ow)) = outline {
        c.line(a.0, a.1, b.0, b.1, w + 2.0 * ow, oc);
    }
    c.line(a.0, a.1, b.0, b.1, w, color);
}

/// Draws `shape` with its hotspot at (hx, hy).
pub fn draw_shape(
    c: &mut Canvas,
    shape: Shape,
    hx: f32,
    hy: f32,
    s: f32,
    color: Rgba,
    outline: Option<(Rgba, f32)>,
) {
    let p = |x: f32, y: f32| (hx + x * s, hy + y * s);
    let w = (s * 0.085).max(1.5);
    match shape {
        Shape::Pointer => {
            let pts = [
                p(0.0, 0.0),
                p(0.0, 0.80),
                p(0.205, 0.62),
                p(0.345, 0.93),
                p(0.47, 0.875),
                p(0.335, 0.575),
                p(0.585, 0.575),
            ];
            c.polygon(&pts, color, outline);
        }
        Shape::Text => {
            for (a, b) in [
                ((0.0, -0.4), (0.0, 0.4)),
                ((-0.14, -0.42), (0.14, -0.42)),
                ((-0.14, 0.42), (0.14, 0.42)),
            ] {
                stroked_line(c, p(a.0, a.1), p(b.0, b.1), w, color, outline);
            }
        }
        Shape::Resize => {
            stroked_line(c, p(-0.2, -0.2), p(0.2, 0.2), w, color, outline);
            arrow_head(c, p(-0.42, -0.42), (-1.0, -1.0), s * 0.3, color, outline);
            arrow_head(c, p(0.42, 0.42), (1.0, 1.0), s * 0.3, color, outline);
        }
        Shape::Dragging => {
            stroked_line(c, p(-0.28, 0.0), p(0.28, 0.0), w, color, outline);
            stroked_line(c, p(0.0, -0.28), p(0.0, 0.28), w, color, outline);
            for d in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                arrow_head(c, p(d.0 * 0.48, d.1 * 0.48), d, s * 0.24, color, outline);
            }
        }
        Shape::Crosshair => {
            for (a, b) in [
                ((-0.46, 0.0), (-0.12, 0.0)),
                ((0.12, 0.0), (0.46, 0.0)),
                ((0.0, -0.46), (0.0, -0.12)),
                ((0.0, 0.12), (0.0, 0.46)),
            ] {
                stroked_line(c, p(a.0, a.1), p(b.0, b.1), w, color, outline);
            }
            if let Some((oc, ow)) = outline {
                c.fill_circle(hx, hy, w * 0.9 + ow, oc);
            }
            c.fill_circle(hx, hy, w * 0.9, color);
        }
        Shape::Busy => {
            let r = s * 0.32;
            if let Some((oc, ow)) = outline {
                c.ring(hx, hy, r, s * 0.13 + 2.0 * ow, oc);
            }
            c.ring(hx, hy, r, s * 0.13, color.with_alpha(0.45));
            // Bright quarter arc rendered as short segments.
            let steps = 10;
            for i in 0..steps {
                let a0 = -std::f32::consts::FRAC_PI_2
                    + i as f32 * std::f32::consts::FRAC_PI_2 / steps as f32;
                let a1 = a0 + std::f32::consts::FRAC_PI_2 / steps as f32;
                c.line(
                    hx + r * a0.cos(),
                    hy + r * a0.sin(),
                    hx + r * a1.cos(),
                    hy + r * a1.sin(),
                    s * 0.13,
                    color,
                );
            }
        }
        Shape::Forbidden => {
            let r = s * 0.36;
            if let Some((oc, ow)) = outline {
                c.ring(hx, hy, r, w * 1.3 + 2.0 * ow, oc);
                let d = r * std::f32::consts::FRAC_1_SQRT_2;
                c.line(hx - d, hy - d, hx + d, hy + d, w * 1.3 + 2.0 * ow, oc);
            }
            c.ring(hx, hy, r, w * 1.3, color);
            let d = r * std::f32::consts::FRAC_1_SQRT_2;
            c.line(hx - d, hy - d, hx + d, hy + d, w * 1.3, color);
        }
        Shape::Drawing => {
            // Pen nib pointing at the hotspot from the upper right.
            let body = [
                p(0.0, 0.0),
                p(0.12, -0.3),
                p(0.42, -0.6),
                p(0.6, -0.42),
                p(0.3, -0.12),
            ];
            c.polygon(&body, color, outline);
            if let Some((oc, _)) = outline {
                c.fill_circle(hx, hy, w * 0.6, oc);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opaque_bounds(c: &Canvas) -> (usize, usize, usize, usize) {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for y in 0..c.height {
            for x in 0..c.width {
                if c.alpha_at(x, y) > 0 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
        }
        (x0, y0, x1, y1)
    }

    #[test]
    fn every_shape_renders_pixels_around_hotspot() {
        for shape in Shape::ALL {
            let style = CursorStyle {
                shape,
                click_indicator: false,
                ..CursorStyle::default()
            };
            let sp = render(&style, 1.0, &SpriteState::default(), None);
            let (x0, y0, x1, y1) = opaque_bounds(&sp.canvas);
            assert!(x1 > x0 && y1 > y0, "{shape:?} drew nothing");
            let near = |a: usize, b: i32| (a as i32 - b).abs() <= 30;
            assert!(
                near(x0, sp.hot_x) || near(x1, sp.hot_x),
                "{shape:?} far from hotspot"
            );
        }
    }

    #[test]
    fn pointer_tip_is_hotspot() {
        let sp = render(
            &CursorStyle {
                click_indicator: false,
                ..CursorStyle::default()
            },
            1.0,
            &SpriteState::default(),
            None,
        );
        // Pixel just inside the tip is covered; one up-left of the outline is empty.
        assert!(
            sp.canvas
                .alpha_at(sp.hot_x as usize + 1, sp.hot_y as usize + 3)
                > 100
        );
        assert_eq!(
            sp.canvas
                .alpha_at((sp.hot_x - 3) as usize, (sp.hot_y - 3) as usize),
            0
        );
    }

    #[test]
    fn locate_pulse_grows_sprite_and_keeps_hotspot() {
        let st = CursorStyle::default();
        let idle = render(&st, 1.0, &SpriteState::default(), None);
        let start = render(
            &st,
            1.0,
            &SpriteState {
                locate: Some(0.0),
                ..Default::default()
            },
            None,
        );
        let end = render(
            &st,
            1.0,
            &SpriteState {
                locate: Some(0.7),
                ..Default::default()
            },
            None,
        );
        assert!(start.canvas.width > idle.canvas.width * 2);
        assert_ne!(start.canvas.px, end.canvas.px, "rings must move");
        // The outer ring at the start sits near the sprite edge; the shape stays at the hotspot.
        assert!(start.hot_x > (st.size * 2.5) as i32);
        assert!(
            start
                .canvas
                .alpha_at(start.hot_x as usize + 1, start.hot_y as usize + 4)
                > 0
        );
    }

    #[test]
    fn dpi_scale_grows_sprite() {
        let st = CursorStyle::default();
        let a = render(&st, 1.0, &SpriteState::default(), None);
        let b = render(&st, 2.0, &SpriteState::default(), None);
        assert!(b.canvas.width >= a.canvas.width * 2 - 4);
    }

    #[test]
    fn label_extends_sprite_and_uses_contrasting_text() {
        let mask = Mask {
            width: 30,
            height: 12,
            data: vec![255; 360],
        };
        let st = CursorStyle {
            label: "Ana".into(),
            ..CursorStyle::default()
        };
        let with = render(&st, 1.0, &SpriteState::default(), Some(&mask));
        let without = render(&st, 1.0, &SpriteState::default(), None);
        assert!(with.canvas.width > without.canvas.width);
        assert_eq!(label_text_color(Rgba::rgb(0x25, 0x63, 0xEB)), Rgba::WHITE);
        assert_ne!(label_text_color(Rgba::rgb(0xFF, 0xEE, 0x58)), Rgba::WHITE);
    }

    #[test]
    fn pressed_and_trail_change_pixels() {
        let st = CursorStyle {
            trail: true,
            ..CursorStyle::default()
        };
        let idle = render(&st, 1.0, &SpriteState::default(), None);
        let pressed = render(
            &st,
            1.0,
            &SpriteState {
                pressed: true,
                ..Default::default()
            },
            None,
        );
        assert_ne!(idle.canvas.px, pressed.canvas.px);
        let trail = render(
            &st,
            1.0,
            &SpriteState {
                trail: vec![(-60.0, -40.0, 0.2)],
                ..Default::default()
            },
            None,
        );
        assert!(trail.canvas.width > idle.canvas.width);
        assert!(trail.hot_x > idle.hot_x);
    }

    #[test]
    fn shape_names_round_trip() {
        for s in Shape::ALL {
            assert_eq!(Shape::parse(s.name()), s);
        }
        assert_eq!(Shape::parse("nonsense"), Shape::Pointer);
        assert_eq!(Shape::parse("crosshair"), Shape::Crosshair);
    }
}
