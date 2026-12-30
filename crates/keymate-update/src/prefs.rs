//! The updater's small settings file, `update.json` in KeyMate's data folder. It is separate from `config.json` so
//! the C#-compatible configuration schema is untouched.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Look for updates in the background (about 30 s after start, then every 6 h).
    pub auto_check: bool,
    /// Build number the person chose "Skip this version" for; 0 for none.
    pub skipped_build: u32,
    /// ETag of the last GitHub releases answer (sent as `If-None-Match`).
    pub etag: String,
    /// Unix seconds of the last successful check.
    pub last_check: u64,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            auto_check: true,
            skipped_build: 0,
            etag: String::new(),
            last_check: 0,
        }
    }
}

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("update.json")
}

impl Prefs {
    /// Missing or unreadable files give the defaults.
    pub fn load(data_dir: &Path) -> Prefs {
        std::fs::read(path(data_dir))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> crate::Result<()> {
        let p = path(data_dir);
        let _ = std::fs::create_dir_all(data_dir);
        let tmp = p.with_extension("json.tmp");
        let text = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| format!("could not save update settings: {e}"))?;
        std::fs::rename(&tmp, &p).map_err(|e| format!("could not save update settings: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_round_trip() {
        let d = std::env::temp_dir().join(format!("km-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let p = Prefs::load(&d);
        assert!(p.auto_check, "automatic checks default to on");
        let q = Prefs {
            auto_check: false,
            skipped_build: 7,
            etag: "\"x\"".into(),
            last_check: 5,
        };
        q.save(&d).unwrap();
        assert_eq!(Prefs::load(&d), q);
        std::fs::write(path(&d), b"{ nonsense").unwrap();
        assert_eq!(Prefs::load(&d), Prefs::default());
        std::fs::write(path(&d), br#"{"skipped_build": 3}"#).unwrap();
        assert!(Prefs::load(&d).auto_check);
        let _ = std::fs::remove_dir_all(&d);
    }
}
