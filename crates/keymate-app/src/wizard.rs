//! First-run setup: create people, identify each person's mouse and keyboard by using them, assign touch devices,
//! pick colours, run a live isolation test, then start sharing. Shown once (until finished or skipped; it sets
//! `setup_verified`) and from Overview / Devices ("Run setup").
//!
//! Identification uses the host's identify mode: the first significant activity of the wanted kind assigns the
//! device. Typed keys are never kept; only "a key was pressed on device X" is used.

use crate::app::{user_color, App};
use crate::config::*;
use crate::host::{DevKind, IdentifyKind};
use crate::logic::{self, Tone};
use crate::platform;
use crate::theme::{self, Kind};
use eframe::egui::{self, RichText};

pub const MAX_PEOPLE: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    People,
    Identify { person: usize, keyboard: bool },
    Touch,
    Colors,
    Test,
    Done,
}

#[derive(Debug)]
pub struct Setup {
    pub step: Step,
    /// Devices this person already had when their identify step began (a new one means "found").
    before: Vec<String>,
    /// Tick (platform::now_tick_ms) when the isolation test started.
    test_started: u64,
    /// The isolation test was started by this wizard (stop it if the wizard is cancelled).
    started_sharing: bool,
}

impl Setup {
    pub fn new() -> Setup {
        Setup {
            step: Step::People,
            before: Vec::new(),
            test_started: 0,
            started_sharing: false,
        }
    }
}

/// The step after `step` for `people` people (pure; tested).
pub fn next_step(step: Step, people: usize) -> Step {
    match step {
        Step::People if people == 0 => Step::Touch,
        Step::People => Step::Identify {
            person: 0,
            keyboard: false,
        },
        Step::Identify {
            person,
            keyboard: false,
        } => Step::Identify {
            person,
            keyboard: true,
        },
        Step::Identify {
            person,
            keyboard: true,
        } if person + 1 < people => Step::Identify {
            person: person + 1,
            keyboard: false,
        },
        Step::Identify { .. } => Step::Touch,
        Step::Touch => Step::Colors,
        Step::Colors => Step::Test,
        Step::Test | Step::Done => Step::Done,
    }
}

/// 1-based position and total for the progress label (pure; tested).
pub fn progress(step: Step, people: usize) -> (usize, usize) {
    let total = 5 + 2 * people;
    let n = match step {
        Step::People => 1,
        Step::Identify { person, keyboard } => 2 + 2 * person + usize::from(keyboard),
        Step::Touch => 2 + 2 * people,
        Step::Colors => 3 + 2 * people,
        Step::Test => 4 + 2 * people,
        Step::Done => total,
    };
    (n, total)
}

/// Per-person isolation-test results.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TestResult {
    pub pointer_moved: bool,
    pub key_pressed: bool,
    pub has_target: bool,
}

impl TestResult {
    pub fn passed(self) -> bool {
        self.pointer_moved && self.key_pressed && self.has_target
    }
}

impl App {
    pub(crate) fn open_setup(&mut self) {
        self.host.identify(None);
        self.setup = Some(Setup::new());
    }

    fn close_setup(&mut self, finished: bool) {
        self.host.identify(None);
        if let Some(s) = self.setup.take() {
            if !finished && s.started_sharing && self.host.sharing() {
                self.pause("Setup closed. Sharing stopped.");
            }
        }
        if !self.config.setup_verified {
            self.config.setup_verified = true;
            self.changed();
        }
    }

    fn setup_devices(&self, user: &str, keyboard: bool) -> Vec<String> {
        self.devices
            .iter()
            .filter(|d| {
                if keyboard {
                    d.kind == DevKind::Keyboard
                } else {
                    d.kind.pointing()
                }
            })
            .filter(|d| self.config.owner_of(&d.id) == Some(user))
            .map(|d| d.id.clone())
            .collect()
    }

