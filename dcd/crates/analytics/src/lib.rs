//! The daily usage report, for the developer of Download Center: what is used
//! how often, without anything about whom or what. Every name in it is one of
//! [`names`] and every value a number; besides there are the versions of
//! Download Center and QTS, the model and a random number for the installation.
//!
//! Nothing is sent before an administrator has seen the choice, and nothing is
//! counted while it is off.

#![forbid(unsafe_code)]

mod events;
mod names;
mod report;
mod state;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dcd_core::Events;
use dcd_logs::log;
use dcd_net::Net;
use dcd_qts::Qts;
use dcd_store::{Batch, Error, Store};
use serde::Serialize;
use tokio::time::sleep;

pub use report::Keys;
pub use state::{Facts, Sources};

use report::{Failure, Failures};

// Notes of the daemon to itself, under the names of version 1.
/// A random number, by which the reports of one installation belong together.
const ID: &str = "analytics_id";
/// `1`: an administrator turned it off.
const OFF: &str = "analytics_off";
/// `1`: an administrator has seen the choice.
const ASKED: &str = "analytics_ack";
/// When the last report was sent.
const SENT: &str = "analytics_sent";
/// The version that sent it.
const VERSION: &str = "analytics_version";
/// What was counted since, as JSON.
const COUNTS: &str = "analytics_counts";

const DAY: i64 = 86_400;
/// The first look at whether a report is due, and the time between two.
const FIRST: Duration = Duration::from_secs(10 * 60);
const EVERY: Duration = Duration::from_secs(30 * 60);
/// What one browser may add at once, and how often each account may.
const MOST_CLICKS: i64 = 50;
const BETWEEN_CLICKS: Duration = Duration::from_secs(20);

type Counts = BTreeMap<String, i64>;

/// What the statistics are made with.
pub struct Setup {
    pub net: Net,
    pub store: Store,
    pub qts: Qts,
    /// The folder `data` of the package. `analytics_dryrun` in it writes reports
    /// into the log instead of sending them, and `analytics_debug` has the
    /// receiving side check them.
    pub data: PathBuf,
    pub version: &'static str,
    /// As the package calls it, such as `arm-x41`.
    pub arch: String,
    /// `None`: there is nowhere to send reports to.
    pub keys: Option<Keys>,
    /// The kinds of accounts there can be at file hosters.
    pub hosters: &'static [&'static str],
    /// The services notifications can be sent with.
    pub channels: &'static [&'static str],
    /// What only the daemon knows, for a report.
    pub facts: Box<dyn Fn() -> Facts + Send + Sync>,
}

/// The usage statistics. Copies are the same.
#[derive(Clone)]
pub struct Analytics(Arc<Inner>);

struct Inner {
    setup: Setup,
    /// The address reports are sent to.
    receiver: &'static str,
    id: String,
    dry_run: bool,
    debug: bool,
    counted: Mutex<Counted>,
}

struct Counted {
    on: bool,
    asked: bool,
    counts: Counts,
    /// There is something the database does not know.
    changed: bool,
    /// When the page of an account last sent its counters.
    clicks: HashMap<String, Instant>,
}

/// What an administrator is told, also in `GET /me`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub asked: bool,
    pub enabled: bool,
}

impl Analytics {
    pub async fn open(setup: Setup) -> Result<Analytics, Error> {
        let debug = setup.data.join("analytics_debug").exists();
        let to = if debug {
            report::CHECK
        } else {
            report::RECEIVER
        };
        Analytics::sending(setup, to, debug).await
    }

    async fn sending(
        setup: Setup,
        receiver: &'static str,
        debug: bool,
    ) -> Result<Analytics, Error> {
        let read = setup.store.read(|db| {
            let note = |key| Ok::<_, Error>(db.meta(key)?.unwrap_or_default());
            Ok((note(ID)?, note(OFF)?, note(ASKED)?, note(COUNTS)?))
        });
        let (mut id, off, asked, counts) = read.await?;
        if id.is_empty() {
            id = report::new_id();
            let mut batch = Batch::new();
            batch.set_meta(ID, &id);
            setup.store.write(batch).await?;
        }
        Ok(Analytics(Arc::new(Inner {
            dry_run: setup.data.join("analytics_dryrun").exists(),
            debug,
            receiver,
            id,
            counted: Mutex::new(Counted {
                on: off != "1",
                asked: asked == "1",
                // Without those of before when they cannot be read
                counts: serde_json::from_str(&counts).unwrap_or_default(),
                changed: false,
                clicks: HashMap::new(),
            }),
            setup,
        })))
    }

    pub fn choice(&self) -> Choice {
        let counted = self.counted();
        Choice {
            enabled: counted.on,
            asked: counted.asked,
        }
    }

