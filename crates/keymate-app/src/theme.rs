//! Visual design: palette (matching the WPF app), typography (Segoe UI on Windows, SF on macOS,
//! a bundled icon font, egui defaults as fallback) and reusable widgets (cards, buttons, switches, pills).

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, Response, RichText, Sense, Stroke, Ui,
    Vec2,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub background: Color32,
    pub rail: Color32,
    pub surface: Color32,
    pub surface_alt: Color32,
    pub hover: Color32,
    pub stroke: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub on_accent: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const LIGHT: Palette = Palette {
    dark: false,
    background: hex(0xF3F4F7),
    rail: hex(0xEBEDF1),
    surface: hex(0xFFFFFF),
    surface_alt: hex(0xF7F8FA),
    hover: hex(0xE3E6EC),
    stroke: hex(0xDFE2E8),
    text: hex(0x1A1C21),
    muted: hex(0x596070),
    accent: hex(0x2459D3),
    accent_hover: hex(0x1C4BB8),
    on_accent: hex(0xFFFFFF),
    success: hex(0x18794E),
    warning: hex(0x9A5B0B),
    danger: hex(0xC02940),
};

pub const DARK: Palette = Palette {
    dark: true,
    background: hex(0x1B1C20),
    rail: hex(0x202126),
    surface: hex(0x2A2B31),
    surface_alt: hex(0x24252A),
    hover: hex(0x34363D),
    stroke: hex(0x3A3C44),
    text: hex(0xF1F2F5),
    muted: hex(0xA6AAB5),
    accent: hex(0x7EA6FF),
    accent_hover: hex(0x9BBAFF),
    on_accent: hex(0x0E1424),
    success: hex(0x4CC38A),
    warning: hex(0xE7AC52),
    danger: hex(0xFF8394),
};

impl Palette {
    pub fn tone(&self, t: crate::logic::Tone) -> Color32 {
        use crate::logic::Tone::*;
        match t {
            Muted => self.muted,
            Success => self.success,
            Warning => self.warning,
            Danger => self.danger,
        }
    }
}

pub fn color_from_hex(s: &str) -> Color32 {
    crate::logic::parse_hex(s)
        .map(|(r, g, b)| Color32::from_rgb(r, g, b))
        .unwrap_or(Color32::GRAY)
}

pub const SEMIBOLD: &str = "semibold";
pub const ICONS: &str = "icons";

/// Icon code points. They keep the Segoe Fluent Icons numbering, but the glyphs come from the bundled
/// `assets/keymate-icons.ttf` (a Lucide subset, ISC licence; rebuild with `assets/make-icons.py`) so the
/// icons are identical on Windows and macOS, where no Segoe icon font exists.
pub mod icon {
    pub const HOME: &str = "\u{E80F}";
    pub const PEOPLE: &str = "\u{E716}";
    pub const KEYBOARD: &str = "\u{E765}";
    pub const MOUSE: &str = "\u{E962}";
    pub const MONITOR: &str = "\u{E7F4}";
    pub const APPS: &str = "\u{E71D}";
    pub const PEN: &str = "\u{EDC6}";
    pub const PULSE: &str = "\u{E9D9}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const CHECK: &str = "\u{E73E}";
    pub const WARNING: &str = "\u{E7BA}";
    pub const INFO: &str = "\u{E946}";
    pub const SEARCH: &str = "\u{E721}";
    pub const DELETE: &str = "\u{E74D}";
    pub const SHIELD: &str = "\u{EA18}";
    pub const TOUCH: &str = "\u{E815}";
    pub const OTHER: &str = "\u{E7F8}";
}

/// Subset of Lucide (ISC, `assets/LICENSE-lucide.txt`) mapped to the [`icon`] code points.
pub const ICON_FONT: &[u8] = include_bytes!("../assets/keymate-icons.ttf");