    fn enter(&mut self, step: Step) {
        self.host.identify(None);
        let mut before = Vec::new();
        if let Step::Identify { person, keyboard } = step {
            if let Some(u) = self.config.profiles.get(person).map(|p| p.id.clone()) {
                before = self.setup_devices(&u, keyboard);
                self.host.identify(Some((
                    u,
                    if keyboard {
                        IdentifyKind::Keyboard
                    } else {
                        IdentifyKind::Pointer
                    },
                )));
            }
        }
        if let Some(s) = self.setup.as_mut() {
            s.step = step;
            s.before = before;
        }
    }

    fn advance(&mut self) {
        let Some(step) = self.setup.as_ref().map(|s| s.step) else {
            return;
        };
        let people = self.config.profiles.len().min(MAX_PEOPLE);
        self.enter(next_step(step, people));
    }

    pub(crate) fn test_results(&self, since: u64) -> Vec<(String, TestResult)> {
        let pointers = self.host.snapshot();
        self.config
            .profiles
            .iter()
            .take(MAX_PEOPLE)
            .map(|prof| {
                let ptr = pointers.iter().find(|x| x.user_id == prof.id);
                let key_pressed = self.devices.iter().any(|d| {
                    d.kind == DevKind::Keyboard
                        && self.config.owner_of(&d.id) == Some(prof.id.as_str())
                        && d.last_activity_ms > since
                });
                (
                    prof.id.clone(),
                    TestResult {
                        pointer_moved: ptr.is_some_and(|x| x.last_activity_ms > since),
                        key_pressed,
                        has_target: ptr.is_some_and(|x| x.keyboard_target != 0),
                    },
                )
            })
            .collect()
    }