    /// An administrator chose. When it is turned off, what was counted is
    /// forgotten.
    pub async fn choose(&self, on: bool) -> Result<Choice, Error> {
        let mut batch = Batch::new();
        batch.set_meta(ASKED, "1");
        batch.set_meta(OFF, if on { "" } else { "1" });
        if !on {
            batch.set_meta(COUNTS, "");
        }
        let written = {
            let mut counted = self.counted();
            (counted.on, counted.asked) = (on, true);
            if !on {
                counted.counts.clear();
                counted.changed = false;
            }
            // While nobody can give the database other counts
            self.0.setup.store.write(batch)
        };
        written.await?;
        Ok(self.choice())
    }

    /// For what others count: uses of tokens, of the API, of commands in chats
    /// and of widgets.
    pub fn counter(&self) -> Arc<dyn Fn(&str) + Send + Sync> {
        let own = self.clone();
        Arc::new(move |name| {
            if names::OF_OTHERS.contains(&names::group(name)) {
                own.add(name, 1);
            }
        })
    }

    /// Adds what the page of an account counted since it last did that. Names it
    /// does not have are left out.
    pub fn clicks(&self, account: &str, clicks: &BTreeMap<String, i64>) {
        let now = Instant::now();
        {
            let mut counted = self.counted();
            if !counted.on {
                return;
            }
            let recent = |last: &Instant| now.duration_since(*last) < BETWEEN_CLICKS;
            counted.clicks.retain(|_, last| recent(last));
            if counted.clicks.contains_key(account) {
                return;
            }
            counted.clicks.insert(account.to_owned(), now);
        }
        for (name, count) in clicks {
            if let Some(name) = names::of_the_page(name) {
                self.add(&name, (*count).min(MOST_CLICKS));
            }
        }
    }

    fn add(&self, name: &str, count: i64) {
        if count <= 0 || !names::is_name(name) {
            return;
        }
        let mut counted = self.counted();
        if !counted.on {
            return;
        }
        counted.changed = true;
        match counted.counts.get_mut(name) {
            Some(sum) => *sum = sum.saturating_add(count),
            None => {
                counted.counts.insert(name.to_owned(), count);
            }
        }
    }

    fn counted(&self) -> MutexGuard<'_, Counted> {
        let counted = self.0.counted.lock();
        counted.unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts what happens to tasks, from where `events` is, until there is
    /// nobody left who could tell of more.
    pub async fn watch(&self, mut events: Events) {
        while let Some(events) = events.next().await {
            for event in &events {
                self.happened(event).await;
            }
        }
    }

    /// Sends a report once a day. It has no end.
    pub async fn run(&self) {
        let mut failures = Failures::default();
        let mut wait = FIRST;
        loop {
            sleep(wait).await;
            wait = EVERY;
            self.save().await;
            if !self.is_due().await {
                continue;
            }
            let line = match self.send().await {
                Ok(()) => failures.over(),
                Err(why) => failures.another(&why, Instant::now()),
            };
            if let Some(line) = line {
                log!("analytics: {line}");
            }
        }
    }

    async fn is_due(&self) -> bool {
        let choice = self.choice();
        let has_receiver = self.0.dry_run || self.0.setup.keys.is_some();
        if !choice.enabled || !choice.asked || !has_receiver {
            return false;
        }
        let last = self.0.setup.store.read(|db| db.meta(SENT)).await;
        let last = match last {
            Ok(last) => last.and_then(|last| last.parse().ok()).unwrap_or(0),
            Err(_) => return false,
        };
        // Also when the clock was put back since
        !(0..DAY).contains(&unix_time().saturating_sub(last))
    }

    /// Keeps what was counted for the next start.
    pub async fn save(&self) {
        let written = {
            let mut counted = self.counted();
            if !counted.changed {
                return;
            }
            let counts = serde_json::to_string(&counted.counts);
            let mut batch = Batch::new();
            batch.set_meta(COUNTS, counts.unwrap_or_default());
            counted.changed = false;
            self.0.setup.store.write(batch)
        };
        if written.await.is_err() {
            self.counted().changed = true;
        }
    }

    /// Reports what was counted and how things are set up.
    async fn send(&self) -> Result<(), Failure> {
        let counts = self.counted().counts.clone();
        let now = unix_time();
        for request in self.requests(&counts, now).await? {
            self.post(&request).await?;
        }
        {
            let mut counted = self.counted();
            // What was counted in the meantime is for the next one
            counted.counts.retain(|name, sum| {
                *sum -= counts.get(name).copied().unwrap_or(0);
                *sum > 0
            });
            counted.changed = true;
        }
        self.save().await;
        let mut batch = Batch::new();
        batch.set_meta(SENT, now.to_string());
        batch.set_meta(VERSION, self.0.setup.version);
        self.0.setup.store.write(batch).await?;
        Ok(())
    }
}

fn unix_time() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs() as i64)
}
