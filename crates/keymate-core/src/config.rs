//! Configuration persistence (port of `KeyMate.Core/ConfigStore.cs`).
//!
//! * Reads the same `%LOCALAPPDATA%\KeyMate\config.json` the C# app writes (property names matched
//!   case-insensitively, enums by name or number, unknown properties ignored).
//! * Writes are atomic: a write-through temp file in the same directory is validated by reading it back, the
//!   previous valid file is kept as `config.json.bak`, and an unreadable previous file is preserved as
//!   `config.json.corrupt-<yyyyMMddHHmmssfffffff>` before it is replaced.
//! * Older schema versions are migrated in memory; the original file is preserved once as `config.json.v<N>.bak`.
//! * A file that cannot be read never prevents start-up: the validated backup, or safe defaults, are loaded instead
//!   and the original is left untouched.
use crate::error::{Error, Result};
use crate::json::{canonicalize, eq_ignore_case, parse_strict, Shape};
use crate::model::{KeyMateConfig, SavedLayout, WorkspaceAssignment, WorkspacePreset};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Files larger than this are rejected (`Configuration exceeds size limit.`).
pub const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum JSON nesting depth accepted when reading.
pub const MAX_DEPTH: usize = 32;

pub const MSG_UPGRADED_PREFIX: &str = "Configuration was upgraded from version ";
pub const MSG_BACKUP_LOADED: &str =
    "Configuration was invalid. A validated backup was loaded; the original file was preserved.";
pub const MSG_DEFAULTS_LOADED: &str =
    "Configuration could not be read. Safe defaults were loaded; the original file was preserved.";

const RECT: Shape = Shape::Object(&[
    ("X", Shape::Leaf),
    ("Y", Shape::Leaf),
    ("Width", Shape::Leaf),
    ("Height", Shape::Leaf),
]);
pub(crate) const PROFILE: Shape = Shape::Object(&[
    ("Id", Shape::Leaf),
    ("Name", Shape::Leaf),
    ("DisplayName", Shape::Leaf),
    ("Initials", Shape::Leaf),
    ("Color", Shape::Leaf),
    ("CursorSize", Shape::Leaf),
    ("CursorShape", Shape::Leaf),
    ("CursorOutline", Shape::Leaf),
    ("ShowLabel", Shape::Leaf),
    ("ShowCursor", Shape::Leaf),
    ("Trails", Shape::Leaf),
    ("ClickIndicators", Shape::Leaf),
    ("Sensitivity", Shape::Leaf),
    ("ScrollSpeed", Shape::Leaf),
    ("DoubleClickMilliseconds", Shape::Leaf),
    ("RestrictToWorkspace", Shape::Leaf),
    ("Workspace", RECT),
    ("MonitorId", Shape::Leaf),
    ("AllowInput", Shape::Leaf),
    ("AllowCollaboration", Shape::Leaf),
    ("Shortcuts", Shape::Leaf),
    ("PreferredApplications", Shape::Leaf),
]);
const RULE: Shape = Shape::Object(&[
    ("Executable", Shape::Leaf),
    ("OwnerId", Shape::Leaf),
    ("Shared", Shape::Leaf),
    ("Restricted", Shape::Leaf),
    ("Locked", Shape::Leaf),
    ("Backend", Shape::Leaf),
]);
const ASSIGNMENT: Shape = Shape::Object(&[
    ("UserId", Shape::Leaf),
    ("MonitorId", Shape::Leaf),
    ("MonitorBounds", RECT),
    ("Region", RECT),
    ("Restricted", Shape::Leaf),
    ("Fallback", Shape::Leaf),
]);
const LAYOUT: Shape = Shape::Object(&[
    ("Name", Shape::Leaf),
    ("Preset", Shape::Leaf),
    ("Assignments", Shape::Array(&ASSIGNMENT)),
]);
const CONFIG: Shape = Shape::Object(&[
    ("SchemaVersion", Shape::Leaf),
    ("Profiles", Shape::Array(&PROFILE)),
    ("Assignments", Shape::Leaf),
    ("Mode", Shape::Leaf),
    ("OwnershipEnabled", Shape::Leaf),
    ("Theme", Shape::Leaf),
    ("StartWithWindows", Shape::Leaf),
    ("SetupVerified", Shape::Leaf),
    ("ConflictTimeoutMilliseconds", Shape::Leaf),
    ("ApplicationRules", Shape::Array(&RULE)),
    ("CompatibilityOverrides", Shape::Leaf),
    ("ConflictPolicy", Shape::Leaf),
    ("ClipboardMode", Shape::Leaf),
    ("SavedLayouts", Shape::Array(&LAYOUT)),
    ("ActiveLayout", Shape::Leaf),
]);

