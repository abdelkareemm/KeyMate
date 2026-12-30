//! In-app updates: the dialog, the Settings card, the tray hint and the hand-over to the update helper.
//! The work itself lives in the `keymate-update` crate (docs/UPDATES.md); this file only draws and wires it.

use crate::app::App;
use crate::logic::Tone;
use crate::theme::{self, Kind};
use eframe::egui::{self, RichText};
use keymate_update::updater::State;

fn mib(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1_048_576.0)
}

fn build_text(build: u32) -> String {
    if build == 0 {
        "local build".to_string()
    } else {
        format!("build {build}")
    }
}

impl App {
    /// At start: report how the last update ended, and remove what it left behind.
    pub(crate) fn update_housekeeping(&mut self) {
        let dir = keymate_core::config::data_dir();
        if let Some(r) = keymate_update::apply::take_result(&dir) {
            if r.ok {
                self.set_status(
                    format!("KeyMate was updated to {}.", r.version),
                    Tone::Success,
                );
            } else {
                self.set_status(format!("The update could not be installed: {}. The previous version is still in place.", r.message), Tone::Danger);
            }
        }
        keymate_update::install::clean_staging(&dir, None);
        if let Ok(exe) = std::env::current_exe() {
            if let Some(d) = exe.parent() {
                keymate_update::swap::cleanup_old(d);
            }
        }
    }

    /// Tray menu text while an update is waiting.
    pub(crate) fn update_tray_label(&self) -> Option<String> {
        match self.updater.snapshot().state {
            State::Available(m) | State::Ready(m) => {
                Some(format!("Update available (build {})...", m.build))
            }
            _ => None,
        }
    }

    fn begin_install(&mut self, ctx: &egui::Context) {
        if self.host.sharing() {
            // Stops sharing and gives every device back before KeyMate closes.
            self.pause("");
        }
        match self.updater.install_ready() {
            Ok(()) => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => {
                self.update_requested = false;
                self.set_status(format!("Could not start the update: {e}"), Tone::Danger);
            }
        }
    }

