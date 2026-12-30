//! Configuration for the app. The model, the `config.json` store (schema v3, byte-compatible with the C#
//! app), `routing.json` and profile import/export all come from `keymate_core`; this module only adds the
//! UI-facing pieces: display labels, the theme choice and a few editing helpers.

pub use keymate_core::config::{data_dir, ConfigStore};
pub use keymate_core::routing::RoutingSettings;
pub use keymate_core::{
    ApplicationRule, ClipboardMode, CompatibilityLevel, ConflictPolicy, CursorShape, KeyMateConfig,
    OperatingMode, RectD, SavedLayout, UserProfile, WorkspaceAssignment, WorkspacePreset,
};

/// Default pointer colours (same order as the C# app).
pub const DEFAULT_COLORS: [&str; 6] = KeyMateConfig::DEFAULT_COLORS;

/// Human-readable names for the configuration enums.
pub trait Label {
    fn label(&self) -> &'static str;
}

impl Label for OperatingMode {
    fn label(&self) -> &'static str {
        match self {
            OperatingMode::SharedDesktop => "Shared desktop",
            OperatingMode::DedicatedWorkspaces => "Dedicated workspaces",
            OperatingMode::IsolatedWorkstations => "Isolated workstations",
            OperatingMode::Presentation => "Presentation",
        }
    }
}

impl Label for CompatibilityLevel {
    fn label(&self) -> &'static str {
        match self {
            CompatibilityLevel::FullyIndependent => "Fully independent",
            CompatibilityLevel::TargetableWithLimitations => "Targetable with limitations",
            CompatibilityLevel::CoordinatedSharedControl => "Coordinated shared control",
            CompatibilityLevel::MonitorOnly => "Monitor only",
            CompatibilityLevel::Unsupported => "Unsupported",
        }
    }
}

impl Label for WorkspacePreset {
    fn label(&self) -> &'static str {
        match self {
            WorkspacePreset::Shared => "Whole desktop",
            WorkspacePreset::SideBySide => "Side by side",
            WorkspacePreset::TopBottom => "Top and bottom",
            WorkspacePreset::OnePerMonitor => "One monitor each",
            WorkspacePreset::SharedPrimary => "Everyone on the main display",
            WorkspacePreset::PresenterAudience => "Presenter and audience",
            WorkspacePreset::Custom => "Custom",
        }
    }
}

impl Label for ConflictPolicy {
    fn label(&self) -> &'static str {
        match self {
            ConflictPolicy::FirstInteraction => "First interaction gets temporary control",
            ConflictPolicy::OwnerPriority => "Owner has priority",
            ConflictPolicy::ExplicitHandoff => "Explicit hand-off (request control)",
            ConflictPolicy::Shared => "Shared (compatible apps)",
        }
    }
}

impl Label for ClipboardMode {
    fn label(&self) -> &'static str {
        match self {
            ClipboardMode::SharedSystem => {
                if cfg!(target_os = "macos") {
                    "Shared macOS clipboard"
                } else {
                    "Shared Windows clipboard"
                }
            }
            ClipboardMode::PerUserLogical => "Per-person KeyMate clipboard",
            ClipboardMode::ExplicitCommands => "Explicit KeyMate copy/paste commands",
            ClipboardMode::Disabled => "Disabled",
        }
    }
}

/// Theme choice. Stored as the C# string ("System", "Light", "Dark") in `KeyMateConfig::theme`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Theme {
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

    pub fn as_str(self) -> &'static str {
        match self {
            Theme::System => "System",
            Theme::Light => "Light",
            Theme::Dark => "Dark",
        }
    }

    /// Unknown or empty values mean "follow Windows", as in the C# app.
    pub fn parse(s: &str) -> Theme {
        Theme::ALL
            .into_iter()
            .find(|t| t.as_str().eq_ignore_ascii_case(s.trim()))
            .unwrap_or(Theme::System)
    }

    pub fn of(cfg: &KeyMateConfig) -> Theme {
        Theme::parse(&cfg.theme)
    }
}

impl Label for Theme {
    fn label(&self) -> &'static str {
        match self {
            Theme::System => {
                if cfg!(target_os = "macos") {
                    "Use macOS setting"
                } else {
                    "Use Windows setting"
                }
            }
            Theme::Light => "Light",
            Theme::Dark => "Dark",
        }
    }
}

/// Keyboard delivery level of a rule (`Backend` is a free string in the schema; unknown → monitor only).
pub fn rule_level(rule: &ApplicationRule) -> CompatibilityLevel {
    CompatibilityLevel::parse(&rule.backend).unwrap_or(CompatibilityLevel::MonitorOnly)
}