    /// Draws the setup window when it is open.
    pub(crate) fn setup_window(&mut self, ctx: &egui::Context) {
        let Some(step) = self.setup.as_ref().map(|s| s.step) else {
            return;
        };
        // An identify step finishes as soon as the person's new device is assigned.
        if let Step::Identify { person, keyboard } = step {
            if let Some(u) = self.config.profiles.get(person).map(|p| p.id.clone()) {
                let now = self.setup_devices(&u, keyboard);
                let found = self
                    .setup
                    .as_ref()
                    .is_some_and(|s| now.iter().any(|d| !s.before.contains(d)));
                if found {
                    self.advance();
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
        if step == Step::Test {
            self.devices = self.host.devices();
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        let p = self.p;
        let people = self.config.profiles.len().min(MAX_PEOPLE);
        let (n, total) = progress(step, people);
        let mut open = true;
        modal_backdrop(ctx, "keymate-setup-backdrop");
        egui::Window::new(RichText::new("Set up KeyMate").size(17.0).strong())
            .id(egui::Id::new("keymate-setup"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .order(egui::Order::Foreground)
            .min_width(560.0_f32.min(ctx.content_rect().width() - 48.0))
            .max_width(560.0_f32.min(ctx.content_rect().width() - 48.0))
            .max_height(ctx.content_rect().height() - 48.0)
            .vscroll(true)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(p.surface)
                    .inner_margin(egui::Margin::same(22)),
            )
            .show(ctx, |ui| {
                #[cfg(target_os = "macos")]
                crate::permissions::panel(ui, &p, true);
                ui.label(theme::muted(&p, format!("Step {n} of {total}")));
                ui.add_space(6.0);
                match step {
                    Step::People => self.step_people(ui),
                    Step::Identify { person, keyboard } => self.step_identify(ui, person, keyboard),
                    Step::Touch => self.step_touch(ui),
                    Step::Colors => self.step_colors(ui),
                    Step::Test => self.step_test(ui),
                    Step::Done => self.step_done(ui),
                }
            });
        if !open {
            self.close_setup(false);
        }
    }

    fn nav(&mut self, ui: &mut egui::Ui, next_label: &str, can_next: bool, skip: Option<&str>) {
        let p = self.p;
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if theme::button(ui, &p, Kind::Primary, next_label, can_next).clicked() {
                self.advance();
            }
            if let Some(s) = skip {
                if theme::button(ui, &p, Kind::Secondary, s, true).clicked() {
                    self.advance();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::button(ui, &p, Kind::Link, "Skip setup", true).clicked() {
                    self.close_setup(false);
                    self.set_status(
                        "Setup skipped. You can run it again from Overview.",
                        Tone::Muted,
                    );
                }
            });
        });
    }

    fn step_people(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        ui.label(
            theme::semibold(
                format!("Who is sharing {}?", crate::platform_text::computer()),
                19.0,
            )
            .color(p.text),
        );
        ui.label(theme::muted(
            &p,
            "Everyone gets their own pointer, keyboard and colour on the same desktop. You can add more people later.",
        ));
        ui.add_space(10.0);
        let mut remove = None;
        let count = self.config.profiles.len();
        for (i, prof) in self.config.profiles.iter_mut().take(MAX_PEOPLE).enumerate() {
            ui.horizontal(|ui| {
                theme::dot(ui, user_color(prof), 7.0);
                let mut name = prof.name.clone();
                if ui
                    .add(egui::TextEdit::singleline(&mut name).desired_width(260.0))
                    .changed()
                {
                    prof.initials = logic::initials_for(&name);
                    prof.display_name = name.clone();
                    prof.name = name;
                }
                if count > 1
                    && theme::button(ui, &p, Kind::Link, "Remove", true)
                        .on_hover_text("Remove this person")
                        .clicked()
                {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            let id = self.config.profiles[i].id.clone();
            self.config.remove_profile(&id);
        }
        if count < MAX_PEOPLE
            && theme::button(ui, &p, Kind::Secondary, "Add person", true).clicked()
        {
            let id = self.config.next_user_id();
            let n = count + 1;
            let color = logic::next_color(&self.config.profiles, logic::PALETTES[0].1);
            self.config.profiles.push(new_profile(
                &id,
                &format!("Person {n}"),
                &format!("P{n}"),
                &color,
            ));
        }
        self.changed();
        let ok = self
            .config
            .profiles
            .iter()
            .take(MAX_PEOPLE)
            .all(|x| !x.name.trim().is_empty());
        self.nav(ui, "Next", ok, None);
    }

    fn step_identify(&mut self, ui: &mut egui::Ui, person: usize, keyboard: bool) {
        let p = self.p;
        let Some(prof) = self.config.profiles.get(person).cloned() else {
            self.advance();
            return;
        };
        let what = if keyboard {
            "press any key on their keyboard"
        } else {
            "move their mouse or touchpad"
        };
        ui.horizontal(|ui| {
            theme::dot(ui, user_color(&prof), 8.0);
            ui.label(theme::semibold(format!("{}, {what}", prof.name), 19.0).color(p.text));
        });
        ui.label(theme::muted(
            &p,
            if keyboard {
                "Only the device is recorded, never the key. Use a keyboard that is not already someone else's."
            } else {
                "Move it a little. The first mouse or touchpad that moves is assigned to this person."
            },
        ));
        ui.add_space(10.0);
        let have = self.setup_devices(&prof.id, keyboard);
        let names: Vec<String> = self
            .devices
            .iter()
            .filter(|d| have.contains(&d.id))
            .map(|d| d.name.clone())
            .collect();
        if names.is_empty() {
            theme::banner(
                ui,
                &p,
                p.accent,
                theme::icon::INFO,
                "Waiting for the device…",
            );
        } else {
            theme::check_line(
                ui,
                &p,
                true,
                &format!("Already assigned: {}", names.join(", ")),
            );
        }
        if !keyboard {
            let others: Vec<String> = self
                .config
                .profiles
                .iter()
                .filter(|x| x.id != prof.id)
                .map(|x| x.name.clone())
                .collect();
            if !others.is_empty() {
                ui.add_space(6.0);
                ui.label(theme::muted(
                    &p,
                    format!(
                        "Ask {} to keep their hands off their devices for a moment.",
                        others.join(" and ")
                    ),
                ));
            }
        }
        let skip = if names.is_empty() {
            "Skip (no device)"
        } else {
            "Keep current"
        };
        self.nav(ui, "Next", !names.is_empty(), Some(skip));
    }

    fn step_touch(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        ui.label(theme::semibold("Touchpads and touchscreens", 19.0).color(p.text));
        ui.label(theme::muted(
            &p,
            format!("A touchpad belongs to one person like a mouse. A touchscreen is shared: {0} cannot tell whose finger touched it, so touches act as the normal {0} pointer.", crate::platform_text::os_name()),
        ));
        ui.add_space(10.0);
        let touch: Vec<(String, String, DevKind)> = self
            .devices
            .iter()
            .filter(|d| {
                matches!(
                    d.kind,
                    DevKind::Touchpad | DevKind::Touchscreen | DevKind::Stylus
                )
            })
            .map(|d| (d.id.clone(), d.name.clone(), d.kind))
            .collect();
        if touch.is_empty() {
            ui.label(theme::muted(&p, "No touchpad or touchscreen was found."));
        }
        let people: Vec<(String, String)> = self
            .config
            .profiles
            .iter()
            .map(|x| (x.id.clone(), x.name.clone()))
            .collect();
        for (id, name, kind) in touch {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{name} ({})", kind.label())).color(p.text));
                if kind == DevKind::Touchpad {
                    let cur = self.config.owner_of(&id).map(str::to_string);
                    let shown = cur
                        .as_ref()
                        .and_then(|u| people.iter().find(|x| &x.0 == u))
                        .map_or("Nobody".to_string(), |x| x.1.clone());
                    egui::ComboBox::from_id_salt(("setup-touch", &id))
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(cur.is_none(), "Nobody").clicked() {
                                self.config.assign(&id, None);
                                self.changed();
                            }
                            for (uid, uname) in &people {
                                if ui
                                    .selectable_label(cur.as_deref() == Some(uid), uname)
                                    .clicked()
                                {
                                    self.config.assign(&id, Some(uid));
                                    self.changed();
                                }
                            }
                        });
                } else {
                    theme::pill(ui, &p, "Shared", p.muted);
                }
            });
        }
        self.nav(ui, "Next", true, None);
    }

    fn step_colors(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        ui.label(theme::semibold("Pick colours", 19.0).color(p.text));
        ui.label(theme::muted(
            &p,
            "Each pointer and name label uses this colour. Pick colours that are easy to tell apart.",
        ));
        ui.add_space(10.0);
        let mut changed = false;
        let others = self.config.profiles.clone();
        for prof in self.config.profiles.iter_mut().take(MAX_PEOPLE) {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [120.0, 24.0],
                    egui::Label::new(RichText::new(&prof.name).color(p.text)).truncate(),
                );
                for c in logic::PALETTES[0].1.iter() {
                    if theme::color_swatch(
                        ui,
                        &p,
                        theme::color_from_hex(c),
                        prof.color.eq_ignore_ascii_case(c),
                        c,
                    )
                    .clicked()
                    {
                        prof.color = c.to_string();
                        changed = true;
                    }
                }
            });
            let rest: Vec<UserProfile> =
                others.iter().filter(|o| o.id != prof.id).cloned().collect();
            let (note, ok) = logic::contrast_note(prof, &rest);
            if !ok {
                ui.label(RichText::new(note).size(12.5).color(p.warning));
            }
        }
        if changed {
            self.changed();
        }
        self.nav(ui, "Next", true, None);
    }

    fn step_test(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        ui.label(theme::semibold("Try it together", 19.0).color(p.text));
        ui.label(theme::muted(
            &p,
            format!("Start sharing, then everyone at once: move your pointer, click into any window (for example {}) and type a few letters. Press {} at any time to stop.", crate::platform_text::example_app(), crate::platform_text::emergency_combo()),
        ));
        ui.add_space(10.0);
        if !self.host.sharing() {
            if theme::button(ui, &p, Kind::Primary, "Start test", true).clicked() {
                self.start_sharing();
                if self.host.sharing() {
                    let now = platform::now_tick_ms();
                    if let Some(s) = self.setup.as_mut() {
                        s.test_started = now;
                        s.started_sharing = true;
                    }
                }
            }
            ui.add_space(6.0);
            ui.label(theme::muted(&p, "You can also skip this and try it later."));
            self.nav(ui, "Skip test", true, None);
            return;
        }
        let since = self.setup.as_ref().map_or(0, |s| s.test_started);
        let results = self.test_results(since);
        let mut all = true;
        for (id, r) in &results {
            let Some(prof) = self.config.profile(id).cloned() else {
                continue;
            };
            all &= r.passed();
            ui.horizontal(|ui| {
                theme::dot(ui, user_color(&prof), 7.0);
                ui.label(theme::semibold(&prof.name, 14.5).color(p.text));
            });
            ui.indent(("setup-test", id), |ui| {
                theme::check_line(ui, &p, r.pointer_moved, "Pointer moved");
                theme::check_line(ui, &p, r.has_target, "Clicked into a window");
                theme::check_line(ui, &p, r.key_pressed, "Keyboard reached KeyMate");
            });
        }
        if all {
            theme::banner(
                ui,
                &p,
                p.success,
                theme::icon::CHECK,
                "Everyone has their own pointer and keyboard.",
            );
        }
        self.nav(ui, if all { "Finish" } else { "Finish anyway" }, true, None);
    }

    fn step_done(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        ui.label(theme::semibold("You're set", 19.0).color(p.text));
        ui.label(theme::muted(
            &p,
            format!("KeyMate keeps running in the {}. Start or stop sharing there or on Overview; {} always restores normal input.", crate::platform_text::tray_area(), crate::platform_text::emergency_combo()),
        ));
        ui.add_space(16.0);
        if theme::button(ui, &p, Kind::Primary, "Close", true).clicked() {
            self.close_setup(true);
            self.set_status("Setup finished.", Tone::Success);
        }
    }
}

