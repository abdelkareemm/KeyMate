//! Dashboard preset actions and display names (pure logic from `KeyMate.App/Features.cs`).
//! Geometry lives in [`crate::layouts`]; this module applies it to a configuration.
use crate::error::Result;
use crate::layouts::{self, MonitorInfo};
use crate::model::{ClipboardMode, ConflictPolicy, KeyMateConfig, WorkspacePreset};

/// Presets offered in the dashboard (all except `Custom`).
pub const PRESETS: [WorkspacePreset; 6] = [
    WorkspacePreset::Shared,
    WorkspacePreset::SideBySide,
    WorkspacePreset::TopBottom,
    WorkspacePreset::OnePerMonitor,
    WorkspacePreset::SharedPrimary,
    WorkspacePreset::PresenterAudience,
];

pub fn preset_name(p: WorkspacePreset) -> &'static str {
    match p {
        WorkspacePreset::Shared => "Whole desktop",
        WorkspacePreset::SideBySide => "Side by side",
        WorkspacePreset::TopBottom => "Top and bottom",
        WorkspacePreset::OnePerMonitor => "One monitor each",
        WorkspacePreset::SharedPrimary => "Everyone on the main display",
        WorkspacePreset::PresenterAudience => "Presenter and audience",
        WorkspacePreset::Custom => "Custom",
    }
}

pub fn conflict_policy_name(p: ConflictPolicy) -> &'static str {
    match p {
        ConflictPolicy::FirstInteraction => "First interaction gets temporary control",
        ConflictPolicy::OwnerPriority => "Owner has priority",
        ConflictPolicy::ExplicitHandoff => "Explicit hand-off (request control)",
        ConflictPolicy::Shared => "Shared (compatible apps)",
    }
}

pub fn clipboard_mode_name(m: ClipboardMode) -> &'static str {
    match m {
        ClipboardMode::SharedSystem => "Shared Windows clipboard",
        ClipboardMode::PerUserLogical => "Per-person KeyMate clipboard",
        ClipboardMode::ExplicitCommands => "Explicit KeyMate copy/paste commands",
        ClipboardMode::Disabled => "Disabled",
    }
}

/// Builds `preset` for every profile, writes it into the profiles, stores it as the active saved layout (replacing a
/// layout of the same name) and returns the status line. `Shared` clears every workspace. `None` when there are no
/// monitors or users. The caller saves the configuration.
pub fn apply_preset(
    config: &mut KeyMateConfig,
    preset: WorkspacePreset,
    restrict: bool,
    monitors: &[MonitorInfo],
) -> Result<Option<String>> {
    let users: Vec<String> = config.profiles.iter().map(|p| p.id.clone()).collect();
    if monitors.is_empty() || users.is_empty() {
        return Ok(None);
    }
    let refs: Vec<&str> = users.iter().map(String::as_str).collect();
    let layout = layouts::build(preset, &refs, monitors, restrict, None)?;
    layouts::apply(config, &layout);
    if preset == WorkspacePreset::Shared {
        for p in &mut config.profiles {
            p.workspace = None;
            p.monitor_id = None;
            p.restrict_to_workspace = false;
        }
    }
    config.saved_layouts.retain(|l| l.name != layout.name);
    config.active_layout = Some(layout.name.clone());
    config.saved_layouts.push(layout);
    Ok(Some(format!(
        "Layout \"{}\" applied{}",
        preset_name(preset),
        if restrict {
            "; pointers stay inside their regions"
        } else {
            ""
        }
    )))
}

/// Outcome of [`reconcile_active_layout`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileOutcome {
    /// No active layout, it does not exist, or there are no monitors.
    Nothing,
    /// Applied; every monitor was present.
    Applied,
    /// Applied, but some regions moved to the primary display (status text included).
    Fallback(String),
}

/// Display change: maps the active saved layout onto the connected monitors and writes it into the profiles.
/// The caller saves the configuration. Errors carry the C# status text prefix
/// `Saved layout could not be mapped to the current displays: `.
pub fn reconcile_active_layout(
    config: &mut KeyMateConfig,
    monitors: &[MonitorInfo],
) -> Result<ReconcileOutcome> {
    let Some(name) = config.active_layout.clone() else {
        return Ok(ReconcileOutcome::Nothing);
    };
    let Some(saved) = config
        .saved_layouts
        .iter()
        .find(|l| l.name == name)
        .cloned()
    else {
        return Ok(ReconcileOutcome::Nothing);
    };
    if monitors.is_empty() {
        return Ok(ReconcileOutcome::Nothing);
    }
    let current = layouts::reconcile(&saved, monitors)?;
    layouts::apply(config, &current);
    if current.assignments.iter().any(|a| a.fallback) {
        Ok(ReconcileOutcome::Fallback(format!("A display used by the \"{name}\" layout is gone; those regions moved to the main display until it returns.")))
    } else {
        Ok(ReconcileOutcome::Applied)
    }
}