/// `%LOCALAPPDATA%\KeyMate\config.json` (falls back to `%USERPROFILE%\AppData\Local`, then the temp directory).
pub fn default_path() -> PathBuf {
    data_dir().join("config.json")
}

/// `%LOCALAPPDATA%\KeyMate` on Windows, `~/Library/Application Support/KeyMate` on macOS. `LOCALAPPDATA` is
/// honoured on every OS (tests and screenshots redirect it). Same rule as `keymate_platform::paths::data_dir`.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(d).join("KeyMate");
    }
    if cfg!(target_os = "macos") {
        if let Some(h) = std::env::var_os("HOME") {
            return PathBuf::from(h).join("Library/Application Support/KeyMate");
        }
    }
    std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("AppData").join("Local"))
        .unwrap_or_else(std::env::temp_dir)
        .join("KeyMate")
}

/// Result of [`ConfigStore::load`]: always a usable, validated configuration.
#[derive(Debug, Clone)]
pub struct LoadResult {
    pub config: KeyMateConfig,
    /// What happened when the file could not be used as-is (`LastRecoveryMessage`). `None` for a clean load.
    pub recovery_message: Option<String>,
    /// Schema version found in the file (`None` when no file existed or it could not be read).
    pub original_version: Option<i32>,
}

/// Atomic, validated configuration file.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    path: PathBuf,
}

/// Loads the configuration at `path` (see [`ConfigStore::load`]).
pub fn load(path: impl AsRef<Path>) -> LoadResult {
    ConfigStore::new(path).load()
}

impl ConfigStore {
    pub fn new(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        ConfigStore {
            path: std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
        }
    }

    /// The store at [`default_path`].
    pub fn open_default() -> Self {
        Self::new(default_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut s = self.path.clone().into_os_string();
        s.push(suffix);
        PathBuf::from(s)
    }

    /// Path of the rolling backup (`config.json.bak`).
    pub fn backup_path(&self) -> PathBuf {
        self.sibling(".bak")
    }

    /// Loads the configuration. Never fails: falls back to the backup and then to defaults, leaving the original
    /// file untouched.
    pub fn load(&self) -> LoadResult {
        if !self.path.exists() {
            return LoadResult {
                config: KeyMateConfig::create_default(),
                recovery_message: None,
                original_version: None,
            };
        }
        match read(&self.path) {
            Ok((config, version)) => {
                let mut message = None;
                if version < KeyMateConfig::CURRENT_SCHEMA_VERSION {
                    // Keep the pre-migration file so a downgrade or a migration bug never loses the user's settings.
                    let preserved = self.sibling(&format!(".v{version}.bak"));
                    if !preserved.exists() {
                        // A failed copy only loses the safety copy, never the configuration itself.
                        let _ = fs::copy(&self.path, &preserved);
                    }
                    let name = preserved
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    message = Some(format!(
                        "{MSG_UPGRADED_PREFIX}{version}; the original was preserved as {name}."
                    ));
                }
                LoadResult {
                    config,
                    recovery_message: message,
                    original_version: Some(version),
                }
            }
            Err(_) => {
                let backup = self.backup_path();
                if backup.exists() {
                    if let Ok((config, _)) = read(&backup) {
                        return LoadResult {
                            config,
                            recovery_message: Some(MSG_BACKUP_LOADED.into()),
                            original_version: None,
                        };
                    }
                }
                LoadResult {
                    config: KeyMateConfig::create_default(),
                    recovery_message: Some(MSG_DEFAULTS_LOADED.into()),
                    original_version: None,
                }
            }
        }
    }

    /// Validates and atomically writes `config`.
    pub fn save(&self, config: &KeyMateConfig) -> Result<()> {
        config.validate()?;
        let json = config.to_json();
        let directory = self
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        fs::create_dir_all(&directory)?;
        let file_name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "config.json".into());
        let temp = directory.join(format!(".{file_name}.{}.tmp", crate::time::new_guid_n()));
        let result = (|| -> Result<()> {
            {
                let mut f = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temp)?;
                f.write_all(json.as_bytes())?;
                f.sync_all()?;
            }
            read(&temp)?;
            if self.path.exists() {
                // Do not replace a known-good backup with a corrupt source configuration.
                let source_valid = read(&self.path).is_ok();
                if source_valid {
                    replace_file(&self.path, &self.backup_path(), &directory)?;
                } else {
                    let corrupt = self.sibling(&format!(
                        ".corrupt-{}",
                        crate::time::UtcDateTime::now().compact()
                    ));
                    copy_new(&self.path, &corrupt)?;
                }
            }
            fs::rename(&temp, &self.path)?;
            Ok(())
        })();
        if temp.exists() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    /// Reads, validates (migrating if needed) and saves a configuration from another file.
    pub fn import(&self, source: impl AsRef<Path>) -> Result<KeyMateConfig> {
        let (config, _) = read(source.as_ref())?;
        self.save(&config)?;
        Ok(config)
    }

