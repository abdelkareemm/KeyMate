//! The eight dashboard pages. Each is an `impl App` method drawing into the central panel.

use crate::app::{user_color, App, Page};
use crate::config::*;
use crate::host::{DevKind, IdentifyKind};
use crate::logic::{self, Severity, Tone};
use crate::platform;
use crate::theme::{self, icon, Kind, Palette};
use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, Stroke, Vec2};
use keymate_overlay::{sprite, CursorStyle, Rgba, Shape, SpriteState, Tool};

const LABEL_W: f32 = 150.0;

fn grid2(ui: &mut egui::Ui, n: usize, mut cell: impl FnMut(&mut egui::Ui, usize)) {
    let gap = 14.0;
    let w = ((ui.available_width() - gap) / 2.0).floor();
    let mut i = 0;
    while i < n {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for j in i..(i + 2).min(n) {
                ui.allocate_ui_with_layout(
                    Vec2::new(w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(w);
                        cell(ui, j);
                    },
                );
            }
        });
        ui.add_space(if i + 2 < n { 6.0 } else { 0.0 });
        i += 2;
    }
}

fn initials_badge(ui: &mut egui::Ui, color: Color32, initials: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter().circle_filled(rect.center(), size / 2.0, color);
    let lum = 0.2126 * color.r() as f32 + 0.7152 * color.g() as f32 + 0.0722 * color.b() as f32;
    let fg = if lum > 160.0 {
        Color32::from_rgb(0x1A, 0x1C, 0x21)
    } else {
        Color32::WHITE
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initials,
        egui::FontId::new(size * 0.38, egui::FontFamily::Name(theme::SEMIBOLD.into())),
        fg,
    );
}

fn sprite_texture(ctx: &egui::Context, key: &str, style: &CursorStyle) -> egui::TextureHandle {
    let id = egui::Id::new(("pointer-preview", key));
    let cached: Option<(CursorStyle, egui::TextureHandle)> = ctx.data(|d| d.get_temp(id));
    if let Some((s, t)) = cached {
        if s == *style {
            return t;
        }
    }
    let scale = ctx.pixels_per_point();
    let mut st = style.clone();
    st.label.clear();
    st.click_indicator = false;
    let spr = sprite::render(&st, scale, &SpriteState::default(), None);
    let (w, h) = (spr.canvas.width as usize, spr.canvas.height as usize);
    let mut px = Vec::with_capacity(w * h);
    for v in &spr.canvas.px {
        let (a, r, g, b) = ((v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, *v as u8);
        px.push(Color32::from_rgba_premultiplied(r, g, b, a));
    }
    let img = egui::ColorImage {
        size: [w, h],
        source_size: Vec2::new(w as f32, h as f32),
        pixels: px,
    };
    let tex = ctx.load_texture(format!("pointer-{key}"), img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, (style.clone(), tex.clone())));
    tex
}

fn pointer_preview(ui: &mut egui::Ui, p: &Palette, key: &str, profile: &UserProfile) {
    let style = CursorStyle {
        color: Rgba::parse_hex(&profile.color).unwrap_or(Rgba::rgb(0x16, 0x8B, 0xFF)),
        size: profile.cursor_size as f32,
        shape: Shape::parse(profile.cursor_shape.as_str()),
        outline: profile.cursor_outline,
        label: String::new(),
        trail: false,
        click_indicator: false,
    };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(120.0, 120.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(10),
        p.surface_alt,
        Stroke::new(1.0, p.stroke),
        egui::StrokeKind::Inside,
    );
    let tex = sprite_texture(ui.ctx(), key, &style);
    let size = tex.size_vec2() / ui.ctx().pixels_per_point();
    let at = egui::Rect::from_center_size(rect.center(), size);
    ui.painter().image(
        tex.id(),
        at,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    if profile.show_label {
        let name = if profile.display_name.trim().is_empty() {
            &profile.name
        } else {
            &profile.display_name
        };
        let font = egui::FontId::new(11.0, egui::FontFamily::Name(theme::SEMIBOLD.into()));
        // Long names are elided so the label stays inside the preview box.
        let mut job = egui::text::LayoutJob::simple_singleline(name.clone(), font, Color32::WHITE);
        job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 22.0);
        let galley = ui.painter().layout_job(job);
        let pill = egui::Rect::from_min_size(
            egui::pos2(
                rect.center().x - galley.size().x / 2.0 - 7.0,
                rect.bottom() - 26.0,
            ),
            galley.size() + Vec2::new(14.0, 6.0),
        );
        ui.painter()
            .rect_filled(pill, CornerRadius::same(9), user_color(profile));
        ui.painter()
            .galley(pill.min + Vec2::new(7.0, 3.0), galley, Color32::WHITE);
    }
}

fn slider(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    step: f64,
    suffix: &str,
) -> bool {
    let mut changed = false;
    theme::field_row(ui, p, label, LABEL_W, |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 90.0).clamp(120.0, 360.0);
        ui.spacing_mut().interact_size.y = 20.0;
        let decimals = if step >= 1.0 { 0 } else { 2 };
        let r = ui.add(
            egui::Slider::new(value, range)
                .step_by(step)
                .suffix(suffix)
                .min_decimals(decimals)
                .max_decimals(decimals),
        );
        changed = r.changed();
    });
    changed
}

impl App {
    pub(crate) fn person_name(&self, id: &str) -> String {
        self.config
            .profile(id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Unassigned".into())
    }

    fn people_options(&self, with_none: bool) -> Vec<(usize, String)> {
        let mut v: Vec<(usize, String)> = Vec::new();
        if with_none {
            v.push((0, "Unassigned".into()));
        }
        for (i, p) in self.config.profiles.iter().enumerate() {
            v.push((i + 1, p.name.clone()));
        }
        v
    }

    fn person_combo(
        &mut self,
        ui: &mut egui::Ui,
        id: impl std::hash::Hash,
        current: &str,
        with_none: bool,
        width: f32,
    ) -> Option<Option<String>> {
        let mut idx = self
            .config
            .profiles
            .iter()
            .position(|p| p.id == current)
            .map(|i| i + 1)
            .unwrap_or(if with_none { 0 } else { 1 });
        let opts = self.people_options(with_none);
        if theme::combo(ui, id, width, &mut idx, &opts) {
            return Some(if idx == 0 {
                None
            } else {
                self.config.profiles.get(idx - 1).map(|p| p.id.clone())
            });
        }
        None
    }

    // ---- Overview ---------------------------------------------------------------------------

    pub(crate) fn page_overview(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        let sharing = self.host.sharing();
        let connected = self.connected_assigned();
        let ready = connected > 0
            && self.host.input_running()
            && self.host.hotkey_ready()
            && self.host.router_available();
        let (title, body) = logic::hero(sharing, ready);
        theme::card_with(
            ui,
            &p,
            Some(if sharing { p.success } else { p.accent }),
            |ui| {
                ui.add_space(4.0);
                ui.label(theme::semibold(title, 21.0).color(p.text));
                ui.add_space(4.0);
                ui.label(RichText::new(body).size(14.0).color(p.muted));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if sharing {
                        if theme::button(ui, &p, Kind::Danger, "Stop sharing", true).clicked() {
                            self.pause("");
                        }
                    } else if theme::button(ui, &p, Kind::Primary, "Start shared desktop", ready)
                        .on_disabled_hover_text("Assign a connected device first")
                        .clicked()
                    {
                        self.start_sharing();
                    }
                    if theme::button(
                        ui,
                        &p,
                        Kind::Secondary,
                        if connected > 0 {
                            "Manage devices"
                        } else {
                            "Assign devices"
                        },
                        true,
                    )
                    .clicked()
                    {
                        self.page = Page::Devices;
                    }
                    if theme::button(ui, &p, Kind::Secondary, "Edit people", true).clicked() {
                        self.page = Page::Users;
                    }
                    if sharing
                        && theme::button(ui, &p, Kind::Secondary, "Find pointers", true)
                            .on_hover_text("Pulses every pointer for a second. Each person can also tap Ctrl twice on their own keyboard.")
                            .clicked()
                    {
                        self.find_pointer(None);
                    }
                    if theme::button(ui, &p, Kind::Link, "Run setup", !sharing)
                        .on_disabled_hover_text("Stop sharing first")
                        .clicked()
                    {
                        self.open_setup();
                    }
                });
            },
        );
        if let Some(e) = self.last_emergency.clone() {
            ui.add_space(12.0);
            theme::banner(ui, &p, p.warning, icon::SHIELD, &e);
        }
        for prob in self.problems.clone() {
            ui.add_space(12.0);
            theme::banner(ui, &p, p.danger, icon::WARNING, &prob);
        }
        #[cfg(target_os = "macos")]
        {
            ui.add_space(12.0);
            crate::permissions::panel(ui, &p, true);
        }

        theme::section(ui, &p, "Readiness", None);
        theme::card(ui, &p, |ui| {
            let wd = match &self.watchdog {
                Ok(_) => (true, "Recovery watchdog is running".to_string()),
                Err(e) => (false, format!("Recovery watchdog: {e}")),
            };
            let checks = [
                (
                    self.host.input_running(),
                    "Input service running".to_string(),
                ),
                (
                    self.host.hotkey_ready(),
                    format!(
                        "Emergency stop {} ready",
                        crate::platform_text::emergency_combo()
                    ),
                ),
                (
                    connected > 0,
                    format!(
                        "{} connected",
                        logic::plural(connected, "assigned device", "assigned devices")
                    ),
                ),
                wd,
            ];
            grid2(ui, checks.len(), |ui, i| {
                theme::check_line(ui, &p, checks[i].0, &checks[i].1)
            });
        });

