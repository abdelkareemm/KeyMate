//! Developer console (`KeyMate -dev` / `--dev`): a live, timestamped log of what the app is doing.
//!
//! Off by default, so a normal launch shows no terminal at all. With `-dev` the log goes to a console
//! (the terminal KeyMate was started from, or a new one) and to `logs/dev.log` in the data folder.
//! Never logs typed text or key characters.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static ON: AtomicBool = AtomicBool::new(false);
static START: OnceLock<Instant> = OnceLock::new();
static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

/// Logs a line when the developer console is on: `dev!("category", "format {}", args)`.
macro_rules! dev {
    ($cat:expr, $($t:tt)*) => {
        if $crate::devlog::enabled() {
            $crate::devlog::write($cat, &format!($($t)*));
        }
    };
}

pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn path() -> std::path::PathBuf {
    crate::config::data_dir().join("logs").join("dev.log")
}

/// Turns the developer console on: opens (or attaches to) a console and starts `logs/dev.log`.
pub fn enable() {
    START.get_or_init(Instant::now);
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = std::fs::File::create(&p).ok();
    ON.store(true, Ordering::Relaxed);
    crate::platform::open_dev_console(&p);
    write(
        "dev",
        &format!(
            "KeyMate {} developer console. Log file: {}",
            env!("CARGO_PKG_VERSION"),
            p.display()
        ),
    );
    write(
        "dev",
        &format!(
            "{} {} | pid {} | data {}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::process::id(),
            crate::config::data_dir().display()
        ),
    );
}

pub fn write(cat: &str, msg: &str) {
    let t = START.get_or_init(Instant::now).elapsed();
    let line = format!(
        "{:>7}.{:03} {:<9} {msg}",
        t.as_secs(),
        t.subsec_millis(),
        cat
    );
    // Printing fails silently when there is no console (e.g. launched from Finder); the file still has it.
    let _ = writeln!(std::io::stdout().lock(), "{line}");
    if let Some(f) = FILE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = writeln!(f, "{line}");
    }
}

/// True for `-dev`, `--dev` and `/dev` (any case).
pub fn is_dev_arg(a: &str) -> bool {
    matches!(a.to_ascii_lowercase().as_str(), "-dev" | "--dev" | "/dev")
}

/// Remembers the last value per key so periodic dumps only print what changed.
#[derive(Default)]
pub struct Changes(std::collections::BTreeMap<String, String>);

impl Changes {
    pub const fn new() -> Self {
        Self(std::collections::BTreeMap::new())
    }

    /// Returns true (and stores it) when `value` differs from the last value for `key`.
    pub fn changed(&mut self, key: &str, value: &str) -> bool {
        if self.0.get(key).is_some_and(|v| v == value) {
            return false;
        }
        self.0.insert(key.to_string(), value.to_string());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_args() {
        for a in ["-dev", "--dev", "/DEV", "-Dev"] {
            assert!(is_dev_arg(a), "{a}");
        }
        for a in ["dev", "--devices", "-d"] {
            assert!(!is_dev_arg(a), "{a}");
        }
    }

    #[test]
    fn changes_only_report_differences() {
        let mut c = Changes::default();
        assert!(c.changed("a", "1"));
        assert!(!c.changed("a", "1"));
        assert!(c.changed("a", "2"));
        assert!(c.changed("b", "2"));
    }
}
