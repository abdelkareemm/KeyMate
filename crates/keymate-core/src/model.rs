//! Configuration and input data model (port of `KeyMate.Core/Models.cs` and the layout records of
//! `Collaboration.cs`). Serde names and JSON shapes are identical to the C# `System.Text.Json` output.
use crate::error::{Error, Result};
use crate::maps::StrMap;
use crate::net_enum;
use crate::time::new_guid_n;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::fmt;

net_enum! {
    /// How the desktop is shared.
    pub enum OperatingMode { SharedDesktop = 0, DedicatedWorkspaces = 1, IsolatedWorkstations = 2, Presentation = 3 }
}
net_enum! {
    pub enum DeviceKind { Keyboard = 0, Mouse = 1, Touchpad = 2, Touchscreen = 3, Pen = 4, Tablet = 5, Other = 6 }
}
net_enum! {
    pub enum CursorShape { Pointer = 0, Text = 1, Resize = 2, Dragging = 3, Crosshair = 4, Busy = 5, Forbidden = 6, Drawing = 7 }
}
net_enum! {
    pub enum CompatibilityLevel {
        FullyIndependent = 0, TargetableWithLimitations = 1, CoordinatedSharedControl = 2, MonitorOnly = 3, Unsupported = 4
    }
}
net_enum! {
    /// Mouse buttons; the value is the C# `MouseButton` value used as `InputEvent::code`.
    pub enum MouseButton { Left = 1, Right = 2, Middle = 3, X1 = 4, X2 = 5 }
}
net_enum! {
    pub enum InputKind {
        Move = 0, AbsoluteMove = 1, ButtonDown = 2, ButtonUp = 3, KeyDown = 4, KeyUp = 5, Scroll = 6,
        HorizontalScroll = 7, TouchDown = 8, TouchMove = 9, TouchUp = 10
    }
}
net_enum! {
    /// Who gets a contested object (window, control) when two people act on it.
    pub enum ConflictPolicy { FirstInteraction = 0, OwnerPriority = 1, ExplicitHandoff = 2, Shared = 3 }
}
net_enum! {
    pub enum ClipboardMode { SharedSystem = 0, PerUserLogical = 1, ExplicitCommands = 2, Disabled = 3 }
}
net_enum! {
    pub enum WorkspacePreset {
        Shared = 0, SideBySide = 1, TopBottom = 2, OnePerMonitor = 3, SharedPrimary = 4, PresenterAudience = 5, Custom = 6
    }
}

/// A rectangle in physical desktop pixels (`RectD`). Serialized with the computed `IsValid` property, as C# does.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RectD {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl RectD {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        RectD {
            x,
            y,
            width,
            height,
        }
    }
    /// Finite coordinates and at least one pixel in each dimension.
    pub fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width >= 1.0
            && self.height >= 1.0
    }
    /// Clamps a point to the last addressable pixel of the rectangle (`Math.Clamp` semantics).
    #[inline]
    pub fn clamp(&self, x: f64, y: f64) -> (f64, f64) {
        (
            clamp_f(x, self.x, self.x + (self.width - 1.0).max(0.0)),
            clamp_f(y, self.y, self.y + (self.height - 1.0).max(0.0)),
        )
    }
    /// Half-open containment test.
    #[inline]
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
    pub fn right(&self) -> f64 {
        self.x + self.width
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }
}

/// `Math.Clamp` for doubles: returns `max` when `value > max`, `min` when `value < min` (NaN passes through).
#[inline]
pub(crate) fn clamp_f(value: f64, min: f64, max: f64) -> f64 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

impl Serialize for RectD {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("RectD", 5)?;
        st.serialize_field("X", &self.x)?;
        st.serialize_field("Y", &self.y)?;
        st.serialize_field("Width", &self.width)?;
        st.serialize_field("Height", &self.height)?;
        st.serialize_field("IsValid", &self.is_valid())?;
        st.end()
    }
}

impl<'de> Deserialize<'de> for RectD {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Raw {
            #[serde(default)]
            x: f64,
            #[serde(default)]
            y: f64,
            #[serde(default)]
            width: f64,
            #[serde(default)]
            height: f64,
        }
        let r = Raw::deserialize(d)?;
        Ok(RectD::new(r.x, r.y, r.width, r.height))
    }
}

