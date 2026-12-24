//! Serializable results (`--json`). Field names match the C# 0.2.0 output so existing scripts keep working.

use serde::Serialize;
use std::time::{SystemTime, UNIX_EPOCH};

/// Result of one recovery pass.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct RecoveryReport {
    pub timestamp_utc: String,
    pub trigger: String,
    pub cursor_marker_existed: bool,
    pub cursor_marker_pid: Option<u32>,
    pub cursor_state_before: String,
    pub cursor_restore_called: bool,
    pub cursor_restore_succeeded: bool,
    pub cursor_state_after: String,
    pub released_inputs: Vec<String>,
    pub stopped_app_processes: u32,
    pub killed_hook32_hosts: u32,
    pub cleared_files: Vec<String>,
    pub notes: Vec<String>,
    /// Wall time of the recovery pass itself.
    pub elapsed_ms: f64,
    /// Watchdog only: time from detecting the KeyMate exit/hang to input being restored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detect_to_restored_ms: Option<f64>,
}

impl RecoveryReport {
    pub fn new(trigger: impl Into<String>) -> Self {
        Self {
            timestamp_utc: iso_utc_now(),
            trigger: trigger.into(),
            ..Self::default()
        }
    }

    /// Healthy unless the system arrow still looks like KeyMate's blank cursor.
    pub fn healthy(&self) -> bool {
        self.cursor_state_after != "hidden"
    }

    /// One log line. Never contains typed text: only states, key names and counts.
    pub fn log_line(&self) -> String {
        format!(
            "{} trigger={} marker={} cursor={}->{} released=[{}] app={} hook32={} cleared={} elapsed_ms={:.1}{}",
            self.timestamp_utc,
            self.trigger,
            if self.cursor_marker_existed { "True" } else { "False" },
            self.cursor_state_before,
            self.cursor_state_after,
            self.released_inputs.join(","),
            self.stopped_app_processes,
            self.killed_hook32_hosts,
            self.cleared_files.len(),
            self.elapsed_ms,
            self.detect_to_restored_ms.map(|m| format!(" detect_to_restored_ms={m:.1}")).unwrap_or_default()
        )
    }

    pub fn human(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!(
            "Cursor marker present: {}\n",
            if self.cursor_marker_existed {
                "yes (KeyMate had hidden the cursors)"
            } else {
                "no"
            }
        ));
        s.push_str(&format!(
            "System cursors: {} -> {}{}\n",
            self.cursor_state_before,
            self.cursor_state_after,
            if self.cursor_restore_called {
                " (scheme reloaded)"
            } else {
                ""
            }
        ));
        s.push_str(&format!(
            "Stuck input released: {}\n",
            if self.released_inputs.is_empty() {
                "none".to_string()
            } else {
                self.released_inputs.join(", ")
            }
        ));
        s.push_str(&format!(
            "KeyMate processes stopped: {}; KeyMate.Hook32Host stopped: {}\n",
            self.stopped_app_processes, self.killed_hook32_hosts
        ));
        s.push_str(&format!("Files cleared: {}\n", self.cleared_files.len()));
        for n in &self.notes {
            s.push_str(&format!("Note: {n}\n"));
        }
        s.push_str(if self.healthy() {
            "Normal Windows input is restored."
        } else {
            "Cursors still appear hidden; sign out and back in to reset them."
        });
        s
    }
}

/// `--status` output.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct StatusReport {
    pub cursor_state: String,
    pub cursor_marker: bool,
    /// KeyMate.exe (and legacy KeyMate.App.exe) processes in this session.
    pub key_mate_app_processes: u32,
    pub hook32_host_processes: u32,
    pub inputs_down: Vec<String>,
    pub heartbeats: Vec<String>,
}

impl StatusReport {
    pub fn human(&self) -> String {
        let down = if self.inputs_down.is_empty() {
            "none".to_string()
        } else {
            self.inputs_down.join(", ")
        };
        format!(
            "Cursor: {}\nHidden-cursor marker: {}\nKeyMate processes: {}\nKeyMate.Hook32Host processes: {}\nKeys/buttons down: {}\nHeartbeat files: {}",
            self.cursor_state,
            if self.cursor_marker { "present" } else { "absent" },
            self.key_mate_app_processes,
            self.hook32_host_processes,
            down,
            self.heartbeats.len()
        )
    }
}

/// UTC timestamp in the round-trip ("o") shape: `2026-12-24T06:30:29.2826385Z`.
pub fn iso_utc_now() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    iso_utc(d.as_secs() as i64, d.subsec_nanos())
}

pub fn iso_utc(unix_secs: i64, nanos: u32) -> String {
    let days = unix_secs.div_euclid(86_400);
    let rem = unix_secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:07}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        nanos / 100
    )
}

/// Compact stamp for backup file names: `yyyyMMddHHmmssfff`.
pub fn file_stamp_now() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (y, m, day) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!(
        "{y:04}{m:02}{day:02}{:02}{:02}{:02}{:03}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        d.subsec_millis()
    )
}

/// Howard Hinnant's days-from-civil inverse (proleptic Gregorian).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_format_matches_dotnet_roundtrip() {
        assert_eq!(iso_utc(0, 0), "1970-01-01T00:00:00.0000000Z");
        // 2026-12-24T06:30:29.2826385Z
        assert_eq!(
            iso_utc(1_798_093_829, 282_638_500),
            "2026-12-24T06:30:29.2826385Z"
        );
        assert_eq!(iso_utc(951_782_400, 0), "2000-02-29T00:00:00.0000000Z");
    }

    #[test]
    fn json_uses_csharp_field_names() {
        let mut r = RecoveryReport::new("t");
        r.cursor_state_after = "normal".into();
        let v: serde_json::Value = serde_json::to_value(&r).unwrap();
        for k in [
            "TimestampUtc",
            "Trigger",
            "CursorMarkerExisted",
            "CursorMarkerPid",
            "CursorStateBefore",
            "CursorRestoreCalled",
            "CursorRestoreSucceeded",
            "CursorStateAfter",
            "ReleasedInputs",
            "StoppedAppProcesses",
            "KilledHook32Hosts",
            "ClearedFiles",
            "Notes",
        ] {
            assert!(v.get(k).is_some(), "missing {k}");
        }
        let s = serde_json::to_value(StatusReport::default()).unwrap();
        for k in [
            "CursorState",
            "CursorMarker",
            "KeyMateAppProcesses",
            "Hook32HostProcesses",
            "InputsDown",
            "Heartbeats",
        ] {
            assert!(s.get(k).is_some(), "missing {k}");
        }
    }

    #[test]
    fn healthy_and_log_line() {
        let mut r = RecoveryReport::new("manual");
        r.cursor_state_after = "hidden".into();
        assert!(!r.healthy());
        r.cursor_state_after = "normal".into();
        r.released_inputs = vec!["RShift".into(), "LeftButton".into()];
        assert!(r.healthy());
        let line = r.log_line();
        assert!(line.contains("trigger=manual"));
        assert!(line.contains("released=[RShift,LeftButton]"));
        assert!(r.human().contains("Normal Windows input is restored."));
    }

    #[test]
    fn file_stamp_shape() {
        let s = file_stamp_now();
        assert_eq!(s.len(), 17);
        assert!(s.chars().all(|c| c.is_ascii_digit()));
    }
}