/// Index of the face in a TrueType/OpenType collection (`.ttc`) whose subfamily name is `subfamily`
/// (name ID 17, else 2; Windows UTF-16 or Mac Roman records).
fn collection_face(b: &[u8], subfamily: &str) -> Option<u32> {
    let u16_at = |o: usize| Some(u16::from_be_bytes(b.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?));
    if b.get(0..4)? != b"ttcf" {
        return None;
    }
    let count = u32_at(8)?.min(256);
    for face in 0..count {
        let dir = u32_at(12 + 4 * face as usize)? as usize;
        let tables = u16_at(dir + 4)? as usize;
        let Some(name) = (0..tables).find_map(|t| {
            let rec = dir + 12 + 16 * t;
            (b.get(rec..rec + 4)? == b"name").then(|| u32_at(rec + 8))?
        }) else {
            continue;
        };
        let name = name as usize;
        let (n, strings) = (
            u16_at(name + 2)? as usize,
            name + u16_at(name + 4)? as usize,
        );
        let mut found: [Option<String>; 2] = [None, None];
        for r in 0..n.min(1024) {
            let rec = name + 6 + 12 * r;
            let (platform, id) = (u16_at(rec)?, u16_at(rec + 6)?);
            let slot = match id {
                17 => 0,
                2 => 1,
                _ => continue,
            };
            let (len, off) = (u16_at(rec + 8)? as usize, u16_at(rec + 10)? as usize);
            let raw = b.get(strings + off..strings + off + len)?;
            let text = match platform {
                0 | 3 => String::from_utf16_lossy(
                    &raw.chunks_exact(2)
                        .map(|c| u16::from_be_bytes([c[0], c[1]]))
                        .collect::<Vec<_>>(),
                ),
                1 => raw.iter().map(|&c| c as char).collect(),
                _ => continue,
            };
            found[slot].get_or_insert(text);
        }
        if found
            .iter()
            .flatten()
            .next()
            .is_some_and(|f| f == subfamily)
        {
            return Some(face);
        }
    }
    None
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let load = |name: &str| std::fs::read(crate::platform::font_path(name)).ok();
    let mut add = |key: &str, files: &[&str], family: FontFamily, front: bool| {
        if let Some(bytes) = files.iter().find_map(|f| load(f)) {
            fonts.font_data.insert(
                key.into(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            let list = fonts.families.entry(family).or_default();
            if front {
                list.insert(0, key.into());
            } else {
                list.push(key.into());
            }
            true
        } else {
            false
        }
    };
    let regular = add("segoe", &["segoeui.ttf"], FontFamily::Proportional, true);
    let semibold = add(
        "segoe-sb",
        &["seguisb.ttf", "segoeuib.ttf"],
        FontFamily::Name(SEMIBOLD.into()),
        true,
    );
    add(
        "symbols",
        &["seguisym.ttf"],
        FontFamily::Proportional,
        false,
    );
    add(
        "mono",
        &["CascadiaMono.ttf", "consola.ttf"],
        FontFamily::Monospace,
        true,
    );
    // San Francisco ships only as a variable font, which egui draws at its default (regular) weight, so
    // headings lost their weight on macOS. Take a real Medium face from Helvetica Neue for the semibold family.
    if cfg!(target_os = "macos") {
        let path = "/System/Library/Fonts/HelveticaNeue.ttc";
        if let Some((bytes, index)) = std::fs::read(path)
            .ok()
            .and_then(|b| collection_face(&b, "Medium").map(|i| (b, i)))
        {
            let mut data = egui::FontData::from_owned(bytes);
            data.index = index;
            fonts
                .font_data
                .insert("mac-medium".into(), std::sync::Arc::new(data));
            fonts
                .families
                .entry(FontFamily::Name(SEMIBOLD.into()))
                .or_default()
                .insert(0, "mac-medium".into());
        }
    }
    // Bundled icon font first: macOS has no Segoe icon font, so every icon rendered as a box there.
    fonts.font_data.insert(
        "keymate-icons".into(),
        std::sync::Arc::new(egui::FontData::from_static(ICON_FONT)),
    );
    fonts
        .families
        .entry(FontFamily::Name(ICONS.into()))
        .or_default()
        .insert(0, "keymate-icons".into());
    // Every named family needs a fallback chain.
    let base = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for fam in [SEMIBOLD, ICONS] {
        let list = fonts
            .families
            .entry(FontFamily::Name(fam.into()))
            .or_default();
        for f in &base {
            if !list.contains(f) {
                list.push(f.clone());
            }
        }
    }
    let _ = (regular, semibold);
    ctx.set_fonts(fonts);
}

pub fn apply(ctx: &egui::Context, p: &Palette) {
    let mut v = if p.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = p.background;
    v.window_fill = p.surface;
    v.extreme_bg_color = if p.dark { hex(0x1F2025) } else { hex(0xFFFFFF) };
    v.faint_bg_color = p.surface_alt;
    v.code_bg_color = p.surface_alt;
    v.override_text_color = None;
    v.weak_text_color = Some(p.muted);
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.window_stroke = Stroke::new(1.0, p.stroke);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 110 } else { 40 }),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 100 } else { 30 }),
    };
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.striped = false;
    let r = CornerRadius::same(6);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.surface;
    w.noninteractive.weak_bg_fill = p.surface;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.stroke);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = r;
    w.inactive.bg_fill = if p.dark { hex(0x33353C) } else { hex(0xE4E7ED) };
    w.inactive.weak_bg_fill = p.surface_alt;
    w.inactive.bg_stroke = Stroke::new(1.0, p.stroke);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.inactive.corner_radius = r;
    w.inactive.expansion = 0.0;
    w.hovered.bg_fill = p.hover;
    w.hovered.weak_bg_fill = p.hover;
    w.hovered.bg_stroke = Stroke::new(1.0, if p.dark { hex(0x4A4D57) } else { hex(0xC9CED8) });
    w.hovered.fg_stroke = Stroke::new(1.5, p.text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;
    w.active.bg_fill = p.accent;
    w.active.weak_bg_fill = p.hover;
    w.active.bg_stroke = Stroke::new(1.0, p.accent);
    w.active.fg_stroke = Stroke::new(1.5, p.text);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;
    w.open = w.hovered;
    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        use egui::TextStyle::*;
        s.text_styles = [
            (Small, FontId::proportional(12.0)),
            (Body, FontId::proportional(14.0)),
            (Button, FontId::proportional(14.0)),
            (Monospace, FontId::monospace(13.0)),
            (
                Heading,
                FontId::new(26.0, FontFamily::Name(SEMIBOLD.into())),
            ),
        ]
        .into();
        s.spacing.item_spacing = Vec2::new(10.0, 8.0);
        s.spacing.button_padding = Vec2::new(14.0, 6.0);
        s.spacing.interact_size = Vec2::new(40.0, 32.0);
        s.spacing.combo_height = 320.0;
        s.spacing.slider_width = 220.0;
        s.spacing.slider_rail_height = 4.0;
        s.spacing.text_edit_width = 260.0;
        s.spacing.window_margin = Margin::same(16);
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.icon_width = 18.0;
        s.spacing.icon_spacing = 8.0;
        s.spacing.scroll = egui::style::ScrollStyle {
            bar_width: 8.0,
            floating: true,
            ..egui::style::ScrollStyle::floating()
        };
        s.interaction.selectable_labels = false;
        s.animation_time = 0.12;
    });
}

