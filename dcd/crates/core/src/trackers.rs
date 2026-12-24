//! What the trackers of a torrent say about whether anybody shares it.

use dcd_engine::Tracker;
use serde::Serialize;

/// The state of one tracker, by the name the API gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackerState {
    Working,
    Failing,
    Unregistered,
    NotContacted,
}

impl TrackerState {
    pub fn of(tracker: &Tracker) -> TrackerState {
        if !tracker.contacted {
            TrackerState::NotContacted
        } else if tracker.fails == 0 {
            TrackerState::Working
        } else if says_unregistered(&tracker.message) {
            TrackerState::Unregistered
        } else {
            TrackerState::Failing
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            TrackerState::Working => "working",
            TrackerState::Failing => "failing",
            TrackerState::Unregistered => "unregistered",
            TrackerState::NotContacted => "not_contacted",
        }
    }
}

/// What trackers answer about a torrent they do not know. Public ones register
/// whatever is announced to them, so this is mostly private trackers.
fn says_unregistered(message: &str) -> bool {
    const SIGNS: [&str; 7] = [
        "unregistered",
        "not registered",
        "torrent not found",
        "unknown torrent",
        "info_hash not found",
        "infohash not found",
        "torrent does not exist",
    ];
    let message = dcd_compat::text::lower(message);
    SIGNS.iter().any(|sign| message.contains(sign))
}

/// The trackers of a torrent in short. It is stored with the task, under these
/// names and in this order.
///
/// Some trackers of the public list report a seeder for any torrent. Seeders
/// count when the torrent's own trackers, or those added by hand, report them,
/// or else two of the public list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TrackerSummary {
    pub total: i64,
    /// Answered the last announce.
    pub answered: i64,
    /// Of them, said how many seeders there are.
    pub seeds_known: i64,
    pub any_seeds: bool,
    /// Trackers of the public list that report seeders.
    pub public_seeds: i64,
    /// One says that the torrent does not exist.
    pub unregistered: bool,
    pub checked_at: i64,
}

dcd_compat::json_fields!(TrackerSummary {
    total,
    answered,
    seeds_known,
    any_seeds,
    public_seeds,
    unregistered,
    checked_at,
});

impl TrackerSummary {
    /// Sums up the trackers; `public` are those the task has from the public
    /// list. The counts of a failing tracker are old and do not count.
    pub fn new(trackers: &[Tracker], public: &[String], now: i64) -> TrackerSummary {
        let mut sum = TrackerSummary {
            total: trackers.len() as i64,
            checked_at: now,
            ..TrackerSummary::default()
        };
        let mut own = false;
        for tracker in trackers {
            match TrackerState::of(tracker) {
                TrackerState::Working => {
                    sum.answered += 1;
                    sum.seeds_known += i64::from(tracker.seeds >= 0);
                    if tracker.seeds > 0 {
                        if public.contains(&tracker.url) {
                            sum.public_seeds += 1;
                        } else {
                            own = true;
                        }
                    }
                }
                TrackerState::Unregistered => sum.unregistered = true,
                TrackerState::Failing | TrackerState::NotContacted => {}
            }
        }
        sum.any_seeds = own || sum.public_seeds >= 2;
        sum
    }
}
