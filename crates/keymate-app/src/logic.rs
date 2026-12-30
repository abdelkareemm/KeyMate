//! Pure view-model logic shared by the pages, ported from `Features.cs`, `Collaboration.cs` and
//! `MainWindow.cs`. Nothing here touches the OS, so all of it is unit-tested.

use crate::config::{
    center, ApplicationRule, ConfigExt, KeyMateConfig, RectD, UserProfile, WorkspaceAssignment,
    WorkspacePreset, DEFAULT_COLORS,
};

// ---- colours ---------------------------------------------------------------------------------

pub const HIGH_CONTRAST: [&str; 6] = [
    "#0040C0", "#006B3C", "#6A1B9A", "#A33F00", "#A3004F", "#005F70",
];
pub const COLOR_BLIND_SAFE: [&str; 6] = [
    "#0072B2", "#009E73", "#CC79A7", "#E69F00", "#56B4E9", "#D55E00",
];
pub const PALETTES: [(&str, &[&str]); 3] = [
    ("Standard", &DEFAULT_COLORS),
    ("High contrast", &HIGH_CONTRAST),
    ("Colour-blind safe", &COLOR_BLIND_SAFE),
];

pub fn parse_hex(hex: &str) -> Option<(u8, u8, u8)> {
    let h = hex.strip_prefix('#')?;
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

pub fn relative_luminance(hex: &str) -> Option<f64> {
    let (r, g, b) = parse_hex(hex)?;
    let ch = |v: u8| {
        let c = v as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b))
}

pub fn contrast_ratio(a: &str, b: &str) -> Option<f64> {
    let (la, lb) = (relative_luminance(a)?, relative_luminance(b)?);
    Some((la.max(lb) + 0.05) / (la.min(lb) + 0.05))
}

/// First palette colour no profile uses; cycles when all are taken.
pub fn next_color(profiles: &[UserProfile], palette: &[&str]) -> String {
    let used: Vec<String> = profiles
        .iter()
        .map(|p| p.color.to_ascii_uppercase())
        .collect();
    palette
        .iter()
        .find(|c| !used.contains(&c.to_ascii_uppercase()))
        .map(|c| c.to_string())
        .unwrap_or_else(|| palette[used.len() % palette.len()].to_string())
}

/// Palette a colour belongs to, for the palette picker (defaults to Standard).
pub fn palette_of(color: &str) -> usize {
    PALETTES
        .iter()
        .position(|(_, cs)| cs.iter().any(|c| c.eq_ignore_ascii_case(color)))
        .unwrap_or(0)
}

/// The WCAG note under the colour picker (legacy `ContrastNote`).
pub fn contrast_note(profile: &UserProfile, others: &[UserProfile]) -> (String, bool) {
    let Some(light) = contrast_ratio(&profile.color, "#FFFFFF") else {
        return ("Use the form #RRGGBB.".into(), true);
    };
    let dark = contrast_ratio(&profile.color, "#1B1C20").unwrap_or(1.0);
    let mut prefix = String::new();
    if let Some((r, g, b)) = parse_hex(&profile.color) {
        for o in others.iter().filter(|o| o.id != profile.id) {
            if let (Some((r2, g2, b2)), Some(ratio)) = (
                parse_hex(&o.color),
                contrast_ratio(&profile.color, &o.color),
            ) {
                let d = ((r as f64 - r2 as f64).powi(2)
                    + (g as f64 - g2 as f64).powi(2)
                    + (b as f64 - b2 as f64).powi(2))
                .sqrt();
                if ratio < 1.15 && d < 60.0 {
                    prefix = format!("Very similar to {}'s color. ", o.name);
                    break;
                }
            }
        }
    }
    if light < 3.0 {
        return (format!("{prefix}Low contrast on light windows ({light:.1}:1; WCAG asks for 3:1). Pick a darker color for visibility."), true);
    }
    if dark < 3.0 {
        return (format!("{prefix}Low contrast on dark windows ({dark:.1}:1; WCAG asks for 3:1). Pick a lighter color for visibility."), true);
    }
    (format!("{prefix}Contrast {light:.1}:1 on light and {dark:.1}:1 on dark windows (WCAG 3:1 met)."), !prefix.is_empty())
}

/// Default initials from a name: first letters of up to two words, else the first two characters.
pub fn initials_for(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    let s: String = if words.len() >= 2 {
        words
            .iter()
            .take(2)
            .filter_map(|w| w.chars().next())
            .collect()
    } else {
        name.chars()
            .filter(|c| !c.is_whitespace())
            .take(2)
            .collect()
    };
    s.to_uppercase()
}

