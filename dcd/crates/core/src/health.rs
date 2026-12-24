//! Whether anybody still shares a torrent that is not complete, judged from
//! what the engine saw while there were no sources.

use dcd_engine::{Status, Tracker};
use serde::Serialize;

use crate::trackers::{TrackerState, TrackerSummary};

/// Seconds without sources before a torrent counts as searching, and its
/// trackers are asked about.
pub(crate) const SEARCHING_AFTER: i64 = 10 * 60;
/// One round of DHT announces of libtorrent: after that long without an answer
/// DHT was asked and found nobody.
pub(crate) const DHT_ROUND: i64 = 15 * 60;

/// What a torrent showed of its sources. It is stored in the options of the
/// task, under these names, so that it survives a restart. The times only grow
/// while the torrent runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Health {
    /// Running with no connection and no progress.
    #[serde(skip_serializing_if = "is_default")]
    pub stalled_secs: i64,
    /// Connected, but the peers lack pieces and nothing comes in.
    #[serde(skip_serializing_if = "is_default")]
    pub incomplete_secs: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub ever_connected: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub last_connected_at: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub last_data_at: i64,
    /// How much of `stalled_secs` DHT could be used.
    #[serde(skip_serializing_if = "is_default")]
    pub dht_secs: i64,
    /// Peers in the latest answer of DHT in this period.
    #[serde(skip_serializing_if = "is_default")]
    pub dht_found: i64,
    /// The latest answer of DHT, by the clock of the engine.
    #[serde(skip_serializing_if = "is_default")]
    pub dht_reply_at: i64,
    /// The latest look at the trackers in this period.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trackers: Option<TrackerSummary>,
    /// `task.likely_dead` was sent.
    #[serde(skip_serializing_if = "is_default")]
    pub likely_notified: bool,
}

dcd_compat::json_fields!(Health {
    stalled_secs,
    incomplete_secs,
    ever_connected,
    last_connected_at,
    last_data_at,
    dht_secs,
    dht_found,
    dht_reply_at,
    trackers,
    likely_notified,
});

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// The seconds after which a torrent counts as not shared and as probably
/// dead, which is never less.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub no_sharing: i64,
    pub likely_dead: i64,
}

impl Limits {
    pub fn new(no_sharing_hours: i64, likely_dead_days: i64) -> Limits {
        let no_sharing = no_sharing_hours.saturating_mul(3600);
        let likely_dead = likely_dead_days.saturating_mul(86400);
        Limits {
            no_sharing,
            likely_dead: likely_dead.max(no_sharing),
        }
    }
}

/// How a torrent is doing, by the name the API gives it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Level {
    /// Connected, or data came in lately.
    #[default]
    Ok,
    /// No sources yet, but not for long enough to say more.
    Searching,
    NoSharing(Reason),
    LikelyDead(Reason),
}

/// Why a torrent does not seem to be shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    /// A tracker does not know the torrent.
    Unregistered,
    NoSeeders,
    /// The peers together do not have all of it.
    Incomplete,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Searching => "searching",
            Level::NoSharing(_) => "no_sharing",
            Level::LikelyDead(_) => "likely_dead",
        }
    }

    /// The name of the reason, empty when there is none.
    pub fn reason(self) -> &'static str {
        match self {
            Level::Ok | Level::Searching => "",
            Level::NoSharing(reason) | Level::LikelyDead(reason) => reason.name(),
        }
    }
}

impl Reason {
    pub fn name(self) -> &'static str {
        match self {
            Reason::Unregistered => "unregistered",
            Reason::NoSeeders => "no_seeders",
            Reason::Incomplete => "incomplete",
        }
    }
}

impl Health {
    /// Notes what the trackers say, when the torrent has no sources: one that has
    /// some needs no reasons.
    pub(crate) fn sum_up(&mut self, trackers: &[Tracker], public: &[String], now: i64) {
        if self.stalled_secs > 0 || self.incomplete_secs > 0 {
            self.trackers = Some(TrackerSummary::new(trackers, public, now));
        }
    }