/// Centre of a rectangle.
pub fn center(r: &RectD) -> (f64, f64) {
    (r.x + r.width / 2.0, r.y + r.height / 2.0)
}

/// A new profile with the given identity and default pointer settings.
pub fn new_profile(id: &str, name: &str, initials: &str, color: &str) -> UserProfile {
    UserProfile {
        name: name.into(),
        display_name: name.into(),
        initials: initials.into(),
        color: color.into(),
        ..UserProfile::with_id(id)
    }
}

/// Editing helpers used by the pages.
pub trait ConfigExt {
    /// Person a device is assigned to (device ids compare case-insensitively).
    fn owner_of(&self, device_id: &str) -> Option<&str>;
    /// Assigns (or with `None` unassigns) a device.
    fn assign(&mut self, device_id: &str, user: Option<&str>);
    fn devices_of(&self, user: &str) -> Vec<&str>;
    /// Removes a person and everything that pointed at them.
    fn remove_profile(&mut self, id: &str);
    /// First free "user-N" id.
    fn next_user_id(&self) -> String;
}

impl ConfigExt for KeyMateConfig {
    fn owner_of(&self, device_id: &str) -> Option<&str> {
        self.assignments.get(device_id).map(String::as_str)
    }

    fn assign(&mut self, device_id: &str, user: Option<&str>) {
        match user {
            Some(u) => {
                self.assignments.insert(device_id, u.to_string());
            }
            None => {
                self.assignments.remove(device_id);
            }
        }
    }

    fn devices_of(&self, user: &str) -> Vec<&str> {
        self.assignments
            .iter()
            .filter(|(_, v)| v.as_str() == user)
            .map(|(k, _)| k)
            .collect()
    }

    fn remove_profile(&mut self, id: &str) {
        self.profiles.retain(|p| p.id != id);
        self.assignments.retain(|_, v| v != id);
        for r in &mut self.application_rules {
            if r.owner_id.as_deref() == Some(id) {
                r.owner_id = None;
            }
        }
        for l in &mut self.saved_layouts {
            l.assignments.retain(|a| a.user_id != id);
        }
    }

    fn next_user_id(&self) -> String {
        let mut n = self.profiles.len() + 1;
        loop {
            let id = format!("user-{n}");
            if self.profile(&id).is_none() {
                return id;
            }
            n += 1;
        }
    }
}

/// Exports one person as a `keymate-profile` file (same envelope as the C# app).
pub fn export_profile(p: &UserProfile) -> String {
    keymate_core::portability::export(p)
}

/// Imports a person; returns the id it was stored under. The configuration is unchanged on failure.
pub fn import_profile(
    cfg: &mut KeyMateConfig,
    bytes: &[u8],
    replace: bool,
) -> Result<String, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "The profile file is not valid UTF-8.".to_string())?;
    keymate_core::portability::import(cfg, text, replace)
        .map(|p| p.id)
        .map_err(|e| e.to_string())
}

/// Where `routing.json` lives.
pub fn routing_path() -> std::path::PathBuf {
    keymate_core::routing::default_path()
}