// ---- shortcuts --------------------------------------------------------------------------------

pub const SHORTCUT_ACTIONS: [&str; 11] = [
    "Toggle cursor",
    "Toggle label",
    "Toggle boundaries",
    "Collaboration",
    "Clear annotations",
    "Next presentation tool",
    "Find my pointer",
    "Claim or release window",
    "Move window to my region",
    "Open applications",
    "Stop sharing",
];

const MOD_CTRL: u8 = 1;
const MOD_ALT: u8 = 2;
const MOD_SHIFT: u8 = 4;
const MOD_WIN: u8 = 8;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub mods: u8,
    pub key: String,
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (bit, name) in [
            (MOD_CTRL, "Ctrl"),
            (
                MOD_ALT,
                if cfg!(target_os = "macos") {
                    "Option"
                } else {
                    "Alt"
                },
            ),
            (MOD_SHIFT, "Shift"),
            (
                MOD_WIN,
                if cfg!(target_os = "macos") {
                    "Cmd"
                } else {
                    "Win"
                },
            ),
        ] {
            if self.mods & bit != 0 {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key)
    }
}

fn named_key(token: &str) -> Option<&'static str> {
    Some(match token.to_ascii_uppercase().as_str() {
        "TAB" => "Tab",
        "ESC" | "ESCAPE" => "Esc",
        "ENTER" | "RETURN" => "Enter",
        "SPACE" => "Space",
        "DELETE" | "DEL" => "Delete",
        "BACKSPACE" | "BACK" => "Backspace",
        "INSERT" | "INS" => "Insert",
        "HOME" => "Home",
        "END" => "End",
        "PAGEUP" | "PGUP" => "PageUp",
        "PAGEDOWN" | "PGDN" => "PageDown",
        "UP" => "Up",
        "DOWN" => "Down",
        "LEFT" => "Left",
        "RIGHT" => "Right",
        "PRINTSCREEN" | "PRTSC" => "PrintScreen",
        "PLUS" => "Plus",
        "MINUS" => "Minus",
        "PAUSE" => "Pause",
        _ => return None,
    })
}

impl Chord {
    pub fn parse(text: &str) -> Option<Chord> {
        if text.is_empty() || text.len() > 128 {
            return None;
        }
        let mut mods = 0u8;
        let mut key: Option<String> = None;
        for raw in text.split('+') {
            let t = raw.trim();
            if t.is_empty() {
                return None;
            }
            let bit = match t.to_ascii_uppercase().as_str() {
                "CTRL" | "CONTROL" | "⌃" => Some(MOD_CTRL),
                "ALT" | "OPTION" | "OPT" | "⌥" => Some(MOD_ALT),
                "SHIFT" | "⇧" => Some(MOD_SHIFT),
                "WIN" | "WINDOWS" | "META" | "CMD" | "COMMAND" | "⌘" => Some(MOD_WIN),
                _ => None,
            };
            if let Some(b) = bit {
                if key.is_some() || mods & b != 0 {
                    return None;
                }
                mods |= b;
                continue;
            }
            if key.is_some() {
                return None;
            }
            let k = if t.chars().count() == 1 && t.chars().all(|c| c.is_ascii_alphanumeric()) {
                t.to_ascii_uppercase()
            } else if let Some(n) = named_key(t) {
                n.to_string()
            } else if let Some(n) = t
                .strip_prefix(['F', 'f'])
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| (1..=24).contains(n))
            {
                format!("F{n}")
            } else {
                return None;
            };
            key = Some(k);
        }
        key.map(|key| Chord { mods, key })
    }

    pub fn emergency() -> Chord {
        Chord {
            mods: MOD_CTRL | MOD_ALT,
            key: "F11".into(),
        }
    }
}

/// Display name of a virtual key, or `None` for modifiers/unsupported keys.
pub fn key_name(vk: u32) -> Option<String> {
    Some(match vk {
        0x41..=0x5A | 0x30..=0x39 => char::from_u32(vk)?.to_string(),
        112..=135 => format!("F{}", vk - 111),
        8 => "Backspace".into(),
        9 => "Tab".into(),
        13 => "Enter".into(),
        19 => "Pause".into(),
        27 => "Esc".into(),
        32 => "Space".into(),
        33 => "PageUp".into(),
        34 => "PageDown".into(),
        35 => "End".into(),
        36 => "Home".into(),
        37 => "Left".into(),
        38 => "Up".into(),
        39 => "Right".into(),
        40 => "Down".into(),
        44 => "PrintScreen".into(),
        45 => "Insert".into(),
        46 => "Delete".into(),
        187 => "Plus".into(),
        189 => "Minus".into(),
        _ => return None,
    })
}

