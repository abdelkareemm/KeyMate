//! Permission checks run on demand without triggering a TCC prompt until requested.
use eframe::egui;

pub fn panel(ui: &mut egui::Ui) {
    ui.heading("macOS permissions");
    for (permission, granted) in keymate_macos::permissions::all() {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{}: {}",
                permission.name(),
                if granted { "Allowed" } else { "Not allowed" }
            ));
            if !granted && ui.button("Request access").clicked() {
                permission.request();
            }
            if ui.button("Open System Settings").clicked() {
                permission.open_settings();
            }
        });
        ui.label(permission.reason());
    }
    ui.label("Keep your primary keyboard and pointer available. Secure Keyboard Entry pauses interception.");
    ui.separator();
}