/// A person's identity and pointer settings (`UserProfile`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct UserProfile {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub initials: String,
    pub color: String,
    pub cursor_size: f64,
    pub cursor_shape: CursorShape,
    pub cursor_outline: bool,
    pub show_label: bool,
    pub show_cursor: bool,
    pub trails: bool,
    pub click_indicators: bool,
    pub sensitivity: f64,
    pub scroll_speed: f64,
    pub double_click_milliseconds: i32,
    pub restrict_to_workspace: bool,
    pub workspace: Option<RectD>,
    pub monitor_id: Option<String>,
    pub allow_input: bool,
    pub allow_collaboration: bool,
    pub shortcuts: StrMap<String>,
    pub preferred_applications: Vec<String>,
}

impl Default for UserProfile {
    fn default() -> Self {
        UserProfile {
            id: new_guid_n(),
            name: "User".into(),
            display_name: "User".into(),
            initials: "U".into(),
            color: "#168BFF".into(),
            cursor_size: 26.0,
            cursor_shape: CursorShape::Pointer,
            cursor_outline: true,
            show_label: true,
            show_cursor: true,
            trails: false,
            click_indicators: true,
            sensitivity: 1.0,
            scroll_speed: 1.0,
            double_click_milliseconds: 500,
            restrict_to_workspace: false,
            workspace: None,
            monitor_id: None,
            allow_input: true,
            allow_collaboration: true,
            shortcuts: StrMap::new(),
            preferred_applications: Vec::new(),
        }
    }
}

impl UserProfile {
    /// A profile with the given id and C# defaults for everything else.
    pub fn with_id(id: impl Into<String>) -> Self {
        UserProfile {
            id: id.into(),
            ..Default::default()
        }
    }
}

/// Per-application ownership/compatibility rule (`ApplicationRule`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ApplicationRule {
    pub executable: String,
    pub owner_id: Option<String>,
    pub shared: bool,
    pub restricted: bool,
    pub locked: bool,
    pub backend: String,
}

impl Default for ApplicationRule {
    fn default() -> Self {
        ApplicationRule {
            executable: String::new(),
            owner_id: None,
            shared: true,
            restricted: false,
            locked: false,
            backend: "MonitorOnly".into(),
        }
    }
}

/// One user's region in a saved layout (`WorkspaceAssignment`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct WorkspaceAssignment {
    pub user_id: String,
    /// Monitor the region belongs to; `None` means the region spans the whole virtual desktop.
    pub monitor_id: Option<String>,
    /// Monitor bounds when the layout was saved, used to rescale after resolution changes.
    pub monitor_bounds: Option<RectD>,
    pub region: RectD,
    pub restricted: bool,
    /// Set by `WorkspacePresets::reconcile` when the original monitor is missing and the primary was used instead.
    pub fallback: bool,
}

/// A named arrangement of per-user regions (`SavedLayout`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct SavedLayout {
    pub name: String,
    pub preset: WorkspacePreset,
    pub assignments: Vec<WorkspaceAssignment>,
}

impl Default for SavedLayout {
    fn default() -> Self {
        SavedLayout {
            name: String::new(),
            preset: WorkspacePreset::Shared,
            assignments: Vec::new(),
        }
    }
}

/// The persisted configuration (`KeyMateConfig`, schema version 3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct KeyMateConfig {
    pub schema_version: i32,
    pub profiles: Vec<UserProfile>,
    /// Device id → user id. Case-insensitive keys, insertion ordered.
    #[serde(deserialize_with = "deserialize_ignore_case")]
    pub assignments: StrMap<String>,
    pub mode: OperatingMode,
    pub ownership_enabled: bool,
    pub theme: String,
    pub start_with_windows: bool,
    pub setup_verified: bool,
    pub conflict_timeout_milliseconds: i32,
    pub application_rules: Vec<ApplicationRule>,
    pub compatibility_overrides: StrMap<CompatibilityLevel>,
    pub conflict_policy: ConflictPolicy,
    pub clipboard_mode: ClipboardMode,
    pub saved_layouts: Vec<SavedLayout>,
    pub active_layout: Option<String>,
}