// ---- text helpers -------------------------------------------------------------------------------

pub fn semibold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text)
        .family(FontFamily::Name(SEMIBOLD.into()))
        .size(size)
}

pub fn icon_text(glyph: &str, size: f32) -> RichText {
    RichText::new(glyph)
        .family(FontFamily::Name(ICONS.into()))
        .size(size)
}

pub fn muted(p: &Palette, text: impl Into<String>) -> RichText {
    RichText::new(text).color(p.muted)
}

// ---- containers ---------------------------------------------------------------------------------

pub fn card<R>(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    card_with(ui, p, None, add)
}

/// Card with an optional coloured left edge (people's colours).
pub fn card_with<R>(
    ui: &mut Ui,
    p: &Palette,
    edge: Option<Color32>,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let frame = egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.stroke))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin {
            left: 22,
            right: 22,
            top: 18,
            bottom: 18,
        });
    let resp = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    });
    if let Some(c) = edge {
        let r = resp.response.rect;
        let bar = egui::Rect::from_min_max(
            r.left_top() + Vec2::new(0.5, 10.0),
            egui::pos2(r.left() + 3.5, r.bottom() - 10.0),
        );
        ui.painter().rect_filled(bar, CornerRadius::same(2), c);
    }
    resp.inner
}

pub fn section(ui: &mut Ui, p: &Palette, title: &str, subtitle: Option<&str>) {
    ui.add_space(18.0);
    ui.label(semibold(title, 18.0).color(p.text));
    if let Some(s) = subtitle {
        ui.add_space(2.0);
        ui.label(muted(p, s));
    }
    ui.add_space(8.0);
}

