//! A task and what follows from it.

use std::sync::Arc;

use dcd_store::FileRow;
use dcd_torrent::Magnet;
use ring::hmac;

use crate::health::{Health, Level};
use crate::options::Options;
use crate::state::{
    Adding, Clock, FileMove, Grant, HandOver, Hold, Kind, Late, Link, Mover, Phase, State, Ticket,
    Wait,
};
use crate::watch::Watch;

/// When a task leaves the list by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AutoRemove {
    #[default]
    Never,
    /// Once it is downloaded.
    Completed,
    /// Once its seeding is over.
    Seeded,
}

impl AutoRemove {
    pub fn name(self) -> &'static str {
        match self {
            AutoRemove::Never => "",
            AutoRemove::Completed => "completed",
            AutoRemove::Seeded => "seeded",
        }
    }

    pub fn from_name(name: &str) -> Option<AutoRemove> {
        match name {
            "" => Some(AutoRemove::Never),
            "completed" => Some(AutoRemove::Completed),
            "seeded" => Some(AutoRemove::Seeded),
            _ => None,
        }
    }
}

/// A task. The fields up to `removed_at` are stored, see [`Task::row`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Task {
    /// The id: the infohash of a torrent, the SHA-1 of a URL.
    pub hash: String,
    pub owner: String,
    pub kind: Kind,
    /// The URL, the magnet link, or the name of the `.torrent` file.
    pub source: String,
    pub name: String,
    /// The engine that had it last.
    pub engine: String,
    pub state: State,
    pub user_paused: bool,
    /// When a pause ends by itself (0: it does not).
    pub wake_time: i64,
    pub position: i64,
    pub temp_dir: String,
    /// The folder finished data is moved to, when it is not `temp_dir`.
    pub move_dir: String,
    /// The private folder it is downloaded in.
    pub work_dir: String,
    /// The data at its destination: a file or the top folder of a torrent.
    pub data_path: String,
    pub size: i64,
    pub done: i64,
    /// The most that was ever there of it.
    pub down_total: i64,
    pub up_total: i64,
    /// What was uploaded before the engine got it last; the engine counts from
    /// there.
    pub up_base: i64,
    pub down_base: i64,
    pub files_total: i64,
    pub files_chosen: i64,
    pub is_folder: bool,
    pub created_at: i64,
    pub started_at: i64,
    /// Its data is complete, and arrived where it belongs.
    pub finished_at: i64,
    pub seeded_at: i64,
    pub active_secs: i64,
    pub auto_remove: AutoRemove,
    pub account: String,
    pub options: Options,
    pub comment: String,
    pub caller: String,
    pub imported: bool,
    /// Not 0: it is in the history.
    pub removed_at: i64,

    pub live: Live,
    pub link: Link,
    /// `None` until the scheduler has looked at it.
    pub grant: Option<Grant>,
    /// Its part of the speed, in bytes per second (0: no limit).
    pub limits: (i64, i64),
    pub removal: Removal,
    pub(crate) watch: Watch,
    /// When it was seen to seed without uploading first, by the steady clock.
    pub(crate) idle_since: Option<i64>,
    /// When it removes itself, by the steady clock.
    pub(crate) leaves_at: Option<i64>,
    /// It is not added again before that time of the steady clock.
    pub(crate) quiet_until: Option<i64>,
    /// When it was last to be added again after its engine did not have it, and how
    /// many seconds it had waited for that.
    pub(crate) turned_away: Option<(i64, i64)>,
    /// `down_total` when it failed last: only more than that is progress.
    pub(crate) failed_at: i64,
    /// The list of files as it was stored last.
    pub(crate) files_print: Option<u64>,
    /// The last line of its log, and when it was written.
    pub(crate) last_line: Option<(String, i64)>,
    pub(crate) late: Late,
    /// How much the engine has to have before it counts as complete, after the
    /// choice of files changed, and until when to insist (steady clock).
    pub(crate) expected: Option<(i64, i64)>,
}