/// The chord formed by pressing `vk` while `held` keys are down.
pub fn chord_from_keys(vk: u32, held: &[u32]) -> Option<Chord> {
    let key = key_name(vk)?;
    let mut mods = 0;
    for &h in held {
        mods |= match h {
            17 | 162 | 163 => MOD_CTRL,
            18 | 164 | 165 => MOD_ALT,
            16 | 160 | 161 => MOD_SHIFT,
            91 | 92 => MOD_WIN,
            _ => 0,
        };
    }
    Some(Chord { mods, key })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShortcutIssue {
    pub user_id: Option<String>,
    pub shortcut: String,
    pub severity: Severity,
    pub message: String,
}

const WINDOWS_GLOBAL: [&str; 10] = [
    "Ctrl+Alt+Delete",
    "Ctrl+Shift+Esc",
    "Alt+Tab",
    "Alt+Shift+Tab",
    "Ctrl+Alt+Tab",
    "Alt+Esc",
    "Ctrl+Esc",
    "Alt+F4",
    "Alt+Space",
    "PrintScreen",
];
const COMMON_APPLICATION: [&str; 15] = [
    "Ctrl+C",
    "Ctrl+V",
    "Ctrl+X",
    "Ctrl+Z",
    "Ctrl+Y",
    "Ctrl+A",
    "Ctrl+S",
    "Ctrl+F",
    "Ctrl+P",
    "Ctrl+N",
    "Ctrl+O",
    "Ctrl+W",
    "Ctrl+T",
    "Ctrl+Tab",
    "Ctrl+Shift+Tab",
];

/// Ports `ShortcutPolicy.Validate`.
pub fn validate_shortcuts(profiles: &[UserProfile]) -> Vec<ShortcutIssue> {
    let mut issues = Vec::new();
    let mut owners: Vec<(String, Vec<String>)> = Vec::new();
    let issue = |u: &str, s: &str, sev, m: &str| ShortcutIssue {
        user_id: Some(u.into()),
        shortcut: s.into(),
        severity: sev,
        message: m.into(),
    };
    for p in profiles {
        let mut seen = std::collections::HashSet::new();
        for k in p.shortcuts.keys() {
            let Some(chord) = Chord::parse(k) else {
                issues.push(issue(
                    &p.id,
                    k,
                    Severity::Error,
                    "Not a valid key combination.",
                ));
                continue;
            };
            let normal = chord.to_string();
            if !seen.insert(normal.clone()) {
                issues.push(issue(
                    &p.id,
                    &normal,
                    Severity::Error,
                    "Assigned more than once for this user.",
                ));
                continue;
            }
            if chord == Chord::emergency() {
                issues.push(issue(
                    &p.id,
                    &normal,
                    Severity::Error,
                    "Reserved for emergency restore.",
                ));
            } else if chord.mods & MOD_WIN != 0 || WINDOWS_GLOBAL.contains(&normal.as_str()) {
                issues.push(issue(
                    &p.id,
                    &normal,
                    Severity::Error,
                    &format!(
                        "Conflicts with a {} system shortcut.",
                        crate::platform_text::os_name()
                    ),
                ));
            } else if COMMON_APPLICATION.contains(&normal.as_str()) {
                issues.push(issue(
                    &p.id,
                    &normal,
                    Severity::Warning,
                    "Shadows a common application shortcut.",
                ));
            } else if chord.mods & !MOD_SHIFT == 0
                && !(chord.key.starts_with('F')
                    && chord.key.len() > 1
                    && chord.key[1..].chars().all(|c| c.is_ascii_digit()))
            {
                issues.push(issue(
                    &p.id,
                    &normal,
                    Severity::Warning,
                    "Without Ctrl or Alt this key would interfere with typing.",
                ));
            }
            match owners.iter_mut().find(|(c, _)| *c == normal) {
                Some((_, v)) => v.push(p.id.clone()),
                None => owners.push((normal, vec![p.id.clone()])),
            }
        }
    }
    for (chord, users) in owners.into_iter().filter(|(_, u)| u.len() > 1) {
        issues.push(ShortcutIssue {
            user_id: None,
            shortcut: chord,
            severity: Severity::Info,
            message: format!("Also used by: {}", users.join(", ")),
        });
    }
    issues
}

// ---- applications -----------------------------------------------------------------------------

pub fn normalize_executable(text: &str) -> String {
    let t = text.trim().trim_matches('"').trim();
    if cfg!(target_os = "macos") {
        // Rules name the running process, which is the application's name: a picked `.app` bundle becomes that.
        let bundle = t.trim_end_matches('/');
        return match bundle.strip_suffix(".app") {
            Some(stem) => stem.rsplit('/').next().unwrap_or(stem).to_string(),
            None => t.to_string(),
        };
    }
    if t.is_empty()
        || t.contains('\\')
        || t.contains('/')
        || t.to_ascii_lowercase().ends_with(".exe")
    {
        t.to_string()
    } else {
        format!("{t}.exe")
    }
}

/// Full-path rules win over file-name rules; comparisons are case-insensitive.
pub fn match_rule<'a>(
    rules: &'a [ApplicationRule],
    executable_path: &str,
) -> Option<&'a ApplicationRule> {
    if executable_path.trim().is_empty() {
        return None;
    }
    let file = executable_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(executable_path);
    let mut by_name = None;
    for r in rules.iter().filter(|r| !r.executable.trim().is_empty()) {
        if r.executable.eq_ignore_ascii_case(executable_path) {
            return Some(r);
        }
        if by_name.is_none()
            && !r.executable.contains(['\\', '/'])
            && r.executable.eq_ignore_ascii_case(file)
        {
            by_name = Some(r);
        }
    }
    by_name
}