pub fn card_title(ui: &mut Ui, p: &Palette, title: &str, subtitle: Option<&str>) {
    ui.label(semibold(title, 16.0).color(p.text));
    if let Some(s) = subtitle {
        ui.add_space(1.0);
        ui.label(muted(p, s));
    }
    ui.add_space(8.0);
}

/// Label/value rows aligned on a fixed label column.
pub fn field_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    label_width: f32,
    add: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(label_width, 22.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(label_width);
                ui.label(muted(p, label));
            },
        );
        add(ui);
    });
}

pub fn kv(ui: &mut Ui, p: &Palette, label: &str, value: impl Into<String>, label_width: f32) {
    let value = value.into();
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 22.0;
        ui.spacing_mut().item_spacing.y = 6.0;
        field_row(ui, p, label, label_width, |ui| {
            // Wrap long values (macOS pointer advice, long window titles) inside the card instead of
            // running past its edge.
            ui.add(egui::Label::new(RichText::new(value).color(p.text)).wrap());
        });
    });
}

// ---- buttons ------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Danger,
    Link,
}

pub fn button(ui: &mut Ui, p: &Palette, kind: Kind, text: &str, enabled: bool) -> Response {
    let (fill, fg, stroke) = match kind {
        Kind::Primary => (p.accent, p.on_accent, Stroke::NONE),
        Kind::Secondary => (p.surface_alt, p.text, Stroke::new(1.0, p.stroke)),
        Kind::Danger => (
            Color32::TRANSPARENT,
            p.danger,
            Stroke::new(1.0, p.danger.gamma_multiply(0.7)),
        ),
        Kind::Link => (Color32::TRANSPARENT, p.accent, Stroke::NONE),
    };
    let text_rt = if kind == Kind::Primary {
        semibold(text, 14.0).color(fg)
    } else {
        RichText::new(text).color(fg).size(14.0)
    };
    let mut b = egui::Button::new(text_rt)
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(0.0, 34.0));
    if kind == Kind::Link {
        b = b.frame(false);
    }
    let r = ui.add_enabled(enabled, b);
    let r = if enabled {
        r.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        r
    };
    if enabled && r.hovered() && kind == Kind::Primary {
        ui.painter()
            .rect_filled(r.rect, CornerRadius::same(6), p.accent_hover);
        ui.painter().text(
            r.rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            FontId::new(14.0, FontFamily::Name(SEMIBOLD.into())),
            fg,
        );
    }
    if enabled && r.hovered() && kind == Kind::Link {
        let y = r.rect.center().y + 9.0;
        let galley_w = ui.fonts_mut(|f| {
            f.layout_no_wrap(text.to_string(), FontId::proportional(14.0), fg)
                .size()
                .x
        });
        let x0 = r.rect.center().x - galley_w / 2.0;
        ui.painter().line_segment(
            [egui::pos2(x0, y), egui::pos2(x0 + galley_w, y)],
            Stroke::new(1.0, p.accent),
        );
    }
    r
}

