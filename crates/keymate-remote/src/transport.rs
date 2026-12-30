//! Host-side video transport: the outgoing queue (control records always go before video; video is bounded and
//! drops stale frames) and the congestion controller that turns the viewer's [`Report`]s into a target bitrate and
//! a limit on the bytes in flight.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::proto::Report;

/// Video frames waiting for the socket, at most this many (a frame older than ~3 intervals is stale).
pub const MAX_QUEUED_FRAMES: usize = 3;

pub struct VideoItem {
    pub record: Vec<u8>,
    pub keyframe: bool,
    /// Payload size, the unit of the viewer's byte counter.
    pub payload: usize,
}

#[derive(Default)]
struct Inner {
    ctrl: VecDeque<Vec<u8>>,
    video: VecDeque<VideoItem>,
    /// Deltas are dropped until the next keyframe (their reference was thrown away).
    waiting_key: bool,
    /// The producer has to be told to make a keyframe.
    need_key: bool,
    closed: bool,
    dropped: u64,
}

/// What [`OutQueue::pop`] returns.
pub enum Pop {
    Control(Vec<u8>),
    Video(VideoItem),
    Closed,
    Idle,
}

/// Outgoing records of one connection. Control records (pong, permission, bye) never wait behind video.
#[derive(Default)]
pub struct OutQueue {
    inner: Mutex<Inner>,
    cv: Condvar,
}

impl OutQueue {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn push_control(&self, record: Vec<u8>) {
        self.lock().ctrl.push_back(record);
        self.cv.notify_one();
    }

    /// Queues a video frame. When the queue is full the stale frames are thrown away: a keyframe replaces
    /// everything, a delta frame is dropped together with the queue, and the following deltas too until a
    /// keyframe arrives (`take_need_key` tells the producer to make one). Returns false if `item` was dropped.
    pub fn push_video(&self, item: VideoItem) -> bool {
        let mut g = self.lock();
        if g.closed {
            return false;
        }
        let mut kept = true;
        if item.keyframe {
            g.waiting_key = false;
        } else if g.waiting_key {
            g.dropped += 1;
            return false;
        }
        if g.video.len() >= MAX_QUEUED_FRAMES {
            let n = g.video.len() as u64;
            g.dropped += n;
            g.video.clear();
            if !item.keyframe {
                g.waiting_key = true;
                g.need_key = true;
                g.dropped += 1;
                kept = false;
            }
        }
        if kept {
            g.video.push_back(item);
        }
        drop(g);
        self.cv.notify_one();
        kept
    }

    /// True once after frames were dropped that a decoder needs.
    pub fn take_need_key(&self) -> bool {
        std::mem::take(&mut self.lock().need_key)
    }

    pub fn queued_frames(&self) -> usize {
        self.lock().video.len()
    }

    pub fn dropped(&self) -> u64 {
        self.lock().dropped
    }

    pub fn close(&self) {
        self.lock().closed = true;
        self.cv.notify_all();
    }

    /// Next record to write: control first. Waits up to `wait` for one.
    pub fn pop(&self, wait: Duration) -> Pop {
        let mut g = self.lock();
        loop {
            if let Some(c) = g.ctrl.pop_front() {
                return Pop::Control(c);
            }
            if let Some(v) = g.video.pop_front() {
                return Pop::Video(v);
            }
            if g.closed {
                return Pop::Closed;
            }
            let (ng, t) = self
                .cv
                .wait_timeout(g, wait)
                .unwrap_or_else(|p| p.into_inner());
            g = ng;
            if t.timed_out() && g.ctrl.is_empty() && g.video.is_empty() {
                return if g.closed { Pop::Closed } else { Pop::Idle };
            }
        }
    }

    /// Wakes the writer without queueing anything (used to make it notice a flag).
    pub fn poke(&self) {
        self.cv.notify_all();
    }
}

/// Delivery-rate and delay based bitrate control (GCC/BBR flavoured): the bitrate follows the rate the viewer
/// actually receives; a growing delay trend, a standing queue or dropped frames pull it down, quiet reports let it
/// grow again.
pub struct Congestion {
    min_kbps: f64,
    max_kbps: f64,
    target_kbps: f64,
    /// Viewer's byte counter at the previous report, for the delivery rate.
    prev_bytes: u64,
    prev_t: Option<Instant>,
    /// Smoothed delivery rate in kbit/s while the host was sending enough to measure it.
    rate_kbps: f64,
    /// Highest recent delivery rate (the link capacity seen so far), decays slowly.
    peak_kbps: f64,
    trend_ewma_us: f64,
    hold_until: Instant,
    min_rtt_ms: f64,
    last_dropped: u64,
}

impl Congestion {
    pub fn new(start_kbps: u32, min_kbps: u32, max_kbps: u32) -> Congestion {
        Congestion {
            min_kbps: min_kbps as f64,
            max_kbps: max_kbps as f64,
            target_kbps: start_kbps as f64,
            prev_bytes: 0,
            prev_t: None,
            rate_kbps: 0.0,
            peak_kbps: 0.0,
            trend_ewma_us: 0.0,
            hold_until: Instant::now(),
            min_rtt_ms: 200.0,
            last_dropped: 0,
        }
    }

    pub fn target_kbps(&self) -> u32 {
        self.target_kbps as u32
    }

    pub fn note_rtt(&mut self, ms: u32) {
        self.min_rtt_ms = if self.min_rtt_ms >= 199.0 {
            ms as f64
        } else {
            self.min_rtt_ms.min(ms as f64).max(0.5)
        };
    }

