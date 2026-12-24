//! Presentation ink (Mode D): pen and highlighter strokes, eraser and per-person laser trails.
//! The model is pure; the render thread turns it into a layered window.

use crate::raster::Rgba;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

pub const MAX_SEGMENTS: usize = 20_000;
pub const LASER_POINTS: usize = 64;
pub const LASER_LIFETIME: Duration = Duration::from_millis(700);

/// Presentation tool applied by the primary button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tool {
    #[default]
    Pen,
    Highlighter,
    Laser,
    Eraser,
}

impl Tool {
    pub const ALL: [Tool; 4] = [Tool::Pen, Tool::Highlighter, Tool::Laser, Tool::Eraser];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Pen => "Pen",
            Tool::Highlighter => "Highlighter",
            Tool::Laser => "Laser",
            Tool::Eraser => "Eraser",
        }
    }

    pub fn parse(s: &str) -> Tool {
        Tool::ALL
            .into_iter()
            .find(|t| t.name().eq_ignore_ascii_case(s.trim()))
            .unwrap_or_default()
    }

    pub fn next(self) -> Tool {
        let i = Tool::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Tool::ALL[(i + 1) % Tool::ALL.len()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub a: (f32, f32),
    pub b: (f32, f32),
    pub color: Rgba,
    pub width: f32,
    pub highlighter: bool,
}

impl Segment {
    pub fn paint_color(&self) -> Rgba {
        if self.highlighter {
            self.color.with_alpha(96.0 / 255.0)
        } else {
            self.color
        }
    }

    /// Inclusive pixel bounds touched by this segment.
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        let h = self.width / 2.0 + 2.0;
        (
            self.a.0.min(self.b.0) - h,
            self.a.1.min(self.b.1) - h,
            self.a.0.max(self.b.0) + h,
            self.a.1.max(self.b.1) + h,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaserPoint {
    pub at: (f32, f32),
    pub stamp: Instant,
}

#[derive(Clone, Debug)]
pub struct Laser {
    pub color: Rgba,
    pub size: f32,
    pub points: VecDeque<LaserPoint>,
}

/// What changed in the model, so the renderer can redraw incrementally.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Change {
    #[default]
    None,
    /// New segments appended; can be painted on top.
    Appended,
    /// Something was removed; full redraw required.
    Rebuilt,
}

impl Change {
    pub fn merge(self, other: Change) -> Change {
        match (self, other) {
            (Change::Rebuilt, _) | (_, Change::Rebuilt) => Change::Rebuilt,
            (Change::Appended, _) | (_, Change::Appended) => Change::Appended,
            _ => Change::None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct InkModel {
    pub segments: Vec<Segment>,
    pub lasers: HashMap<String, Laser>,
    /// Index of the first segment not yet painted onto the persistent layer.
    pub painted: usize,
}

pub fn dist_point_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    };
    ((a.0 + t * dx - p.0).powi(2) + (a.1 + t * dy - p.1).powi(2)).sqrt()
}

impl InkModel {
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty() && self.lasers.is_empty()
    }

    pub fn add(&mut self, seg: Segment) -> Change {
        if ![seg.a.0, seg.a.1, seg.b.0, seg.b.1, seg.width]
            .iter()
            .all(|v| v.is_finite())
        {
            return Change::None;
        }
        if self.segments.len() >= MAX_SEGMENTS {
            let drop = MAX_SEGMENTS / 10;
            self.segments.drain(..drop);
            self.segments.push(seg);
            self.painted = 0;
            return Change::Rebuilt;
        }
        self.segments.push(seg);
        Change::Appended
    }

    /// Removes every segment within `radius` of `at`.
    pub fn erase(&mut self, at: (f32, f32), radius: f32) -> Change {
        let before = self.segments.len();
        self.segments
            .retain(|s| dist_point_segment(at, s.a, s.b) > radius + s.width / 2.0);
        if self.segments.len() == before {
            Change::None
        } else {
            self.painted = 0;
            Change::Rebuilt
        }
    }

    pub fn laser(&mut self, user: &str, at: (f32, f32), color: Rgba, size: f32, now: Instant) {
        let l = self.lasers.entry(user.to_owned()).or_insert_with(|| Laser {
            color,
            size,
            points: VecDeque::new(),
        });
        l.color = color;
        l.size = size;
        if l.points.back().is_some_and(|p| p.at == at) {
            if let Some(p) = l.points.back_mut() {
                p.stamp = now;
            }
            return;
        }
        l.points.push_back(LaserPoint { at, stamp: now });
        while l.points.len() > LASER_POINTS {
            l.points.pop_front();
        }
    }

    /// Drops expired laser points; returns true while lasers remain (animation continues).
    pub fn expire(&mut self, now: Instant) -> bool {
        self.lasers.retain(|_, l| {
            while l
                .points
                .front()
                .is_some_and(|p| now.saturating_duration_since(p.stamp) > LASER_LIFETIME)
            {
                l.points.pop_front();
            }
            !l.points.is_empty()
        });
        !self.lasers.is_empty()
    }

    pub fn clear(&mut self) -> Change {
        if self.is_empty() {
            return Change::None;
        }
        self.segments.clear();
        self.lasers.clear();
        self.painted = 0;
        Change::Rebuilt
    }
}

/// Per-person pen state that turns pointer frames into ink.
#[derive(Clone, Debug, Default)]
pub struct PenTracker {
    last: HashMap<String, ((f32, f32), u32)>,
}

/// Buttons bit layout matches router snapshots: 1 = primary, 2 = secondary, 4 = middle.
pub const BUTTON_PRIMARY: u32 = 1;
pub const BUTTON_SECONDARY: u32 = 2;
pub const BUTTON_MIDDLE: u32 = 4;

impl PenTracker {
    /// Applies one pointer sample. `size` is the person's pointer size in physical pixels.
    #[allow(clippy::too_many_arguments)] // one call per input event; a struct would only rename the parameters
    pub fn apply(
        &mut self,
        model: &mut InkModel,
        tool: Tool,
        user: &str,
        at: (f32, f32),
        buttons: u32,
        color: Rgba,
        size: f32,
        now: Instant,
    ) -> Change {
        let prev = self.last.insert(user.to_owned(), (at, buttons));
        let mut change = Change::None;
        let pressed_now = |bit| buttons & bit != 0;
        let was = |bit| prev.is_some_and(|(_, b)| b & bit != 0);
        if pressed_now(BUTTON_MIDDLE) && !was(BUTTON_MIDDLE) {
            return model.clear();
        }
        if pressed_now(BUTTON_PRIMARY) {
            let from = if was(BUTTON_PRIMARY) {
                prev.map_or(at, |p| p.0)
            } else {
                at
            };
            change = match tool {
                Tool::Pen => model.add(Segment {
                    a: from,
                    b: at,
                    color,
                    width: 4.0,
                    highlighter: false,
                }),
                Tool::Highlighter => model.add(Segment {
                    a: from,
                    b: at,
                    color,
                    width: 22.0,
                    highlighter: true,
                }),
                Tool::Eraser => model.erase(at, size.clamp(16.0, 64.0)),
                Tool::Laser => {
                    model.laser(user, at, color, (size / 3.0).clamp(8.0, 24.0), now);
                    Change::None
                }
            };
        } else if pressed_now(BUTTON_SECONDARY) {
            model.laser(user, at, color, (size / 3.0).clamp(8.0, 24.0), now);
        }
        change
    }

    pub fn forget(&mut self, user: &str) {
        self.last.remove(user);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const C: Rgba = Rgba::rgb(10, 20, 30);

    #[test]
    fn pen_draws_connected_segments() {
        let (mut m, mut p, now) = (InkModel::default(), PenTracker::default(), Instant::now());
        p.apply(&mut m, Tool::Pen, "a", (0.0, 0.0), 0, C, 26.0, now);
        assert_eq!(
            p.apply(&mut m, Tool::Pen, "a", (1.0, 1.0), 1, C, 26.0, now),
            Change::Appended
        );
        p.apply(&mut m, Tool::Pen, "a", (5.0, 5.0), 1, C, 26.0, now);
        assert_eq!(m.segments.len(), 2);
        assert_eq!(m.segments[1].a, (1.0, 1.0));
        assert_eq!(m.segments[1].b, (5.0, 5.0));
        p.apply(&mut m, Tool::Pen, "a", (9.0, 9.0), 0, C, 26.0, now);
        p.apply(&mut m, Tool::Pen, "a", (20.0, 20.0), 1, C, 26.0, now);
        assert_eq!(
            m.segments[2].a,
            (20.0, 20.0),
            "new stroke does not connect to the old one"
        );
    }

    #[test]
    fn highlighter_is_translucent_and_wide() {
        let (mut m, mut p, now) = (InkModel::default(), PenTracker::default(), Instant::now());
        p.apply(&mut m, Tool::Highlighter, "a", (0.0, 0.0), 1, C, 26.0, now);
        assert!(m.segments[0].highlighter);
        assert_eq!(m.segments[0].width, 22.0);
        assert!(m.segments[0].paint_color().a < 0.5);
    }

    #[test]
    fn eraser_removes_nearby_segments_only() {
        let mut m = InkModel::default();
        m.add(Segment {
            a: (0.0, 0.0),
            b: (10.0, 0.0),
            color: C,
            width: 4.0,
            highlighter: false,
        });
        m.add(Segment {
            a: (500.0, 500.0),
            b: (510.0, 500.0),
            color: C,
            width: 4.0,
            highlighter: false,
        });
        assert_eq!(m.erase((5.0, 3.0), 16.0), Change::Rebuilt);
        assert_eq!(m.segments.len(), 1);
        assert_eq!(m.erase((5.0, 3.0), 16.0), Change::None);
    }

    #[test]
    fn middle_button_clears_and_secondary_lasers() {
        let (mut m, mut p, now) = (InkModel::default(), PenTracker::default(), Instant::now());
        p.apply(&mut m, Tool::Pen, "a", (0.0, 0.0), 1, C, 26.0, now);
        p.apply(&mut m, Tool::Pen, "b", (3.0, 3.0), 2, C, 26.0, now);
        assert!(m.lasers.contains_key("b"));
        assert_eq!(
            p.apply(&mut m, Tool::Pen, "a", (0.0, 0.0), 4, C, 26.0, now),
            Change::Rebuilt
        );
        assert!(m.is_empty());
    }

    #[test]
    fn laser_expires() {
        let mut m = InkModel::default();
        let t0 = Instant::now();
        for i in 0..100 {
            m.laser("a", (i as f32, 0.0), C, 10.0, t0);
        }
        assert_eq!(m.lasers["a"].points.len(), LASER_POINTS);
        assert!(m.expire(t0 + Duration::from_millis(100)));
        assert!(!m.expire(t0 + Duration::from_millis(800)));
        assert!(m.is_empty());
    }

    #[test]
    fn segment_cap_drops_oldest() {
        let mut m = InkModel::default();
        for i in 0..MAX_SEGMENTS {
            m.add(Segment {
                a: (i as f32, 0.0),
                b: (i as f32, 1.0),
                color: C,
                width: 1.0,
                highlighter: false,
            });
        }
        assert_eq!(
            m.add(Segment {
                a: (0.0, 0.0),
                b: (1.0, 1.0),
                color: C,
                width: 1.0,
                highlighter: false
            }),
            Change::Rebuilt
        );
        assert!(m.segments.len() < MAX_SEGMENTS);
        assert_eq!(
            m.add(Segment {
                a: (f32::NAN, 0.0),
                b: (1.0, 1.0),
                color: C,
                width: 1.0,
                highlighter: false
            }),
            Change::None
        );
    }

    #[test]
    fn tool_cycle_and_parse() {
        assert_eq!(Tool::Pen.next(), Tool::Highlighter);
        assert_eq!(Tool::Eraser.next(), Tool::Pen);
        assert_eq!(Tool::parse("laser"), Tool::Laser);
        assert_eq!(Tool::parse("?"), Tool::Pen);
    }
}