fn deserialize_ignore_case<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<StrMap<String>, D::Error> {
    let map = StrMap::<String>::deserialize(d)?;
    map.into_ignore_case().map_err(|k| {
        serde::de::Error::custom(format!(
            "An item with the same key has already been added. Key: {k}"
        ))
    })
}

impl Default for KeyMateConfig {
    /// An empty configuration (no profiles), like `new KeyMateConfig()`. Use [`KeyMateConfig::create_default`]
    /// for the two-user starting configuration.
    fn default() -> Self {
        KeyMateConfig {
            schema_version: KeyMateConfig::CURRENT_SCHEMA_VERSION,
            profiles: Vec::new(),
            assignments: StrMap::new_ignore_case(),
            mode: OperatingMode::SharedDesktop,
            ownership_enabled: false,
            theme: "System".into(),
            start_with_windows: false,
            setup_verified: false,
            conflict_timeout_milliseconds: 1500,
            application_rules: Vec::new(),
            compatibility_overrides: StrMap::new(),
            conflict_policy: ConflictPolicy::FirstInteraction,
            clipboard_mode: ClipboardMode::SharedSystem,
            saved_layouts: Vec::new(),
            active_layout: None,
        }
    }
}

/// UTF-16 length, matching C# `string.Length`.
pub(crate) fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.encode_utf16().count()
    }
}

/// `string.IsNullOrWhiteSpace` for a non-null string.
pub(crate) fn is_blank(s: &str) -> bool {
    s.chars().all(char::is_whitespace)
}

/// `^#[0-9A-Fa-f]{6}$` with .NET semantics (`$` also matches before one final `\n`).
pub fn is_hex_color(s: &str) -> bool {
    let s = s.strip_suffix('\n').unwrap_or(s);
    s.len() == 7 && s.starts_with('#') && s.bytes().skip(1).all(|b| b.is_ascii_hexdigit())
}

impl KeyMateConfig {
    /// v1: initial. v2: `OwnershipEnabled`. v3: `ConflictPolicy`, `ClipboardMode`, `SavedLayouts`/`ActiveLayout`.
    pub const CURRENT_SCHEMA_VERSION: i32 = 3;
    pub const DEFAULT_COLORS: [&'static str; 6] = [
        "#168BFF", "#00A875", "#9868E8", "#F18A30", "#E85AA6", "#00B7CA",
    ];

    /// The first-run configuration: two users, shared desktop.
    pub fn create_default() -> Self {
        let user = |n: u32, color: &str| UserProfile {
            id: format!("user-{n}"),
            name: format!("User {n}"),
            display_name: format!("User {n}"),
            initials: format!("U{n}"),
            color: color.into(),
            ..Default::default()
        };
        KeyMateConfig {
            profiles: vec![
                user(1, Self::DEFAULT_COLORS[0]),
                user(2, Self::DEFAULT_COLORS[1]),
            ],
            ..Default::default()
        }
    }