/// Lowercase process name without `.exe`, the router's per-app key.
/// First person who lists this program among their preferred applications (names like `notepad`,
/// `notepad.exe` or a full path all match).
pub fn preferred_owner(profiles: &[keymate_core::model::UserProfile], exe: &str) -> Option<String> {
    let key = process_key(exe);
    if key.is_empty() {
        return None;
    }
    profiles
        .iter()
        .find(|p| {
            p.preferred_applications
                .iter()
                .any(|a| process_key(a) == key)
        })
        .map(|p| p.id.clone())
}

/// Parses the comma- or line-separated preferred applications field.
pub fn parse_app_list(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in s
        .split([',', ';', '\n'])
        .map(str::trim)
        .filter(|a| !a.is_empty())
    {
        if !out.iter().any(|x| process_key(x) == process_key(a)) {
            out.push(a.to_string());
        }
    }
    out
}

pub fn process_key(executable: &str) -> String {
    let file = executable
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(executable)
        .to_ascii_lowercase();
    file.strip_suffix(".exe")
        .map(str::to_string)
        .unwrap_or(file)
}

// ---- workspaces -------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub id: String,
    pub bounds: RectD,
    pub primary: bool,
}

/// A region that still overlaps the current screens (half a pixel of area counts), or `None` when the
/// region now lies entirely off-screen and confining a pointer to it would trap it.
pub fn region_on_screen(region: RectD, monitors: &[Monitor]) -> Option<RectD> {
    if !region.is_valid() {
        return None;
    }
    monitors
        .iter()
        .any(|m| {
            let w = (region.x + region.width).min(m.bounds.x + m.bounds.width)
                - region.x.max(m.bounds.x);
            let h = (region.y + region.height).min(m.bounds.y + m.bounds.height)
                - region.y.max(m.bounds.y);
            w >= 1.0 && h >= 1.0
        })
        .then_some(region)
}

pub fn virtual_bounds(monitors: &[Monitor]) -> RectD {
    if monitors.is_empty() {
        return RectD::new(0.0, 0.0, 1920.0, 1080.0);
    }
    let x0 = monitors
        .iter()
        .map(|m| m.bounds.x)
        .fold(f64::INFINITY, f64::min);
    let y0 = monitors
        .iter()
        .map(|m| m.bounds.y)
        .fold(f64::INFINITY, f64::min);
    let x1 = monitors
        .iter()
        .map(|m| m.bounds.x + m.bounds.width)
        .fold(f64::NEG_INFINITY, f64::max);
    let y1 = monitors
        .iter()
        .map(|m| m.bounds.y + m.bounds.height)
        .fold(f64::NEG_INFINITY, f64::max);
    RectD::new(x0, y0, x1 - x0, y1 - y0)
}

fn split(r: RectD, n: usize, vertical: bool) -> Vec<RectD> {
    let n = n.max(1);
    (0..n)
        .map(|i| {
            if vertical {
                let x0 = (r.x + r.width * i as f64 / n as f64).round();
                let x1 = (r.x + r.width * (i + 1) as f64 / n as f64).round();
                RectD::new(x0, r.y, x1 - x0, r.height)
            } else {
                let y0 = (r.y + r.height * i as f64 / n as f64).round();
                let y1 = (r.y + r.height * (i + 1) as f64 / n as f64).round();
                RectD::new(r.x, y0, r.width, y1 - y0)
            }
        })
        .collect()
}