/// Dims the page behind a modal dialog and swallows its clicks, drags and scrolls, so nothing
/// behind the dialog can be used while it is open.
pub(crate) fn modal_backdrop(ctx: &egui::Context, id: &str) {
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            let _ = ui.allocate_rect(screen, egui::Sense::click_and_drag());
            ui.painter()
                .rect_filled(screen, 0.0, egui::Color32::from_black_alpha(120));
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_walk_every_person() {
        let mut s = Step::People;
        let mut seen = vec![s];
        while s != Step::Done {
            s = next_step(s, 2);
            seen.push(s);
        }
        assert_eq!(
            seen,
            vec![
                Step::People,
                Step::Identify {
                    person: 0,
                    keyboard: false
                },
                Step::Identify {
                    person: 0,
                    keyboard: true
                },
                Step::Identify {
                    person: 1,
                    keyboard: false
                },
                Step::Identify {
                    person: 1,
                    keyboard: true
                },
                Step::Touch,
                Step::Colors,
                Step::Test,
                Step::Done,
            ]
        );
        for (i, s) in seen.iter().enumerate() {
            assert_eq!(progress(*s, 2), (i + 1, seen.len()));
        }
    }

    #[test]
    fn no_people_skips_identification() {
        assert_eq!(next_step(Step::People, 0), Step::Touch);
    }

    #[test]
    fn test_result_needs_all_three() {
        let r = TestResult {
            pointer_moved: true,
            key_pressed: true,
            has_target: false,
        };
        assert!(!r.passed());
        assert!(TestResult {
            has_target: true,
            ..r
        }
        .passed());
    }
}