/// What the engine says at the moment. Nothing of it is stored.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    /// Bytes per second.
    pub down_rate: i64,
    pub up_rate: i64,
    pub peers: i64,
    pub seeds: i64,
    /// Peers it knows of, connected or not.
    pub peers_known: i64,
    /// Running with no connection and no progress since (Unix time, 0: not).
    pub no_peers_since: i64,
    /// How often it looked for peers again since then.
    pub peer_searches: i64,
    /// Copies of the data among the peers, and when somebody had all of it (Unix
    /// time).
    pub availability: f64,
    pub last_seen_complete: i64,
    pub dht_up: bool,
    pub private: bool,
    /// Of a torrent that is not complete.
    pub health: Option<Level>,
    pub verifying: bool,
    pub bitfield: String,
    pub pieces: i64,
    pub piece_length: i64,
    /// The URL of the proxy it was added to the engine with.
    pub proxy: String,
    /// The files with their progress, once the engine named them.
    pub files: Option<Arc<[FileRow]>>,
    /// When the last status came, by the steady clock.
    pub(crate) seen_at: Option<i64>,
}

/// How far the removal of a task is. The row says from the start that it is
/// removed; what is irreversible waits for that to be stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Removal {
    #[default]
    None,
    /// It has to leave its engine first.
    Engine,
    /// What it leaves behind is being deleted.
    Files(Ticket),
    /// It was brought back meanwhile, and goes on once that is done; or it was
    /// removed again since, and is cleaned up again then.
    Undone(Ticket),
    /// Nothing is left to do: it can be forgotten.
    Gone,
}

impl Task {
    pub fn is_magnet(&self) -> bool {
        self.source.starts_with("magnet:")
    }

