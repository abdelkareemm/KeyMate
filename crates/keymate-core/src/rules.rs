//! Per-application rules (port of `ApplicationRuleResolver`).
use crate::model::{is_blank, ApplicationRule, CompatibilityLevel, KeyMateConfig};

/// `Path.GetFileName` with Windows separators (`\`, `/`, and a leading drive `X:`).
pub fn file_name(path: &str) -> &str {
    let after_sep = path
        .rfind(['\\', '/'])
        .map(|i| &path[i + 1..])
        .unwrap_or(path);
    if after_sep.len() == path.len() {
        let b = path.as_bytes();
        if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
            return &path[2..];
        }
    }
    after_sep
}

fn has_separator(s: &str) -> bool {
    s.contains(['\\', '/'])
}

pub struct ApplicationRuleResolver;

impl ApplicationRuleResolver {
    /// The rule for `executable_path`: an exact full-path rule wins, else the first file-name-only rule.
    pub fn find<'a>(
        rules: &'a [ApplicationRule],
        executable_path: &str,
    ) -> Option<&'a ApplicationRule> {
        if is_blank(executable_path) {
            return None;
        }
        let name = file_name(executable_path);
        let mut by_name = None;
        for rule in rules.iter().filter(|r| !is_blank(&r.executable)) {
            if crate::json::eq_ignore_case(&rule.executable, executable_path) {
                return Some(rule);
            }
            if by_name.is_none()
                && !has_separator(&rule.executable)
                && crate::json::eq_ignore_case(&rule.executable, name)
            {
                by_name = Some(rule);
            }
        }
        by_name
    }

    /// Alias of [`Self::find`] (C# `Match`).
    pub fn matches<'a>(
        rules: &'a [ApplicationRule],
        executable_path: &str,
    ) -> Option<&'a ApplicationRule> {
        Self::find(rules, executable_path)
    }

    /// Owner for a newly created window: the rule's owner, else the launching user when ownership is enabled and the
    /// app is not shared, else nobody.
    pub fn owner_for_new_window<'a>(
        config: &'a KeyMateConfig,
        executable_path: &str,
        launching_user: Option<&'a str>,
    ) -> Option<&'a str> {
        let rule = Self::find(&config.application_rules, executable_path)?;
        if let Some(owner) = rule.owner_id.as_deref() {
            return Some(owner);
        }
        if !config.ownership_enabled || rule.shared {
            return None;
        }
        launching_user
    }

    /// Locks and restrictions apply only while ownership is enabled.
    pub fn can_interact(config: &KeyMateConfig, executable_path: &str, user: &str) -> bool {
        match Self::find(&config.application_rules, executable_path) {
            None => true,
            Some(_) if !config.ownership_enabled => true,
            Some(r) => {
                !(r.locked || r.restricted) || r.owner_id.as_deref().is_none_or(|o| o == user)
            }
        }
    }

    /// Compatibility level: an override by full path or file name, else the rule's backend, else
    /// `CoordinatedSharedControl`.
    pub fn compatibility(config: &KeyMateConfig, executable_path: &str) -> CompatibilityLevel {
        if let Some(level) = config.compatibility_overrides.get(executable_path) {
            return *level;
        }
        if let Some(level) = config
            .compatibility_overrides
            .get(file_name(executable_path))
        {
            return *level;
        }
        Self::find(&config.application_rules, executable_path)
            .and_then(|r| CompatibilityLevel::parse(&r.backend))
            .unwrap_or(CompatibilityLevel::CoordinatedSharedControl)
    }
}

/// `NormalizeExecutable` from the dashboard: trims whitespace and quotes; appends `.exe` to a bare name.
pub fn normalize_executable(text: &str) -> String {
    let t = text.trim_matches(char::is_whitespace).trim_matches('"');
    if t.is_empty() || has_separator(t) || t.to_ascii_lowercase().ends_with(".exe") {
        t.to_string()
    } else {
        format!("{t}.exe")
    }
}
