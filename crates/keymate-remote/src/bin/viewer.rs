//! Optional standalone entry point; the same viewer is available in KeyMate → Remote Desktop.
#![cfg_attr(not(test), windows_subsystem = "windows")]
fn main() -> eframe::Result<()> {
    keymate_remote::viewer::run_standalone()
}
