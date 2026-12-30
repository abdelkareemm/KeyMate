//! macOS: pointer input of seats and remote people aimed at KeyMate's own window reaches egui here, through
//! `App::raw_input_hook`, instead of as posted CGEvents (which AppKit treats as aimed at an inactive window:
//! presses only raise it, scrolls are dropped). See `keymate_macos::own_input`.
use eframe::egui::{self, Event, Modifiers, MouseWheelUnit, PointerButton, Pos2, Vec2};
use keymate_macos::own_input::{self, OwnEvent};
use std::sync::{Mutex, Once};

struct OwnInput {
    /// Buttons a seat pressed in the content area (released before anything else can stick).
    held: u8,
    /// A left press on the title bar: (pointer at press, window outer position at press).
    title_drag: Option<(Pos2, Pos2)>,
}

fn modifiers(flags: u64) -> Modifiers {
    Modifiers {
        alt: flags & 0x80000 != 0,
        ctrl: flags & 0x40000 != 0,
        shift: flags & 0x20000 != 0,
        mac_cmd: flags & 0x100000 != 0,
        command: flags & 0x100000 != 0,
    }
}

/// Called from `App::raw_input_hook` every frame.
pub fn feed(ctx: &egui::Context, raw: &mut egui::RawInput) {
    static STATE: Mutex<OwnInput> = Mutex::new(OwnInput {
        held: 0,
        title_drag: None,
    });
    STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .feed(ctx, raw);
}

impl OwnInput {
    fn feed(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        static WAKE: Once = Once::new();
        WAKE.call_once(|| {
            let ctx = ctx.clone();
            own_input::set_wake(move || ctx.request_repaint());
        });
        let events = own_input::drain();
        if events.is_empty() {
            return;
        }
        let vp = raw.viewport();
        // The window server's frame is the truth: egui's rects go stale after a minimise and a restore from
        // the Dock, and then every press missed the content area. egui still gives the title bar height.
        let title = match (vp.inner_rect, vp.outer_rect) {
            (Some(i), Some(o)) => (i.min.y - o.min.y).clamp(0., 64.),
            _ => 28.,
        };
        let (inner, outer) = match own_input::frame() {
            Some([l, t, r, b]) => {
                let outer = egui::Rect::from_min_max(
                    Pos2::new(l as f32, t as f32),
                    Pos2::new(r as f32, b as f32),
                );
                let mut inner = outer;
                inner.min.y = (inner.min.y + title).min(inner.max.y);
                (inner, Some(outer))
            }
            None => match vp.inner_rect {
                Some(i) => (i, vp.outer_rect),
                None => {
                    // Hidden or minimized: the events are dropped, so forget held buttons and drags too.
                    self.held = 0;
                    self.title_drag = None;
                    return;
                }
            },
        };
        let local = |x: f64, y: f64| Pos2::new(x as f32, y as f32) - inner.min.to_vec2();
        for e in events {
            match e {
                OwnEvent::Move { x, y } => {
                    let screen = Pos2::new(x as f32, y as f32);
                    if let Some((start, origin)) = self.title_drag {
                        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                            origin + (screen - start),
                        ));
                    } else if self.held != 0 || inner.contains(screen) {
                        raw.events.push(Event::PointerMoved(local(x, y)));
                    }
                }
                OwnEvent::Button {
                    x,
                    y,
                    button,
                    down,
                    flags,
                } => {
                    let screen = Pos2::new(x as f32, y as f32);
                    let b = match button {
                        0 => PointerButton::Primary,
                        1 => PointerButton::Secondary,
                        2 => PointerButton::Middle,
                        3 => PointerButton::Extra1,
                        _ => PointerButton::Extra2,
                    };
                    let bit = 1u8 << button.min(7);
                    if down {
                        if self.held == 0 && self.title_drag.is_none() && !inner.contains(screen) {
                            // Above the content: the title bar. A left drag there moves the window.
                            if button == 0 {
                                if let Some(o) = outer {
                                    self.title_drag = Some((screen, o.min));
                                }
                            }
                            continue;
                        }
                        if self.title_drag.is_some() {
                            continue;
                        }
                        self.held |= bit;
                    } else {
                        if button == 0 && self.title_drag.take().is_some() {
                            continue;
                        }
                        if self.held & bit == 0 {
                            continue;
                        }
                        self.held &= !bit;
                    }
                    let pos = local(x, y);
                    raw.events.push(Event::PointerMoved(pos));
                    raw.events.push(Event::PointerButton {
                        pos,
                        button: b,
                        pressed: down,
                        modifiers: modifiers(flags),
                    });
                }
                OwnEvent::Wheel { x, y, dx, dy } => {
                    let screen = Pos2::new(x as f32, y as f32);
                    if !inner.contains(screen) {
                        continue;
                    }
                    raw.events.push(Event::PointerMoved(local(x, y)));
                    raw.events.push(Event::MouseWheel {
                        unit: MouseWheelUnit::Point,
                        delta: Vec2::new(dx as f32, dy as f32),
                        modifiers: Modifiers::NONE,
                    });
                }
            }
        }
    }
}