    pub fn profile(&self, id: &str) -> Option<&UserProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }
    pub fn profile_mut(&mut self, id: &str) -> Option<&mut UserProfile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    /// Validates every limit the C# `KeyMateConfig.Validate` enforces, with the same messages.
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != Self::CURRENT_SCHEMA_VERSION {
            return Err(Error::invalid("Unsupported configuration version."));
        }
        if self.profiles.is_empty() || self.profiles.len() > 128 {
            return Err(Error::invalid("Configuration requires 1–128 profiles."));
        }
        let mut ids: Vec<&str> = Vec::with_capacity(self.profiles.len());
        for p in &self.profiles {
            if is_blank(&p.id) || utf16_len(&p.id) > 128 || ids.contains(&p.id.as_str()) {
                return Err(Error::invalid("Profile identifiers must be unique."));
            }
            ids.push(&p.id);
            if is_blank(&p.name)
                || utf16_len(&p.name) > 128
                || is_blank(&p.display_name)
                || utf16_len(&p.display_name) > 128
                || utf16_len(&p.initials) > 12
            {
                return Err(Error::invalid("Invalid profile name."));
            }
            if !is_hex_color(&p.color) {
                return Err(Error::invalid("Invalid cursor appearance."));
            }
            let in_range = |v: f64, lo: f64, hi: f64| v.is_finite() && v >= lo && v <= hi;
            if !in_range(p.sensitivity, 0.05, 20.0)
                || !in_range(p.scroll_speed, 0.05, 20.0)
                || !in_range(p.cursor_size, 12.0, 128.0)
                || !(100..=2000).contains(&p.double_click_milliseconds)
            {
                return Err(Error::invalid("Invalid pointer settings."));
            }
            if p.workspace.is_some_and(|w| !w.is_valid())
                || (p.restrict_to_workspace && p.workspace.is_none())
            {
                return Err(Error::invalid("Invalid workspace bounds."));
            }
            if p.shortcuts.len() > 64
                || p.shortcuts
                    .iter()
                    .any(|(k, v)| utf16_len(k) > 128 || utf16_len(v) > 256)
                || p.preferred_applications.len() > 128
                || p.preferred_applications
                    .iter()
                    .any(|a| utf16_len(a) > 32767)
            {
                return Err(Error::invalid("Invalid shortcut or application settings."));
            }
        }
        if self.assignments.len() > 4096
            || self
                .assignments
                .iter()
                .any(|(k, v)| is_blank(k) || utf16_len(k) > 4096 || !ids.contains(&v.as_str()))
        {
            return Err(Error::invalid("Invalid device assignment."));
        }
        if !matches!(self.theme.as_str(), "System" | "Light" | "Dark")
            || !(100..=60000).contains(&self.conflict_timeout_milliseconds)
        {
            return Err(Error::invalid("Invalid operating settings."));
        }
        if self.application_rules.len() > 1024
            || self.application_rules.iter().any(|r| {
                utf16_len(&r.executable) > 32767
                    || r.owner_id.as_deref().is_some_and(|o| !ids.contains(&o))
                    || utf16_len(&r.backend) > 128
            })
        {
            return Err(Error::invalid("Invalid application rules."));
        }
        if self.compatibility_overrides.len() > 1024
            || self
                .compatibility_overrides
                .keys()
                .any(|k| utf16_len(k) > 32767)
        {
            return Err(Error::invalid("Invalid compatibility override."));
        }
        let mut names: Vec<&str> = Vec::with_capacity(self.saved_layouts.len());
        if self.saved_layouts.len() > 64 {
            return Err(Error::invalid("Invalid saved layout."));
        }
        for l in &self.saved_layouts {
            let duplicate = names
                .iter()
                .any(|n| crate::json::eq_ignore_case(n, &l.name));
            if is_blank(&l.name)
                || utf16_len(&l.name) > 128
                || duplicate
                || l.assignments.len() > 128
            {
                return Err(Error::invalid("Invalid saved layout."));
            }
            names.push(&l.name);
            if l.assignments.iter().any(|a| {
                !ids.contains(&a.user_id.as_str())
                    || !a.region.is_valid()
                    || a.monitor_bounds.is_some_and(|b| !b.is_valid())
                    || a.monitor_id.as_deref().is_some_and(|m| utf16_len(m) > 4096)
            }) {
                return Err(Error::invalid("Invalid saved layout."));
            }
        }
        if let Some(active) = &self.active_layout {
            if !names.iter().any(|n| crate::json::eq_ignore_case(n, active)) {
                return Err(Error::invalid("Active layout does not exist."));
            }
        }
        Ok(())
    }

    /// Serializes exactly like `JsonSerializer.Serialize(config, ConfigStore.JsonOptions)`.
    pub fn to_json(&self) -> String {
        crate::json::to_net_pretty(self).unwrap_or_default()
    }
}

/// A user identifier (profile id). Cheap to clone for the non-hot-path APIs that take ownership.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UserId(pub String);

/// A stable device identifier (see [`DeviceInfo::stable_id`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub String);