    /// The update dialog. Call every frame.
    pub(crate) fn updates_ui(&mut self, ctx: &egui::Context) {
        let snap = self.updater.snapshot();
        // The tray hint follows the state.
        let seen = match &snap.state {
            State::Available(m) | State::Ready(m) => Some(m.build),
            _ => None,
        };
        if seen != self.update_tray_seen {
            self.update_tray_seen = seen;
            self.publish_tray();
        }
        if self.update_requested && matches!(snap.state, State::Ready(_)) {
            self.begin_install(ctx);
            return;
        }
        if self.update_requested {
            if let State::Error(e) = &snap.state {
                self.update_requested = false;
                self.set_status(format!("Update failed: {e}"), Tone::Danger);
            }
        }
        let show = snap.notify || self.update_review || self.update_requested;
        let (m, downloading) = match &snap.state {
            State::Available(m) | State::Ready(m) if show => (m.clone(), None),
            State::Downloading {
                done,
                total,
                manifest,
            } if show => (manifest.clone(), Some((*done, *total))),
            _ => return,
        };
        let p = self.p;
        let mut action = None;
        egui::Window::new(RichText::new("A new KeyMate is available").size(17.0).strong())
            .id(egui::Id::new("keymate-update"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .fixed_size(egui::vec2(480.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(p.surface).inner_margin(egui::Margin::same(22)))
            .show(ctx, |ui| {
                ui.label(RichText::new(format!("KeyMate {} ({})", m.version, build_text(m.build))).size(16.0).color(p.text));
                ui.label(theme::muted(&p, format!("You have {} ({}).", snap.current.version, build_text(snap.current.build))));
                if !m.notes.trim().is_empty() {
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        ui.label(RichText::new(m.notes.trim()).size(13.0).color(p.text));
                    });
                }
                ui.add_space(10.0);
                if let Some((done, total)) = downloading {
                    let f = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                    ui.add(egui::ProgressBar::new(f.clamp(0.0, 1.0)).text(format!("Downloading {} of {}", mib(done), mib(total))));
                    ui.add_space(10.0);
                    if theme::button(ui, &p, Kind::Secondary, "Cancel", true).clicked() {
                        action = Some(Act::Cancel);
                    }
                } else {
                    let sharing = self.host.sharing();
                    ui.label(theme::muted(&p, if sharing {
                        "KeyMate downloads and verifies the update, stops sharing (your keyboard and mouse go back to normal), installs it and starts again."
                    } else {
                        "KeyMate downloads and verifies the update, installs it and starts again. Your settings and permissions stay."
                    }));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if theme::button(ui, &p, Kind::Primary, "Install now", true).clicked() {
                            action = Some(Act::Install);
                        }
                        if theme::button(ui, &p, Kind::Secondary, "Later", true).clicked() {
                            action = Some(Act::Later);
                        }
                        if theme::button(ui, &p, Kind::Secondary, "Skip this version", true).clicked() {
                            action = Some(Act::Skip(m.build));
                        }
                    });
                }
            });
        match action {
            Some(Act::Install) => {
                self.update_requested = true;
                if matches!(snap.state, State::Ready(_)) {
                    self.begin_install(ctx);
                } else {
                    self.updater.download();
                }
            }
            Some(Act::Later) => {
                self.update_review = false;
                self.updater.dismiss();
            }
            Some(Act::Skip(b)) => {
                self.update_review = false;
                self.updater.skip_build(b);
            }
            Some(Act::Cancel) => {
                self.update_requested = false;
                self.update_review = false;
                self.updater.cancel_download();
            }
            None => {}
        }
        if downloading.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    /// Settings page card.
    pub(crate) fn updates_card(&mut self, ui: &mut egui::Ui) {
        let p = self.p;
        let snap = self.updater.snapshot();
        theme::section(ui, &p, "Updates", None);
        theme::card(ui, &p, |ui| {
            ui.label(
                RichText::new(format!(
                    "KeyMate {} ({})",
                    snap.current.version,
                    build_text(snap.current.build)
                ))
                .color(p.text),
            );
            let (text, tone) = match &snap.state {
                State::Idle => ("Not checked yet.".to_string(), p.muted),
                State::Checking => ("Checking for updates...".to_string(), p.muted),
                State::UpToDate => ("You have the latest version.".to_string(), p.muted),
                State::Available(m) => (format!("Build {} is available.", m.build), p.text),
                State::Downloading { done, total, .. } => (
                    format!("Downloading {} of {}", mib(*done), mib(*total)),
                    p.muted,
                ),
                State::Ready(_) => ("Downloaded and verified.".to_string(), p.text),
                State::Error(e) => (format!("Could not check: {e}"), p.danger),
            };
            ui.label(RichText::new(text).size(13.0).color(tone));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let busy = matches!(snap.state, State::Checking | State::Downloading { .. });
                if theme::button(ui, &p, Kind::Secondary, "Check for updates", !busy).clicked() {
                    self.updater.check_now();
                }
                if matches!(snap.state, State::Available(_) | State::Ready(_))
                    && theme::button(ui, &p, Kind::Primary, "Review update", true).clicked()
                {
                    self.update_review = true;
                }
            });
            ui.add_space(8.0);
            let mut auto = snap.prefs.auto_check;
            if theme::switch(ui, &p, &mut auto, "Check for updates automatically").changed() {
                self.updater.set_auto_check(auto);
            }
            if snap.prefs.skipped_build != 0 {
                ui.horizontal(|ui| {
                    ui.label(theme::muted(
                        &p,
                        format!("Build {} is skipped.", snap.prefs.skipped_build),
                    ));
                    if theme::button(ui, &p, Kind::Secondary, "Stop skipping", true).clicked() {
                        self.updater.clear_skip();
                    }
                });
            }
            ui.add_space(4.0);
            ui.label(RichText::new("Checks github.com about 30 seconds after start and every 6 hours. Nothing about you or this PC is sent, and an update is only installed when its signature and checksum verify. See docs/UPDATES.md.".replace("this PC", crate::platform_text::computer())).size(12.5).color(p.muted));
        });
    }
}

enum Act {
    Install,
    Later,
    Skip(u32),
    Cancel,
}
