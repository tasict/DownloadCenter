use std::collections::HashSet;
use std::fmt;

use dcd_compat::json::{self, ReadError};
use dcd_compat::url::Url;
use dcd_net::{Net, TrackerProblem, is_public_host, tracker_is_valid};
use serde::Serialize;

/// The most of `trackers.json` that is read.
pub const MAX_FEED_SIZE: usize = 256 << 10;
/// The most trackers that are taken from it.
pub const MAX_TRACKERS: usize = 100;

const SCHEMA: i64 = 1;

/// `trackers.json`, as the site has it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Feed {
    pub schema: i64,
    /// When it was made.
    #[serde(skip_serializing_if = "is_zero")]
    pub generated: i64,
    /// Who keeps the list it was made from.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    pub trackers: Vec<String>,
}

dcd_compat::json_fields!(Feed {
    schema,
    generated,
    source,
    trackers,
});

impl Feed {
    /// The file for this list.
    pub fn new(trackers: Vec<String>, generated: i64, source: &str) -> Feed {
        Feed {
            schema: SCHEMA,
            generated,
            source: source.to_owned(),
            trackers,
        }
    }
}

fn is_zero(number: &i64) -> bool {
    *number == 0
}

/// Why a `trackers.json` is not used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedError {
    TooLarge,
    Json(ReadError),
    Schema(i64),
    /// No tracker in it can be used.
    Empty,
}

impl fmt::Display for FeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FeedError::TooLarge => f.write_str("trackers.json is too large"),
            FeedError::Json(error) => write!(f, "trackers.json: {error}"),
            FeedError::Schema(schema) => write!(f, "unknown trackers.json schema {schema}"),
            FeedError::Empty => f.write_str("trackers.json has no usable tracker"),
        }
    }
}

impl std::error::Error for FeedError {}

/// Whether an address can be in a public list, as far as it tells: nothing of a
/// private network, in any spelling, and not localhost.
fn is_listable(tracker: &str) -> bool {
    tracker_is_valid(tracker)
        && Url::parse(tracker).is_ok_and(|url| is_public_host(&url.hostname()))
}

/// Keeps the addresses that can be in a public list, each once, and not more
/// than [`MAX_TRACKERS`]. Names are not resolved; see [`Judge::outside`].
///
/// [`Judge::outside`]: crate::Judge::outside
pub fn clean<T: AsRef<str>>(list: impl IntoIterator<Item = T>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for tracker in list {
        let tracker = tracker.as_ref().trim();
        if is_listable(tracker) && seen.insert(tracker.to_owned()) {
            kept.push(tracker.to_owned());
            if kept.len() == MAX_TRACKERS {
                break;
            }
        }
    }
    kept
}

/// Reads `trackers.json`: the addresses in it that [`clean`] keeps.
pub fn parse(text: &[u8]) -> Result<Vec<String>, FeedError> {
    if text.len() > MAX_FEED_SIZE {
        return Err(FeedError::TooLarge);
    }
    let mut feed = Feed::default();
    json::decode(text, &mut feed).map_err(FeedError::Json)?;
    if feed.schema != SCHEMA {
        return Err(FeedError::Schema(feed.schema));
    }
    let list = clean(feed.trackers);
    if list.is_empty() {
        return Err(FeedError::Empty);
    }
    Ok(list)
}

/// The list this version was built with, for as long as the site was never
/// reached.
pub fn builtin() -> Vec<String> {
    clean(include_str!("builtin.txt").lines())
}

/// A tracker that somebody wants to add and must not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub address: String,
    pub problem: TrackerProblem,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = match self.problem {
            TrackerProblem::Invalid => "Not a valid tracker address",
            TrackerProblem::NotAllowed => "This tracker address is not allowed",
        };
        write!(f, "{why}: {}", self.address)
    }
}

impl std::error::Error for Refused {}

/// The addresses somebody typed, trimmed and each once, or the first one that
/// cannot be taken. Only an administrator's own hand (`anywhere`) adds trackers
/// on this NAS. Names are not resolved here; what a program merges into a torrent
/// goes through [`Judge::for_merging`] as well.
///
/// [`Judge::for_merging`]: crate::Judge::for_merging
pub fn check<T: AsRef<str>>(
    net: &Net,
    list: impl IntoIterator<Item = T>,
    anywhere: bool,
) -> Result<Vec<String>, Refused> {
    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for tracker in list {
        let tracker = tracker.as_ref().trim();
        if tracker.is_empty() || !seen.insert(tracker.to_owned()) {
            continue;
        }
        let found = if !tracker_is_valid(tracker) {
            Err(TrackerProblem::Invalid)
        } else if anywhere {
            Ok(())
        } else {
            net.check_tracker(tracker)
        };
        found.map_err(|problem| Refused {
            address: tracker.to_owned(),
            problem,
        })?;
        kept.push(tracker.to_owned());
    }
    Ok(kept)
}

/// Those of `list` that `have` lacks.
pub fn missing(list: &[String], have: &[String]) -> Vec<String> {
    let have: HashSet<&String> = have.iter().collect();
    let lacking = list.iter().filter(|tracker| !have.contains(tracker));
    lacking.cloned().collect()
}
