//! Looks after the sources of a torrent: whether it has any, when to look for
//! peers again, and how long nothing came in.

use dcd_engine::{State as EngineState, Status};

use crate::health::{Health, Level, Limits, Reason};
use crate::state::{Clock, Ticket};

/// How long to wait before each search for peers, in seconds; the last one
/// repeats. libtorrent gives up a peer after three failed connections, and
/// learning of it again does not change that.
const WAITS: [i64; 4] = [15 * 60, 30 * 60, 60 * 60, 120 * 60];
/// Without peers that long, a torrent leaves its slot to the next one, and goes
/// on without.
pub(crate) const STALLED_AFTER: i64 = WAITS[0];
/// How long a connection must last to count as a source. The NAS itself (until
/// the handshake shows it) and the invented peers of some trackers are
/// connected for moments only.
const SOURCE_AFTER: i64 = 60;
/// One line in the log per that many seconds.
const LOG_EVERY: i64 = 6 * 60 * 60;
/// A user can ask for a search once in that many seconds.
const MANUAL_EVERY: i64 = 60;
/// More time than this between two reports was not spent looking for peers.
const GAP: i64 = 120;

/// What is remembered of a torrent's sources from one report to the next. All
/// times are of the steady clock, and nothing of it survives a restart.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Watch {
    /// Runs without a connection and without progress since then.
    since: Option<(i64, i64)>,
    /// When it looked for peers last.
    last: Option<i64>,
    /// How often it did since `since`.
    searches: i64,
    done: i64,
    metadata: bool,
    looking: bool,
    connected_at: Option<i64>,
    logged_at: Option<i64>,
    search: Option<Search>,
    seen: bool,
}

/// A search for peers the engine has not confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Search {
    ticket: Ticket,
    manual: bool,
    /// What `last` was before.
    before: Option<i64>,
}

/// What a report says about the sources.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Seen {
    /// The torrent runs and should be finding data.
    looking: bool,
    /// A connection lasted long enough to be a source.
    connected: bool,
    progress: bool,
    /// It is time to look for peers again.
    pub search: bool,
}

/// Why a user's search for peers was not started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoSearch {
    Connected,
    NotRunning,
    /// Again in that many seconds.
    TooSoon(i64),
}

impl Watch {
    /// Takes in a report. `moving`: the data is being handed over.
    pub fn observe(&mut self, status: &Status, moving: bool, clock: Clock) -> Seen {
        if !self.seen {
            self.seen = true;
            self.done = status.completed;
            self.metadata = status.is_metadata;
        }
        let progress = !status.is_metadata && status.completed > self.done;
        let arrived = self.metadata && !status.is_metadata;
        self.done = status.completed;
        self.metadata = status.is_metadata;
        let looking =
            status.state == EngineState::Active && !status.seeding && !status.verifying && !moving;
        if status.connections == 0 {
            self.connected_at = None;
        } else if self.connected_at.is_none() {
            self.connected_at = Some(clock.steady);
        }
        let connected = self.is_connected(clock.steady);
        let seen = Seen {
            looking,
            connected,
            // What a check that just ended has counted is no progress
            progress: looking && (self.looking && (progress || arrived) || status.down_rate > 0),
            search: false,
        };
        self.looking = looking;
        if !looking || connected || progress || arrived {
            self.since = None;
            self.last = None;
            self.searches = 0;
            return seen;
        }
        let (since, _) = *self.since.get_or_insert((clock.steady, clock.unix));
        let wait = WAITS[(self.searches as usize).min(WAITS.len() - 1)];
        let due = clock.steady - self.last.unwrap_or(since) >= wait;
        Seen {
            search: due && self.search.is_none(),
            ..seen
        }
    }

    fn is_connected(&self, now: i64) -> bool {
        self.connected_at.is_some_and(|at| now - at >= SOURCE_AFTER)
    }

    /// Running without a source since, as Unix time (0: not).
    pub fn without_peers_since(&self) -> i64 {
        self.since.map_or(0, |(_, unix)| unix)
    }

    pub fn searches(&self) -> i64 {
        self.searches
    }

    /// When it leaves its slot to others: at that time of the steady clock.
    pub fn yields_at(&self) -> Option<i64> {
        self.since.map(|(steady, _)| steady + STALLED_AFTER)
    }

