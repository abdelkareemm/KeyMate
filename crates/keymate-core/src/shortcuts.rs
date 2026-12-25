//! Per-user keyboard shortcuts (ports of `ShortcutChord`, `ShortcutPolicy` from `Collaboration.cs` and
//! `ShortcutNames` from `KeyMate.App/Features.cs`).
use crate::conflict::ActionScope;
use crate::model::{utf16_len, UserProfile};
use crate::net_enum;
use std::fmt;

/// Modifier flags of a chord (`ShortcutModifiers`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ShortcutModifiers(pub u8);

impl ShortcutModifiers {
    pub const NONE: Self = ShortcutModifiers(0);
    pub const CTRL: Self = ShortcutModifiers(1);
    pub const ALT: Self = ShortcutModifiers(2);
    pub const SHIFT: Self = ShortcutModifiers(4);
    pub const WIN: Self = ShortcutModifiers(8);

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0 && other.0 != 0
    }
    pub const fn union(self, other: Self) -> Self {
        ShortcutModifiers(self.0 | other.0)
    }
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for ShortcutModifiers {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}
impl std::ops::BitOrAssign for ShortcutModifiers {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = self.union(rhs);
    }
}

/// A normalized key combination such as `Ctrl+Alt+F6`. `Display` gives the canonical text
/// (modifier order Ctrl, Alt, Shift, Win).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShortcutChord {
    pub modifiers: ShortcutModifiers,
    pub key: String,
}

const NAMED_KEYS: &[(&str, &str)] = &[
    ("Tab", "Tab"),
    ("Esc", "Esc"),
    ("Escape", "Esc"),
    ("Enter", "Enter"),
    ("Return", "Enter"),
    ("Space", "Space"),
    ("Delete", "Delete"),
    ("Del", "Delete"),
    ("Backspace", "Backspace"),
    ("Back", "Backspace"),
    ("Insert", "Insert"),
    ("Ins", "Insert"),
    ("Home", "Home"),
    ("End", "End"),
    ("PageUp", "PageUp"),
    ("PgUp", "PageUp"),
    ("PageDown", "PageDown"),
    ("PgDn", "PageDown"),
    ("Up", "Up"),
    ("Down", "Down"),
    ("Left", "Left"),
    ("Right", "Right"),
    ("PrintScreen", "PrintScreen"),
    ("PrtSc", "PrintScreen"),
    ("Plus", "Plus"),
    ("Minus", "Minus"),
    ("Pause", "Pause"),
];

/// `^[Ff]([1-9]|1[0-9]|2[0-4])$` → `F<n>`.
fn function_key(token: &str) -> Option<String> {
    let rest = token.strip_prefix(['F', 'f'])?;
    if rest.is_empty()
        || rest.len() > 2
        || !rest.bytes().all(|b| b.is_ascii_digit())
        || rest.starts_with('0')
    {
        return None;
    }
    let n: u32 = rest.parse().ok()?;
    (1..=24).contains(&n).then(|| format!("F{n}"))
}

fn modifier(token: &str) -> Option<ShortcutModifiers> {
    let t = token.to_ascii_lowercase();
    match t.as_str() {
        "ctrl" | "control" => Some(ShortcutModifiers::CTRL),
        "alt" => Some(ShortcutModifiers::ALT),
        "shift" => Some(ShortcutModifiers::SHIFT),
        "win" | "windows" | "meta" => Some(ShortcutModifiers::WIN),
        _ => None,
    }
}

fn normalize_key(token: &str) -> Option<String> {
    if let Some((_, canonical)) = NAMED_KEYS
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(token))
    {
        return Some((*canonical).to_string());
    }
    let mut chars = token.chars();
    if let (Some(c), None) = (chars.next(), chars.clone().next()) {
        if c.is_ascii_alphanumeric() {
            return Some(c.to_ascii_uppercase().to_string());
        }
    }
    function_key(token)
}