/// Ports `WorkspacePresets.Build`.
pub fn build_preset(
    preset: WorkspacePreset,
    users: &[String],
    monitors: &[Monitor],
    restrict: bool,
) -> Vec<WorkspaceAssignment> {
    let mut ms = monitors.to_vec();
    ms.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then(a.bounds.x.total_cmp(&b.bounds.x))
            .then(a.bounds.y.total_cmp(&b.bounds.y))
            .then(a.id.cmp(&b.id))
    });
    let virt = virtual_bounds(&ms);
    let primary = ms.first().cloned().unwrap_or(Monitor {
        id: String::new(),
        bounds: virt,
        primary: true,
    });
    let assign =
        |u: &String, m: Option<&Monitor>, region: RectD, restricted: bool| WorkspaceAssignment {
            user_id: u.clone(),
            monitor_id: m.map(|m| m.id.clone()),
            monitor_bounds: m.map(|m| m.bounds),
            region,
            restricted,
            fallback: false,
        };
    match preset {
        WorkspacePreset::Shared | WorkspacePreset::Custom => {
            users.iter().map(|u| assign(u, None, virt, false)).collect()
        }
        WorkspacePreset::SharedPrimary => users
            .iter()
            .map(|u| assign(u, Some(&primary), primary.bounds, restrict))
            .collect(),
        WorkspacePreset::SideBySide | WorkspacePreset::TopBottom => {
            let parts = split(
                primary.bounds,
                users.len(),
                preset == WorkspacePreset::SideBySide,
            );
            users
                .iter()
                .zip(parts)
                .map(|(u, r)| assign(u, Some(&primary), r, restrict))
                .collect()
        }
        WorkspacePreset::OnePerMonitor => {
            let count = ms.len().max(1);
            let mut out = Vec::new();
            for (mi, m) in ms.iter().enumerate().take(count) {
                let group: Vec<&String> = users
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| i % count == mi)
                    .map(|(_, u)| u)
                    .collect();
                for (u, r) in group.iter().zip(split(m.bounds, group.len(), true)) {
                    out.push(assign(u, Some(m), r, restrict));
                }
            }
            if ms.is_empty() {
                out = users
                    .iter()
                    .map(|u| assign(u, None, virt, restrict))
                    .collect();
            }
            users
                .iter()
                .filter_map(|u| out.iter().find(|a| &a.user_id == u).cloned())
                .collect()
        }
        WorkspacePreset::PresenterAudience => {
            let audience = ms.get(1).unwrap_or(&primary).clone();
            users
                .iter()
                .enumerate()
                .map(|(i, u)| {
                    if i == 0 {
                        assign(u, None, virt, false)
                    } else {
                        assign(u, Some(&audience), audience.bounds, restrict)
                    }
                })
                .collect()
        }
    }
}

/// Where each person's pointer starts when sharing begins: spread across the primary monitor,
/// or the centre of their region when they are confined.
pub fn spread_positions(profiles: &[&UserProfile], primary: RectD) -> Vec<(String, f64, f64)> {
    let n = profiles.len();
    profiles
        .iter()
        .enumerate()
        .map(|(i, p)| {
            match p
                .workspace
                .filter(|w| p.restrict_to_workspace && w.is_valid())
            {
                Some(w) => {
                    let (x, y) = center(&w);
                    (p.id.clone(), x, y)
                }
                None => (
                    p.id.clone(),
                    primary.x + primary.width * (i + 1) as f64 / (n + 1) as f64,
                    primary.y + primary.height / 2.0,
                ),
            }
        })
        .collect()
}

pub fn format_region(r: &RectD) -> String {
    format!(
        "{}, {}, {}, {}",
        r.x.round(),
        r.y.round(),
        r.width.round(),
        r.height.round()
    )
}

pub fn parse_region(text: &str) -> Option<RectD> {
    let v: Vec<f64> = text
        .split([',', ' ', ';'])
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .ok()?;
    let r = match v.as_slice() {
        [x, y, w, h] => RectD::new(*x, *y, *w, *h),
        _ => return None,
    };
    r.is_valid().then_some(r)
}

// ---- status / view state ------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Muted,
    Success,
    Warning,
    Danger,
}

/// Header status pill.
pub fn header_pill(
    input_running: bool,
    sharing: bool,
    active_users: usize,
    identifying: bool,
) -> (String, Tone) {
    if !input_running {
        ("Input unavailable".into(), Tone::Danger)
    } else if identifying {
        ("Identifying device".into(), Tone::Warning)
    } else if sharing {
        (format!("Sharing · {active_users} active"), Tone::Success)
    } else {
        ("Stopped".into(), Tone::Muted)
    }
}

