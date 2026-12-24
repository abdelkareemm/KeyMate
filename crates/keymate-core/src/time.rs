//! Small time and identifier helpers (no external crates).
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Calendar date/time in UTC with 100 ns ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UtcDateTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub ticks: u32,
}

impl UtcDateTime {
    pub fn now() -> Self {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self::from_unix(since.as_secs() as i64, since.subsec_nanos())
    }

    pub fn from_unix(secs: i64, nanos: u32) -> Self {
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        // Howard Hinnant's civil_from_days.
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let year = yoe + era * 400 + i64::from(month <= 2);
        UtcDateTime {
            year,
            month,
            day,
            hour: (rem / 3600) as u32,
            minute: (rem % 3600 / 60) as u32,
            second: (rem % 60) as u32,
            ticks: nanos / 100,
        }
    }

    /// `yyyyMMddHHmmssfffffff` (the C# corrupt-file suffix format).
    pub fn compact(&self) -> String {
        format!(
            "{:04}{:02}{:02}{:02}{:02}{:02}{:07}",
            self.year, self.month, self.day, self.hour, self.minute, self.second, self.ticks
        )
    }

    /// Universal sortable format (`u`): `yyyy-MM-dd HH:mm:ssZ`.
    pub fn sortable(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A random 128-bit identifier as 32 lowercase hex digits (C# `Guid.ToString("N")` shape).
pub fn new_guid_n() -> String {
    let mut out = String::with_capacity(32);
    for half in 0..2u64 {
        let mut h = RandomState::new().build_hasher();
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        h.write_u128(since.as_nanos());
        h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        h.write_u64(half);
        h.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        let t = UtcDateTime::from_unix(0, 0);
        assert_eq!(t.compact(), "19700101000000".to_string() + "0000000");
        let t = UtcDateTime::from_unix(1_798_106_500, 252_744_100); // 2026-12-24T10:01:40.2527441Z
        assert_eq!(t.compact(), "202612241001402527441");
        assert_eq!(t.sortable(), "2026-12-24 10:01:40Z");
        let leap = UtcDateTime::from_unix(951_782_400, 0); // 2000-02-29
        assert_eq!((leap.year, leap.month, leap.day), (2000, 2, 29));
    }

    #[test]
    fn guids_are_unique_hex() {
        let a = new_guid_n();
        let b = new_guid_n();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
