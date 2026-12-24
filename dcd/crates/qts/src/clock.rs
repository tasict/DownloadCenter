use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Where the time comes from, so that a test can move it.
pub trait Clock: Send + Sync + 'static {
    /// Time that only goes forward, for what is kept for a while and for what
    /// is counted.
    fn elapsed(&self) -> Duration;

    /// Seconds since 1970, for what is stored. It jumps when the clock is set.
    fn unix(&self) -> i64;
}

/// The time of this machine.
pub struct SystemClock(Instant);

impl Default for SystemClock {
    fn default() -> SystemClock {
        SystemClock(Instant::now())
    }
}

impl Clock for SystemClock {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }

    fn unix(&self) -> i64 {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        since.map_or(0, |time| time.as_secs().try_into().unwrap_or(i64::MAX))
    }
}
