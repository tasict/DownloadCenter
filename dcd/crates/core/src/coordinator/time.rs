//! Where the time comes from.

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::time::{Instant, sleep_until};

use crate::state::Clock;

/// The clocks, and a way to wait for them. The coordinator knows no others, so a
/// test decides how late it is.
pub trait Time: Send + Sync + 'static {
    fn now(&self) -> Clock;

    /// Waits until the steady clock shows this second.
    fn reach(&self, steady: i64) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

/// The clocks of the NAS. The steady one starts here.
#[derive(Clone, Copy, Debug)]
pub struct SystemClocks(Instant);

impl SystemClocks {
    #[expect(clippy::new_without_default, reason = "it is no value but a moment")]
    pub fn new() -> SystemClocks {
        SystemClocks(Instant::now())
    }
}

impl Time for SystemClocks {
    fn now(&self) -> Clock {
        let unix = SystemTime::now().duration_since(UNIX_EPOCH);
        Clock {
            unix: unix.map_or(0, |since| since.as_secs() as i64),
            steady: self.0.elapsed().as_secs() as i64,
        }
    }

    fn reach(&self, steady: i64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let seconds = u64::try_from(steady).unwrap_or(0);
        Box::pin(sleep_until(self.0 + Duration::from_secs(seconds)))
    }
}
