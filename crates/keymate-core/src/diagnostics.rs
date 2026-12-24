//! Diagnostic report model (port of the dashboard's `DiagnosticText`). The report holds counters, states and
//! settings only: it never contains typed text, key codes or clipboard content.
use serde::Serialize;

/// Router counters shown in the report (a copy of the router's stats; filled by the app).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RouterCounters {
    pub mouse_routing: bool,
    pub keyboard_routing: bool,
    pub hook32: bool,
    pub blocked_mouse: u64,
    pub injected_mouse: u64,
    pub background_clicks: u64,
    pub key_queries: u64,
    pub keys_native: u64,
    pub keys_posted: u64,
    pub keys_coordinated: u64,
    pub hook_timeouts: u64,
    pub last_fail_open: Option<String>,
}

/// Everything in a diagnostic report. Serializable to JSON; [`DiagnosticsReport::to_text`] gives the same text
/// layout as the C# dashboard export.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct DiagnosticsReport {
    /// Local time in `yyyy-MM-dd HH:mm:ssZ` ("u") format.
    pub generated: String,
    pub version: String,
    pub sharing: bool,
    pub input_service_running: bool,
    pub input_service_error: Option<String>,
    pub router_available: bool,
    pub emergency_shortcut_registered: bool,
    /// `None` when the router is not running.
    pub router: Option<RouterCounters>,
    /// The app's own last fail-open reason, used when the router reports none.
    pub last_fail_open: Option<String>,
    /// The routing settings JSON (compact).
    pub routing_options: String,
    pub packets: u64,
    pub malformed_packets: u64,
    pub forwarded_packets: u64,
    pub coalesced_moves: u64,
    pub dropped_packets: u64,
    pub unattributed_packets: u64,
    pub routed_events: u64,
    /// UI dispatch latency samples in microseconds (only the percentiles are printed).
    #[serde(skip)]
    pub dispatch_latency_us: Vec<f64>,
    pub dispatch_p50_us: f64,
    pub dispatch_p95_us: f64,
    pub dispatch_p99_us: f64,
    pub dispatch_samples: usize,
    pub devices_connected: usize,
    pub devices_total: usize,
    pub assignments: usize,
    pub profiles: usize,
    pub working_set_bytes: u64,
    pub cpu_seconds: f64,
    pub uptime_seconds: f64,
    pub watchdog_heartbeat: bool,
}

/// Percentile as the dashboard computes it: `sorted[min(n-1, floor(n*p))]`, 0 for no samples.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() as f64 * p) as usize).min(sorted.len() - 1);
    sorted[i]
}

/// Invariant `N0` formatting (thousands separators).
pub fn group_thousands(v: u64) -> String {
    let digits = v.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The closing line of every report.
pub const PRIVACY_LINE: &str = "No typed text, key codes or clipboard content are included.";

impl DiagnosticsReport {
    /// Computes the dispatch percentiles from `dispatch_latency_us`.
    pub fn compute_latency(&mut self) {
        let mut sorted = self.dispatch_latency_us.clone();
        sorted.sort_by(f64::total_cmp);
        self.dispatch_p50_us = percentile(&sorted, 0.5);
        self.dispatch_p95_us = percentile(&sorted, 0.95);
        self.dispatch_p99_us = percentile(&sorted, 0.99);
        self.dispatch_samples = sorted.len();
    }

    pub fn to_json(&self) -> String {
        crate::json::to_net_pretty(self).unwrap_or_default()
    }

    /// The text report, lines joined with CRLF like the C# export.
    pub fn to_text(&self) -> String {
        let n = group_thousands;
        let opt = |b: Option<bool>| b.map(|v| if v { "True" } else { "False" }).unwrap_or("");
        let optn = |v: Option<u64>| v.map(|x| x.to_string()).unwrap_or_default();
        let r = self.router.as_ref();
        let fail_open = r
            .and_then(|r| r.last_fail_open.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| self.last_fail_open.clone())
            .unwrap_or_else(|| "none".into());
        let version = if self.version.is_empty() {
            String::new()
        } else {
            format!(" {}", self.version)
        };
        let lines = [
            format!("KeyMate{version} diagnostics {}", self.generated),
            format!("State: {}", if self.sharing { "Sharing" } else { "Stopped" }),
            format!(
                "Input service: {}; router {}",
                if self.input_service_running { "running".to_string() } else { format!("unavailable {}", self.input_service_error.as_deref().unwrap_or("")) },
                if self.router_available { "available" } else { "unavailable" }
            ),
            format!("Emergency shortcut registered: {}", if self.emergency_shortcut_registered { "True" } else { "False" }),
            format!("Router: mouse {}, keyboard {}, hook32 {}", opt(r.map(|r| r.mouse_routing)), opt(r.map(|r| r.keyboard_routing)), opt(r.map(|r| r.hook32))),
            format!(
                "Router counters: blocked {}, injected {}, background clicks {}, key queries {}, native {}, posted {}, coordinated {}, hook timeouts {}",
                optn(r.map(|r| r.blocked_mouse)),
                optn(r.map(|r| r.injected_mouse)),
                optn(r.map(|r| r.background_clicks)),
                optn(r.map(|r| r.key_queries)),
                optn(r.map(|r| r.keys_native)),
                optn(r.map(|r| r.keys_posted)),
                optn(r.map(|r| r.keys_coordinated)),
                optn(r.map(|r| r.hook_timeouts)),
            ),
            format!("Last fail-open: {fail_open}"),
            format!("Routing options: {}", self.routing_options),
            format!(
                "Packets {}, malformed {}, forwarded {}, coalesced {}, dropped {}, unattributed {}",
                n(self.packets),
                n(self.malformed_packets),
                n(self.forwarded_packets),
                n(self.coalesced_moves),
                n(self.dropped_packets),
                n(self.unattributed_packets)
            ),
            format!(
                "Assigned events handled by UI: {}; UI dispatch p50 {:.2} us, p95 {:.2} us, p99 {:.2} us ({} samples)",
                n(self.routed_events),
                self.dispatch_p50_us,
                self.dispatch_p95_us,
                self.dispatch_p99_us,
                n(self.dispatch_samples as u64)
            ),
            format!("Devices: {} connected of {}; assignments {}; profiles {}", self.devices_connected, self.devices_total, self.assignments, self.profiles),
            format!(
                "Process working set {:.1} MiB; CPU {:.2} s over {:.0} s",
                self.working_set_bytes as f64 / 1_048_576.0,
                self.cpu_seconds,
                self.uptime_seconds
            ),
            format!("Watchdog heartbeat: {}", if self.watchdog_heartbeat { "True" } else { "False" }),
            PRIVACY_LINE.to_string(),
        ];
        lines.join("\r\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_text_and_percentiles() {
        let mut r = DiagnosticsReport {
            generated: "2026-12-24 10:00:00Z".into(),
            packets: 1234567,
            dispatch_latency_us: vec![3.0, 1.0, 2.0, 4.0],
            ..Default::default()
        };
        r.compute_latency();
        assert_eq!(
            (r.dispatch_p50_us, r.dispatch_p99_us, r.dispatch_samples),
            (3.0, 4.0, 4)
        );
        let text = r.to_text();
        assert!(text.starts_with("KeyMate diagnostics 2026-12-24 10:00:00Z\r\nState: Stopped"));
        assert!(text.contains("Packets 1,234,567, malformed 0"));
        assert!(text.contains("Last fail-open: none"));
        assert!(text.ends_with(PRIVACY_LINE));
        assert!(!r.to_json().contains("DispatchLatencyUs"));
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1000), "1,000");
    }
}
