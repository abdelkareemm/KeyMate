//! Workspace geometry: even splits (`WorkspaceLayouts`) and layout presets (`WorkspacePresets`).
use crate::error::{Error, Result};
use crate::model::{KeyMateConfig, RectD, SavedLayout, WorkspaceAssignment, WorkspacePreset};

/// A connected monitor.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub id: String,
    pub bounds: RectD,
    pub primary: bool,
}

impl MonitorInfo {
    pub fn new(id: impl Into<String>, bounds: RectD, primary: bool) -> Self {
        MonitorInfo {
            id: id.into(),
            bounds,
            primary,
        }
    }
}

/// Splits `screen` into `users` columns without losing or overlapping pixels (`floor(len*i/n)` boundaries).
pub fn vertical_split(screen: RectD, users: usize) -> Result<Vec<RectD>> {
    split(screen, users, false)
}

/// Splits `screen` into `users` rows.
pub fn horizontal_split(screen: RectD, users: usize) -> Result<Vec<RectD>> {
    split(screen, users, true)
}

fn split(screen: RectD, users: usize, horizontal: bool) -> Result<Vec<RectD>> {
    let length = if horizontal {
        screen.height
    } else {
        screen.width
    };
    if !screen.is_valid() || !(1..=128).contains(&users) || length < users as f64 {
        return Err(Error::argument(
            "Specified argument was out of the range of valid values. (Parameter 'users')",
        ));
    }
    let n = users as f64;
    Ok((0..users)
        .map(|i| {
            let start = (length * i as f64 / n).floor();
            let end = (length * (i + 1) as f64 / n).floor();
            if horizontal {
                RectD::new(screen.x, screen.y + start, screen.width, end - start)
            } else {
                RectD::new(screen.x + start, screen.y, end - start, screen.height)
            }
        })
        .collect())
}

/// Primary first, then by X, Y and id (ordinal).
pub fn ordered(monitors: &[MonitorInfo]) -> Vec<MonitorInfo> {
    let mut v = monitors.to_vec();
    v.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then(a.bounds.x.total_cmp(&b.bounds.x))
            .then(a.bounds.y.total_cmp(&b.bounds.y))
            .then_with(|| a.id.cmp(&b.id))
    });
    v
}

/// Bounding box of all monitors.
pub fn virtual_bounds(monitors: &[MonitorInfo]) -> Result<RectD> {
    if monitors.is_empty() {
        return Err(Error::argument(
            "At least one monitor is required. (Parameter 'monitors')",
        ));
    }
    let left = monitors
        .iter()
        .map(|m| m.bounds.x)
        .fold(f64::INFINITY, f64::min);
    let top = monitors
        .iter()
        .map(|m| m.bounds.y)
        .fold(f64::INFINITY, f64::min);
    let right = monitors
        .iter()
        .map(|m| m.bounds.right())
        .fold(f64::NEG_INFINITY, f64::max);
    let bottom = monitors
        .iter()
        .map(|m| m.bounds.bottom())
        .fold(f64::NEG_INFINITY, f64::max);
    Ok(RectD::new(left, top, right - left, bottom - top))
}

