//! Lock-free latency recorder: a ring of the last 8192 samples (QPC ticks), summarized as average and p99 in µs.
//! Written by the input thread only, read by any thread.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

const N: usize = 8192;

pub(crate) struct LatencyRecorder {
    ring: Box<[AtomicU32]>,
    count: AtomicU64,
}

impl LatencyRecorder {
    pub fn new() -> Self {
        Self {
            ring: (0..N).map(|_| AtomicU32::new(0)).collect(),
            count: AtomicU64::new(0),
        }
    }

    /// Adds a sample in QPC ticks.
    #[inline]
    pub fn add(&self, ticks: i64) {
        let i = self.count.fetch_add(1, Relaxed) as usize % N;
        self.ring[i].store(ticks.clamp(0, u32::MAX as i64) as u32, Relaxed);
    }

    pub fn reset(&self) {
        self.count.store(0, Relaxed);
    }

    /// (average µs, p99 µs). Allocates (reader side only).
    pub fn summary(&self) -> (f64, f64) {
        let n = (self.count.load(Relaxed) as usize).min(N);
        if n == 0 {
            return (0.0, 0.0);
        }
        let mut v: Vec<u32> = self.ring[..n].iter().map(|a| a.load(Relaxed)).collect();
        let avg = v.iter().map(|&x| x as f64).sum::<f64>() / n as f64;
        v.sort_unstable();
        let p99 = v[((n as f64 * 0.99).ceil() as usize).clamp(1, n) - 1] as f64;
        (
            crate::util::qpc_to_us(avg as i64),
            crate::util::qpc_to_us(p99 as i64),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn summary_of_samples() {
        let r = LatencyRecorder::new();
        assert_eq!(r.summary(), (0.0, 0.0));
        let f = crate::util::qpc_freq();
        for _ in 0..99 {
            r.add(f / 1_000_000 * 10); // 10 µs
        }
        r.add(f / 1000); // 1 ms
        let (avg, p99) = r.summary();
        assert!(avg > 10.0 && avg < 30.0, "{avg}");
        assert!((9.0..=11.0).contains(&p99), "{p99}");
    }
}
