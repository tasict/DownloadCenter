//! Tasks as the API lists them.

use std::borrow::Cow;
use std::cmp::Ordering;

use dcd_compat::number::{round1, round2};
use dcd_compat::text;
use serde::Serialize;

use crate::state::{Kind, State};
use crate::task::{Task, is_certificate_failure, join};

/// A task in an answer. The order of the fields, and which are left out when
/// they are empty, is part of the API.
#[derive(Clone, Debug, Serialize)]
pub struct TaskAnswer<'a> {
    pub id: &'a str,
    pub name: &'a str,
    /// `url`, `magnet` or `torrent`.
    pub kind: &'static str,
    /// `http`, `ftp` or `bt`.
    pub proto: &'static str,
    /// Without a password.
    pub source: String,
    pub owner: &'a str,
    pub state: &'static str,
    pub user_paused: bool,
    pub sched_paused: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub seed_waiting: bool,
    pub wake_time: i64,
    pub position: i64,
    pub size: i64,
    pub done: i64,
    pub progress: f64,
    pub down_rate: i64,
    pub up_rate: i64,
    pub eta: i64,
    pub peers: i64,
    pub seeds: i64,
    pub ratio: f64,
    pub up_total: i64,
    pub active_secs: i64,
    pub created_at: i64,
    pub started_at: i64,
    pub finished_at: i64,
    pub error: Option<ErrorAnswer<'a>>,
    pub folder: String,
    pub move_to: String,
    pub location: String,
    #[serde(skip_serializing_if = "is_default")]
    pub in_temp: bool,
    pub auto_remove: &'static str,
    pub files_total: i64,
    pub files_chosen: i64,
    pub is_folder: bool,
    pub comment: &'a str,
    pub engine: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub hoster: &'a str,
    pub sequential: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub imported: bool,
    pub caller: &'a str,
    /// The details, for administrators signed in to the interface.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub diag_code: String,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub proxy: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip_cert_check: Option<bool>,
    /// The details: the profile in use, or why it cannot be.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub proxy_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub proxy_error: String,
    #[serde(skip_serializing_if = "is_default")]
    pub removed_at: i64,
    /// From [`ranks`](crate::ranks).
    #[serde(skip_serializing_if = "is_default")]
    pub queue_rank: i64,
    /// The details, as the next two.
    #[serde(skip_serializing_if = "is_default")]
    pub private: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peers_known: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_peers_since: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_searches: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_since: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracker_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_missing: Option<i64>,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub source_health: &'static str,
    /// The details, as the next one.
    #[serde(skip_serializing_if = "str::is_empty")]
    pub bitfield: &'a str,
    #[serde(skip_serializing_if = "is_default")]
    pub pieces: i64,
}

/// Why a task failed. The message is translated by whoever answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ErrorAnswer<'a> {
    /// The details offer to skip the check of certificates then.
    #[serde(skip_serializing_if = "is_default")]
    pub certificate: bool,
    pub code: &'a str,
    pub message: Cow<'a, str>,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl Task {
    /// The task as the list shows it. `display` turns a path of the file system
    /// into the one the user sees. What only the details show is empty, except
    /// for [`TaskAnswer::with_pieces`].
    pub fn answer(&self, display: impl Fn(&str) -> String) -> TaskAnswer<'_> {
        let torrent = self.kind == Kind::Bt;
        let location = match self.kind {
            _ if !self.data_path.is_empty() => display(&self.data_path),
            Kind::Bt if !self.name.is_empty() => display(&join(self.save_dir(), &self.name)),
            _ => display(&self.work_dir),
        };
        TaskAnswer {
            id: &self.hash,
            name: &self.name,
            kind: self.public_kind(),
            proto: self.kind.name(),
            source: self.shown_source(),
            owner: &self.owner,
            state: self.state.name(),
            user_paused: self.user_paused,
            sched_paused: self.sched_paused(),
            seed_waiting: self.seed_waiting(),
            wake_time: self.wake_time,
            position: self.position,
            size: self.size,
            done: self.done,
            progress: round1(self.progress()),
            down_rate: self.live.down_rate,
            up_rate: self.live.up_rate,
            eta: self.eta(),
            peers: self.live.peers,
            seeds: self.live.seeds,
            ratio: round2(self.ratio()),
            up_total: self.up_total,
            active_secs: self.active_secs,
            created_at: self.created_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
            error: match &self.state {
                State::Failed(failure) => Some(ErrorAnswer {
                    certificate: !torrent && is_certificate_failure(&failure.message),
                    code: &failure.code,
                    message: Cow::Borrowed(&failure.message),
                }),
                _ => None,
            },
            folder: display(&self.temp_dir),
            move_to: display(&self.move_dir),
            location,
            in_temp: self.in_temp(),
            auto_remove: self.auto_remove.name(),
            files_total: self.files_total,
            files_chosen: self.files_chosen,
            is_folder: self.is_folder,
            comment: &self.comment,
            engine: &self.engine,
            hoster: &self.options.hoster,
            sequential: self.options.sequential,
            imported: self.imported,
            caller: &self.caller,
            diag_code: String::new(),
            proxy: match self.options.proxy.as_str() {
                _ if torrent => "",
                "" => "auto",
                choice => choice,
            },
            skip_cert_check: (!torrent).then_some(self.options.skip_cert_check),
            proxy_name: String::new(),
            proxy_error: String::new(),
            removed_at: self.removed_at,
            queue_rank: 0,
            private: false,
            peers_known: torrent.then_some(self.live.peers_known),
            no_peers_since: torrent.then_some(self.live.no_peers_since),
            peer_searches: torrent.then_some(self.live.peer_searches),
            metadata_since: torrent.then_some(self.options.meta_since),
            tracker_count: None,
            public_missing: None,
            source_health: self.live.health.map_or("", |level| level.name()),
            bitfield: "",
            pieces: 0,
        }
    }
}

impl<'a> TaskAnswer<'a> {
    /// With the map of its pieces, for the details.
    pub fn with_pieces(self, task: &'a Task) -> TaskAnswer<'a> {
        TaskAnswer {
            bitfield: &task.live.bitfield,
            pieces: task.live.pieces,
            ..self
        }
    }
}

/// Sorts a task list the way a request asks for; unknown names sort by the
/// queue, and only `desc` reverses it. Equal ones keep their order either way.
pub fn sort(tasks: &mut [&Task], by: &str, order: &str) {
    let compare: fn(&Task, &Task) -> Ordering = match by {
        "status" => |a, b| rank(&a.state).cmp(&rank(&b.state)),
        "progress" => |a, b| a.progress().total_cmp(&b.progress()),
        // Those that nobody can tell come last
        "eta" => |a, b| (a.eta() < 0, a.eta()).cmp(&(b.eta() < 0, b.eta())),
        "elapsed" => |a, b| a.active_secs.cmp(&b.active_secs),
        "name" => |a, b| text::lower(&a.name).cmp(&text::lower(&b.name)),
        "size" => |a, b| a.size.cmp(&b.size),
        "created" => |a, b| a.created_at.cmp(&b.created_at),
        _ => |a, b| a.position.cmp(&b.position),
    };
    if order == "desc" {
        tasks.sort_by(|a, b| compare(b, a));
    } else {
        tasks.sort_by(|a, b| compare(a, b));
    }
}

fn rank(state: &State) -> u8 {
    match state {
        State::Failed(_) => 0,
        State::Downloading | State::Metadata => 1,
        State::Checking => 2,
        State::Moving(_) => 3,
        State::Seeding => 4,
        State::Queued => 5,
        State::Paused => 6,
        State::Done => 7,
    }
}