/// Overview hero title and body.
pub fn hero(sharing: bool, ready: bool) -> (&'static str, String) {
    if sharing {
        ("Your desktop is being shared", format!("Each person's mouse moves their own pointer and each keyboard types where its person last clicked. Press {} at any time to stop everything and restore normal input.", crate::platform_text::emergency_combo()))
    } else if ready {
        ("Ready to share this desktop", format!("Start the shared desktop to give every assigned mouse its own pointer and every assigned keyboard its own typing target. Nothing is installed or changed in {}; stopping restores normal input.", crate::platform_text::os_name()))
    } else {
        ("Connect people to their devices", "Assign at least one connected mouse or keyboard to a person. The quickest way is Identify: pick a person, then press a key or move the mouse they will use.".into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersonState {
    InputOff,
    NoDevices,
    Ready,
    Sharing,
    Idle,
    ActingNow,
}

impl PersonState {
    pub fn label(self) -> &'static str {
        match self {
            PersonState::InputOff => "Input off",
            PersonState::NoDevices => "No devices",
            PersonState::Ready => "Ready",
            PersonState::Sharing => "Sharing",
            PersonState::Idle => "Idle",
            PersonState::ActingNow => "Acting now",
        }
    }
}

pub fn person_state(
    allow_input: bool,
    connected_devices: usize,
    sharing: bool,
    idle_ms: Option<u64>,
) -> PersonState {
    if !allow_input {
        PersonState::InputOff
    } else if connected_devices == 0 {
        PersonState::NoDevices
    } else if !sharing {
        PersonState::Ready
    } else {
        match idle_ms {
            Some(ms) if ms < 1500 => PersonState::ActingNow,
            Some(ms) if ms > 60_000 => PersonState::Idle,
            _ => PersonState::Sharing,
        }
    }
}

/// "used 3 min ago" style activity text.
pub fn activity_text(ago_ms: Option<u64>) -> String {
    match ago_ms {
        None => "not used since KeyMate started".into(),
        Some(ms) if ms < 1500 => "in use".into(),
        Some(ms) if ms < 60_000 => format!("used {} s ago", ms / 1000),
        Some(ms) if ms < 3_600_000 => format!("used {} min ago", ms / 60_000),
        Some(ms) => format!("used {} h ago", ms / 3_600_000),
    }
}

/// Count of a user's assigned devices that are currently connected.
pub fn device_counts(
    config: &KeyMateConfig,
    user: &str,
    connected: &dyn Fn(&str) -> bool,
) -> (usize, usize) {
    let ids = config.devices_of(user);
    (ids.iter().filter(|d| connected(d)).count(), ids.len())
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

#[cfg(test)]
mod region_tests {
    use super::*;

    #[test]
    fn regions_off_screen_are_dropped() {
        let m = vec![Monitor {
            id: "a".into(),
            bounds: RectD::new(0.0, 0.0, 1920.0, 1080.0),
            primary: true,
        }];
        let left = RectD::new(0.0, 0.0, 960.0, 1080.0);
        assert_eq!(region_on_screen(left, &m), Some(left));
        let gone = RectD::new(1920.0, 0.0, 1920.0, 1080.0);
        assert_eq!(region_on_screen(gone, &m), None);
        assert_eq!(region_on_screen(RectD::new(0.0, 0.0, 0.0, 5.0), &m), None);
        let partial = RectD::new(1800.0, 0.0, 400.0, 400.0);
        assert_eq!(region_on_screen(partial, &m), Some(partial));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KeyMateConfig;

    #[test]
    fn chord_parse_and_format() {
        assert_eq!(
            Chord::parse("ctrl + alt + f6").unwrap().to_string(),
            "Ctrl+Alt+F6"
        );
        assert_eq!(
            Chord::parse("Shift+Win+pgup").unwrap().to_string(),
            "Shift+Win+PageUp"
        );
        assert_eq!(Chord::parse("a").unwrap().to_string(), "A");
        for bad in [
            "",
            "Ctrl+",
            "Ctrl+Ctrl+A",
            "A+Ctrl",
            "A+B",
            "F25",
            "Ctrl+Hyper",
        ] {
            assert!(Chord::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn routed_key_state_forms_the_stored_chord() {
        assert_eq!(
            chord_from_keys(117, &[162, 164]),
            Chord::parse("Ctrl+Alt+F6")
        );
        assert_eq!(
            chord_from_keys(162, &[164]),
            None,
            "modifier alone is not a chord"
        );
        assert_eq!(
            chord_from_keys('P' as u32, &[17, 16]),
            Chord::parse("Ctrl+Shift+P")
        );
    }

    #[test]
    fn emergency_and_global_shortcuts_are_errors() {
        let mut c = KeyMateConfig::create_default();
        c.profiles[0]
            .shortcuts
            .insert("Ctrl+Alt+F11", "Toggle cursor".into());
        c.profiles[0]
            .shortcuts
            .insert("Alt+Tab", "Toggle label".into());
        c.profiles[0]
            .shortcuts
            .insert("Ctrl+C", "Toggle label".into());
        c.profiles[0].shortcuts.insert("Q", "Toggle label".into());
        c.profiles[1]
            .shortcuts
            .insert("Ctrl+Alt+F6", "Collaboration".into());
        c.profiles[0]
            .shortcuts
            .insert("ctrl+alt+f6", "Collaboration".into());
        let issues = validate_shortcuts(&c.profiles);
        let find = |s: &str| {
            issues
                .iter()
                .find(|i| i.shortcut == s)
                .map(|i| (i.severity, i.message.clone()))
        };
        assert_eq!(find("Ctrl+Alt+F11").unwrap().0, Severity::Error);
        assert_eq!(find("Alt+Tab").unwrap().0, Severity::Error);
        assert_eq!(find("Ctrl+C").unwrap().0, Severity::Warning);
        assert_eq!(find("Q").unwrap().0, Severity::Warning);
        assert!(issues
            .iter()
            .any(|i| i.severity == Severity::Info && i.shortcut == "Ctrl+Alt+F6"));
    }

    #[test]
    fn executable_names_normalized_and_matched() {
        assert_eq!(normalize_executable(" notepad "), "notepad.exe");
        assert_eq!(
            normalize_executable("\"C:\\Tools\\x.exe\""),
            "C:\\Tools\\x.exe"
        );
        assert_eq!(normalize_executable("Code.EXE"), "Code.EXE");
        assert_eq!(normalize_executable(""), "");
        let rules = vec![
            ApplicationRule {
                executable: normalize_executable("notepad"),
                ..Default::default()
            },
            ApplicationRule {
                executable: "C:\\Windows\\notepad.exe".into(),
                shared: false,
                ..Default::default()
            },
        ];
        assert!(
            !match_rule(&rules, "c:\\windows\\NOTEPAD.EXE")
                .unwrap()
                .shared,
            "full path wins"
        );
        assert!(match_rule(&rules, "D:\\other\\notepad.exe").unwrap().shared);
        assert!(match_rule(&rules, "calc.exe").is_none());
        assert_eq!(process_key("C:\\Program Files\\App\\Code.EXE"), "code");
    }

    #[test]
    fn contrast_notes() {
        let c = KeyMateConfig::create_default();
        let (t, warn) = contrast_note(&c.profiles[0], &c.profiles);
        assert!(
            t.starts_with("Contrast ") && t.contains("WCAG 3:1 met") && !warn,
            "{t}"
        );
        let mut pale = c.profiles[0].clone();
        pale.color = "#F0F0F0".into();
        let (t, warn) = contrast_note(&pale, &c.profiles);
        assert!(t.contains("Low contrast on light windows") && warn, "{t}");
        let mut twin = c.profiles[1].clone();
        twin.color = "#178CFF".into();
        let (t, _) = contrast_note(&twin, &c.profiles);
        assert!(t.starts_with("Very similar to User 1's color."), "{t}");
        assert!((contrast_ratio("#000000", "#FFFFFF").unwrap() - 21.0).abs() < 0.01);
    }

    #[test]
    fn next_color_skips_used_then_cycles() {
        let c = KeyMateConfig::create_default();
        assert_eq!(next_color(&c.profiles, &DEFAULT_COLORS), "#9868E8");
        let many: Vec<UserProfile> = DEFAULT_COLORS
            .iter()
            .map(|col| UserProfile {
                color: col.to_string(),
                ..Default::default()
            })
            .collect();
        assert_eq!(next_color(&many, &DEFAULT_COLORS), DEFAULT_COLORS[0]);
        assert_eq!(palette_of("#0072b2"), 2);
        assert_eq!(initials_for("Ada Lovelace"), "AL");
        assert_eq!(initials_for("bob"), "BO");
    }

    fn monitors() -> Vec<Monitor> {
        vec![
            Monitor {
                id: "B".into(),
                bounds: RectD::new(1920.0, 0.0, 1280.0, 1024.0),
                primary: false,
            },
            Monitor {
                id: "A".into(),
                bounds: RectD::new(0.0, 0.0, 1920.0, 1080.0),
                primary: true,
            },
        ]
    }

    #[test]
    fn presets_split_regions() {
        let users: Vec<String> = vec!["a".into(), "b".into(), "c".into()];
        let side = build_preset(WorkspacePreset::SideBySide, &users, &monitors(), true);
        assert_eq!(side.len(), 3);
        assert_eq!(side[0].region, RectD::new(0.0, 0.0, 640.0, 1080.0));
        assert_eq!(side[2].region.x + side[2].region.width, 1920.0);
        assert!(side.iter().all(|a| a.restricted));
        let top = build_preset(WorkspacePreset::TopBottom, &users[..2], &monitors(), false);
        assert_eq!(top[1].region, RectD::new(0.0, 540.0, 1920.0, 540.0));
        let per = build_preset(WorkspacePreset::OnePerMonitor, &users, &monitors(), true);
        assert_eq!(per[0].monitor_id.as_deref(), Some("A"));
        assert_eq!(per[1].monitor_id.as_deref(), Some("B"));
        assert_eq!(per[2].monitor_id.as_deref(), Some("A"));
        assert_eq!(per[0].region.width, 960.0);
        let shared = build_preset(WorkspacePreset::Shared, &users, &monitors(), true);
        assert!(shared
            .iter()
            .all(|a| !a.restricted && a.region == RectD::new(0.0, 0.0, 3200.0, 1080.0)));
        let pa = build_preset(
            WorkspacePreset::PresenterAudience,
            &users,
            &monitors(),
            true,
        );
        assert!(!pa[0].restricted);
        assert_eq!(pa[1].monitor_id.as_deref(), Some("B"));
    }

    #[test]
    fn spread_and_regions() {
        let mut c = KeyMateConfig::create_default();
        c.profiles[1].workspace = Some(RectD::new(100.0, 100.0, 200.0, 100.0));
        c.profiles[1].restrict_to_workspace = true;
        let refs: Vec<&UserProfile> = c.profiles.iter().collect();
        let pos = spread_positions(&refs, RectD::new(0.0, 0.0, 1800.0, 1000.0));
        assert_eq!(pos[0], ("user-1".into(), 600.0, 500.0));
        assert_eq!(pos[1], ("user-2".into(), 200.0, 150.0));
        assert_eq!(
            parse_region("10, 20, 300, 400"),
            Some(RectD::new(10.0, 20.0, 300.0, 400.0))
        );
        assert_eq!(parse_region("10,20,0,400"), None);
        assert_eq!(parse_region("abc"), None);
        assert_eq!(format_region(&RectD::new(1.4, 2.0, 3.0, 4.0)), "1, 2, 3, 4");
    }

    #[test]
    fn status_texts() {
        assert_eq!(
            header_pill(false, true, 2, false),
            ("Input unavailable".into(), Tone::Danger)
        );
        assert_eq!(
            header_pill(true, true, 2, false),
            ("Sharing · 2 active".into(), Tone::Success)
        );
        assert_eq!(header_pill(true, false, 0, true).1, Tone::Warning);
        assert_eq!(header_pill(true, false, 0, false).0, "Stopped");
        assert_eq!(hero(false, true).0, "Ready to share this desktop");
        assert_eq!(
            person_state(true, 1, true, Some(200)),
            PersonState::ActingNow
        );
        assert_eq!(person_state(true, 0, true, None), PersonState::NoDevices);
        assert_eq!(person_state(false, 1, true, None), PersonState::InputOff);
        assert_eq!(person_state(true, 1, false, None), PersonState::Ready);
        assert_eq!(activity_text(Some(90_000)), "used 1 min ago");
        assert_eq!(activity_text(None), "not used since KeyMate started");
        assert_eq!(plural(1, "device", "devices"), "1 device");
    }
}

#[cfg(test)]
mod preferred_tests {
    use super::*;

    #[test]
    fn preferred_apps_pick_an_owner() {
        let a = keymate_core::model::UserProfile {
            id: "u1".into(),
            preferred_applications: parse_app_list("Notepad.exe, chrome;; notepad\ncode"),
            ..Default::default()
        };
        assert_eq!(a.preferred_applications, ["Notepad.exe", "chrome", "code"]);
        let b = keymate_core::model::UserProfile {
            id: "u2".into(),
            preferred_applications: vec![r"C:\Tools\calc.exe".into()],
            ..Default::default()
        };
        let ps = [a, b];
        assert_eq!(
            preferred_owner(&ps, r"C:\Windows\notepad.exe").as_deref(),
            Some("u1")
        );
        assert_eq!(preferred_owner(&ps, "CALC.EXE").as_deref(), Some("u2"));
        assert_eq!(preferred_owner(&ps, "explorer.exe"), None);
        assert_eq!(preferred_owner(&ps, ""), None);
    }
}