    /// Writes `config` to `destination` with the same atomic procedure.
    pub fn export(&self, config: &KeyMateConfig, destination: impl AsRef<Path>) -> Result<()> {
        ConfigStore::new(destination).save(config)
    }

    /// Saves and returns the default configuration.
    pub fn reset(&self) -> Result<KeyMateConfig> {
        let defaults = KeyMateConfig::create_default();
        self.save(&defaults)?;
        Ok(defaults)
    }
}

/// Copies `source` to a new file `destination` (fails if it exists).
fn copy_new(source: &Path, destination: &Path) -> Result<()> {
    let mut input = File::open(source)?;
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    std::io::copy(&mut input, &mut out)?;
    out.sync_all()?;
    Ok(())
}

/// Replaces `backup` with a copy of `current` via a temp file + rename, so neither file is ever missing or partial.
fn replace_file(current: &Path, backup: &Path, directory: &Path) -> Result<()> {
    let temp = directory.join(format!(".bak.{}.tmp", crate::time::new_guid_n()));
    let r = copy_new(current, &temp).and_then(|_| fs::rename(&temp, backup).map_err(Error::from));
    if temp.exists() {
        let _ = fs::remove_file(&temp);
    }
    r
}

/// Reads, migrates and validates a configuration file. Returns the configuration and the file's original version.
pub fn read(path: &Path) -> Result<(KeyMateConfig, i32)> {
    let mut file = File::open(path)?;
    if file.metadata()?.len() > MAX_CONFIG_BYTES {
        return Err(Error::invalid("Configuration exceeds size limit."));
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)?;
    parse(&bytes)
}

/// Parses, migrates and validates configuration JSON (the body of `ConfigStore.Read`).
pub fn parse(bytes: &[u8]) -> Result<(KeyMateConfig, i32)> {
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(Error::invalid("Configuration exceeds size limit."));
    }
    // System.Text.Json skips a UTF-8 byte order mark.
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
    let mut root = parse_strict(bytes, MAX_DEPTH)?;
    let obj = root
        .as_object_mut()
        .ok_or_else(|| Error::invalid("Configuration must be an object."))?;
    let version_key = obj
        .keys()
        .find(|k| k.eq_ignore_ascii_case("SchemaVersion"))
        .cloned();
    let version = match version_key.as_ref().and_then(|k| obj.get(k)) {
        None | Some(Value::Null) => 1,
        Some(Value::Number(n)) => n
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| Error::invalid("Invalid schema version."))?,
        Some(_) => return Err(Error::invalid("Invalid schema version.")),
    };
    if !(1..=KeyMateConfig::CURRENT_SCHEMA_VERSION).contains(&version) {
        return Err(Error::invalid("Unsupported configuration version."));
    }
    if let Some(k) = version_key {
        obj.remove(&k);
    }
    obj.insert(
        "SchemaVersion".into(),
        Value::from(KeyMateConfig::CURRENT_SCHEMA_VERSION),
    );
    canonicalize(&mut root, CONFIG);
    let mut config: KeyMateConfig = serde_json::from_value(root)?;
    if version < 3
        && config.saved_layouts.is_empty()
        && config
            .profiles
            .iter()
            .any(|p| p.workspace.is_some_and(|w| w.is_valid()))
    {
        let mut migrated = SavedLayout {
            name: "Migrated layout".into(),
            preset: WorkspacePreset::Custom,
            assignments: Vec::new(),
        };
        for p in config
            .profiles
            .iter()
            .filter(|p| p.workspace.is_some_and(|w| w.is_valid()))
        {
            migrated.assignments.push(WorkspaceAssignment {
                user_id: p.id.clone(),
                monitor_id: p.monitor_id.clone(),
                monitor_bounds: None,
                region: p.workspace.unwrap_or_default(),
                restricted: p.restrict_to_workspace,
                fallback: false,
            });
        }
        config.active_layout = Some(migrated.name.clone());
        config.saved_layouts.push(migrated);
    }
    config.validate()?;
    Ok((config, version))
}

/// Finds a saved layout by name (case-insensitive, like the C# layout lookups).
pub fn find_layout<'a>(config: &'a KeyMateConfig, name: &str) -> Option<&'a SavedLayout> {
    config
        .saved_layouts
        .iter()
        .find(|l| eq_ignore_case(&l.name, name))
}