    /// Judges a torrent with that many connections now. Private torrents do
    /// not use DHT.
    pub fn level(&self, limits: Limits, private: bool, connections: i64) -> Level {
        let none = TrackerSummary::default();
        let trackers = self.trackers.as_ref().unwrap_or(&none);
        if connections == 0 && trackers.unregistered && !trackers.any_seeds {
            return Level::LikelyDead(Reason::Unregistered);
        }
        if self.stalled_secs >= limits.likely_dead && !trackers.any_seeds {
            return Level::LikelyDead(Reason::NoSeeders);
        }
        if self.incomplete_secs >= limits.likely_dead {
            return Level::LikelyDead(Reason::Incomplete);
        }
        // Nobody was found although somebody looked: DHT for a whole round, or
        // a tracker that counts seeders
        let looked = !private && self.dht_secs >= DHT_ROUND || trackers.seeds_known > 0;
        let nobody = !trackers.any_seeds && (private || self.dht_found == 0);
        if self.stalled_secs >= limits.no_sharing && nobody && looked {
            return Level::NoSharing(Reason::NoSeeders);
        }
        if self.incomplete_secs >= limits.no_sharing {
            return Level::NoSharing(Reason::Incomplete);
        }
        if self.stalled_secs >= SEARCHING_AFTER || self.incomplete_secs >= SEARCHING_AFTER {
            return Level::Searching;
        }
        Level::Ok
    }

    /// Whether the trackers are worth a look: a torrent that downloads
    /// normally is left alone.
    pub(crate) fn wants_trackers(&self) -> bool {
        self.stalled_secs >= SEARCHING_AFTER || self.incomplete_secs > 0
    }
}

/// What the judgement about a torrent is based on, for the API.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HealthReport {
    /// Empty for a failed task, like the reason.
    #[serde(skip_serializing_if = "str::is_empty")]
    pub level: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub reason: &'static str,
    pub waiting_secs: i64,
    pub incomplete_secs: i64,
    pub ever_connected: bool,
    pub last_connected_at: i64,
    pub last_data_at: i64,
    pub availability: f64,
    pub last_seen_complete: i64,
    /// The times grow now.
    pub running: bool,
    pub no_sharing_secs: i64,
    pub likely_dead_secs: i64,
    /// Not for private torrents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dht: Option<DhtReport>,
    pub trackers: Vec<TrackerReport>,
}

/// What DHT found in this period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DhtReport {
    pub available: bool,
    pub searched_secs: i64,
    pub found: i64,
}

/// One tracker of a torrent, for the API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TrackerReport {
    pub url: String,
    pub host: String,
    pub state: &'static str,
    pub seeds: i64,
    pub leechers: i64,
    /// Failed announces in a row.
    pub fails: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// It is from the public list.
    pub public: bool,
}

/// What a [`HealthReport`] is made of besides the record.
#[derive(Clone, Copy, Debug)]
pub struct Seen<'a> {
    pub limits: Limits,
    /// `None` when the engine does not have the torrent or does not answer.
    pub status: Option<&'a Status>,
    pub trackers: &'a [Tracker],
    /// The trackers the task has from the public list.
    pub public: &'a [String],
    pub connections: i64,
    pub running: bool,
    pub failed: bool,
}

impl HealthReport {
    /// A torrent without a record yet has found nothing so far.
    pub fn new(health: Option<&Health>, seen: &Seen<'_>) -> HealthReport {
        let none = Health::default();
        let health = health.unwrap_or(&none);
        let private = seen.status.is_some_and(|status| status.private);
        let level = (!seen.failed).then(|| health.level(seen.limits, private, seen.connections));
        HealthReport {
            level: level.map_or("", Level::name),
            reason: level.map_or("", Level::reason),
            waiting_secs: health.stalled_secs,
            incomplete_secs: health.incomplete_secs,
            ever_connected: health.ever_connected,
            last_connected_at: health.last_connected_at,
            last_data_at: health.last_data_at,
            availability: seen.status.map_or(-1.0, |status| status.availability),
            last_seen_complete: seen.status.map_or(0, |status| status.last_seen_complete),
            running: seen.running && !seen.failed,
            no_sharing_secs: seen.limits.no_sharing,
            likely_dead_secs: seen.limits.likely_dead,
            dht: (!private).then(|| DhtReport {
                available: seen.status.is_some_and(|status| status.dht_up),
                searched_secs: health.dht_secs,
                found: health.dht_found,
            }),
            trackers: seen
                .trackers
                .iter()
                .map(|tracker| report(tracker, seen.public))
                .collect(),
        }
    }
}

fn report(tracker: &Tracker, public: &[String]) -> TrackerReport {
    let host = dcd_compat::url::Url::parse(&tracker.url).map(|url| url.hostname().into_owned());
    TrackerReport {
        url: tracker.url.clone(),
        host: host
            .ok()
            .filter(|host| !host.is_empty())
            .unwrap_or_else(|| tracker.url.clone()),
        state: TrackerState::of(tracker).name(),
        seeds: tracker.seeds,
        leechers: tracker.leechers,
        fails: tracker.fails,
        message: tracker.message.clone(),
        public: public.contains(&tracker.url),
    }
}
