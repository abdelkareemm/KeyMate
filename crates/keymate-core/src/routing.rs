//! Shared-desktop routing preferences stored beside `config.json` in `routing.json` (port of
//! `KeyMate.App/RoutingSettings.cs`). The router itself lives in `keymate-win32`; this is only the persisted
//! preference model and its mapping to router-facing values.
use crate::model::OperatingMode;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

pub const PRESENTATION_TOOLS: [&str; 4] = ["Pen", "Highlighter", "Laser", "Eraser"];
pub const MIN_HOVER_LEASE_MS: i32 = 40;
pub const MAX_HOVER_LEASE_MS: i32 = 1000;
pub const MSG_UNREADABLE: &str = "Routing settings could not be read; defaults are in use.";

/// `%LOCALAPPDATA%\KeyMate\routing.json`.
pub fn default_path() -> PathBuf {
    crate::config::data_dir().join("routing.json")
}

fn null_as_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Routing preferences. JSON property names are PascalCase and case-sensitive, like the C# default serializer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct RoutingSettings {
    pub version: i32,
    /// Each mouse drives its own pointer.
    pub route_mouse: bool,
    /// Each keyboard types into its own user's window.
    pub route_keyboard: bool,
    pub hide_system_cursor: bool,
    pub background_clicks_during_drag: bool,
    pub hover_lease_milliseconds: i32,
    /// Draw a neutral pointer for mice not assigned to anyone.
    pub show_unassigned_pointer: bool,
    /// Presentation mode: mice are pointers only, except users in `presentation_click_through`.
    pub presentation_pointer_only: bool,
    #[serde(deserialize_with = "null_as_default")]
    pub presentation_click_through: Vec<String>,
    /// Pen, Highlighter, Laser or Eraser.
    #[serde(deserialize_with = "null_as_default")]
    pub presentation_tool: String,
    /// Local SDK pipe for KeyMate-aware apps. Off by default.
    pub sdk_enabled: bool,
    /// With ownership rules on: tint the frame of owned windows in the owner's colour (Windows 11).
    pub window_borders: bool,
    /// With ownership rules on: a window that opens while sharing belongs to the person who acted last.
    pub auto_assign_new_windows: bool,
    /// Find my pointer: tapping Ctrl twice on a person's own keyboard pulses their pointer.
    /// Missing in older files, so it defaults to on.
    pub find_pointer_double_ctrl: bool,
}

impl Default for RoutingSettings {
    fn default() -> Self {
        RoutingSettings {
            version: 1,
            route_mouse: true,
            route_keyboard: true,
            hide_system_cursor: true,
            background_clicks_during_drag: true,
            hover_lease_milliseconds: 140,
            show_unassigned_pointer: true,
            presentation_pointer_only: true,
            presentation_click_through: Vec::new(),
            presentation_tool: "Pen".into(),
            sdk_enabled: false,
            window_borders: true,
            auto_assign_new_windows: false,
            find_pointer_double_ctrl: true,
        }
    }
}

/// The router-facing subset of the settings (`RoutingSettings.ToOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingOptions {
    pub route_mouse: bool,
    pub route_keyboard: bool,
    pub hide_system_cursor: bool,
    pub background_clicks_during_drag: bool,
    /// Clamped to 40–1000 ms.
    pub hover_lease_milliseconds: i32,
    /// Users whose clicks never reach applications (`None` = nobody).
    pub pointer_only_users: Option<BTreeSet<String>>,
}

impl RoutingSettings {
    pub fn to_options(&self) -> RoutingOptions {
        RoutingOptions {
            route_mouse: self.route_mouse,
            route_keyboard: self.route_keyboard,
            hide_system_cursor: self.hide_system_cursor,
            background_clicks_during_drag: self.background_clicks_during_drag,
            hover_lease_milliseconds: self
                .hover_lease_milliseconds
                .clamp(MIN_HOVER_LEASE_MS, MAX_HOVER_LEASE_MS),
            pointer_only_users: None,
        }
    }

    /// Options for an operating mode: in Presentation mode (with `presentation_pointer_only`) every user except the
    /// click-through list is pointer-only.
    pub fn to_options_for<'a>(
        &self,
        mode: OperatingMode,
        user_ids: impl IntoIterator<Item = &'a str>,
    ) -> RoutingOptions {
        let mut options = self.to_options();
        if mode != OperatingMode::Presentation || !self.presentation_pointer_only {
            return options;
        }
        let set: BTreeSet<String> = user_ids
            .into_iter()
            .filter(|id| !self.presentation_click_through.iter().any(|c| c == id))
            .map(str::to_string)
            .collect();
        if !set.is_empty() {
            options.pointer_only_users = Some(set);
        }
        options
    }

    /// Pointer-only users for a mode (same rule as [`Self::to_options_for`]).
    pub fn pointer_only_users<'a>(
        &self,
        mode: OperatingMode,
        user_ids: impl IntoIterator<Item = &'a str>,
    ) -> Option<BTreeSet<String>> {
        self.to_options_for(mode, user_ids).pointer_only_users
    }

    fn normalize(&mut self) {
        self.hover_lease_milliseconds = self
            .hover_lease_milliseconds
            .clamp(MIN_HOVER_LEASE_MS, MAX_HOVER_LEASE_MS);
        if !PRESENTATION_TOOLS.contains(&self.presentation_tool.as_str()) {
            self.presentation_tool = "Pen".into();
        }
    }

    /// Loads settings; a missing file gives defaults, an unreadable one gives defaults plus a problem message.
    pub fn load(path: impl AsRef<Path>) -> (RoutingSettings, Option<String>) {
        let path = path.as_ref();
        if !path.exists() {
            return (RoutingSettings::default(), None);
        }
        let parsed = fs::read(path)
            .ok()
            .and_then(|b| {
                let b = b
                    .strip_prefix(&[0xEF, 0xBB, 0xBF][..])
                    .map(<[u8]>::to_vec)
                    .unwrap_or(b);
                serde_json::from_slice::<serde_json::Value>(&b).ok()
            })
            .and_then(|v| {
                if v.is_null() {
                    Some(RoutingSettings::default())
                } else {
                    serde_json::from_value::<RoutingSettings>(v).ok()
                }
            });
        match parsed {
            Some(mut s) => {
                s.normalize();
                (s, None)
            }
            None => (RoutingSettings::default(), Some(MSG_UNREADABLE.into())),
        }
    }

    /// Indented JSON (C# `WriteIndented` default options: property order as declared).
    pub fn to_json(&self) -> String {
        crate::json::to_net_pretty(self).unwrap_or_default()
    }

    /// Atomic write: `<path>.<pid>.tmp` then rename over the destination.
    pub fn save(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        let path = path.as_ref();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        let mut temp = path.as_os_str().to_owned();
        temp.push(format!(".{}.tmp", std::process::id()));
        let temp = PathBuf::from(temp);
        let r = fs::write(&temp, self.to_json()).and_then(|_| fs::rename(&temp, path));
        if r.is_err() {
            let _ = fs::remove_file(&temp);
        }
        r
    }
}

/// Key under which the router's per-user speed lookup answers a person's wheel multiplier
/// (the plain user id answers pointer sensitivity).
pub fn scroll_key(user: &str) -> String {
    format!("\u{1}wheel:{user}")
}

/// Key for a person's double-click time (ms) in the same lookup as [`scroll_key`].
pub fn double_click_key(user: &str) -> String {
    format!("\u{1}dblclick:{user}")
}