        theme::section(ui, &p, "People", None);
        let now = platform::now_tick_ms();
        let profiles = self.config.profiles.clone();
        grid2(ui, profiles.len(), |ui, i| {
            let prof = &profiles[i];
            let (conn, total) =
                logic::device_counts(&self.config, &prof.id, &|d| self.device_connected(d));
            let ptr = self.pointers.iter().find(|x| x.user_id == prof.id);
            let idle = ptr
                .filter(|x| x.last_activity_ms > 0)
                .map(|x| now.saturating_sub(x.last_activity_ms));
            let state = logic::person_state(prof.allow_input, conn, sharing, idle);
            theme::card_with(ui, &p, Some(user_color(prof)), |ui| {
                ui.horizontal(|ui| {
                    initials_badge(ui, user_color(prof), &prof.initials, 30.0);
                    ui.add_space(4.0);
                    // Status pill first (right-aligned); the name gets what is left and is elided.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let tone = match state {
                            logic::PersonState::ActingNow => p.accent,
                            logic::PersonState::Sharing | logic::PersonState::Ready => p.success,
                            logic::PersonState::NoDevices | logic::PersonState::InputOff => {
                                p.warning
                            }
                            _ => p.muted,
                        };
                        theme::pill(ui, &p, state.label(), tone);
                        ui.add_space(6.0);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(theme::semibold(&prof.name, 15.0).color(p.text))
                                    .truncate(),
                            )
                            .on_hover_text(&prof.name);
                        });
                    });
                });
                ui.add_space(8.0);
                theme::kv(
                    ui,
                    &p,
                    "Devices",
                    if total == 0 {
                        "None assigned".to_string()
                    } else {
                        format!("{conn} of {total} connected")
                    },
                    90.0,
                );
                let pos = match ptr {
                    Some(x) if sharing => format!(
                        "{:.0}, {:.0}{}",
                        x.x,
                        x.y,
                        if x.holds_system_pointer {
                            " (controls the system pointer)"
                        } else {
                            ""
                        }
                    ),
                    // macOS: a person with no pointer while sharing is driving the normal pointer with a device
                    // macOS would not hand over (the built-in trackpad).
                    _ if sharing && cfg!(target_os = "macos") => "Uses the normal Mac pointer: macOS can't separate the built-in trackpad. Plug in a USB or Bluetooth mouse.".into(),
                    _ => "Not sharing".into(),
                };
                theme::kv(ui, &p, "Pointer", pos, 90.0);
                let target = ptr
                    .map(|x| x.target_title.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "—".into());
                theme::kv(ui, &p, "Typing into", target, 90.0);
            });
        });

        theme::section(ui, &p, "Mode", Some("Shared desktop is the default: every pointer can reach the whole desktop. Workspaces add optional boundaries; they are not a security barrier."));
        theme::card(ui, &p, |ui| {
            let modes = [
                (
                    OperatingMode::SharedDesktop,
                    "Everyone works anywhere on the whole desktop.",
                ),
                (
                    OperatingMode::DedicatedWorkspaces,
                    "Each person gets a region; pointers can be kept inside.",
                ),
                (
                    OperatingMode::IsolatedWorkstations,
                    "One monitor per person, like separate PCs.",
                ),
                (
                    OperatingMode::Presentation,
                    "Audience pointers are visible; only presenters click.",
                ),
            ];
            grid2(ui, modes.len(), |ui, i| {
                let (m, desc) = modes[i];
                let selected = self.config.mode == m;
                let (rect, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::click());
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::RadioButton,
                        true,
                        selected,
                        m.label(),
                    )
                });
                let fill = if selected {
                    p.surface_alt
                } else if resp.hovered() {
                    p.hover
                } else {
                    p.surface
                };
                let stroke = if selected {
                    Stroke::new(1.5, p.accent)
                } else {
                    Stroke::new(1.0, p.stroke)
                };
                ui.painter().rect(
                    rect,
                    CornerRadius::same(8),
                    fill,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                let c = rect.left_top() + Vec2::new(20.0, 22.0);
                ui.painter().circle_stroke(
                    c,
                    7.0,
                    Stroke::new(1.5, if selected { p.accent } else { p.muted }),
                );
                if selected {
                    ui.painter().circle_filled(c, 4.0, p.accent);
                }
                ui.painter().text(
                    rect.left_top() + Vec2::new(38.0, 13.0),
                    egui::Align2::LEFT_TOP,
                    m.label(),
                    egui::FontId::new(14.0, egui::FontFamily::Name(theme::SEMIBOLD.into())),
                    p.text,
                );
                ui.painter().text(
                    rect.left_top() + Vec2::new(38.0, 34.0),
                    egui::Align2::LEFT_TOP,
                    desc,
                    egui::FontId::proportional(12.5),
                    p.muted,
                );
                if resp.clicked() {
                    self.set_mode(m);
                }
            });
        });
        if self.config.mode == OperatingMode::Presentation {
            self.presentation_card(ui);
        }
    }

    fn presentation_card(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        let description = if cfg!(target_os = "macos") {
            "Colored pointers are available. Desktop drawing and erasing are not supported by this macOS renderer."
        } else {
            "Presenters draw on top of every window. Middle-click clears; right-click is a laser pointer."
        };
        theme::section(ui, &p, "Presentation", Some(description));
        theme::card(ui, &p, |ui| {
            theme::field_row(ui, &p, "Tool", LABEL_W, |ui| {
                for t in Tool::ALL {
                    let sel = self.tool == t;
                    let k = if sel { Kind::Primary } else { Kind::Secondary };
                    if theme::button(ui, &p, k, t.name(), !cfg!(target_os = "macos")).clicked()
                        && !sel
                    {
                        self.tool = t;
                        self.routing.presentation_tool = t.name().into();
                        self.routing_changed();
                    }
                }
            });
            ui.add_space(6.0);
            let mut po = self.routing.presentation_pointer_only;
            if theme::switch(
                ui,
                &p,
                &mut po,
                "Pointers only: audience clicks never reach applications",
            )
            .changed()
            {
                self.routing.presentation_pointer_only = po;
                self.routing_changed();
            }
            if po {
                ui.add_space(4.0);
                for prof in self.config.profiles.clone() {
                    let mut on = self.routing.presentation_click_through.contains(&prof.id);
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        if theme::switch(
                            ui,
                            &p,
                            &mut on,
                            &format!("{} can click applications", prof.name),
                        )
                        .changed()
                        {
                            self.routing
                                .presentation_click_through
                                .retain(|c| *c != prof.id);
                            if on {
                                self.routing
                                    .presentation_click_through
                                    .push(prof.id.clone());
                            }
                            self.routing_changed();
                        }
                    });
                }
            }
            ui.add_space(8.0);
            if theme::button(
                ui,
                &p,
                Kind::Secondary,
                "Clear annotations",
                !cfg!(target_os = "macos"),
            )
            .clicked()
            {
                self.host.clear_ink();
                self.set_status("Annotations cleared.", Tone::Muted);
            }
        });
    }

    // ---- People -----------------------------------------------------------------------------

    pub(crate) fn page_users(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        ui.label(RichText::new(format!("Everyone at {} gets a colour, a name label and their own pointer. Changes apply immediately, even while sharing.", crate::platform_text::computer())).color(p.muted));
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if theme::button(
                ui,
                &p,
                Kind::Primary,
                "Add person",
                self.config.profiles.len() < 128,
            )
            .clicked()
            {
                let id = self.config.next_user_id();
                let n = self.config.profiles.len() + 1;
                let color = logic::next_color(&self.config.profiles, logic::PALETTES[0].1);
                self.config.profiles.push(new_profile(
                    &id,
                    &format!("Person {n}"),
                    &format!("P{n}"),
                    &color,
                ));
                self.changed();
                self.set_status(
                    format!(
                        "Person {n} added. Assign them a mouse or keyboard on the Devices page."
                    ),
                    Tone::Success,
                );
            }
            if theme::button(ui, &p, Kind::Secondary, "Import person…", true).clicked() {
                if let Some(path) = platform::file_dialog(
                    false,
                    "Import person",
                    &[("KeyMate profile", "*.json")],
                    None,
                ) {
                    match std::fs::read(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|b| import_profile(&mut self.config, &b, false))
                    {
                        Ok(id) => {
                            let name = self.person_name(&id);
                            self.changed();
                            self.set_status(format!("{name} imported."), Tone::Success);
                        }
                        Err(e) => self.set_status(format!("Import failed: {e}"), Tone::Danger),
                    }
                }
            }
        });
        ui.add_space(6.0);
        let count = self.config.profiles.len();
        let mut remove: Option<String> = None;
        for i in 0..count {
            ui.add_space(10.0);
            let others: Vec<UserProfile> = self
                .config
                .profiles
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, x)| x.clone())
                .collect();
            let prof = self.config.profiles[i].clone();
            let mut edit = prof.clone();
            theme::card_with(ui, &p, Some(user_color(&prof)), |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        pointer_preview(ui, &p, &prof.id, &edit);
                    });
                    ui.add_space(18.0);
                    ui.vertical(|ui| {
                        theme::field_row(ui, &p, "Name", LABEL_W, |ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut edit.name)
                                    .desired_width(240.0)
                                    .char_limit(128),
                            );
                            if r.changed() {
                                edit.display_name = edit.name.clone();
                                if prof.initials == logic::initials_for(&prof.name) {
                                    edit.initials = logic::initials_for(&edit.name);
                                }
                            }
                        });
                        theme::field_row(ui, &p, "Initials", LABEL_W, |ui| {
                            let r = ui
                                .add(
                                    egui::TextEdit::singleline(&mut edit.initials)
                                        .desired_width(60.0)
                                        .char_limit(3),
                                )
                                .on_hover_text("Shown on this person's pointer badge and cards.");
                            if r.lost_focus() && edit.initials.trim().is_empty() {
                                edit.initials = logic::initials_for(&edit.name);
                            }
                        });
                        theme::field_row(ui, &p, "Initials", LABEL_W, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut edit.initials)
                                    .desired_width(80.0)
                                    .char_limit(12),
                            );
                        });
                        theme::field_row(ui, &p, "Colour", LABEL_W, |ui| {
                            let mut pal = logic::palette_of(&edit.color);
                            let opts: Vec<(usize, String)> = logic::PALETTES
                                .iter()
                                .enumerate()
                                .map(|(i, (n, _))| (i, n.to_string()))
                                .collect();
                            theme::combo(ui, ("palette", &prof.id), 150.0, &mut pal, &opts);
                            ui.add_space(6.0);
                            // Swatches wrap onto a second line in narrow windows.
                            ui.horizontal_wrapped(|ui| {
                                for c in logic::PALETTES[pal]
                                    .1
                                    .iter()
                                    .chain(
                                        [
                                            "#2563EB", "#DC2626", "#059669", "#D97706", "#DB2777",
                                            "#4B5563",
                                        ]
                                        .iter(),
                                    )
                                    .take(12)
                                {
                                    if theme::color_swatch(
                                        ui,
                                        &p,
                                        theme::color_from_hex(c),
                                        edit.color.eq_ignore_ascii_case(c),
                                        c,
                                    )
                                    .clicked()
                                    {
                                        edit.color = c.to_string();
                                    }
                                }
                            });
                        });
                        theme::field_row(ui, &p, "", LABEL_W, |ui| {
                            let mut hex = edit.color.clone();
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut hex)
                                        .desired_width(90.0)
                                        .char_limit(7)
                                        .font(egui::TextStyle::Monospace),
                                )
                                .changed()
                                && logic::parse_hex(&hex).is_some()
                            {
                                edit.color = hex.to_ascii_uppercase();
                            }
                            let (note, warn) = logic::contrast_note(&edit, &others);
                            ui.add(
                                egui::Label::new(RichText::new(note).size(12.0).color(if warn {
                                    p.warning
                                } else {
                                    p.muted
                                }))
                                .wrap(),
                            );
                        });
                        ui.add_space(4.0);
                        slider(
                            ui,
                            &p,
                            "Pointer size",
                            &mut edit.cursor_size,
                            12.0..=96.0,
                            1.0,
                            " px",
                        );
                        slider(
                            ui,
                            &p,
                            "Pointer speed",
                            &mut edit.sensitivity,
                            0.1..=5.0,
                            0.05,
                            "×",
                        );
                        slider(
                            ui,
                            &p,
                            "Scroll speed",
                            &mut edit.scroll_speed,
                            0.25..=5.0,
                            0.05,
                            "×",
                        );
                        let mut dbl = edit.double_click_milliseconds.clamp(100, 2000) as f64;
                        // Applies to this person's clicks in background windows; the foreground pointer uses the
                        // Windows double-click setting.
                        if slider(
                            ui,
                            &p,
                            "Double-click speed",
                            &mut dbl,
                            200.0..=1500.0,
                            50.0,
                            " ms",
                        ) {
                            edit.double_click_milliseconds = dbl as i32;
                        }
                        theme::field_row(ui, &p, "Preferred apps", LABEL_W, |ui| {
                            let id = egui::Id::new(("preferred-apps", &edit.id));
                            let mut buf = ui
                                .data_mut(|d| d.get_temp::<String>(id))
                                .unwrap_or_else(|| edit.preferred_applications.join(", "));
                            let r = ui
                                .add(
                                    egui::TextEdit::singleline(&mut buf)
                                        .hint_text(crate::platform_text::preferred_apps_hint())
                                        .desired_width(ui.available_width().min(320.0)),
                                )
                                .on_hover_text(
                                    "With window ownership on, new windows of these programs belong to this person.",
                                );
                            if r.changed() {
                                edit.preferred_applications = logic::parse_app_list(&buf);
                            }
                            if r.has_focus() {
                                ui.data_mut(|d| d.insert_temp(id, buf));
                            } else {
                                ui.data_mut(|d| d.remove::<String>(id));
                            }
                        });
                        theme::field_row(ui, &p, "Pointer shape", LABEL_W, |ui| {
                            let mut shape = Shape::parse(edit.cursor_shape.as_str());
                            let opts: Vec<(Shape, String)> = Shape::ALL
                                .iter()
                                .map(|s| (*s, s.name().to_string()))
                                .collect();
                            if theme::combo(ui, ("shape", &prof.id), 180.0, &mut shape, &opts) {
                                edit.cursor_shape = CursorShape::parse(shape.name())
                                    .unwrap_or(CursorShape::Pointer);
                            }
                        });
                    });
                });
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                let toggles: [(&str, bool); 8] = [
                    ("Show name label", edit.show_label),
                    ("Show pointer", edit.show_cursor),
                    ("Pointer outline", edit.cursor_outline),
                    ("Pointer trail", edit.trails),
                    ("Click ripples", edit.click_indicators),
                    ("Input enabled", edit.allow_input),
                    ("Collaboration surface", edit.allow_collaboration),
                    ("Keep pointer in workspace", edit.restrict_to_workspace),
                ];
                let mut vals: Vec<bool> = toggles.iter().map(|t| t.1).collect();
                grid2(ui, toggles.len(), |ui, k| {
                    let enabled = k != 7 || edit.workspace.is_some();
                    ui.add_enabled_ui(enabled, |ui| {
                        theme::switch(ui, &p, &mut vals[k], toggles[k].0);
                    });
                });
                edit.show_label = vals[0];
                edit.show_cursor = vals[1];
                edit.cursor_outline = vals[2];
                edit.trails = vals[3];
                edit.click_indicators = vals[4];
                edit.allow_input = vals[5];
                edit.allow_collaboration = vals[6];
                edit.restrict_to_workspace = vals[7] && edit.workspace.is_some();
                let devs = self.config.devices_of(&prof.id);
                theme::field_row(ui, &p, "Devices", LABEL_W, |ui| {
                    if devs.is_empty() {
                        ui.label(RichText::new("No devices yet").color(p.muted));
                    } else {
                        let names: Vec<String> = devs
                            .iter()
                            .filter_map(|d| {
                                self.devices
                                    .iter()
                                    .find(|x| x.id.eq_ignore_ascii_case(d))
                                    .map(|x| x.name.clone())
                            })
                            .collect();
                        let missing = devs.len() - names.len();
                        let mut text = names.join(", ");
                        if missing > 0 {
                            if !text.is_empty() {
                                text.push_str(" · ");
                            }
                            text.push_str(&format!(
                                "{} not connected now",
                                logic::plural(missing, "device", "devices")
                            ));
                        }
                        ui.label(RichText::new(text).color(p.text));
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if theme::button(ui, &p, Kind::Secondary, "Identify a device", self.host.input_running()).clicked() {
                        self.identify_user = prof.id.clone();
                        self.host.identify(Some((prof.id.clone(), IdentifyKind::Any)));
                        self.page = Page::Devices;
                    }
                    if self.host.sharing()
                        && theme::button(ui, &p, Kind::Secondary, "Find pointer", true)
                            .on_hover_text(format!("Pulses {}'s pointer for a second.", prof.name))
                            .clicked()
                    {
                        self.find_pointer(Some(&prof.id));
                    }
                    if theme::button(ui, &p, Kind::Secondary, "Export…", true).clicked() {
                        let def = format!("{}.keymate-profile.json", prof.name.replace(|c: char| !c.is_alphanumeric(), "-"));
                        if let Some(path) = platform::file_dialog(true, "Export person", &[("KeyMate profile", "*.json")], Some(&def)) {
                            match std::fs::write(&path, export_profile(&prof)) {
                                Ok(()) => self.set_status(format!("{} exported to {}.", prof.name, path.display()), Tone::Success),
                                Err(e) => self.set_status(format!("Export failed: {e}"), Tone::Danger),
                            }
                        }
                    }
                    if count > 1 && theme::button(ui, &p, Kind::Danger, "Remove", true).clicked() && platform::confirm("Remove person", &format!("Remove {}? Their device assignments and application rules are cleared.", prof.name)) {
                        remove = Some(prof.id.clone());
                    }
                });
            });
            if edit != prof && validate_profile_edit(&edit) {
                self.config.profiles[i] = edit;
                self.changed();
            }
        }
        if let Some(id) = remove {
            let name = self.person_name(&id);
            self.config.remove_profile(&id);
            self.host.release_user(&id);
            let keep: Vec<String> = self.config.profiles.iter().map(|p| p.id.clone()).collect();
            self.collab
                .retain_users(&keep.iter().map(String::as_str).collect::<Vec<_>>());
            self.changed();
            self.set_status(format!("{name} removed."), Tone::Muted);
        }
    }

    // ---- Devices ----------------------------------------------------------------------------

    pub(crate) fn page_devices(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        ui.label(RichText::new("Each mouse, touchpad and keyboard belongs to one person. The fastest way to assign one is to pick a person and use the device.").color(p.muted));
        ui.add_space(10.0);
        let identifying = self.host.identifying();
        theme::card(ui, &p, |ui| {
            theme::card_title(ui, &p, "Identify by using it", Some("Press any key or click with the device you want to assign. Nothing you type is kept."));
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::muted(&p, "Person"));
                let cur = self.identify_user.clone();
                if let Some(Some(id)) = self.person_combo(ui, "identify-user", &cur, false, 180.0) {
                    self.identify_user = id;
                }
                ui.add_space(10.0);
                ui.label(theme::muted(&p, "Device"));
                let opts: Vec<(IdentifyKind, String)> = IdentifyKind::ALL
                    .iter()
                    .map(|k| (*k, k.label().to_string()))
                    .collect();
                theme::combo(ui, "identify-kind", 170.0, &mut self.identify_kind, &opts);
                ui.add_space(10.0);
                if identifying.is_some() {
                    if theme::button(ui, &p, Kind::Secondary, "Cancel", true).clicked() {
                        self.host.identify(None);
                        self.set_status("Identification cancelled.", Tone::Muted);
                    }
                } else if theme::button(
                    ui,
                    &p,
                    Kind::Primary,
                    "Identify",
                    self.host.input_running() && self.config.profile(&self.identify_user).is_some(),
                )
                .clicked()
                {
                    self.host
                        .identify(Some((self.identify_user.clone(), self.identify_kind)));
                }
            });
            if let Some((uid, kind)) = &identifying {
                ui.add_space(10.0);
                let what = match kind {
                    IdentifyKind::Keyboard => "press a key on the keyboard",
                    IdentifyKind::Pointer => "click or move the mouse",
                    IdentifyKind::Any => "press a key or click with the device",
                };
                theme::banner(
                    ui,
                    &p,
                    p.accent,
                    icon::TOUCH,
                    &format!(
                        "Waiting for {}: {what} that should belong to them.",
                        self.person_name(uid)
                    ),
                );
            }
        });
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if theme::button(ui, &p, Kind::Secondary, "Refresh", true).clicked() {
                self.host.refresh_devices();
                self.devices = self.host.devices();
            }
            ui.add_space(8.0);
            ui.label(theme::icon_text(icon::SEARCH, 14.0).color(p.muted));
            ui.add(
                egui::TextEdit::singleline(&mut self.device_search)
                    .hint_text("Search devices")
                    .desired_width(260.0),
            );
        });
        if !self.host.input_running() {
            ui.add_space(10.0);
            theme::banner(
                ui,
                &p,
                p.danger,
                icon::WARNING,
                "The input service is not running, so devices cannot be listed.",
            );
        }
        let q = self.device_search.to_lowercase();
        let mut devs: Vec<_> = self
            .devices
            .iter()
            .filter(|d| {
                q.is_empty()
                    || d.name.to_lowercase().contains(&q)
                    || d.manufacturer.to_lowercase().contains(&q)
                    || d.hardware_id.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();
        devs.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let now = platform::now_tick_ms();
        type Group = (&'static str, &'static str, fn(DevKind) -> bool);
        let groups: [Group; 3] = [
            ("Pointing devices", icon::MOUSE, |k| k.pointing()),
            ("Keyboards", icon::KEYBOARD, |k| k == DevKind::Keyboard),
            ("Other input", icon::OTHER, |k| {
                !k.pointing() && k != DevKind::Keyboard
            }),
        ];
        for (title, glyph, pred) in groups {
            let list: Vec<_> = devs.iter().filter(|d| pred(d.kind)).collect();
            if list.is_empty() {
                continue;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(theme::icon_text(glyph, 15.0).color(p.muted));
                ui.label(
                    theme::semibold(format!("{title}  ·  {}", list.len()), 16.0).color(p.text),
                );
            });
            ui.add_space(6.0);
            theme::card(ui, &p, |ui| {
                for (n, d) in list.iter().enumerate() {
                    if n > 0 {
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);
                    }
                    let ago =
                        (d.last_activity_ms > 0).then(|| now.saturating_sub(d.last_activity_ms));
                    let active = ago.is_some_and(|a| a < 1500);
                    let owner = self.config.owner_of(&d.id).map(str::to_string);
                    ui.horizontal(|ui| {
                        theme::dot(
                            ui,
                            if active {
                                p.success
                            } else if d.connected {
                                p.stroke
                            } else {
                                p.danger
                            },
                            5.0,
                        );
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.label(theme::semibold(&d.name, 14.0).color(p.text));
                            let state = if d.connected {
                                format!("Connected · {}", logic::activity_text(ago))
                            } else {
                                "Disconnected".into()
                            };
                            ui.label(
                                RichText::new(format!(
                                    "{} · {} · {state}",
                                    d.kind.label(),
                                    d.connection
                                ))
                                .size(12.5)
                                .color(p.muted),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let cur = owner.clone().unwrap_or_default();
                            if let Some(choice) =
                                self.person_combo(ui, ("owner", &d.id), &cur, true, 170.0)
                            {
                                self.config.assign(&d.id, choice.as_deref());
                                self.changed();
                                let who = choice
                                    .as_deref()
                                    .map(|u| self.person_name(u))
                                    .unwrap_or_else(|| "nobody".into());
                                self.set_status(
                                    format!("{} now belongs to {who}.", d.name),
                                    Tone::Success,
                                );
                            }
                            if let Some(o) = owner.as_deref().and_then(|o| self.config.profile(o)) {
                                theme::dot(ui, user_color(o), 5.0);
                            }
                            let open = self.expanded.as_deref() == Some(d.id.as_str());
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(if open {
                                            "Hide details"
                                        } else {
                                            "Details"
                                        })
                                        .size(12.5)
                                        .color(p.accent),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            {
                                self.expanded = if open { None } else { Some(d.id.clone()) };
                            }
                        });
                    });
                    if self.expanded.as_deref() == Some(d.id.as_str()) {
                        ui.add_space(6.0);
                        egui::Frame::new()
                            .fill(p.surface_alt)
                            .corner_radius(6)
                            .inner_margin(12)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                theme::kv(
                                    ui,
                                    &p,
                                    "Manufacturer",
                                    if d.manufacturer.is_empty() {
                                        "Unknown"
                                    } else {
                                        &d.manufacturer
                                    },
                                    120.0,
                                );
                                theme::kv(
                                    ui,
                                    &p,
                                    "Capabilities",
                                    if d.capabilities.is_empty() {
                                        "—"
                                    } else {
                                        &d.capabilities
                                    },
                                    120.0,
                                );
                                theme::kv(
                                    ui,
                                    &p,
                                    "Hardware ID",
                                    if d.hardware_id.is_empty() {
                                        "—"
                                    } else {
                                        &d.hardware_id
                                    },
                                    120.0,
                                );
                                theme::field_row(ui, &p, "Path", 120.0, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&d.path)
                                                .size(12.0)
                                                .monospace()
                                                .color(p.text),
                                        )
                                        .wrap(),
                                    );
                                });
                            });
                    }
                }
            });
        }
        ui.add_space(12.0);
        ui.label(RichText::new("Tip: built-in touchpads and keyboards count too. A device that is not assigned keeps working normally for whoever uses it.").size(12.5).color(p.muted));
    }

    // ---- Workspaces -------------------------------------------------------------------------

    pub(crate) fn page_workspaces(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        ui.label(RichText::new("Workspaces give each person an area of the screen. They are optional: in shared desktop mode every pointer can reach everything.").color(p.muted));
        ui.add_space(10.0);
        theme::card(ui, &p, |ui| {
            theme::card_title(ui, &p, "Layout", Some("Pick a starting point, then fine-tune each region below or drag it on the map."));
            ui.horizontal_wrapped(|ui| {
                for preset in WorkspacePreset::ALL
                    .iter()
                    .copied()
                    .filter(|x| *x != WorkspacePreset::Custom)
                {
                    let active = self.config.active_layout.as_deref() == Some(preset.label());
                    if theme::button(
                        ui,
                        &p,
                        if active {
                            Kind::Primary
                        } else {
                            Kind::Secondary
                        },
                        preset.label(),
                        true,
                    )
                    .clicked()
                    {
                        self.apply_preset(preset);
                    }
                }
            });
            ui.add_space(8.0);
            theme::switch(
                ui,
                &p,
                &mut self.keep_inside,
                "Keep pointers inside their regions when applying a layout",
            );
            ui.add_space(12.0);
            self.monitor_map(ui);
        });
        let profiles = self.config.profiles.clone();
        theme::section(
            ui,
            &p,
            "Regions",
            Some("Physical pixels on the virtual desktop: X, Y, width, height."),
        );
        grid2(ui, profiles.len(), |ui, i| {
            let prof = &profiles[i];
            theme::card_with(ui, &p, Some(user_color(prof)), |ui| {
                ui.horizontal(|ui| {
                    initials_badge(ui, user_color(prof), &prof.initials, 26.0);
                    ui.label(theme::semibold(&prof.name, 15.0).color(p.text));
                });
                ui.add_space(8.0);
                let text = self.region_text.entry(prof.id.clone()).or_insert_with(|| {
                    prof.workspace
                        .map(|w| logic::format_region(&w))
                        .unwrap_or_default()
                });
                let mut save = false;
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(text)
                            .hint_text("e.g. 0, 0, 1920, 1080")
                            .desired_width(200.0)
                            .font(egui::TextStyle::Monospace),
                    );
                    save = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    save |= theme::button(ui, &p, Kind::Secondary, "Save region", true).clicked();
                });
                let parsed = logic::parse_region(text);
                if !text.trim().is_empty() && parsed.is_none() {
                    ui.label(
                        RichText::new(
                            "Use four numbers: X, Y, width, height (width and height at least 1).",
                        )
                        .size(12.0)
                        .color(p.warning),
                    );
                }
                if save {
                    let region = if text.trim().is_empty() { None } else { parsed };
                    if text.trim().is_empty() || region.is_some() {
                        if let Some(x) = self.config.profile_mut(&prof.id) {
                            x.workspace = region;
                            if region.is_none() {
                                x.restrict_to_workspace = false;
                            }
                        }
                        self.config.active_layout = None;
                        self.changed();
                        if self.host.sharing() {
                            self.apply_workspace_bounds();
                        }
                        self.set_status(format!("Region saved for {}.", prof.name), Tone::Success);
                    }
                }
                ui.add_space(6.0);
                let mut keep = prof.restrict_to_workspace;
                ui.add_enabled_ui(prof.workspace.is_some(), |ui| {
                    if theme::switch(
                        ui,
                        &p,
                        &mut keep,
                        "Keep this person's pointer inside the region",
                    )
                    .changed()
                    {
                        if let Some(x) = self.config.profile_mut(&prof.id) {
                            x.restrict_to_workspace = keep;
                        }
                        self.changed();
                    }
                });
            });
        });
        if !cfg!(target_os = "macos") {
            theme::section(ui, &p, "Isolated environment", Some("For full isolation, run an app in Windows Sandbox; KeyMate can write a starter configuration."));
            theme::card(ui, &p, |ui| {
                ui.label(RichText::new("Windows Sandbox needs Windows 11 Pro or Enterprise with the feature turned on. The configuration maps nothing from this PC except a read-only Downloads folder.").color(p.muted));
                ui.add_space(8.0);
                if theme::button(
                    ui,
                    &p,
                    Kind::Secondary,
                    "Create Sandbox configuration…",
                    true,
                )
                .clicked()
                {
                    if let Some(path) = platform::file_dialog(
                        true,
                        "Save Sandbox configuration",
                        &[("Windows Sandbox", "*.wsb")],
                        Some("KeyMate.wsb"),
                    ) {
                        match std::fs::write(&path, sandbox_config()) {
                            Ok(()) => self.set_status(format!("Sandbox configuration saved to {}. Double-click it to start the sandbox.", path.display()), Tone::Success),
                            Err(e) => self.set_status(format!("Could not save: {e}"), Tone::Danger),
                        }
                    }
                }
            });
        }
    }

    fn monitor_map(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        let monitors = self.monitors.clone();
        let virt = logic::virtual_bounds(&monitors);
        if virt.width < 1.0 || virt.height < 1.0 {
            return;
        }
        let w = ui.available_width();
        let h = (w as f64 * virt.height / virt.width).clamp(140.0, 240.0) as f32;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
        let scale = ((rect.width() - 16.0) as f64 / virt.width)
            .min((rect.height() - 16.0) as f64 / virt.height);
        let ox = rect.center().x as f64 - virt.width * scale / 2.0;
        let oy = rect.center().y as f64 - virt.height * scale / 2.0;
        let to_screen = |r: &RectD| {
            egui::Rect::from_min_size(
                egui::pos2(
                    (ox + (r.x - virt.x) * scale) as f32,
                    (oy + (r.y - virt.y) * scale) as f32,
                ),
                Vec2::new((r.width * scale) as f32, (r.height * scale) as f32),
            )
        };
        let painter = ui.painter().clone();
        painter.rect_filled(rect, CornerRadius::same(8), p.surface_alt);
        for (i, m) in monitors.iter().enumerate() {
            let r = to_screen(&m.bounds).shrink(2.0);
            painter.rect(
                r,
                CornerRadius::same(6),
                p.surface,
                Stroke::new(1.0, p.stroke),
                egui::StrokeKind::Inside,
            );
            painter.text(
                r.left_bottom() + Vec2::new(8.0, -6.0),
                egui::Align2::LEFT_BOTTOM,
                format!(
                    "{}{}  {}×{}",
                    i + 1,
                    if m.primary { " · main" } else { "" },
                    m.bounds.width,
                    m.bounds.height
                ),
                egui::FontId::proportional(11.5),
                p.muted,
            );
        }
        let mut moved: Option<(String, RectD)> = None;
        for prof in &self.config.profiles {
            let Some(ws) = prof.workspace else { continue };
            let r = to_screen(&ws).shrink(5.0);
            let c = user_color(prof);
            let resp = ui.interact(r, egui::Id::new(("region", &prof.id)), Sense::drag());
            let alpha = if resp.hovered() || resp.dragged() {
                70
            } else {
                40
            };
            painter.rect(
                r,
                CornerRadius::same(5),
                Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha),
                Stroke::new(if prof.restrict_to_workspace { 2.0 } else { 1.0 }, c),
                egui::StrokeKind::Inside,
            );
            painter.text(
                r.left_top() + Vec2::new(8.0, 6.0),
                egui::Align2::LEFT_TOP,
                &prof.name,
                egui::FontId::new(12.5, egui::FontFamily::Name(theme::SEMIBOLD.into())),
                p.text,
            );
            if resp.dragged() {
                let d = resp.drag_delta();
                let mut n = ws;
                n.x = (n.x + d.x as f64 / scale)
                    .round()
                    .clamp(virt.x, virt.x + virt.width - n.width);
                n.y = (n.y + d.y as f64 / scale)
                    .round()
                    .clamp(virt.y, virt.y + virt.height - n.height);
                moved = Some((prof.id.clone(), n));
            }
            if resp.drag_stopped() && self.host.sharing() {
                self.apply_workspace_bounds();
            }
        }
        if let Some((id, r)) = moved {
            if let Some(x) = self.config.profile_mut(&id) {
                x.workspace = Some(r);
            }
            self.region_text.insert(id, logic::format_region(&r));
            self.config.active_layout = None;
            self.changed();
        }
    }

    // ---- Applications -----------------------------------------------------------------------

    pub(crate) fn page_applications(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        ui.label(RichText::new("Optionally give a window an owner so other people's clicks wait their turn, and choose how keys reach each program.").color(p.muted));
        ui.add_space(10.0);
        theme::card(ui, &p, |ui| {
            theme::card_title(ui, &p, "Ownership", None);
            let mut on = self.config.ownership_enabled;
            if theme::switch(ui, &p, &mut on, "Enable optional ownership rules").changed() {
                self.config.ownership_enabled = on;
                self.changed();
            }
            ui.label(
                RichText::new("While on, only a window's owner can click, scroll or type in it. Anyone else gets a \"request control\" prompt the owner can allow for 2 minutes.")
                    .size(12.5)
                    .color(p.muted),
            );
            if on {
                ui.add_space(4.0);
                if !cfg!(target_os = "macos") {
                    let mut borders = self.routing.window_borders;
                    if theme::switch(
                        ui,
                        &p,
                        &mut borders,
                        "Colour owned window frames (Windows 11)",
                    )
                    .changed()
                    {
                        self.routing.window_borders = borders;
                        self.routing_changed();
                    }
                }
                let mut auto = self.routing.auto_assign_new_windows;
                if theme::switch(
                    ui,
                    &p,
                    &mut auto,
                    "New windows belong to the person who used KeyMate last",
                )
                .changed()
                {
                    self.routing.auto_assign_new_windows = auto;
                    self.routing_changed();
                }
            }
            ui.add_space(6.0);
            theme::field_row(ui, &p, "Act as", LABEL_W, |ui| {
                let cur = self.act_as.clone();
                if let Some(Some(id)) = self.person_combo(ui, "act-as", &cur, false, 180.0) {
                    self.act_as = id;
                }
                ui.label(
                    RichText::new("Claim and Save rule below use this person.")
                        .size(12.5)
                        .color(p.muted),
                );
            });
        });

        theme::section(ui, &p, "Open windows", None);
        theme::card(ui, &p, |ui| {
            ui.horizontal(|ui| {
                if theme::button(ui, &p, Kind::Secondary, "Refresh list", true).clicked()
                    || self.windows.is_empty()
                {
                    self.windows = platform::top_windows();
                }
                ui.label(
                    RichText::new(logic::plural(self.windows.len(), "window", "windows"))
                        .color(p.muted),
                );
            });
            ui.add_space(6.0);
            for w in self.windows.clone().into_iter().take(40) {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width() - 440.0);
                        ui.add(
                            egui::Label::new(theme::semibold(&w.title, 13.5).color(p.text))
                                .truncate(),
                        );
                        let exe = w.exe.rsplit('\\').next().unwrap_or(&w.exe).to_string();
                        let rule = logic::match_rule(&self.config.application_rules, &w.exe);
                        let claim = crate::ownership::snapshot().windows.get(&w.hwnd).cloned();
                        let owner = match &claim {
                            Some(o) => format!(" · this window: {}", self.person_name(o)),
                            None => rule
                                .and_then(|r| r.owner_id.as_deref())
                                .map(|o| format!(" · owned by {}", self.person_name(o)))
                                .unwrap_or_default(),
                        };
                        ui.label(
                            RichText::new(format!(
                                "{exe} · {:.0}×{:.0}{owner}",
                                w.bounds.width, w.bounds.height
                            ))
                            .size(12.0)
                            .color(p.muted),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::button(ui, &p, Kind::Secondary, "Save rule", true).clicked() {
                            self.save_rule(
                                &w.exe,
                                Some(self.act_as.clone()),
                                CompatibilityLevel::CoordinatedSharedControl,
                                false,
                            );
                        }
                        let ws = self.config.profile(&self.act_as).and_then(|x| x.workspace);
                        if theme::button(ui, &p, Kind::Secondary, "Move to region", ws.is_some())
                            .on_disabled_hover_text("This person has no region")
                            .clicked()
                        {
                            if let Some(r) = ws {
                                platform::move_window(w.hwnd, r);
                            }
                        }
                        let rule = logic::match_rule(&self.config.application_rules, &w.exe);
                        let owned = rule.is_some_and(|r| r.owner_id.is_some());
                        let locked = rule.is_some_and(|r| {
                            r.locked && r.owner_id.as_deref().is_some_and(|o| o != self.act_as)
                        });
                        let instance = crate::ownership::snapshot().windows.get(&w.hwnd).cloned();
                        if let Some(o) = instance {
                            let mine = o == self.act_as;
                            if theme::button(ui, &p, Kind::Secondary, "Release window", mine)
                                .on_disabled_hover_text("Only the person who claimed this window can release it")
                                .clicked()
                            {
                                crate::ownership::claim_window(w.hwnd, None);
                            }
                        } else if theme::button(ui, &p, Kind::Secondary, "Claim window", self.config.ownership_enabled && !locked)
                            .on_hover_text("Only this window, not the whole program; kept until KeyMate closes")
                            .on_disabled_hover_text("Turn on ownership rules first (or the program is locked to its owner)")
                            .clicked()
                        {
                            crate::ownership::claim_window(w.hwnd, Some(&self.act_as));
                        }
                        if owned {
                            if theme::button(ui, &p, Kind::Secondary, "Release", !locked)
                                .on_disabled_hover_text("Locked to its owner; turn off \"Locked to owner\" in Application rules")
                                .clicked()
                            {
                                let key = logic::normalize_executable(&w.exe);
                                for r in self
                                    .config
                                    .application_rules
                                    .iter_mut()
                                    .filter(|r| r.executable.eq_ignore_ascii_case(&key))
                                {
                                    r.owner_id = None;
                                }
                                self.changed();
                            }
                        } else if theme::button(ui, &p, Kind::Primary, "Claim", !locked).clicked() {
                            self.save_rule(
                                &w.exe,
                                Some(self.act_as.clone()),
                                CompatibilityLevel::CoordinatedSharedControl,
                                true,
                            );
                        }
                    });
                });
            }
        });

        theme::section(ui, &p, "Application rules", Some("Keyboard delivery per program: fully independent apps get posted keys, coordinated ones take turns, monitor-only ones see normal input."));
        theme::card(ui, &p, |ui| {
            let mut remove = None;
            let levels: Vec<(CompatibilityLevel, String)> = CompatibilityLevel::ALL
                .iter()
                .map(|c| (*c, c.label().to_string()))
                .collect();
            if self.config.application_rules.is_empty() {
                ui.label(
                    RichText::new("No rules yet. Claim a window above or add a program below.")
                        .color(p.muted),
                );
            }
            for i in 0..self.config.application_rules.len() {
                let mut r = self.config.application_rules[i].clone();
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [180.0, 22.0],
                        egui::Label::new(theme::semibold(&r.executable, 13.5).color(p.text))
                            .truncate(),
                    );
                    let cur = r.owner_id.clone().unwrap_or_default();
                    if let Some(choice) =
                        self.person_combo(ui, ("rule-owner", i), &cur, true, 140.0)
                    {
                        r.owner_id = choice;
                    }
                    let mut level = rule_level(&r);
                    if theme::combo(ui, ("rule-level", i), 210.0, &mut level, &levels) {
                        r.backend = level.as_str().to_string();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    theme::icon_text(icon::DELETE, 14.0).color(p.danger),
                                )
                                .frame(false),
                            )
                            .on_hover_text("Delete rule")
                            .clicked()
                        {
                            remove = Some(i);
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.add_space(186.0);
                    theme::switch(ui, &p, &mut r.shared, "Shared").on_hover_text(
                        "Everyone may use it; the owner only gets the coloured frame",
                    );
                    ui.add_space(10.0);
                    theme::switch(ui, &p, &mut r.locked, "Locked to owner")
                        .on_hover_text("Nobody else can claim or release it from this page");
                    ui.add_space(10.0);
                    theme::switch(ui, &p, &mut r.restricted, "Restricted")
                        .on_hover_text("The owner cannot hand out temporary access");
                });
                ui.add_space(4.0);
                ui.separator();
                if r != self.config.application_rules[i] {
                    self.config.application_rules[i] = r;
                    self.changed();
                }
            }
            if let Some(i) = remove {
                self.config.application_rules.remove(i);
                self.changed();
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_rule)
                        .hint_text(crate::platform_text::program_hint())
                        .desired_width(260.0),
                );
                if theme::button(ui, &p, Kind::Secondary, "Browse…", true).clicked() {
                    if let Some(path) = platform::file_dialog(
                        false,
                        if cfg!(target_os = "macos") {
                            "Choose an application"
                        } else {
                            "Choose a program"
                        },
                        &[crate::platform_text::program_filter()],
                        None,
                    ) {
                        self.new_rule = path.display().to_string();
                    }
                }
                let ok = !logic::normalize_executable(&self.new_rule).is_empty();
                if theme::button(ui, &p, Kind::Primary, "Add rule", ok).clicked() {
                    let exe = std::mem::take(&mut self.new_rule);
                    self.save_rule(
                        &exe,
                        None,
                        CompatibilityLevel::CoordinatedSharedControl,
                        false,
                    );
                }
            });
        });

        theme::section(ui, &p, "Accessibility actions at a pointer", None);
        theme::card(ui, &p, |ui| {
            ui.label(RichText::new("Inspect the control under a person's KeyMate pointer and run a supported UI Automation action on it. Password fields are always excluded, and an application may refuse.").color(p.muted));
            ui.add_space(8.0);
            let busy = self.automation.busy();
            ui.horizontal(|ui| {
                let cur = self.automation_user.clone();
                if let Some(Some(id)) = self.person_combo(ui, "uia-person", &cur, false, 180.0) {
                    self.automation_user = id;
                }
                let pointer = self
                    .pointers
                    .iter()
                    .find(|q| q.user_id == self.automation_user)
                    .map(|q| (q.x.round() as i32, q.y.round() as i32));
                if theme::button(
                    ui,
                    &p,
                    Kind::Secondary,
                    "Inspect",
                    !busy && pointer.is_some() && cfg!(windows),
                )
                .on_disabled_hover_text(if cfg!(target_os = "macos") {
                    "The Windows UI Automation inspector is unavailable here. macOS routing uses Accessibility actions directly."
                } else {
                    "Start sharing so this person has a KeyMate pointer."
                })
                .clicked()
                {
                    if let Some((x, y)) = pointer {
                        let ctx = ui.ctx().clone();
                        let user = self.automation_user.clone();
                        self.automation
                            .inspect(&user, x, y, move || ctx.request_repaint());
                    }
                }
                ui.add_space(12.0);
                let options: Vec<(keymate_uia::Action, String)> = crate::automation::ACTIONS
                    .iter()
                    .map(|a| (*a, crate::automation::action_label(*a).to_string()))
                    .collect();
                let mut action = self.automation.action;
                if theme::combo(ui, "uia-action", 150.0, &mut action, &options) {
                    self.automation.action = action;
                }
                let ready = self
                    .automation
                    .inspected
                    .as_ref()
                    .is_some_and(|(u, ..)| *u == self.automation_user);
                if theme::button(ui, &p, Kind::Primary, "Run action", !busy && ready && cfg!(windows)).clicked() {
                    let ctx = ui.ctx().clone();
                    let user = self.automation_user.clone();
                    self.automation.run(&user, move || ctx.request_repaint());
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new(&self.automation.result).color(p.text));
        });

        theme::section(ui, &p, "Launch an application", None);
        theme::card(ui, &p, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.launch_path)
                        .hint_text(crate::platform_text::launch_hint())
                        .desired_width(360.0),
                );
                if theme::button(ui, &p, Kind::Secondary, "Browse…", true).clicked() {
                    if let Some(path) = platform::file_dialog(
                        false,
                        if cfg!(target_os = "macos") { "Choose an application" } else { "Choose a program" },
                        &[crate::platform_text::program_filter()],
                        None,
                    ) {
                        self.launch_path = path.display().to_string();
                    }
                }
                if theme::button(
                    ui,
                    &p,
                    Kind::Primary,
                    "Launch",
                    !self.launch_path.trim().is_empty(),
                )
                .clicked()
                {
                    let before: std::collections::HashSet<isize> =
                        platform::top_windows().into_iter().map(|w| w.hwnd).collect();
                    match platform::launch(self.launch_path.trim()) {
                        Ok(pid) => {
                            let who = self.launch_for.clone();
                            let name = who.as_deref().and_then(|u| self.config.profile(u)).map(|p| p.name.clone());
                            if let Some(u) = who {
                                self.launches.push(crate::app::PendingLaunch {
                                    pid,
                                    exe: self.launch_path.trim().to_string(),
                                    user: u,
                                    before,
                                    until: std::time::Instant::now()
                                        + std::time::Duration::from_secs(20),
                                });
                            }
                            match name {
                                Some(n) => self.set_status(
                                    format!("Program started for {n}; its window opens in their region."),
                                    Tone::Success,
                                ),
                                None => self.set_status("Program started.", Tone::Success),
                            }
                        }
                        Err(e) => self.set_status(format!("Could not start it: {e}"), Tone::Danger),
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(theme::muted(&p, "For"));
                let cur = self.launch_for.clone().unwrap_or_default();
                if let Some(v) = self.person_combo(ui, "launch-for", &cur, true, 200.0) {
                    self.launch_for = v;
                }
                ui.label(theme::muted(
                    &p,
                    "The first window moves into that person's region and, with ownership on, belongs to them.",
                ));
            });
        });
    }

    fn save_rule(
        &mut self,
        exe: &str,
        owner: Option<String>,
        level: CompatibilityLevel,
        claim: bool,
    ) {
        let key = logic::normalize_executable(exe);
        if key.is_empty() {
            return;
        }
        let name = key.rsplit('\\').next().unwrap_or(&key).to_string();
        match self
            .config
            .application_rules
            .iter_mut()
            .find(|r| r.executable.eq_ignore_ascii_case(&key))
        {
            Some(r) => {
                if owner.is_some() {
                    r.owner_id = owner.clone();
                }
            }
            None => self.config.application_rules.push(ApplicationRule {
                executable: key,
                owner_id: owner.clone(),
                shared: !claim,
                restricted: false,
                locked: false,
                backend: level.as_str().to_string(),
            }),
        }
        self.changed();
        let who = owner
            .map(|o| format!(" for {}", self.person_name(&o)))
            .unwrap_or_default();
        self.set_status(format!("Rule saved: {name}{who}."), Tone::Success);
    }

    // ---- Collaboration ----------------------------------------------------------------------

    pub(crate) fn page_collaboration(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        let sharing = self.host.sharing();
        crate::seats::section(ui, &p, sharing);
        crate::remote::section(ui, &p, sharing);
        ui.add_space(16.0);
        ui.label(RichText::new("A shared note where every person types with their own keyboard at the same time, each with their own caret. It lives only in memory and is never saved.").color(p.muted));
        ui.add_space(10.0);
        if sharing {
            theme::banner(ui, &p, p.accent, icon::KEYBOARD, "While this page is open, everyone's keyboard types here instead of into other windows.");
        } else {
            theme::banner(ui, &p, p.muted, icon::INFO, &format!("Not sharing: this keyboard types as {}. Start sharing to let everyone type at once.", self.person_name(&self.act_as)));
        }
        ui.add_space(10.0);
        theme::card(ui, &p, |ui| {
            ui.horizontal_top(|ui| {
                // Clear button on the right; the legend wraps in the space left of it.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if theme::button(
                        ui,
                        &p,
                        Kind::Secondary,
                        "Clear canvas",
                        !self.collab.is_empty(),
                    )
                    .clicked()
                    {
                        self.collab.clear();
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for prof in self
                                .config
                                .profiles
                                .iter()
                                .filter(|x| x.allow_collaboration)
                            {
                                theme::dot(ui, user_color(prof), 5.0);
                                ui.scope(|ui| {
                                    ui.set_max_width(220.0);
                                    ui.add(
                                        egui::Label::new(RichText::new(&prof.name).color(p.text))
                                            .truncate(),
                                    )
                                    .on_hover_text(&prof.name);
                                });
                                ui.add_space(10.0);
                            }
                        });
                    });
                });
            });
            ui.add_space(8.0);
            let (rect, resp) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 300.0), Sense::click());
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Collaboration canvas")
            });
            ui.painter().rect(
                rect,
                CornerRadius::same(8),
                p.surface_alt,
                Stroke::new(1.0, if resp.has_focus() { p.accent } else { p.stroke }),
                egui::StrokeKind::Inside,
            );
            if resp.clicked() {
                resp.request_focus();
            }
            if !sharing && resp.has_focus() {
                let me = self.act_as.clone();
                let events = ui.input(|i| i.events.clone());
                for e in events {
                    match e {
                        egui::Event::Text(t) => t
                            .chars()
                            .for_each(|c| self.collab.apply(&me, crate::collab::Edit::Insert(c))),
                        egui::Event::Key {
                            key, pressed: true, ..
                        } => {
                            let edit = match key {
                                egui::Key::Backspace => Some(crate::collab::Edit::Backspace),
                                egui::Key::Delete => Some(crate::collab::Edit::Delete),
                                egui::Key::ArrowLeft => Some(crate::collab::Edit::Left),
                                egui::Key::ArrowRight => Some(crate::collab::Edit::Right),
                                egui::Key::ArrowUp => Some(crate::collab::Edit::Up),
                                egui::Key::ArrowDown => Some(crate::collab::Edit::Down),
                                egui::Key::Home => Some(crate::collab::Edit::Home),
                                egui::Key::End => Some(crate::collab::Edit::End),
                                egui::Key::Enter => Some(crate::collab::Edit::Insert('\n')),
                                _ => None,
                            };
                            if let Some(e) = edit {
                                self.collab.apply(&me, e);
                            }
                        }
                        _ => {}
                    }
                }
                ui.memory_mut(|m| {
                    m.set_focus_lock_filter(
                        resp.id,
                        egui::EventFilter {
                            tab: false,
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            escape: false,
                        },
                    )
                });
            }
            let font = egui::FontId::monospace(15.0);
            let line_h = ui.fonts_mut(|f| f.row_height(&font)) + 4.0;
            let char_w = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
            let origin = rect.left_top() + Vec2::new(14.0, 12.0);
            let text: String = self.collab.text();
            for (n, line) in text.split('\n').enumerate() {
                ui.painter().text(
                    origin + Vec2::new(0.0, n as f32 * line_h),
                    egui::Align2::LEFT_TOP,
                    line.replace('\t', "    "),
                    font.clone(),
                    p.text,
                );
            }
            if self.collab.is_empty() {
                ui.painter().text(
                    origin,
                    egui::Align2::LEFT_TOP,
                    "Start typing…",
                    font.clone(),
                    p.muted,
                );
            }
            let carets: Vec<(String, usize)> = self
                .collab
                .carets()
                .map(|(u, c)| (u.to_string(), c))
                .collect();
            for (u, c) in carets {
                let Some(prof) = self.config.profile(&u) else {
                    continue;
                };
                let (line, col) = self.collab.line_col(c);
                let x = origin.x + col as f32 * char_w;
                let y = origin.y + line as f32 * line_h;
                let color = user_color(prof);
                ui.painter().line_segment(
                    [egui::pos2(x, y - 1.0), egui::pos2(x, y + line_h - 3.0)],
                    Stroke::new(2.0, color),
                );
                let tag = egui::Rect::from_min_size(
                    egui::pos2(x - 1.0, y - 13.0),
                    Vec2::new(prof.initials.len() as f32 * 7.0 + 8.0, 12.0),
                );
                ui.painter().rect_filled(tag, CornerRadius::same(3), color);
                ui.painter().text(
                    tag.center(),
                    egui::Align2::CENTER_CENTER,
                    &prof.initials,
                    egui::FontId::proportional(9.5),
                    Color32::WHITE,
                );
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("{} characters", self.collab.len()))
                    .size(12.0)
                    .color(p.muted),
            );
        });

        theme::section(ui, &p, "When two people want the same window", None);
        grid2(ui, 2, |ui, i| {
            theme::card(ui, &p, |ui| {
                if i == 0 {
                    theme::card_title(
                        ui,
                        &p,
                        "Conflict policy",
                        Some("Applies when ownership rules are on and someone uses a window another person owns."),
                    );
                    let opts: Vec<(ConflictPolicy, String)> = ConflictPolicy::ALL
                        .iter()
                        .map(|c| (*c, c.label().to_string()))
                        .collect();
                    if theme::combo(
                        ui,
                        "conflict",
                        ui.available_width().min(320.0),
                        &mut self.config.conflict_policy,
                        &opts,
                    ) {
                        self.changed();
                    }
                    ui.add_space(8.0);
                    let mut t = self.config.conflict_timeout_milliseconds as f64;
                    ui.label(theme::muted(&p, "Temporary control lasts"));
                    ui.spacing_mut().slider_width = (ui.available_width() - 90.0).max(100.0);
                    if ui
                        .add(
                            egui::Slider::new(&mut t, 250.0..=10000.0)
                                .step_by(250.0)
                                .suffix(" ms"),
                        )
                        .changed()
                    {
                        self.config.conflict_timeout_milliseconds = t as i32;
                        self.changed();
                    }
                } else {
                    theme::card_title(
                        ui,
                        &p,
                        "Clipboard",
                        Some("How copy and paste behave between people."),
                    );
                    let opts: Vec<(ClipboardMode, String)> = ClipboardMode::ALL
                        .iter()
                        .map(|c| (*c, c.label().to_string()))
                        .collect();
                    if theme::combo(
                        ui,
                        "clipboard",
                        ui.available_width().min(320.0),
                        &mut self.config.clipboard_mode,
                        &opts,
                    ) {
                        self.changed();
                    }
                    ui.add_space(8.0);
                    let note = match self.config.clipboard_mode {
                        ClipboardMode::SharedSystem => {
                            &format!("Everyone shares the normal {} clipboard.", crate::platform_text::os_name())
                        }
                        ClipboardMode::PerUserLogical => {
                            if cfg!(target_os = "macos") { "Each person's copy is kept apart: Cmd+V pastes their own. Hand a copy to someone below." } else { "Each person's copy is kept apart: Ctrl+V and Shift+Insert paste their own. Hand a copy to someone below." }
                        }
                        ClipboardMode::ExplicitCommands => {
                            "Each person's copy is kept apart; content moves to someone else only with Send below."
                        }
                        ClipboardMode::Disabled => {
                            "Each person's copy is kept apart and cannot be handed to anyone else."
                        }
                    };
                    ui.label(RichText::new(note).color(p.muted));
                    if self.config.clipboard_mode != ClipboardMode::SharedSystem {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                format!("Pasting from a menu or toolbar uses whatever is on the {} clipboard at that moment. Contents are kept in memory only and never saved.", crate::platform_text::os_name()),
                            )
                            .small()
                            .color(p.muted),
                        );
                        self.clipboard_slots(ui);
                    }
                }
            });
        });
    }

    fn clipboard_slots(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        if !self.host.sharing() {
            return;
        }
        let slots = self.host.clipboard_slots();
        ui.add_space(10.0);
        if slots.is_empty() {
            ui.label(RichText::new("Nobody has copied anything yet.").color(p.muted));
            return;
        }
        let can_send = self.config.clipboard_mode != ClipboardMode::Disabled;
        let people: Vec<(String, String)> = self
            .config
            .profiles
            .iter()
            .map(|u| (u.id.clone(), u.name.clone()))
            .collect();
        let name_of = |id: &str| {
            people
                .iter()
                .find(|(i, _)| i == id)
                .map_or_else(|| id.to_string(), |(_, n)| n.clone())
        };
        let mut send: Option<(String, String)> = None;
        for s in &slots {
            ui.horizontal(|ui| {
                let size = if s.bytes >= 1 << 20 {
                    format!("{:.1} MB", s.bytes as f64 / (1u64 << 20) as f64)
                } else {
                    format!("{} KB", s.bytes.div_ceil(1024))
                };
                let mut line = format!(
                    "{}: {} format{}, {}, copied {} s ago",
                    name_of(&s.user_id),
                    s.formats,
                    if s.formats == 1 { "" } else { "s" },
                    size,
                    s.age_ms / 1000
                );
                if s.on_system_clipboard {
                    line.push_str(&format!(
                        " (on the {} clipboard now)",
                        crate::platform_text::os_name()
                    ));
                }
                ui.label(line);
                if can_send {
                    for (id, name) in &people {
                        if *id != s.user_id
                            && theme::button(
                                ui,
                                &p,
                                Kind::Secondary,
                                &format!("Send to {name}"),
                                true,
                            )
                            .clicked()
                        {
                            send = Some((s.user_id.clone(), id.clone()));
                        }
                    }
                }
            });
        }
        if let Some((from, to)) = send {
            if self.host.clipboard_transfer(&from, &to) {
                self.set_status(
                    format!("{}'s copy given to {}.", name_of(&from), name_of(&to)),
                    Tone::Success,
                );
            }
        }
    }

    // ---- Diagnostics ------------------------------------------------------------------------

    pub(crate) fn page_diagnostics(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        #[cfg(target_os = "macos")]
        crate::permissions::panel(ui, &p, false);
        if let Some(s) = self.stats.as_ref().and_then(|s| s.last_fail_open.clone()) {
            theme::banner(
                ui,
                &p,
                p.warning,
                icon::SHIELD,
                &format!("The router failed open: {s}"),
            );
            ui.add_space(10.0);
        }
        let stats = self.stats.clone();
        let counters = self.host.counters();
        let ov = self.host.overlay_stats();
        grid2(ui, 2, |ui, i| {
            theme::card(ui, &p, |ui| {
                if i == 0 {
                    theme::card_title(ui, &p, "Router", None);
                    let sharing = self.host.sharing();
                    theme::kv(
                        ui,
                        &p,
                        "State",
                        if sharing {
                            "Sharing"
                        } else if self.host.router_available() {
                            "Stopped"
                        } else {
                            "Not included in this build"
                        },
                        LABEL_W,
                    );
                    match &stats {
                        Some(s) => {
                            theme::kv(
                                ui,
                                &p,
                                "Mouse routing",
                                if s.mouse_routing { "Active" } else { "Off" },
                                LABEL_W,
                            );
                            theme::kv(
                                ui,
                                &p,
                                "Keyboard routing",
                                if s.keyboard_routing { "Active" } else { "Off" },
                                LABEL_W,
                            );
                            for (k, v) in &s.rows {
                                theme::kv(ui, &p, k, v.clone(), LABEL_W);
                            }
                        }
                        None => {
                            ui.label(
                                RichText::new("Counters appear while sharing.").color(p.muted),
                            );
                        }
                    }
                } else {
                    theme::card_title(ui, &p, "Input service", None);
                    theme::kv(
                        ui,
                        &p,
                        "Raw Input",
                        if self.host.input_running() {
                            "Running"
                        } else {
                            "Stopped"
                        },
                        LABEL_W,
                    );
                    theme::kv(
                        ui,
                        &p,
                        "Emergency shortcut",
                        if self.host.hotkey_ready() {
                            format!("{} registered", crate::platform_text::emergency_combo())
                        } else {
                            "Not registered".to_string()
                        },
                        LABEL_W,
                    );
                    theme::kv(
                        ui,
                        &p,
                        "Packets",
                        format!("{} in {} batches", counters[0], counters[1]),
                        LABEL_W,
                    );
                    theme::kv(
                        ui,
                        &p,
                        "Keyboard / pointer",
                        format!("{} / {}", counters[2], counters[3]),
                        LABEL_W,
                    );
                    theme::kv(ui, &p, "Unattributed", counters[4].to_string(), LABEL_W);
                    theme::kv(ui, &p, "Dropped", counters[5].to_string(), LABEL_W);
                    theme::kv(
                        ui,
                        &p,
                        "Devices connected",
                        self.devices
                            .iter()
                            .filter(|d| d.connected)
                            .count()
                            .to_string(),
                        LABEL_W,
                    );
                    let hb = std::fs::metadata(&self.heartbeat_path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .map(|d| format!("{:.1} s ago", d.as_secs_f64()))
                        .unwrap_or_else(|| "Not written".into());
                    theme::kv(ui, &p, "Heartbeat", hb, LABEL_W);
                    theme::kv(
                        ui,
                        &p,
                        "Watchdog",
                        if self.watchdog.is_ok() {
                            "Running".into()
                        } else {
                            self.watchdog.as_ref().err().cloned().unwrap_or_default()
                        },
                        LABEL_W,
                    );
                }
            });
        });
        grid2(ui, 2, |ui, i| {
            theme::card(ui, &p, |ui| {
                if i == 0 {
                    theme::card_title(ui, &p, "Pointer overlays", None);
                    match &ov {
                        Some(o) => {
                            theme::kv(ui, &p, "Frames drawn", o.frames.to_string(), LABEL_W);
                            theme::kv(
                                ui,
                                &p,
                                "Sprite renders",
                                o.sprite_renders.to_string(),
                                LABEL_W,
                            );
                            theme::kv(ui, &p, "Moves", o.moves.to_string(), LABEL_W);
                            theme::kv(
                                ui,
                                &p,
                                "Latency p50 / p95",
                                format!(
                                    "{:.2} / {:.2} ms",
                                    o.latency_p50_us as f64 / 1000.0,
                                    o.latency_p95_us as f64 / 1000.0
                                ),
                                LABEL_W,
                            );
                            theme::kv(
                                ui,
                                &p,
                                "Latency p99 / max",
                                format!(
                                    "{:.2} / {:.2} ms",
                                    o.latency_p99_us as f64 / 1000.0,
                                    o.latency_max_us as f64 / 1000.0
                                ),
                                LABEL_W,
                            );
                        }
                        None => {
                            ui.label(RichText::new("Overlays are not running.").color(p.muted));
                        }
                    }
                } else {
                    theme::card_title(ui, &p, "This process", None);
                    theme::kv(
                        ui,
                        &p,
                        "Working set",
                        format!("{:.1} MB", self.metrics.0),
                        LABEL_W,
                    );
                    theme::kv(
                        ui,
                        &p,
                        "Private memory",
                        format!("{:.1} MB", self.metrics.1),
                        LABEL_W,
                    );
                    theme::kv(ui, &p, "CPU", format!("{:.2} %", self.cpu_percent), LABEL_W);
                    theme::kv(
                        ui,
                        &p,
                        "Started in",
                        self.startup_ms
                            .map(|m| format!("{m} ms"))
                            .unwrap_or_default(),
                        LABEL_W,
                    );
                    theme::kv(
                        ui,
                        &p,
                        "Uptime",
                        format_duration(self.started.elapsed().as_secs()),
                        LABEL_W,
                    );
                }
            });
        });
        theme::section(ui, &p, "Pointers", None);
        theme::card(ui, &p, |ui| {
            if self.pointers.is_empty() {
                ui.label(
                    RichText::new("No pointers yet. They appear once sharing starts.")
                        .color(p.muted),
                );
            }
            egui::Grid::new("pointers")
                .num_columns(5)
                .spacing([24.0, 8.0])
                .striped(false)
                .show(ui, |ui| {
                    if !self.pointers.is_empty() {
                        for h in [
                            "Person",
                            "Position",
                            "Buttons",
                            crate::platform_text::pointer_header(),
                            "Typing into",
                        ] {
                            ui.label(theme::muted(&p, h));
                        }
                        ui.end_row();
                    }
                    for ptr in &self.pointers {
                        ui.horizontal(|ui| {
                            if let Some(prof) = self.config.profile(&ptr.user_id) {
                                theme::dot(ui, user_color(prof), 4.0);
                            }
                            ui.label(self.person_name(&ptr.user_id));
                        });
                        ui.label(format!("{:.0}, {:.0}", ptr.x, ptr.y));
                        ui.label(if ptr.buttons == 0 {
                            "—".to_string()
                        } else {
                            format!("{:#06b}", ptr.buttons)
                        });
                        ui.label(if ptr.holds_system_pointer {
                            "Yes"
                        } else {
                            "No"
                        });
                        ui.add(
                            egui::Label::new(if ptr.target_title.is_empty() {
                                "—"
                            } else {
                                &ptr.target_title
                            })
                            .truncate(),
                        );
                        ui.end_row();
                    }
                });
        });
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if theme::button(ui, &p, Kind::Secondary, "Refresh devices", true).clicked() {
                self.host.refresh_devices();
            }
            if theme::button(ui, &p, Kind::Secondary, "Open data folder", true).clicked() {
                platform::open_folder(&data_dir());
            }
            if theme::button(ui, &p, Kind::Primary, "Export report…", true).clicked() {
                if let Some(path) = platform::file_dialog(
                    true,
                    "Export diagnostics report",
                    &[("Text", "*.txt")],
                    Some("KeyMate-diagnostics.txt"),
                ) {
                    match std::fs::write(&path, self.report()) {
                        Ok(()) => self.set_status(
                            format!(
                                "Report saved to {}. It never contains typed content.",
                                path.display()
                            ),
                            Tone::Success,
                        ),
                        Err(e) => {
                            self.set_status(format!("Could not save the report: {e}"), Tone::Danger)
                        }
                    }
                }
            }
        });
    }

    pub(crate) fn report(&self) -> String {
        let mut s = String::new();
        use std::fmt::Write;
        let _ = writeln!(s, "KeyMate {} diagnostics", env!("CARGO_PKG_VERSION"));
        let _ = writeln!(s, "Generated: {}", platform::now_rfc3339());
        let _ = writeln!(s, "Typed content and clipboard data are never included.\n");
        let _ = writeln!(s, "[State]\nSharing: {}\nMode: {}\nInput service: {}\nEmergency hotkey: {}\nRouter available: {}\nSafe mode: {}", self.host.sharing(), self.config.mode.label(), self.host.input_running(), self.host.hotkey_ready(), self.host.router_available(), self.safe);
        let _ = writeln!(s, "Config: {}", self.store.path().display());
        let _ = writeln!(
            s,
            "Watchdog: {}",
            match &self.watchdog {
                Ok(c) => format!("running (pid {})", c.id()),
                Err(e) => e.clone(),
            }
        );
        let _ = writeln!(s, "\n[People]");
        for p in &self.config.profiles {
            let _ = writeln!(
                s,
                "{} ({}): input {}, devices {}, region {}",
                p.name,
                p.id,
                p.allow_input,
                self.config.devices_of(&p.id).len(),
                p.workspace
                    .map(|w| logic::format_region(&w))
                    .unwrap_or_else(|| "none".into())
            );
        }
        let _ = writeln!(s, "\n[Devices]");
        for d in &self.devices {
            let _ = writeln!(
                s,
                "{} · {} · {} · {} · owner {}",
                d.name,
                d.kind.label(),
                d.connection,
                if d.connected {
                    "connected"
                } else {
                    "disconnected"
                },
                self.config.owner_of(&d.id).unwrap_or("none")
            );
        }
        let _ = writeln!(s, "\n[Monitors]");
        for m in &self.monitors {
            let _ = writeln!(
                s,
                "{} {}{}",
                m.id,
                logic::format_region(&m.bounds),
                if m.primary { " primary" } else { "" }
            );
        }
        let c = self.host.counters();
        let _ = writeln!(
            s,
            "\n[Input]\npackets {} batches {} keyboard {} pointer {} unattributed {} dropped {}",
            c[0], c[1], c[2], c[3], c[4], c[5]
        );
        if let Some(st) = &self.stats {
            let _ = writeln!(s, "\n[Router]");
            for (k, v) in &st.rows {
                let _ = writeln!(s, "{k}: {v}");
            }
        }
        if let Some(o) = self.host.overlay_stats() {
            let _ = writeln!(s, "\n[Overlays]\nframes {} sprites {} moves {} latency p50 {}us p95 {}us p99 {}us max {}us", o.frames, o.sprite_renders, o.moves, o.latency_p50_us, o.latency_p95_us, o.latency_p99_us, o.latency_max_us);
        }
        let _ = writeln!(s, "\n[Rules]");
        for r in &self.config.application_rules {
            let _ = writeln!(
                s,
                "{} owner {} level {}",
                r.executable,
                r.owner_id.as_deref().unwrap_or("none"),
                rule_level(r).label()
            );
        }
        s
    }

    // ---- Settings ---------------------------------------------------------------------------

    pub(crate) fn page_settings(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        grid2(ui, 2, |ui, i| {
            theme::card(ui, &p, |ui| {
                if i == 0 {
                    theme::card_title(ui, &p, "Appearance", None);
                    let opts: Vec<(Theme, String)> = Theme::ALL
                        .iter()
                        .map(|t| (*t, t.label().to_string()))
                        .collect();
                    theme::field_row(ui, &p, "Theme", 90.0, |ui| {
                        let mut t = Theme::of(&self.config);
                        if theme::combo(ui, "theme", 160.0, &mut t, &opts) {
                            self.config.theme = t.as_str().to_string();
                            self.changed();
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("System follows the {} light or dark setting. Pointer colours are checked for contrast against both.", crate::platform_text::os_name())).size(12.5).color(p.muted));
                } else {
                    theme::card_title(ui, &p, "Startup", None);
                    let mut on = platform::autostart_enabled();
                    if theme::switch(ui, &p, &mut on, crate::platform_text::autostart_label())
                        .changed()
                    {
                        match platform::set_autostart(on) {
                            Ok(()) => {
                                self.config.start_with_windows = on;
                                self.changed();
                            }
                            Err(e) => self
                                .set_status(format!("Could not change startup: {e}"), Tone::Danger),
                        }
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new("Starts quietly in safe mode: sharing stays off until someone starts it.").size(12.5).color(p.muted));
                }
            });
        });
        theme::section(ui, &p, "Shared desktop", None);
        theme::card(ui, &p, |ui| {
            let mut r = self.routing.clone();
            let items: [(&str, &mut bool); 5] = [
                (
                    "Independent pointers (each mouse moves its own pointer)",
                    &mut r.route_mouse,
                ),
                (
                    "Independent keyboards (each keyboard types where its person clicked)",
                    &mut r.route_keyboard,
                ),
                (
                    crate::platform_text::hide_pointer_label(),
                    &mut r.hide_system_cursor,
                ),
                (
                    "Allow clicks while someone else drags",
                    &mut r.background_clicks_during_drag,
                ),
                (
                    "Show a pointer for unassigned mice",
                    &mut r.show_unassigned_pointer,
                ),
            ];
            for (label, v) in items {
                theme::switch(ui, &p, v, label);
                ui.add_space(2.0);
            }
            ui.add_space(6.0);
            let mut lease = r.hover_lease_milliseconds as f64;
            if slider(
                ui,
                &p,
                "Hover hand-off delay",
                &mut lease,
                40.0..=1000.0,
                10.0,
                " ms",
            ) {
                r.hover_lease_milliseconds = lease as i32;
            }
            ui.label(RichText::new(format!("How long the {} pointer stays with the person who last moved, so hover menus and tooltips do not flicker between people.", crate::platform_text::os_name())).size(12.5).color(p.muted));
            if r != self.routing {
                self.routing = r;
                self.routing_changed();
            }
        });
        self.shortcuts_card(ui);
        theme::section(ui, &p, "Backup", None);
        theme::card(ui, &p, |ui| {
            ui.horizontal(|ui| {
                if theme::button(ui, &p, Kind::Secondary, "Export settings…", true).clicked() {
                    if let Some(path) = platform::file_dialog(true, "Export settings", &[("KeyMate settings", "*.json")], Some("KeyMate-settings.json")) {
                        match self.store.export(&self.config, &path) {
                            Ok(()) => self.set_status(format!("Settings exported to {}.", path.display()), Tone::Success),
                            Err(e) => self.set_status(format!("Export failed: {e}"), Tone::Danger),
                        }
                    }
                }
                if theme::button(ui, &p, Kind::Secondary, "Import settings…", !self.host.sharing()).on_disabled_hover_text("Stop sharing first").clicked() {
                    if let Some(path) = platform::file_dialog(false, "Import settings", &[("KeyMate settings", "*.json")], None) {
                        match self.store.import(&path) {
                            Ok(c) => {
                                self.config = c;
                                self.region_text.clear();
                                self.changed();
                                self.set_status("Settings imported.", Tone::Success);
                            }
                            Err(e) => self.set_status(format!("Import failed: {e}"), Tone::Danger),
                        }
                    }
                }
                if theme::button(ui, &p, Kind::Danger, "Restore defaults", !self.host.sharing()).clicked() && platform::confirm("Restore defaults", "Replace all people, device assignments, rules and settings with the defaults? A backup of the current file is kept.") {
                    self.config = KeyMateConfig::create_default();
                    self.routing = RoutingSettings::default();
                    self.region_text.clear();
                    self.changed();
                    self.routing_changed();
                    self.set_status("Defaults restored.", Tone::Muted);
                }
            });
        });
        theme::section(ui, &p, "Find my pointer", None);
        theme::card(ui, &p, |ui| {
            let mut on = self.routing.find_pointer_double_ctrl;
            if theme::switch(
                ui,
                &p,
                &mut on,
                "Tap Ctrl twice on your own keyboard to pulse your pointer",
            )
            .changed()
            {
                self.routing.find_pointer_double_ctrl = on;
                self.routing_changed();
            }
            ui.label(
                RichText::new(format!("Only the person who tapped sees their pointer pulse, with their name. Ctrl used in shortcuts or with a click never triggers it. \"Find my pointer\" can also be a personal shortcut, and the {} menu has \"Show everyone's pointer\".", crate::platform_text::tray_area()))
                    .size(12.5)
                    .color(p.muted),
            );
        });
        self.updates_card(ui);
        theme::section(ui, &p, "Privacy", None);
        theme::card(ui, &p, |ui| {
            ui.label(RichText::new(format!("Everything stays on {}: no account, telemetry, cloud service, input logs or clipboard history. Settings are stored {}. No administrator rights or drivers are needed.", crate::platform_text::computer(), if cfg!(target_os = "macos") { format!("in {}", crate::platform_text::data_dir_display()) } else { format!("in your Windows profile under {}", crate::platform_text::data_dir_display()) })).color(p.text));
            ui.add_space(10.0);
            let mut sdk = self.routing.sdk_enabled;
            if theme::switch(
                ui,
                &p,
                &mut sdk,
                "Allow KeyMate-aware apps to receive per-user input (local only)",
            )
            .changed()
            {
                self.routing.sdk_enabled = sdk;
                crate::sdk::set_enabled(sdk);
                self.routing_changed();
            }
            ui.label(
                RichText::new(self.host.sdk_status(self.routing.sdk_enabled))
                    .size(12.5)
                    .color(p.muted),
            );
        });
    }

    fn shortcuts_card(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        theme::section(ui, &p, "Personal shortcuts", Some(&format!("Each person's keyboard can trigger actions for that person only. {} is always the emergency stop.", crate::platform_text::emergency_combo())));
        let issues = logic::validate_shortcuts(&self.config.profiles);
        theme::card(ui, &p, |ui| {
            let actions: Vec<(usize, String)> = logic::SHORTCUT_ACTIONS
                .iter()
                .enumerate()
                .map(|(i, a)| (i, a.to_string()))
                .collect();
            for i in 0..self.config.profiles.len() {
                let prof = self.config.profiles[i].clone();
                if i > 0 {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                }
                ui.horizontal(|ui| {
                    theme::dot(ui, user_color(&prof), 5.0);
                    ui.label(theme::semibold(&prof.name, 14.0).color(p.text));
                });
                let mut drop_key = None;
                for (chord, action) in &prof.shortcuts {
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        ui.add_sized(
                            [150.0, 22.0],
                            egui::Label::new(RichText::new(chord).monospace().color(p.text)),
                        );
                        ui.label(RichText::new(action).color(p.text));
                        for is in issues.iter().filter(|x| {
                            x.user_id.as_deref() == Some(prof.id.as_str())
                                && Some(x.shortcut.as_str())
                                    == logic::Chord::parse(chord).map(|c| c.to_string()).as_deref()
                        }) {
                            let c = match is.severity {
                                Severity::Error => p.danger,
                                Severity::Warning => p.warning,
                                Severity::Info => p.muted,
                            };
                            ui.label(RichText::new(&is.message).size(12.0).color(c));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        theme::icon_text(icon::DELETE, 13.0).color(p.danger),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text("Remove shortcut")
                                .clicked()
                            {
                                drop_key = Some(chord.to_string());
                            }
                        });
                    });
                }
                if let Some(k) = drop_key {
                    self.config.profiles[i].shortcuts.remove(&k);
                    self.changed();
                }
                let (mut text, mut act) = self
                    .shortcut_draft
                    .get(&prof.id)
                    .cloned()
                    .unwrap_or_default();
                let mut idx = logic::SHORTCUT_ACTIONS
                    .iter()
                    .position(|a| *a == act)
                    .unwrap_or(0);
                let mut add = false;
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .hint_text(format!("e.g. {}", crate::platform_text::shortcut_example()))
                            .desired_width(150.0),
                    );
                    theme::combo(ui, ("sc-action", &prof.id), 200.0, &mut idx, &actions);
                    let parsed = logic::Chord::parse(&text);
                    add = theme::button(
                        ui,
                        &p,
                        Kind::Secondary,
                        "Add",
                        parsed
                            .as_ref()
                            .is_some_and(|c| *c != logic::Chord::emergency()),
                    )
                    .clicked();
                    if !text.trim().is_empty() && parsed.is_none() {
                        ui.label(
                            RichText::new(format!(
                                "Use modifiers plus one key, like {}.",
                                crate::platform_text::shortcut_example()
                            ))
                            .size(12.0)
                            .color(p.warning),
                        );
                    }
                });
                act = logic::SHORTCUT_ACTIONS[idx].to_string();
                if add {
                    if let Some(c) = logic::Chord::parse(&text) {
                        if self.config.profiles[i].shortcuts.len() < 64 {
                            self.config.profiles[i]
                                .shortcuts
                                .insert(c.to_string(), act.clone());
                            self.changed();
                        }
                    }
                    text.clear();
                }
                self.shortcut_draft.insert(prof.id.clone(), (text, act));
            }
        });
    }
}