    /// The kind the API names: `url`, `magnet` or `torrent`.
    pub fn public_kind(&self) -> &'static str {
        match self.kind {
            Kind::Bt if self.is_magnet() => "magnet",
            Kind::Bt => "torrent",
            Kind::Http | Kind::Ftp => "url",
        }
    }

    /// A torrent that is downloaded in a private folder and handed over to its
    /// destination when it is complete. Those of 0.9.x are downloaded in place
    /// and move when seeding ends.
    pub fn is_staged(&self) -> bool {
        self.kind == Kind::Bt && !self.work_dir.is_empty()
    }

    /// Whether the data is still in the folder it is downloaded in.
    pub fn in_temp(&self) -> bool {
        self.data_path.is_empty()
            && match self.kind {
                Kind::Bt => self.is_staged(),
                Kind::Http | Kind::Ftp => self.state != State::Done,
            }
    }

    /// The folder the paths of a torrent's files start from.
    pub fn save_dir(&self) -> &str {
        if !self.data_path.is_empty() {
            parent(&self.data_path)
        } else if !self.work_dir.is_empty() {
            &self.work_dir
        } else {
            &self.temp_dir
        }
    }

    /// The folder the data ends up in.
    pub fn final_dir(&self) -> &str {
        if self.move_dir.is_empty() {
            &self.temp_dir
        } else {
            &self.move_dir
        }
    }

    /// The state it has while nothing runs it.
    pub(crate) fn resting(&self) -> State {
        if self.user_paused {
            State::Paused
        } else if self.is_complete_torrent() {
            State::Seeding
        } else {
            State::Queued
        }
    }

    /// More of its data is to come. What is at the destination already is joined
    /// by it.
    pub(crate) fn awaits_more(&mut self) {
        if !self.data_path.is_empty() && self.late == Late::None {
            self.late = Late::Awaited;
        }
    }

    /// Files were chosen it did not have to have before. What is being handed
    /// over is what there was then.
    pub(crate) fn chose_more(&mut self) {
        match &mut self.late {
            Late::Giving { more, .. } => *more = true,
            late if matches!(
                self.state,
                State::Moving(Mover::Torrent(HandOver::Giving(_)))
            ) =>
            {
                *late = Late::Awaited;
            }
            _ => self.awaits_more(),
        }
    }

    /// The magnet link it was added with, if any.
    pub fn magnet_link(&self) -> Option<&str> {
        if !self.options.magnet.is_empty() {
            Some(&self.options.magnet)
        } else {
            self.is_magnet().then_some(self.source.as_str())
        }
    }

    /// The name its magnet link suggests, which it has until the torrent's own
    /// is known. Empty when there is none.
    pub fn link_name(&self) -> String {
        let magnet = self.magnet_link().and_then(|link| Magnet::parse(link).ok());
        magnet.map_or_else(String::new, |magnet| magnet.name().to_owned())
    }

    /// The name of the top folder, or the only file, of a torrent.
    pub fn root<'a>(&'a self, files: Option<&'a [dcd_engine::File]>) -> &'a str {
        match files.and_then(|files| files.first()) {
            Some(file) => match file.path.split_once('/') {
                Some((top, _)) if !top.is_empty() => top,
                _ => &file.path,
            },
            None if !self.options.root.is_empty() => &self.options.root,
            None => &self.name,
        }
    }

    /// The source as it is shown: the shared link of a file hoster, and no
    /// password.
    pub fn shown_source(&self) -> String {
        let options = &self.options;
        let is_shared = !options.hoster.is_empty() && !options.orig_url.is_empty();
        dcd_torrent::link::display(if is_shared {
            &options.orig_url
        } else {
            &self.source
        })
    }

    /// The link to look at when the proxy is chosen: the shared one of a
    /// file-hosting link.
    pub fn proxy_link(&self) -> &str {
        if self.options.orig_url.is_empty() {
            &self.source
        } else {
            &self.options.orig_url
        }
    }

    /// The trackers a torrent came with: those of its link, or of its file.
    pub(crate) fn own_trackers(&self, of_file: &[String]) -> Vec<String> {
        match self.magnet_link() {
            Some(link) => Magnet::parse(link)
                .map_or_else(|_| Vec::new(), |m| m.trackers().map(Into::into).collect()),
            None => of_file.to_vec(),
        }
    }

    /// Whether all of a torrent's data is there and was reported.
    pub(crate) fn is_complete_torrent(&self) -> bool {
        // The size may still be that of the files chosen before
        let size = self
            .expected
            .map_or(self.size, |(expected, _)| self.size.max(expected));
        self.kind == Kind::Bt && self.finished_at > 0 && self.size > 0 && self.done >= size
    }

    pub fn is_removed(&self) -> bool {
        self.removed_at != 0
    }

    /// Whether the scheduler decides about it: the engine has it, or will in a
    /// moment. One that waits for a retry or for a long check is not in the
    /// way of the others.
    pub fn is_scheduled(&self, now: i64) -> bool {
        if self.is_removed() || self.state.is_over() || matches!(self.state, State::Moving(_)) {
            return false;
        }
        match &self.link {
            Link::In(_) | Link::Lost(_) | Link::Resolving(_) => true,
            Link::Adding(adding) => !matches!(adding.phase, Phase::TakingOver { .. }),
            Link::Leaving(_) => self.options.retry_at <= now,
            Link::Out => false,
        }
    }

    /// Held back by the timetable.
    pub fn sched_paused(&self) -> bool {
        self.grant == Some(Grant::Hold(Hold::Schedule)) && !self.state.is_over()
    }

    /// A seed that waits for a slot.
    pub fn seed_waiting(&self) -> bool {
        self.grant == Some(Grant::Hold(Hold::SeedSlot)) && self.state == State::Seeding
    }

    /// The seconds until the task needs a step without anything happening
    /// ([`Event::Due`](crate::Event::Due)); `None` when time alone changes
    /// nothing. It is 0 until that step was taken, and never after it.
    /// `connected`: its engine is.
    pub fn due_in(&self, clock: Clock, connected: bool) -> Option<i64> {
        let waits = |at: Option<i64>| at.map(|at| (at - clock.steady).max(0));
        let link = match &self.link {
            // Read from the database: the daemon ended while it moved the files
            Link::Out if self.has_files_to_move() => Some(0),
            // The same while it deleted them
            Link::Out if self.removal == Removal::Engine => Some(0),
            Link::Leaving(_) if self.removal == Removal::Engine && !connected => Some(0),
            Link::Out if connected => self.enters_in(clock),
            Link::In(seat) => waits(seat.not_before),
            _ => None,
        };
        [waits(self.leaves_at), link].into_iter().flatten().min()
    }

    fn has_files_to_move(&self) -> bool {
        matches!(
            self.state,
            State::Moving(Mover::Files(FileMove { ticket: None, .. }))
        ) && self.removal == Removal::None
    }

    /// The seconds until a task that is out of its engine is added to it;
    /// `None` when it is not to be there, or something else comes first.
    pub(crate) fn enters_in(&self, clock: Clock) -> Option<i64> {
        let stays_out = self.state.is_over()
            || matches!(self.state, State::Moving(Mover::Files(_)))
            // One job at a time
            || matches!(self.state, State::Moving(Mover::Torrent(HandOver::Giving(_))))
            || self.removal != Removal::None;
        let retry = self.options.retry_at - clock.unix;
        let quiet = self.quiet_until.map_or(0, |at| at - clock.steady);
        (!stays_out).then_some(retry.max(quiet).max(0))
    }

    /// Whether the trackers of the torrent are worth a look, which is due once
    /// a minute then: it has gone without sources for a while. One that
    /// downloads normally is left alone.
    pub fn wants_trackers(&self) -> bool {
        matches!(self.link, Link::In(_))
            && self
                .options
                .health
                .as_ref()
                .is_some_and(Health::wants_trackers)
    }

    /// Why a queued task does not download yet; `None` in every other state.
    pub fn waits_for(&self, now: i64) -> Option<Wait> {
        if self.state != State::Queued {
            return None;
        }
        Some(match &self.link {
            Link::Out if self.options.retry_at > now => Wait::Retry(self.options.retry_at),
            Link::Resolving(_) => Wait::Link,
            Link::Adding(Adding {
                phase: Phase::TakingOver { .. },
                ..
            }) => Wait::Adoption,
            Link::Out | Link::Adding(_) | Link::Lost(_) | Link::Leaving(_) => Wait::Engine,
            Link::In(_) => match self.grant {
                Some(Grant::Hold(Hold::Schedule)) => Wait::Schedule,
                Some(Grant::Run { .. }) => Wait::Start,
                Some(Grant::Hold(_)) | None => Wait::Slot,
            },
        })
    }

    /// In percent.
    pub fn progress(&self) -> f64 {
        if self.state == State::Done {
            return 100.0;
        }
        if self.size <= 0 {
            return 0.0;
        }
        (self.done as f64 * 100.0 / self.size as f64).min(100.0)
    }

    /// The seconds that are left, -1 for unknown.
    pub fn eta(&self) -> i64 {
        if self.state != State::Downloading || self.live.down_rate <= 0 || self.size <= 0 {
            return -1;
        }
        self.size.saturating_sub(self.done) / self.live.down_rate
    }

    /// Uploaded to downloaded data.
    pub fn ratio(&self) -> f64 {
        let down = if self.down_total > 0 {
            self.down_total
        } else {
            self.done
        };
        if down <= 0 {
            0.0
        } else {
            self.up_total as f64 / down as f64
        }
    }

    /// The filter of the task list it belongs to.
    pub fn group(&self) -> &'static str {
        group(self.state.name())
    }
}

/// The filter of the task list for a state.
pub fn group(state: &str) -> &str {
    match state {
        "downloading" | "metadata" | "checking" | "moving" => "downloading",
        "queued" => "waiting",
        other => other,
    }
}

/// Whether the text of a failure says that a server's certificate was refused.
/// It holds the reason in brackets behind the general text.
pub fn is_certificate_failure(message: &str) -> bool {
    // The second one is what versions up to 1.4.3 wrote
    message.contains("(The certificate of ")
        || message.contains("(The server's certificate cannot be verified; the list of trusted certificate authorities on the NAS may be out of date)")
}

/// The id of a task in the diagnostic export, where its real one would tell
/// what is downloaded.
pub fn diagnostic_code(key: &[u8], hash: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&key, hash.to_lowercase().as_bytes());
    tag.as_ref()
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The folder of a path. Paths of tasks are absolute and have no `.` or `..`.
pub(crate) fn parent(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some(("", _)) => "/",
        Some((folder, _)) => folder,
        None => ".",
    }
}

pub(crate) fn join(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}