/// .NET `string.Trim()` whitespace.
fn trim(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

impl ShortcutChord {
    pub fn new(modifiers: ShortcutModifiers, key: impl Into<String>) -> Self {
        ShortcutChord {
            modifiers,
            key: key.into(),
        }
    }

    /// Parses `"Ctrl + alt + f6"` style text. Rejects empty tokens, repeated modifiers, modifiers after the key,
    /// unknown keys, a missing key and text longer than 128 characters.
    pub fn parse(text: &str) -> Option<ShortcutChord> {
        if utf16_len(text) > 128 || trim(text).is_empty() {
            return None;
        }
        let mut mods = ShortcutModifiers::NONE;
        let mut key: Option<String> = None;
        for raw in text.split('+') {
            let token = trim(raw);
            if token.is_empty() {
                return None;
            }
            if let Some(m) = modifier(token) {
                if key.is_some() || mods.contains(m) {
                    return None;
                }
                mods |= m;
                continue;
            }
            if key.is_some() {
                return None;
            }
            key = Some(normalize_key(token)?);
        }
        key.map(|k| ShortcutChord {
            modifiers: mods,
            key: k,
        })
    }
}

impl std::str::FromStr for ShortcutChord {
    type Err = crate::Error;
    fn from_str(s: &str) -> crate::Result<Self> {
        ShortcutChord::parse(s).ok_or_else(|| crate::Error::invalid("Not a valid key combination."))
    }
}

impl fmt::Display for ShortcutChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (m, name) in [
            (ShortcutModifiers::CTRL, "Ctrl+"),
            (ShortcutModifiers::ALT, "Alt+"),
            (ShortcutModifiers::SHIFT, "Shift+"),
            (ShortcutModifiers::WIN, "Win+"),
        ] {
            if self.modifiers.contains(m) {
                f.write_str(name)?;
            }
        }
        f.write_str(&self.key)
    }
}

net_enum! {
    pub enum ShortcutIssueSeverity { Info = 0, Warning = 1, Error = 2 }
}

/// A problem with a configured shortcut. `user_id` is `None` for cross-user information.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutIssue {
    pub user_id: Option<String>,
    pub shortcut: String,
    pub severity: ShortcutIssueSeverity,
    pub message: String,
}

/// Which shortcuts may be assigned and what scope an action has.
pub struct ShortcutPolicy;