    /// Bytes the host may have in flight (sent but not yet reported received).
    pub fn window_bytes(&self) -> u64 {
        let bw = self.peak_kbps.max(self.target_kbps) * 1000.0 / 8.0;
        let rtt = self.min_rtt_ms.max(5.0) / 1000.0;
        // two frames at the target, or what the link carries during one round trip plus ~60 ms of queue
        let floor = (self.target_kbps * 1000.0 / 8.0 / 15.0 * 2.0).max(64_000.0);
        (bw * (rtt + 0.06)).max(floor) as u64
    }

    /// Feeds one report; `dropped` is the host's own count of frames it dropped from its queue so far.
    pub fn on_report(&mut self, r: &Report, dropped: u64, now: Instant) {
        // delivery rate between reports
        if let Some(pt) = self.prev_t {
            let dt = now.duration_since(pt).as_secs_f64();
            if dt > 0.02 && r.bytes_total >= self.prev_bytes {
                let sample = (r.bytes_total - self.prev_bytes) as f64 * 8.0 / 1000.0 / dt;
                self.prev_bytes = r.bytes_total;
                self.prev_t = Some(now);
                if r.frames > 0 {
                    self.rate_kbps = if self.rate_kbps == 0.0 {
                        sample
                    } else {
                        0.7 * self.rate_kbps + 0.3 * sample
                    };
                    self.peak_kbps = (self.peak_kbps * 0.995).max(self.rate_kbps);
                }
            }
        } else {
            self.prev_bytes = r.bytes_total;
            self.prev_t = Some(now);
        }
        if r.frames == 0 {
            return;
        }
        self.trend_ewma_us = 0.6 * self.trend_ewma_us + 0.4 * r.delay_trend_us as f64;
        let new_drops = dropped > self.last_dropped;
        self.last_dropped = dropped;
        let overuse = self.trend_ewma_us > 4000.0 || new_drops;
        if overuse {
            if now >= self.hold_until {
                let base = if self.rate_kbps > 0.0 {
                    self.rate_kbps
                } else {
                    self.target_kbps
                };
                self.target_kbps = (base * 0.85).min(self.target_kbps).max(self.min_kbps);
                self.hold_until = now + Duration::from_millis(250);
            }
        } else if now >= self.hold_until {
            // grow while the viewer keeps up with what we send; never far beyond what was seen delivered
            let ceiling = (self.peak_kbps * 1.5 + 1500.0).min(self.max_kbps);
            if self.target_kbps < ceiling {
                self.target_kbps = (self.target_kbps * 1.06).min(ceiling);
            }
        }
        self.target_kbps = self.target_kbps.clamp(self.min_kbps, self.max_kbps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: bool) -> VideoItem {
        VideoItem {
            record: vec![0; 4],
            keyframe: key,
            payload: 1,
        }
    }

    #[test]
    fn control_goes_before_video() {
        let q = OutQueue::default();
        q.push_video(item(true));
        q.push_control(vec![9]);
        assert!(matches!(q.pop(Duration::ZERO), Pop::Control(_)));
        assert!(matches!(q.pop(Duration::ZERO), Pop::Video(_)));
        assert!(matches!(q.pop(Duration::from_millis(1)), Pop::Idle));
    }

    #[test]
    fn overflow_drops_stale_frames_and_demands_a_keyframe() {
        let q = OutQueue::default();
        for _ in 0..MAX_QUEUED_FRAMES {
            assert!(q.push_video(item(false)));
        }
        // one delta too many: everything stale goes, deltas stay refused until a keyframe
        assert!(!q.push_video(item(false)));
        assert_eq!(q.queued_frames(), 0);
        assert!(q.take_need_key());
        assert!(!q.take_need_key());
        assert!(!q.push_video(item(false)));
        assert!(q.push_video(item(true)));
        assert!(q.push_video(item(false)));
        assert_eq!(q.queued_frames(), 2);
    }

    #[test]
    fn a_keyframe_replaces_a_full_queue() {
        let q = OutQueue::default();
        for _ in 0..MAX_QUEUED_FRAMES {
            q.push_video(item(true));
        }
        assert!(q.push_video(item(true)));
        assert_eq!(q.queued_frames(), 1);
    }

    fn report(bytes: u64, trend: i32) -> Report {
        Report {
            bytes_total: bytes,
            frames: 3,
            interval_ms: 50,
            delay_trend_us: trend,
            ..Report::default()
        }
    }

    #[test]
    fn bitrate_grows_when_quiet_and_drops_on_a_delay_trend() {
        let mut c = Congestion::new(4000, 500, 30_000);
        let t0 = Instant::now();
        let mut bytes = 0;
        for i in 1..=20 {
            bytes += (c.target_kbps() as u64 * 1000 / 8) / 20;
            c.on_report(&report(bytes, 0), 0, t0 + Duration::from_millis(50 * i));
        }
        let grown = c.target_kbps();
        assert!(grown > 4000, "{grown}");
        for i in 21..=30 {
            bytes += 20_000;
            c.on_report(
                &report(bytes, 20_000),
                0,
                t0 + Duration::from_millis(50 * i),
            );
        }
        assert!(c.target_kbps() < grown, "{} {}", c.target_kbps(), grown);
        assert!(c.target_kbps() >= 500);
    }

    #[test]
    fn dropped_frames_lower_the_bitrate() {
        let mut c = Congestion::new(8000, 500, 30_000);
        let t0 = Instant::now();
        c.on_report(&report(0, 0), 0, t0);
        c.on_report(&report(50_000, 0), 3, t0 + Duration::from_millis(50));
        assert!(c.target_kbps() < 8000);
    }
}