/// iOS/Fluent-style switch with a label on the left; whole row is clickable.
pub fn switch(ui: &mut Ui, p: &Palette, on: &mut bool, label: &str) -> Response {
    let text_w = ui.fonts_mut(|f| {
        f.layout_no_wrap(label.to_string(), FontId::proportional(14.0), p.text)
            .size()
            .x
    });
    // One column width for every switch in a card so the toggles line up; long labels widen it.
    let width = ui.available_width().min((text_w + 72.0).max(560.0));
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *on, label)
    });
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(resp.id, *on);
        let painter = ui.painter();
        painter.text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            label,
            FontId::proportional(14.0),
            if ui.is_enabled() { p.text } else { p.muted },
        );
        let sw = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 22.0, rect.center().y),
            Vec2::new(40.0, 20.0),
        );
        let off_fill = Color32::TRANSPARENT;
        let fill = lerp_color(off_fill, p.accent, t);
        let stroke = if *on {
            Stroke::NONE
        } else {
            Stroke::new(1.0, if resp.hovered() { p.text } else { p.muted })
        };
        painter.rect(
            sw,
            CornerRadius::same(10),
            fill,
            stroke,
            egui::StrokeKind::Inside,
        );
        let knob_x = egui::lerp(sw.left() + 10.0..=sw.right() - 10.0, t);
        let knob_r = if resp.hovered() { 6.5 } else { 6.0 };
        painter.circle_filled(
            egui::pos2(knob_x, sw.center().y),
            knob_r,
            lerp_color(p.muted, p.on_accent, t),
        );
        if resp.has_focus() {
            painter.rect_stroke(
                sw.expand(3.0),
                CornerRadius::same(12),
                Stroke::new(2.0, p.accent),
                egui::StrokeKind::Outside,
            );
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

pub fn pill(ui: &mut Ui, p: &Palette, text: &str, tone: Color32) -> Response {
    let font = FontId::proportional(13.0);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, p.text));
    let size = Vec2::new(galley.size().x + 38.0, 30.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(15),
        p.surface,
        Stroke::new(1.0, p.stroke),
        egui::StrokeKind::Inside,
    );
    painter.circle_filled(egui::pos2(rect.left() + 16.0, rect.center().y), 4.5, tone);
    painter.galley(
        egui::pos2(rect.left() + 28.0, rect.center().y - galley.size().y / 2.0),
        galley,
        p.text,
    );
    resp
}

pub fn dot(ui: &mut Ui, color: Color32, radius: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(radius * 2.0 + 4.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), radius, color);
}

/// Check / warning line used in readiness lists.
pub fn check_line(ui: &mut Ui, p: &Palette, ok: bool, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            icon_text(if ok { icon::CHECK } else { icon::WARNING }, 13.0).color(if ok {
                p.success
            } else {
                p.warning
            }),
        );
        ui.add(egui::Label::new(RichText::new(text).color(p.muted).size(13.5)).wrap());
    });
}

/// Inline banner (info / warning / danger).
pub fn banner(ui: &mut Ui, p: &Palette, tone: Color32, glyph: &str, text: &str) {
    egui::Frame::new()
        .fill(tone.gamma_multiply(if p.dark { 0.14 } else { 0.10 }))
        .stroke(Stroke::new(1.0, tone.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(icon_text(glyph, 15.0).color(tone));
                ui.label(RichText::new(text).color(p.text));
            });
        });
}

/// Fixed-width combo box with consistent styling.
pub fn combo<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    width: f32,
    current: &mut T,
    options: &[(T, String)],
) -> bool {
    let mut changed = false;
    let label = options
        .iter()
        .find(|(v, _)| v == current)
        .map(|(_, l)| l.clone())
        .unwrap_or_default();
    // Cap the box at `width` so a long selection (a long name) is elided instead of widening the row.
    let h = ui.spacing().interact_size.y;
    ui.allocate_ui_with_layout(
        Vec2::new(width + ui.spacing().icon_width + 16.0, h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            egui::ComboBox::from_id_salt(id)
                .width(width)
                .height(360.0)
                .truncate()
                .selected_text(label)
                .show_ui(ui, |ui| {
                    for (v, l) in options {
                        if ui.selectable_label(v == current, l).clicked() && v != current {
                            *current = *v;
                            changed = true;
                        }
                    }
                });
        },
    );
    changed
}

pub fn color_swatch(
    ui: &mut Ui,
    p: &Palette,
    color: Color32,
    selected: bool,
    tip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    let painter = ui.painter();
    painter.circle_filled(rect.center(), 11.0, color);
    if selected {
        painter.circle_stroke(rect.center(), 13.5, Stroke::new(2.0, p.text));
    } else if resp.hovered() {
        painter.circle_stroke(rect.center(), 13.5, Stroke::new(1.5, p.muted));
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, tip)
    });
    resp.on_hover_text(tip)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[cfg(test)]
mod tests {
    #[test]
    fn collection_face_finds_named_faces() {
        assert_eq!(super::collection_face(b"not a collection", "Regular"), None);
        // Nirmala.ttc ships with Windows and holds Regular, Bold and other faces.
        if let Ok(b) = std::fs::read(r"C:\Windows\Fonts\Nirmala.ttc") {
            let bold = super::collection_face(&b, "Bold").expect("bold face");
            let regular = super::collection_face(&b, "Regular").expect("regular face");
            assert_ne!(bold, regular);
        }
    }
}