macro_rules! string_id {
    ($t:ident) => {
        impl $t {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl std::ops::Deref for $t {
            type Target = str;
            fn deref(&self) -> &str {
                &self.0
            }
        }
        impl AsRef<str> for $t {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
        impl From<&str> for $t {
            fn from(s: &str) -> Self {
                $t(s.to_string())
            }
        }
        impl From<String> for $t {
            fn from(s: String) -> Self {
                $t(s)
            }
        }
        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}
string_id!(UserId);
string_id!(DeviceId);

/// Metadata about an input device (`DeviceInfo`). Never contains input content.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub friendly_name: String,
    pub kind: DeviceKind,
    pub connection_type: String,
    pub manufacturer: String,
    pub hardware_id: String,
    pub connected: bool,
    pub assigned_user_id: Option<String>,
    pub capabilities: String,
    pub last_activity: Option<std::time::SystemTime>,
    pub connected_at: std::time::SystemTime,
    pub identity_may_change_across_ports: bool,
}

impl Default for DeviceInfo {
    fn default() -> Self {
        DeviceInfo {
            id: String::new(),
            friendly_name: "Unknown device".into(),
            kind: DeviceKind::Keyboard,
            connection_type: "Unknown".into(),
            manufacturer: "Unknown".into(),
            hardware_id: String::new(),
            connected: true,
            assigned_user_id: None,
            capabilities: "Observation only".into(),
            last_activity: None,
            connected_at: std::time::SystemTime::now(),
            identity_may_change_across_ports: true,
        }
    }
}

impl DeviceInfo {
    /// Stable device identifier: SHA-256 (uppercase hex) of the upper-cased identity string. With a serial number the
    /// identity is `serial:{container}:{VID_xxxx&PID_xxxx}:{serial}:{COLxx}`, otherwise `path:{device path}`.
    /// Byte-identical to C# `DeviceInfo.StableId`.
    pub fn stable_id(
        device_path: &str,
        serial: Option<&str>,
        container_id: Option<&str>,
    ) -> Result<String> {
        if is_blank(device_path) {
            return Err(Error::argument(
                "The value cannot be an empty string or composed entirely of whitespace.",
            ));
        }
        let identity = match serial {
            Some(s) if !is_blank(s) => format!(
                "serial:{}:{}:{}:{}",
                container_id.unwrap_or(""),
                find_vid_pid(device_path).unwrap_or(""),
                s,
                find_collection(device_path).unwrap_or("")
            ),
            _ => format!("path:{device_path}"),
        };
        let digest = Sha256::digest(crate::json::to_upper_invariant(&identity).as_bytes());
        let mut hex = String::with_capacity(64);
        for b in digest {
            hex.push_str(&format!("{b:02X}"));
        }
        Ok(hex)
    }
}

/// First match of `COL[0-9A-F]{2}` (ignore case).
fn find_collection(path: &str) -> Option<&str> {
    let b = path.as_bytes();
    (0..b.len().saturating_sub(4)).find_map(|i| {
        let ok = b[i..i + 3].eq_ignore_ascii_case(b"COL")
            && b[i + 3].is_ascii_hexdigit()
            && b[i + 4].is_ascii_hexdigit();
        ok.then(|| &path[i..i + 5])
    })
}

/// First match of `VID_[0-9A-F]{4}&PID_[0-9A-F]{4}` (ignore case).
fn find_vid_pid(path: &str) -> Option<&str> {
    let b = path.as_bytes();
    const LEN: usize = 17;
    if b.len() < LEN {
        return None;
    }
    (0..=b.len() - LEN).find_map(|i| {
        let w = &b[i..i + LEN];
        let ok = w[..4].eq_ignore_ascii_case(b"VID_")
            && w[4..8].iter().all(u8::is_ascii_hexdigit)
            && w[8..13].eq_ignore_ascii_case(b"&PID_")
            && w[13..17].iter().all(u8::is_ascii_hexdigit);
        ok.then(|| &path[i..i + LEN])
    })
}

/// Index of a device interned by [`crate::engine::InputEngine::device`]. Events carry this instead of a string so the
/// hot path never allocates or hashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct DeviceHandle(pub u32);

/// One raw input event attributed to a device (`InputEvent`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputEvent {
    pub device: DeviceHandle,
    pub kind: InputKind,
    /// Relative delta for `Move`, absolute coordinates for `AbsoluteMove` and touch events.
    pub x: f64,
    pub y: f64,
    /// Virtual-key code (0..=255) for key events, [`MouseButton`] value (1..=5) for button events.
    pub code: i32,
    /// Scroll amount for `Scroll`/`HorizontalScroll`.
    pub value: f64,
    /// Monotonic timestamp in microseconds (used for double-click detection).
    pub timestamp_us: i64,
    /// Injected/synthetic input (always ignored: prevents feedback loops).
    pub synthetic: bool,
    pub contact_id: i32,
}

impl InputEvent {
    pub const fn new(device: DeviceHandle, kind: InputKind) -> Self {
        InputEvent {
            device,
            kind,
            x: 0.0,
            y: 0.0,
            code: 0,
            value: 0.0,
            timestamp_us: 0,
            synthetic: false,
            contact_id: 0,
        }
    }
    pub const fn moved(device: DeviceHandle, dx: f64, dy: f64) -> Self {
        InputEvent {
            x: dx,
            y: dy,
            ..Self::new(device, InputKind::Move)
        }
    }
    pub const fn absolute(device: DeviceHandle, x: f64, y: f64) -> Self {
        InputEvent {
            x,
            y,
            ..Self::new(device, InputKind::AbsoluteMove)
        }
    }
    pub const fn key(device: DeviceHandle, vk: i32, down: bool) -> Self {
        InputEvent {
            code: vk,
            ..Self::new(
                device,
                if down {
                    InputKind::KeyDown
                } else {
                    InputKind::KeyUp
                },
            )
        }
    }
    pub const fn button(device: DeviceHandle, button: MouseButton, down: bool) -> Self {
        InputEvent {
            code: button as i32,
            ..Self::new(
                device,
                if down {
                    InputKind::ButtonDown
                } else {
                    InputKind::ButtonUp
                },
            )
        }
    }
    pub const fn scroll(device: DeviceHandle, value: f64, horizontal: bool) -> Self {
        InputEvent {
            value,
            ..Self::new(
                device,
                if horizontal {
                    InputKind::HorizontalScroll
                } else {
                    InputKind::Scroll
                },
            )
        }
    }
    pub const fn touch(
        device: DeviceHandle,
        kind: InputKind,
        contact_id: i32,
        x: f64,
        y: f64,
    ) -> Self {
        InputEvent {
            x,
            y,
            contact_id,
            ..Self::new(device, kind)
        }
    }
    pub const fn at(mut self, timestamp_us: i64) -> Self {
        self.timestamp_us = timestamp_us;
        self
    }
    pub const fn synthetic(mut self) -> Self {
        self.synthetic = true;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_ids_match_csharp() {
        let fixture = include_str!("../tests/fixtures/stable-ids.txt");
        for line in fixture.lines().filter(|l| !l.is_empty()) {
            let p: Vec<&str> = line.split('|').collect();
            let opt = |s: &str| (s != "<null>").then(|| s.to_string());
            let (serial, container) = (opt(p[1]), opt(p[2]));
            assert_eq!(
                DeviceInfo::stable_id(p[0], serial.as_deref(), container.as_deref()).unwrap(),
                p[3],
                "{line}"
            );
        }
        assert!(DeviceInfo::stable_id("  ", None, None).is_err());
    }

    #[test]
    fn rect_clamp_and_contains() {
        let r = RectD::new(-100.0, 0.0, 200.0, 100.0);
        assert_eq!(r.clamp(1000.0, -50.0), (99.0, 0.0));
        assert!(r.contains(-100.0, 0.0) && !r.contains(100.0, 0.0));
        assert!(!RectD::new(0.0, 0.0, 0.5, 10.0).is_valid());
        assert!(!RectD::new(f64::NAN, 0.0, 5.0, 10.0).is_valid());
    }

    #[test]
    fn colors() {
        assert!(is_hex_color("#00a875"));
        assert!(!is_hex_color("red"));
        assert!(!is_hex_color("#00a87"));
    }
}