/// People whose clicks stay with KeyMate in Presentation mode (empty outside Presentation).
pub fn pointer_only_users(r: &RoutingSettings, mode: OperatingMode, ids: &[&str]) -> Vec<String> {
    r.pointer_only_users(mode, ids.iter().copied())
        .map(|s| s.into_iter().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("keymate-app-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn default_config_is_valid_and_round_trips_through_the_core_store() {
        let d = temp_dir("store");
        let store = ConfigStore::new(d.join("config.json"));
        let mut c = KeyMateConfig::create_default();
        c.validate().unwrap();
        c.theme = Theme::Dark.as_str().into();
        store.save(&c).unwrap();
        let loaded = store.load();
        assert!(
            loaded.recovery_message.is_none(),
            "{:?}",
            loaded.recovery_message
        );
        assert_eq!(Theme::of(&loaded.config), Theme::Dark);
        assert_eq!(loaded.config.profiles.len(), 2);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn reads_csharp_written_config() {
        let json = r##"{"SchemaVersion":3,"Profiles":[{"Id":"user-1","Name":"Ann","DisplayName":"Ann","Initials":"A","Color":"#168BFF","CursorSize":30,"CursorShape":"Crosshair","Sensitivity":1.5,"Shortcuts":{"Ctrl+Alt+L":"Toggle label"}}],
            "Assignments":{"ABCDEF":"user-1"},"Mode":"Presentation","Theme":"Dark","ApplicationRules":[{"Executable":"notepad.exe","OwnerId":"user-1","Shared":false,"Backend":"CoordinatedSharedControl"}],"ConflictPolicy":"OwnerPriority","ClipboardMode":"PerUserLogical"}"##;
        let (c, v) = keymate_core::config::parse(json.as_bytes()).unwrap();
        assert_eq!(v, 3);
        assert_eq!(c.mode, OperatingMode::Presentation);
        assert_eq!(Theme::of(&c), Theme::Dark);
        assert_eq!(c.profiles[0].cursor_shape, CursorShape::Crosshair);
        assert_eq!(c.owner_of("abcdef"), Some("user-1"));
        assert_eq!(
            rule_level(&c.application_rules[0]),
            CompatibilityLevel::CoordinatedSharedControl
        );
        assert_eq!(c.conflict_policy, ConflictPolicy::OwnerPriority);
        assert_eq!(c.clipboard_mode, ClipboardMode::PerUserLogical);
    }

    #[test]
    fn theme_parsing_defaults_to_system() {
        assert_eq!(Theme::parse("dark"), Theme::Dark);
        assert_eq!(Theme::parse(""), Theme::System);
        assert_eq!(Theme::parse("Sepia"), Theme::System);
    }

    #[test]
    fn every_enum_value_has_a_label() {
        assert!(OperatingMode::ALL.iter().all(|m| !m.label().is_empty()));
        assert!(CompatibilityLevel::ALL
            .iter()
            .all(|m| !m.label().is_empty()));
        assert!(WorkspacePreset::ALL.iter().all(|m| !m.label().is_empty()));
        assert!(ConflictPolicy::ALL.iter().all(|m| !m.label().is_empty()));
        assert!(ClipboardMode::ALL.iter().all(|m| !m.label().is_empty()));
        assert_eq!(WorkspacePreset::Shared.label(), "Whole desktop");
    }

    #[test]
    fn assignment_helpers_are_case_insensitive() {
        let mut c = KeyMateConfig::create_default();
        c.assign("abc", Some("user-1"));
        assert_eq!(c.owner_of("ABC"), Some("user-1"));
        c.assign("ABC", Some("user-2"));
        assert_eq!(c.assignments.len(), 1);
        assert_eq!(c.devices_of("user-2"), vec!["abc"]);
        c.assign("Abc", None);
        assert!(c.assignments.is_empty());
    }

    #[test]
    fn profile_round_trip_and_collision() {
        let mut c = KeyMateConfig::create_default();
        let exported = export_profile(&c.profiles[0]);
        let id = import_profile(&mut c, exported.as_bytes(), false).unwrap();
        assert_ne!(id, "user-1");
        assert_eq!(c.profiles.len(), 3);
        let same = import_profile(&mut c, exported.as_bytes(), true).unwrap();
        assert_eq!(same, "user-1");
        assert_eq!(c.profiles.len(), 3);
        assert!(import_profile(&mut c, b"{not json", false).is_err());
        assert_eq!(c.profiles.len(), 3);
    }

    #[test]
    fn remove_profile_clears_assignments_and_rules() {
        let mut c = KeyMateConfig::create_default();
        c.assign("DEV", Some("user-2"));
        c.application_rules.push(ApplicationRule {
            executable: "a.exe".into(),
            owner_id: Some("user-2".into()),
            ..Default::default()
        });
        c.remove_profile("user-2");
        assert!(c.assignments.is_empty());
        assert_eq!(c.application_rules[0].owner_id, None);
        assert_eq!(c.next_user_id(), "user-2");
        assert_eq!(new_profile("x", "Xi", "X", "#000000").display_name, "Xi");
    }

    #[test]
    fn routing_settings_clamp_and_pointer_only_users() {
        let d = temp_dir("routing");
        let path = d.join("routing.json");
        std::fs::write(&path, r#"{"Version":1,"HoverLeaseMilliseconds":5,"PresentationTool":"Bogus","PresentationClickThrough":["b"]}"#).unwrap();
        let (r, _) = RoutingSettings::load(&path);
        assert_eq!(r.hover_lease_milliseconds, 40);
        assert_eq!(r.presentation_tool, "Pen");
        assert_eq!(
            pointer_only_users(&r, OperatingMode::Presentation, &["a", "b"]),
            vec!["a".to_string()]
        );
        assert!(pointer_only_users(&r, OperatingMode::SharedDesktop, &["a"]).is_empty());
        let _ = std::fs::remove_dir_all(d);
    }
}
