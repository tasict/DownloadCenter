//! When the row of a task is written.
//!
//! What a task is goes to the database at once. How far it is changes all the
//! time, and a crash may take a moment of that back: the engine knows better
//! anyway. So the figures are written now and then, and a task whose row says
//! what it said before is not written at all, or the disks would never sleep.

use std::hash::{DefaultHasher, Hash, Hasher};

use crate::health::Health;
use crate::options::Options;
use crate::state::{Clock, State};
use crate::task::Task;

/// How often the figures of a task are written, in seconds: while data comes
/// in, and otherwise.
const LOADING: i64 = 15;
const RESTING: i64 = 60;
/// How often the times that count without sources are written, when nothing
/// else is new. After a crash as much is counted again.
const WAITING: i64 = 600;

/// What the database has of a task. The coordinator keeps one for each task
/// and replaces it when the row was stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Written {
    prints: [u64; 3],
    /// By the steady clock.
    at: i64,
}

impl Written {
    /// The row of the task as it is now was stored, or read, at that time.
    pub fn new(task: &Task, clock: Clock) -> Written {
        Written {
            prints: prints(task),
            at: clock.steady,
        }
    }

    /// The seconds until the row should be written: 0 for now, `None` when it
    /// says already what the task is. A [`Step`](crate::Step) may ask for it
    /// earlier. When the daemon stops, everything that is due at all is
    /// written.
    pub fn due(&self, task: &Task, clock: Clock) -> Option<i64> {
        let [settled, figures, waiting] = prints(task);
        let every = if settled != self.prints[0] {
            return Some(0);
        } else if figures != self.prints[1] {
            match task.state {
                State::Downloading | State::Metadata | State::Checking => LOADING,
                _ => RESTING,
            }
        } else if waiting != self.prints[2] {
            WAITING
        } else {
            return None;
        };
        Some((self.at + every - clock.steady).max(0))
    }
}

/// Prints of what is stored of a task: what it is, its figures, and the times
/// without sources.
fn prints(task: &Task) -> [u64; 3] {
    let health = task.options.health.clone().unwrap_or_default();
    let Health {
        stalled_secs,
        incomplete_secs,
        dht_secs,
        dht_reply_at,
        ..
    } = health;
    let steady_health = Health {
        stalled_secs: 0,
        incomplete_secs: 0,
        dht_secs: 0,
        dht_reply_at: 0,
        last_connected_at: 0,
        last_data_at: 0,
        ..health.clone()
    };
    let options = Options {
        last_active: 0,
        health: (steady_health != Health::default()).then_some(steady_health),
        ..task.options.clone()
    };
    let row = dcd_store::TaskRow {
        done_bytes: 0,
        down_total: 0,
        up_total: 0,
        active_secs: 0,
        options: options.to_json(),
        ..task.row_without_options()
    };
    let times = (health.last_connected_at, health.last_data_at);
    let figures = (
        task.done,
        task.down_total,
        task.up_total,
        task.active_secs,
        task.options.last_active,
    );
    [
        print(&row.fingerprint()),
        print(&(figures, times)),
        print(&(stalled_secs, incomplete_secs, dht_secs, dht_reply_at)),
    ]
}

fn print(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}
