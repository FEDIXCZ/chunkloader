//! Progress statistics: percent, chunks per second over a sliding window, and ETA text.
//!
//! Time is passed in as seconds from any monotonic origin so the logic stays testable.

use std::collections::VecDeque;

/// Samples older than this many seconds are dropped from the rate window.
pub const WINDOW_SECS: f64 = 30.0;
const MERGE_SECS: f64 = 0.25;

#[derive(Clone, Debug)]
pub struct Progress {
    total: u64,
    processed: u64,
    samples: VecDeque<(f64, u64)>,
}

impl Progress {
    pub fn new(total: u64, processed: u64, now: f64) -> Self {
        let mut samples = VecDeque::new();
        samples.push_back((now, processed));
        Self {
            total,
            processed,
            samples,
        }
    }

    pub const fn total(&self) -> u64 {
        self.total
    }

    pub const fn processed(&self) -> u64 {
        self.processed
    }

    /// Records the new processed count at time `now`.
    pub fn record(&mut self, now: f64, processed: u64) {
        self.processed = processed;
        // Chunks finish one by one; samples closer than this are merged to keep the window small.
        let n = self.samples.len();
        if n >= 2 && now - self.samples[n - 2].0 < MERGE_SECS {
            self.samples[n - 1] = (now, processed);
            return;
        }
        self.samples.push_back((now, processed));
        while self.samples.len() > 2 {
            match self.samples.front() {
                Some(&(t, _)) if now - t > WINDOW_SECS => {
                    self.samples.pop_front();
                }
                _ => break,
            }
        }
    }

    /// Forgets rate history, for example after a pause, so the pause does not skew the rate.
    pub fn reset_window(&mut self, now: f64) {
        self.samples.clear();
        self.samples.push_back((now, self.processed));
    }

    pub fn percent(&self) -> f64 {
        if self.total == 0 {
            return 100.0;
        }
        (self.processed as f64 / self.total as f64 * 100.0).min(100.0)
    }

    /// Chunks per second across the window, zero when there is no usable span.
    pub fn rate(&self) -> f64 {
        let (Some(&(t0, c0)), Some(&(t1, c1))) = (self.samples.front(), self.samples.back()) else {
            return 0.0;
        };
        let dt = t1 - t0;
        if dt <= 0.0 || c1 < c0 {
            return 0.0;
        }
        (c1 - c0) as f64 / dt
    }

    /// Remaining seconds at the current rate, or `None` when the rate is zero.
    pub fn eta_secs(&self) -> Option<u64> {
        let remaining = self.total.saturating_sub(self.processed);
        if remaining == 0 {
            return Some(0);
        }
        let rate = self.rate();
        if rate <= 0.0 {
            return None;
        }
        Some((remaining as f64 / rate).ceil() as u64)
    }

    pub fn eta_msg(&self) -> crate::lang::Msg {
        self.eta_secs().map_or_else(
            || crate::msg!("unknown"),
            |s| crate::lang::Msg::Text(format_duration(s)),
        )
    }
}

/// Formats seconds as `1h 2m 3s`, dropping leading zero units (`45s`, `2m 5s`).
pub fn format_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = secs % 3600 / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}h {m}m {s}s")
    } else if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_format() {
        assert_eq!(format_duration(0), "0s");
        assert_eq!(format_duration(45), "45s");
        assert_eq!(format_duration(125), "2m 5s");
        assert_eq!(format_duration(3723), "1h 2m 3s");
        assert_eq!(format_duration(3600), "1h 0m 0s");
    }

    #[test]
    fn percent_and_empty_total() {
        let mut p = Progress::new(200, 0, 0.0);
        p.record(1.0, 50);
        assert!((p.percent() - 25.0).abs() < 1e-9);
        assert!((Progress::new(0, 0, 0.0).percent() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn rate_and_eta() {
        let mut p = Progress::new(1000, 0, 0.0);
        p.record(5.0, 100);
        p.record(10.0, 200);
        assert!((p.rate() - 20.0).abs() < 1e-9);
        assert_eq!(p.eta_secs(), Some(40));
        assert_eq!(p.eta_msg().to_string(), "40s");
    }

    #[test]
    fn window_slides() {
        let mut p = Progress::new(10_000, 0, 0.0);
        // Slow start: 1 cps for 40 s, then 100 cps for 10 s.
        for t in 1..=40u32 {
            p.record(f64::from(t), u64::from(t));
        }
        for t in 41..=50u32 {
            p.record(f64::from(t), 40 + u64::from(t - 40) * 100);
        }
        // Window is 30 s, so the rate must sit well above the lifetime average of ~21 cps.
        assert!(p.rate() > 30.0, "rate was {}", p.rate());
        assert!(p.rate() < 100.0);
    }

    #[test]
    fn zero_rate_has_no_eta() {
        let p = Progress::new(100, 0, 0.0);
        assert_eq!(p.eta_secs(), None);
        assert_eq!(p.eta_msg().to_string(), "unknown");
        let done = Progress::new(100, 100, 0.0);
        assert_eq!(done.eta_secs(), Some(0));
    }

    #[test]
    fn reset_window_ignores_pause() {
        let mut p = Progress::new(1000, 0, 0.0);
        p.record(10.0, 100);
        p.reset_window(1000.0);
        p.record(1010.0, 200);
        assert!((p.rate() - 10.0).abs() < 1e-9);
    }
}