    /// Whether a user's search can start; `running` is what the task says.
    pub fn allows_search(&self, running: bool, now: i64) -> Result<(), NoSearch> {
        if self.is_connected(now) {
            return Err(NoSearch::Connected);
        }
        if !running {
            return Err(NoSearch::NotRunning);
        }
        match self.last {
            Some(last) if now - last < MANUAL_EVERY => {
                Err(NoSearch::TooSoon(MANUAL_EVERY - (now - last)))
            }
            _ => Ok(()),
        }
    }

    /// The engine was asked to look for peers.
    pub fn searching(&mut self, ticket: Ticket, manual: bool, now: i64) {
        self.search = Some(Search {
            ticket,
            manual,
            before: self.last,
        });
        self.last = Some(now);
    }

    /// The engine answered; it did not look when a peer was connected. Gives
    /// the line for the log, or `None` when this was another request.
    pub fn searched(&mut self, ticket: Ticket, looked: bool, now: i64) -> Option<Option<String>> {
        let search = self.search.take_if(|search| search.ticket == ticket)?;
        if !looked {
            // An automatic one waits as long again
            if search.manual {
                self.last = search.before;
            }
            return Some(None);
        }
        self.searches += 1;
        if search.manual {
            return Some(Some("Looked for peers again".to_owned()));
        }
        if self.logged_at.is_some_and(|at| now - at < LOG_EVERY) {
            return Some(None);
        }
        self.logged_at = Some(now);
        let minutes = self.since.map_or(0, |(since, _)| (now - since) / 60);
        Some(Some(format!(
            "No peers for {minutes} minutes; looking for peers again"
        )))
    }

    /// The connection to the engine is lost, and the answer with it.
    pub fn interrupted(&mut self) {
        self.search = None;
        self.looking = false;
    }

    /// Time that passed without peers, for tests of what follows from it.
    #[cfg(test)]
    pub fn stalled_since(&mut self, steady: i64) {
        self.since = Some((steady, 1));
    }
}

/// What to tell when a torrent is probably dead.
pub(crate) struct Dead {
    pub waited: i64,
    pub ever_connected: bool,
    pub reason: Reason,
}

impl Health {
    /// Takes in a report. `elapsed` are the seconds since the one before.
    pub(crate) fn observe(&mut self, status: &Status, seen: Seen, now: i64, elapsed: i64) {
        if seen.connected {
            self.ever_connected = true;
            self.last_connected_at = now;
        }
        if seen.progress {
            self.last_data_at = now;
        }
        let answered = status.dht_reply_at > self.dht_reply_at;
        self.dht_reply_at = self.dht_reply_at.max(status.dht_reply_at);
        if !seen.looking {
            return;
        }
        if !seen.connected && !seen.progress {
            self.stalled_secs += elapsed;
            if status.dht_up {
                self.dht_secs += elapsed;
            }
            // An answer can also shrink: the engine leaves the NAS itself out
            // once it knows its address
            let shrunk =
                status.dht_reply_at == self.dht_reply_at && status.dht_peers < self.dht_found;
            if answered || shrunk {
                self.dht_found = status.dht_peers;
            }
        } else if self.stalled_secs > 0 || self.trackers.is_some() {
            // What was found out while there were no sources is old now
            self.stalled_secs = 0;
            self.dht_secs = 0;
            self.dht_found = 0;
            self.trackers = None;
        }
        let incomplete = (0.0..1.0).contains(&status.availability);
        if seen.connected && !status.is_metadata && incomplete && !seen.progress {
            self.incomplete_secs += elapsed;
        } else {
            self.incomplete_secs = 0;
        }
    }

    /// Judges the torrent after a report, and says once when it is probably
    /// dead, until it was well again.
    pub(crate) fn judge(
        &mut self,
        limits: Limits,
        status: &Status,
        seen: Seen,
    ) -> (Level, Option<Dead>) {
        let connections = if seen.connected {
            status.connections
        } else {
            0
        };
        let level = self.level(limits, status.private, connections);
        let dead = match level {
            Level::Ok => {
                self.likely_notified = false;
                None
            }
            Level::LikelyDead(reason) if !self.likely_notified => {
                self.likely_notified = true;
                let waited = match reason {
                    Reason::Incomplete => self.incomplete_secs,
                    Reason::Unregistered | Reason::NoSeeders => self.stalled_secs,
                };
                Some(Dead {
                    waited,
                    ever_connected: self.ever_connected,
                    reason,
                })
            }
            _ => None,
        };
        (level, dead)
    }
}

/// The seconds between two reports, as far as they count.
pub(crate) fn elapsed(before: Option<i64>, now: i64) -> i64 {
    before
        .map(|before| now - before)
        .filter(|seconds| (0..=GAP).contains(seconds))
        .unwrap_or(0)
}
