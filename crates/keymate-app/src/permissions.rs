//! macOS privacy permissions: a live checklist with buttons that open the exact System Settings pane.
//! Checks never trigger a TCC prompt; only "Ask macOS" does.
use crate::theme::{self, icon, Kind, Palette};
use eframe::egui;
use keymate_macos::permissions::{self, Permission};

/// Logs the permission state for `-dev` whenever it changes.
pub fn log_changes() {
    if !crate::devlog::enabled() {
        return;
    }
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let now = permissions::all()
        .iter()
        .map(|(p, ok)| format!("{}={}", p.name(), if *ok { "allowed" } else { "MISSING" }))
        .collect::<Vec<_>>()
        .join(", ");
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != now {
        dev!("perm", "{now}");
        *last = now;
    }
}

/// The checklist. `compact` hides the rows that are already allowed (used on Overview).
pub fn panel(ui: &mut egui::Ui, p: &Palette, compact: bool) {
    log_changes();
    let all = permissions::all();
    let missing = all
        .iter()
        .any(|(perm, ok)| !ok && *perm != Permission::ScreenRecording);
    if compact && !missing {
        return;
    }
    theme::card(ui, p, |ui| {
        theme::card_title(ui, p, "macOS permissions", None);
        if missing {
            ui.label(
                egui::RichText::new(
                    "KeyMate cannot see or move anyone's pointer until these are allowed. \
                     Open the pane, switch KeyMate on, then come back here.",
                )
                .color(p.danger),
            );
        }
        ui.add_space(6.0);
        for (perm, granted) in all {
            if compact && granted {
                continue;
            }
            ui.horizontal_wrapped(|ui| {
                let (glyph, tone) = if granted {
                    (icon::CHECK, p.success)
                } else if perm == Permission::ScreenRecording {
                    (icon::INFO, p.muted)
                } else {
                    (icon::WARNING, p.danger)
                };
                ui.label(theme::icon_text(glyph, 14.0).color(tone));
                ui.label(egui::RichText::new(perm.name()).strong());
                ui.label(theme::muted(
                    p,
                    if granted {
                        "Allowed".to_string()
                    } else if perm == Permission::ScreenRecording {
                        "Not allowed (optional: needed to show this screen to remote people)"
                            .to_string()
                    } else {
                        "Not allowed".to_string()
                    },
                ));
            });
            ui.label(theme::muted(p, perm.reason()));
            if !granted {
                ui.horizontal_wrapped(|ui| {
                    if theme::button(ui, p, Kind::Primary, "Open System Settings", true).clicked() {
                        dev!("perm", "open System Settings for {}", perm.name());
                        perm.open_settings();
                    }
                    if theme::button(ui, p, Kind::Secondary, "Ask macOS", true).clicked() {
                        dev!("perm", "request {}", perm.name());
                        perm.request();
                    }
                });
            }
            ui.add_space(6.0);
        }
        if missing {
            ui.label(theme::muted(
                p,
                "Already switched on but still shown as missing? Each new KeyMate download counts as a new app to \
                 macOS: select KeyMate in that list, remove it with the minus button, add it again (or switch it \
                 off and on), then quit and reopen KeyMate.",
            ));
        }
        ui.label(theme::muted(
            p,
            "Keep your own keyboard and pointer for yourself. Secure Keyboard Entry (password fields) pauses sharing.",
        ));
    });
    ui.add_space(12.0);
}