fn validate_profile_edit(p: &UserProfile) -> bool {
    !p.name.trim().is_empty()
        && !p.initials.trim().is_empty()
        && logic::parse_hex(&p.color).is_some()
}

pub fn sandbox_config() -> String {
    "<Configuration>\r\n  <VGpu>Enable</VGpu>\r\n  <Networking>Default</Networking>\r\n  <MappedFolders>\r\n    <MappedFolder>\r\n      <HostFolder>%USERPROFILE%\\Downloads</HostFolder>\r\n      <ReadOnly>true</ReadOnly>\r\n    </MappedFolder>\r\n  </MappedFolders>\r\n  <ClipboardRedirection>Disable</ClipboardRedirection>\r\n  <PrinterRedirection>Disable</PrinterRedirection>\r\n</Configuration>\r\n".to_string()
}

pub fn format_duration(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min {} s", s / 60, s % 60),
        s => format!("{} h {} min", s / 3600, (s % 3600) / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_edit_validation() {
        let mut p = new_profile("a", "Ada", "AD", "#112233");
        assert!(validate_profile_edit(&p));
        p.name = "  ".into();
        assert!(!validate_profile_edit(&p));
        p.name = "Ada".into();
        p.color = "#12".into();
        assert!(!validate_profile_edit(&p));
    }

    #[test]
    fn durations_and_sandbox() {
        assert_eq!(format_duration(5), "5 s");
        assert_eq!(format_duration(125), "2 min 5 s");
        assert_eq!(format_duration(7260), "2 h 1 min");
        assert!(sandbox_config().contains("<ReadOnly>true</ReadOnly>"));
    }
}
