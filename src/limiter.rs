//! Token bucket for the chunks-per-second limit. Time is passed in as seconds.

#[derive(Clone, Debug)]
pub struct TokenBucket {
    rate: f64,
    tokens: f64,
    last: f64,
}

impl TokenBucket {
    /// `rate` is chunks per second, 0 means unlimited.
    pub fn new(rate: u32, now: f64) -> Self {
        Self {
            rate: f64::from(rate),
            tokens: 0.0,
            last: now,
        }
    }

    /// Chunks per second, 0 = unlimited.
    pub fn rate(&self) -> u32 {
        self.rate as u32
    }

    pub fn set_rate(&mut self, rate: u32, now: f64) {
        self.refill(now);
        self.rate = f64::from(rate);
        self.tokens = self.tokens.min(self.capacity());
    }

    /// Burst size: one second worth of tokens, at least one.
    fn capacity(&self) -> f64 {
        self.rate.max(1.0)
    }

    fn refill(&mut self, now: f64) {
        let dt = (now - self.last).max(0.0);
        self.last = self.last.max(now);
        if self.rate > 0.0 {
            self.tokens = (self.tokens + dt * self.rate).min(self.capacity());
        }
    }

    /// Whole chunks that may start now. `usize::MAX` when unlimited.
    pub fn available(&mut self, now: f64) -> usize {
        if self.rate <= 0.0 {
            return usize::MAX;
        }
        self.refill(now);
        self.tokens.floor() as usize
    }

    /// Spends `n` tokens after starting `n` chunks.
    pub fn take(&mut self, n: usize) {
        if self.rate > 0.0 {
            self.tokens = (self.tokens - n as f64).max(0.0);
        }
    }

    /// Chunks to start this tick: the smaller of the batch size and the available tokens.
    pub fn grant(&mut self, now: f64, batch: usize) -> usize {
        self.available(now).min(batch)
    }
}

/// One step of the lag throttle: the chunks in flight a task may have next, from the current
/// window, the configured batch size and the server's milliseconds per tick. Above `max_mspt`
/// the window halves, below 80 % of it the window grows by an eighth of the batch. The second
/// value asks to hold back new chunks for a moment: the window is already 1 and the tick is
/// more than 25 % over the limit.
pub fn throttle(window: usize, batch: usize, mspt: f64, max_mspt: u32) -> (usize, bool) {
    let max = f64::from(max_mspt);
    let window = window.clamp(1, batch.max(1));
    if mspt > max {
        let hold = window == 1 && mspt > max * 1.25;
        ((window / 2).max(1), hold)
    } else if mspt < max * 0.8 {
        ((window + (batch / 8).max(1)).min(batch.max(1)), false)
    } else {
        (window, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlimited_grants_full_batch() {
        let mut b = TokenBucket::new(0, 0.0);
        assert_eq!(b.grant(0.0, 32), 32);
        b.take(32);
        assert_eq!(b.grant(0.0, 32), 32);
    }

    #[test]
    fn limited_starts_empty_and_refills() {
        let mut b = TokenBucket::new(10, 0.0);
        assert_eq!(b.grant(0.0, 32), 0);
        assert_eq!(b.grant(0.5, 32), 5);
        b.take(5);
        assert_eq!(b.grant(0.5, 32), 0);
        assert_eq!(b.grant(1.0, 32), 5);
    }

    #[test]
    fn batch_caps_the_grant_and_capacity_caps_the_burst() {
        let mut b = TokenBucket::new(100, 0.0);
        assert_eq!(b.grant(60.0, 32), 32);
        assert_eq!(b.available(60.0), 100);
    }

    #[test]
    fn slow_rate_releases_one_chunk_at_a_time() {
        let mut b = TokenBucket::new(2, 0.0);
        let mut total = 0;
        for tick in 1..=200 {
            let n = b.grant(f64::from(tick) * 0.05, 32);
            b.take(n);
            total += n;
        }
        assert!((19..=20).contains(&total), "total {total}");
    }

    #[test]
    fn set_rate_changes_behaviour() {
        let mut b = TokenBucket::new(1, 0.0);
        b.set_rate(0, 1.0);
        assert_eq!(b.grant(1.0, 8), 8);
        b.set_rate(4, 1.0);
        // the token earned under the old rate is kept
        assert_eq!(b.grant(1.0, 8), 1);
        assert_eq!(b.grant(2.0, 8), 4);
    }

    #[test]
    fn clock_going_backwards_is_ignored() {
        let mut b = TokenBucket::new(10, 5.0);
        assert_eq!(b.grant(4.0, 32), 0);
        assert_eq!(b.grant(5.5, 32), 5);
    }

    #[test]
    fn throttle_backs_off_and_recovers() {
        assert_eq!(throttle(32, 32, 60.0, 40), (16, false));
        assert_eq!(throttle(1, 32, 45.0, 40), (1, false));
        assert_eq!(throttle(1, 32, 60.0, 40), (1, true));
        assert_eq!(throttle(16, 32, 35.0, 40), (16, false));
        assert_eq!(throttle(16, 32, 10.0, 40), (20, false));
        assert_eq!(throttle(30, 32, 10.0, 40), (32, false));
        assert_eq!(throttle(usize::MAX, 32, 10.0, 40), (32, false));
        assert_eq!(throttle(1, 1, 10.0, 40), (1, false));
    }
}