const WINDOWS_GLOBAL: &[&str] = &[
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
const COMMON_APPLICATION: &[&str] = &[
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
const DESTRUCTIVE: &[&str] = &[
    "Alt+F4",
    "Ctrl+Alt+Delete",
    "Win+L",
    "Ctrl+W",
    "Ctrl+Shift+Delete",
    "Shift+Delete",
];

impl ShortcutPolicy {
    /// Ctrl+Alt+F11: restores all cursors and releases every key/button. Never assignable.
    pub const EMERGENCY_RESTORE: &'static str = "Ctrl+Alt+F11";

    pub fn emergency_restore() -> ShortcutChord {
        ShortcutChord::new(ShortcutModifiers::CTRL | ShortcutModifiers::ALT, "F11")
    }

    /// Shortcuts Windows handles globally (any Win chord included).
    pub fn is_windows_global(chord: &ShortcutChord) -> bool {
        chord.modifiers.contains(ShortcutModifiers::WIN)
            || WINDOWS_GLOBAL.contains(&chord.to_string().as_str())
    }

    pub fn is_common_application(chord: &ShortcutChord) -> bool {
        COMMON_APPLICATION.contains(&chord.to_string().as_str())
    }

    pub fn classify(chord: &ShortcutChord) -> ActionScope {
        let text = chord.to_string();
        if DESTRUCTIVE.contains(&text.as_str()) {
            ActionScope::Destructive
        } else if Self::is_windows_global(chord) {
            ActionScope::GlobalSystem
        } else if chord.modifiers.contains(ShortcutModifiers::CTRL)
            || chord.modifiers.contains(ShortcutModifiers::ALT)
        {
            ActionScope::SharedApplication
        } else {
            ActionScope::Local
        }
    }

    /// Validates every profile's shortcuts. The same chord used by different users is allowed (each user's
    /// keyboard is separate) and reported as `Info`.
    pub fn validate<'a>(profiles: impl IntoIterator<Item = &'a UserProfile>) -> Vec<ShortcutIssue> {
        let mut issues = Vec::new();
        let mut owners: Vec<(String, Vec<String>)> = Vec::new();
        let issue = |user: &str, shortcut: String, severity, message: &str| ShortcutIssue {
            user_id: Some(user.to_string()),
            shortcut,
            severity,
            message: message.to_string(),
        };
        for p in profiles {
            let mut seen: Vec<String> = Vec::new();
            for (text, _) in p.shortcuts.iter() {
                let Some(chord) = ShortcutChord::parse(text) else {
                    issues.push(issue(
                        &p.id,
                        text.to_string(),
                        ShortcutIssueSeverity::Error,
                        "Not a valid key combination.",
                    ));
                    continue;
                };
                let n = chord.to_string();
                if seen.contains(&n) {
                    issues.push(issue(
                        &p.id,
                        n,
                        ShortcutIssueSeverity::Error,
                        "Assigned more than once for this user.",
                    ));
                    continue;
                }
                seen.push(n.clone());
                if n == Self::EMERGENCY_RESTORE {
                    issues.push(issue(
                        &p.id,
                        n.clone(),
                        ShortcutIssueSeverity::Error,
                        "Reserved for emergency restore.",
                    ));
                } else if Self::is_windows_global(&chord) {
                    issues.push(issue(
                        &p.id,
                        n.clone(),
                        ShortcutIssueSeverity::Error,
                        "Conflicts with a Windows system shortcut.",
                    ));
                } else if Self::is_common_application(&chord) {
                    issues.push(issue(
                        &p.id,
                        n.clone(),
                        ShortcutIssueSeverity::Warning,
                        "Shadows a common application shortcut.",
                    ));
                } else if (chord.modifiers.0 & !ShortcutModifiers::SHIFT.0) == 0
                    && !is_f_key(&chord.key)
                {
                    issues.push(issue(
                        &p.id,
                        n.clone(),
                        ShortcutIssueSeverity::Warning,
                        "Without Ctrl or Alt this key would interfere with typing.",
                    ));
                }
                match owners.iter_mut().find(|(k, _)| *k == n) {
                    Some((_, users)) => users.push(p.id.clone()),
                    None => owners.push((n, vec![p.id.clone()])),
                }
            }
        }
        for (shortcut, users) in owners.into_iter().filter(|(_, u)| u.len() > 1) {
            let message = format!("Also used by: {}", users.join(", "));
            issues.push(ShortcutIssue {
                user_id: None,
                shortcut,
                severity: ShortcutIssueSeverity::Info,
                message,
            });
        }
        issues
    }
}

/// `^F[0-9]+$`.
fn is_f_key(key: &str) -> bool {
    key.strip_prefix('F')
        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

/// Shortcut key names for virtual-key codes (`ShortcutNames.KeyName`); `None` for modifiers and unmapped keys.
pub fn key_name(vk: i32) -> Option<String> {
    let named = match vk {
        0x41..=0x5A | 0x30..=0x39 => return Some(char::from(vk as u8).to_string()),
        112..=135 => return Some(format!("F{}", vk - 111)),
        8 => "Backspace",
        9 => "Tab",
        13 => "Enter",
        19 => "Pause",
        27 => "Esc",
        32 => "Space",
        33 => "PageUp",
        34 => "PageDown",
        35 => "End",
        36 => "Home",
        37 => "Left",
        38 => "Up",
        39 => "Right",
        40 => "Down",
        44 => "PrintScreen",
        45 => "Insert",
        46 => "Delete",
        187 => "Plus",
        189 => "Minus",
        _ => return None,
    };
    Some(named.to_string())
}

/// The chord formed by `vk` going down while `held` keys are down (`ShortcutNames.Chord`); `None` for modifiers.
pub fn chord_for(vk: i32, held: impl Fn(i32) -> bool) -> Option<ShortcutChord> {
    let key = key_name(vk)?;
    let any = |keys: &[i32]| keys.iter().any(|k| held(*k));
    let mut mods = ShortcutModifiers::NONE;
    if any(&[17, 162, 163]) {
        mods |= ShortcutModifiers::CTRL;
    }
    if any(&[18, 164, 165]) {
        mods |= ShortcutModifiers::ALT;
    }
    if any(&[16, 160, 161]) {
        mods |= ShortcutModifiers::SHIFT;
    }
    if any(&[91, 92]) {
        mods |= ShortcutModifiers::WIN;
    }
    Some(ShortcutChord::new(mods, key))
}

/// Action names offered for per-user shortcuts (`ShortcutNames.Actions`).
pub const ACTIONS: [&str; 7] = [
    "Toggle cursor",
    "Toggle label",
    "Toggle boundaries",
    "Collaboration",
    "Clear annotations",
    "Next presentation tool",
    "Find my pointer",
];