/// Builds a preset layout. Regions are "home areas"; restriction stays opt-in.
pub fn build(
    preset: WorkspacePreset,
    user_ids: &[&str],
    monitors: &[MonitorInfo],
    restrict: bool,
    name: Option<&str>,
) -> Result<SavedLayout> {
    if user_ids.is_empty() {
        return Err(Error::argument(
            "At least one user is required. (Parameter 'userIds')",
        ));
    }
    if preset == WorkspacePreset::Custom {
        return Err(Error::argument(
            "Custom layouts are saved from explicit assignments. (Parameter 'preset')",
        ));
    }
    let ordered = ordered(monitors);
    if ordered.iter().any(|m| !m.bounds.is_valid()) {
        return Err(Error::argument(
            "Invalid monitor bounds. (Parameter 'monitors')",
        ));
    }
    let all = virtual_bounds(&ordered)?;
    let primary = &ordered[0];
    let mut layout = SavedLayout {
        name: name
            .map(str::to_string)
            .unwrap_or_else(|| preset.as_str().to_string()),
        preset,
        assignments: Vec::new(),
    };
    let mut add = |user: &str, monitor: Option<&MonitorInfo>, region: RectD, restricted: bool| {
        layout.assignments.push(WorkspaceAssignment {
            user_id: user.to_string(),
            monitor_id: monitor.map(|m| m.id.clone()),
            monitor_bounds: monitor.map(|m| m.bounds),
            region,
            restricted,
            fallback: false,
        })
    };
    match preset {
        WorkspacePreset::Shared => user_ids.iter().for_each(|u| add(u, None, all, false)),
        WorkspacePreset::SharedPrimary => user_ids
            .iter()
            .for_each(|u| add(u, Some(primary), primary.bounds, restrict)),
        WorkspacePreset::SideBySide | WorkspacePreset::TopBottom => {
            let parts = if preset == WorkspacePreset::SideBySide {
                vertical_split(primary.bounds, user_ids.len())?
            } else {
                horizontal_split(primary.bounds, user_ids.len())?
            };
            for (u, r) in user_ids.iter().zip(parts) {
                add(u, Some(primary), r, restrict);
            }
        }
        WorkspacePreset::OnePerMonitor => {
            // Users beyond the monitor count share monitors side by side.
            for (m, monitor) in ordered.iter().enumerate() {
                let group: Vec<usize> = (0..user_ids.len())
                    .filter(|i| i % ordered.len() == m)
                    .collect();
                if group.is_empty() {
                    continue;
                }
                let parts = vertical_split(monitor.bounds, group.len())?;
                for (g, r) in group.iter().zip(parts) {
                    add(user_ids[*g], Some(monitor), r, restrict);
                }
            }
        }
        WorkspacePreset::PresenterAudience => {
            // Presenter roams everywhere; the audience shares the secondary display (or the primary).
            add(user_ids[0], None, all, false);
            let audience = ordered.get(1).unwrap_or(primary);
            for u in &user_ids[1..] {
                add(u, Some(audience), audience.bounds, restrict);
            }
        }
        WorkspacePreset::Custom => {}
    }
    Ok(layout)
}

/// Maps a saved layout onto the connected monitors: missing monitors fall back to the primary, regions are
/// rescaled after resolution changes.
pub fn reconcile(saved: &SavedLayout, monitors: &[MonitorInfo]) -> Result<SavedLayout> {
    let ordered = ordered(monitors);
    let all = virtual_bounds(&ordered)?;
    let primary = &ordered[0];
    let mut result = SavedLayout {
        name: saved.name.clone(),
        preset: saved.preset,
        assignments: Vec::with_capacity(saved.assignments.len()),
    };
    for a in &saved.assignments {
        let mut copy = WorkspaceAssignment {
            fallback: false,
            ..a.clone()
        };
        match &a.monitor_id {
            None => {
                copy.region = if matches!(
                    saved.preset,
                    WorkspacePreset::Shared | WorkspacePreset::PresenterAudience
                ) || !within(a.region, all)
                {
                    all
                } else {
                    a.region
                };
            }
            Some(id) => {
                let current = ordered.iter().find(|m| &m.id == id);
                let target = current.unwrap_or(primary);
                copy.fallback = current.is_none();
                copy.monitor_id = Some(target.id.clone());
                copy.monitor_bounds = Some(target.bounds);
                copy.region = match a.monitor_bounds {
                    Some(from) if from.is_valid() => rescale(a.region, from, target.bounds),
                    _ => target.bounds,
                };
            }
        }
        result.assignments.push(copy);
    }
    Ok(result)
}

/// Writes a layout into profiles (`Workspace`, `MonitorId`, `RestrictToWorkspace`). Unknown users are ignored.
pub fn apply(config: &mut KeyMateConfig, layout: &SavedLayout) {
    for a in &layout.assignments {
        if let Some(p) = config.profile_mut(&a.user_id) {
            p.workspace = Some(a.region);
            p.monitor_id = a.monitor_id.clone();
            p.restrict_to_workspace = a.restricted;
        }
    }
}

fn within(inner: RectD, outer: RectD) -> bool {
    inner.is_valid()
        && inner.x >= outer.x
        && inner.y >= outer.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

fn rescale(region: RectD, from: RectD, to: RectD) -> RectD {
    let sx = to.width / from.width;
    let sy = to.height / from.height;
    RectD::new(
        to.x + (region.x - from.x) * sx,
        to.y + (region.y - from.y) * sy,
        region.width * sx,
        region.height * sy,
    )
}
