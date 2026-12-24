//! What the engine says about a task.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use dcd_engine::{Command, File, State as EngineState, Status, Tracker, code};
use dcd_store::FileRow;
use dcd_torrent::safe_name;

use super::entry::runs;
use super::{Save, Turn};
use crate::event::Notice;
use crate::failure::{describe, is_transient, may_have_expired, truncate};
use crate::priority::{Candidate, automatic, by_index};
use crate::selection::{missing, union};
use crate::state::{Ended, Link, Mover, State, Ticket};
use crate::watch::elapsed;

/// How often a download is tried again by itself, and how often a link.
const MOST_TRIES: i64 = 6;
const MOST_LINKS: i64 = 3;
/// The first wait before the next try, in seconds; each one is twice the last.
const FIRST_WAIT: i64 = 30;
/// So much more than it had when it failed last is progress. Less could be the
/// start of the same file, over and over.
const PROGRESS: i64 = 1 << 20;

impl Turn<'_> {
    pub(super) fn report(&mut self, seen: Ticket, status: &Status) {
        let Link::In(seat) = &mut self.task.link else {
            return;
        };
        seat.seen = seat.seen.max(seen);
        // It was told something since that this status does not know of
        let current = seen >= seat.settled;
        // It calls the task complete, and has not counted the new files yet
        let is_behind = current
            && status.state == EngineState::Complete
            && !self.counts_as_complete(status.total);
        if let Link::In(seat) = &mut self.task.link
            && current
            && !is_behind
        {
            seat.running = runs(status);
            seat.ended = match status.state {
                EngineState::Complete => Some(Ended::Complete),
                EngineState::Error => Some(Ended::Error {
                    code: status.error_code.clone(),
                    message: status.error_message.clone(),
                }),
                _ => None,
            };
        }
        let steady = self.steady();
        let passed = elapsed(self.task.live.seen_at.replace(steady), steady);
        self.read_rates(status);
        if status.state != EngineState::Active || self.is_held() || self.task.state.is_over() {
            // Engines may report a speed for a while after a pause
            self.no_rates();
        }
        if !current {
            return;
        }
        if self.is_torrent() {
            self.read_sources(status, passed);
        }
        if !status.is_metadata {
            self.read_data(status);
        }
        if status.state == EngineState::Active && !status.seeding && status.down_rate > 0 {
            self.task.active_secs += passed;
        }
        self.note_idle(status);
        match self.task.state {
            State::Moving(Mover::Torrent(_)) => return self.check_hand_over(status),
            State::Moving(Mover::Files(_)) | State::Done | State::Failed(_) => return,
            _ => {}
        }
        if self.hand_over_late(status) {
            return;
        }
        match status.state {
            EngineState::Error => self.engine_failed(&status.error_code, &status.error_message),
            EngineState::Complete => self.completed(status),
            EngineState::Active => self.active(status),
            EngineState::Waiting | EngineState::Paused => {}
        }
    }

    fn read_rates(&mut self, status: &Status) {
        let live = &mut self.task.live;
        live.down_rate = status.down_rate;
        live.up_rate = status.up_rate;
        live.peers = status.connections;
        live.seeds = status.seeders;
        live.peers_known = status.known_peers;
        live.availability = status.availability;
        live.last_seen_complete = status.last_seen_complete;
        live.dht_up = status.dht_up;
        live.private = status.private;
        live.bitfield.clone_from(&status.bitfield);
        live.pieces = status.pieces;
        live.piece_length = status.piece_length;
        live.verifying = status.verifying;
        let total = self.task.up_base.saturating_add(status.uploaded);
        self.task.up_total = self.task.up_total.max(total);
        if status.down_rate > 0 || status.up_rate > 0 {
            self.task.options.last_active = self.now();
        }
    }

    fn read_data(&mut self, status: &Status) {
        let task = &mut self.task;
        if status.total > 0 {
            task.size = status.total;
        }
        task.done = status.completed;
        task.down_total = task.down_total.max(task.done);
        let tried = task.options.auto_retries > 0 || task.options.retries > 0;
        if tried && task.down_total - task.failed_at >= PROGRESS {
            task.options.auto_retries = 0;
            task.options.retries = 0;
            task.failed_at = task.down_total;
        }
        if task.comment.is_empty() {
            task.comment.clone_from(&status.comment);
        }
        // A magnet task has the name its link suggests until the torrent's own
        // is known, which is also what its data is called
        let name = safe_name(&status.name);
        if !name.is_empty() && name != self.task.name {
            let provisional = self.is_torrent() && self.task.name == self.task.link_name();
            if self.task.name.is_empty() || provisional {
                self.task.name = name;
            }
        }
        if let Some(files) = status.files.as_deref().filter(|files| !files.is_empty()) {
            if self.task.options.auto_prio {
                self.prefer_main_video(files);
            }
            self.read_files(files);
        }
    }

    fn read_files(&mut self, files: &[File]) {
        let priorities = &self.task.options.priorities;
        let rows: Arc<[FileRow]> = files
            .iter()
            .map(|file| {
                let chosen = priorities.get(&file.index.to_string()).filter(|p| **p > 0);
                FileRow {
                    index: file.index,
                    path: file.path.clone(),
                    size: file.size,
                    done: file.completed,
                    priority: if file.selected {
                        chosen.copied().unwrap_or(1)
                    } else {
                        0
                    },
                }
            })
            .collect();
        self.task.files_total = rows.len() as i64;
        self.task.files_chosen = rows.iter().filter(|file| file.priority > 0).count() as i64;
        self.task.is_folder = match &rows[..] {
            [file] => file.path.contains('/'),
            rows => rows.len() > 1,
        };
        self.store_files(rows);
    }

    /// Keeps the list of files. It is stored when it or the choice changed, and
    /// once more when the data is complete; the progress of each file is only
    /// in memory until then.
    pub(super) fn store_files(&mut self, rows: Arc<[FileRow]>) {
        let is_complete = rows
            .iter()
            .all(|file| file.priority == 0 || file.done >= file.size);
        let mut print = DefaultHasher::new();
        is_complete.hash(&mut print);
        for file in &*rows {
            (file.index, &file.path, file.size, file.priority).hash(&mut print);
        }
        let print = Some(print.finish());
        self.task.live.files = Some(rows.clone());
        if self.task.files_print != print {
            self.task.files_print = print;
            self.effects.files = Some(rows);
        }
    }

    /// The files of a magnet link are known: its main video goes first, if the
    /// user did not choose.
    fn prefer_main_video(&mut self, files: &[File]) {
        self.task.options.auto_prio = false;
        let candidates: Vec<Candidate<'_>> = files.iter().map(Candidate::from).collect();
        let Some((priorities, main)) = automatic(&candidates) else {
            return;
        };
        let select = files
            .iter()
            .filter(|file| file.selected)
            .map(|file| file.index)
            .collect();
        self.tell(Command::SetFiles {
            select,
            priorities: by_index(&priorities),
        });
        self.task.options.priorities = priorities;
        self.log(format!(
            "Set the largest video to high priority: {}",
            main.path
        ));
    }

    fn read_sources(&mut self, status: &Status, passed: i64) {
        if status.is_metadata {
            if status.state == EngineState::Active && self.task.options.meta_since == 0 {
                self.task.options.meta_since = self.now();
            }
        } else {
            self.task.options.meta_since = 0;
            if status.private {
                self.drop_added_trackers();
            }
        }
        let moving = matches!(self.task.state, State::Moving(_));
        let seen = self.task.watch.observe(status, moving, self.context.clock);
        self.task.live.no_peers_since = self.task.watch.without_peers_since();
        self.task.live.peer_searches = self.task.watch.searches();
        if seen.search && self.context.engine.is_some_and(|caps| caps.peer_refresh) {
            self.search(false);
        }
        if status.seeding || self.task.state == State::Seeding {
            // Nothing is missing
            self.task.options.health = None;
            self.task.live.health = None;
            return;
        }
        let now = self.now();
        let health = self.task.options.health.get_or_insert_default();
        health.observe(status, seen, now, passed);
        let (level, dead) = health.judge(self.context.health, status, seen);
        self.task.live.health = Some(level);
        if let Some(dead) = dead {
            self.publish(Notice::LikelyDead {
                waiting_secs: dead.waited,
                ever_connected: dead.ever_connected,
                reason: dead.reason.name(),
            });
            self.log(format!(
                "No sources for {} hours; this download has probably stopped being shared",
                dead.waited / 3600
            ));
        }
    }

    /// Only the metadata of a magnet link says that a torrent is private. Then
    /// it announces to its own trackers and to no others.
    fn drop_added_trackers(&mut self) {
        let options = &mut self.task.options;
        let added = [
            std::mem::take(&mut options.trackers),
            std::mem::take(&mut options.public_trackers),
        ];
        if added.iter().all(Vec::is_empty) {
            return;
        }
        let own = self.own_trackers();
        // Its own may have been given with it as well
        if missing(&union([&added[0][..], &added[1]]), &own).is_empty() {
            return;
        }
        if self.context.engine.is_some_and(|caps| caps.peer_refresh) {
            self.tell(Command::SetTrackers(own));
        }
        self.log("This is a private torrent; the trackers added to it were removed");
    }

    /// Seeds nobody downloads from leave their slot after a while.
    fn note_idle(&mut self, status: &Status) {
        let idle = self.task.state == State::Seeding
            && status.state == EngineState::Active
            && status.up_rate <= 0;
        let steady = self.steady();
        self.task.idle_since = idle.then(|| self.task.idle_since.unwrap_or(steady));
    }

    pub(super) fn sum_up_trackers(&mut self, trackers: &[Tracker]) {
        let now = self.now();
        let options = &mut self.task.options;
        if let Some(health) = &mut options.health {
            health.sum_up(trackers, &options.public_trackers, now);
        }
    }

    fn active(&mut self, status: &Status) {
        let complete = status.total > 0 && status.completed >= status.total;
        if status.seeding && complete {
            if self.is_held() || !self.counts_as_complete(status.total) {
                return;
            }
            // One that is to be handed over has to be written first, which is a
            // matter of moments
            let is_ready = status.written || !self.task.in_temp();
            if is_ready && (self.task.state != State::Seeding || self.task.in_temp()) {
                self.downloaded(status);
            }
        } else if status.verifying {
            if !self.task.user_paused {
                self.task.state = State::Checking;
            }
        } else if self.is_held() {
            // It has not stopped yet
        } else if status.is_metadata {
            self.task.state = State::Metadata;
        } else if self.task.finished_at > 0 && complete {
            // It was complete before: nothing is missing, and the engine is
            // about to say so
        } else {
            if self.task.started_at == 0 {
                self.task.started_at = self.now();
                self.publish(Notice::Started);
            }
            self.task.state = State::Downloading;
            self.task.awaits_more();
        }
    }

    /// After files were added to a complete torrent the engine calls it
    /// complete for a moment longer, with the size it had.
    pub(super) fn counts_as_complete(&mut self, total: i64) -> bool {
        match self.task.expected {
            Some((expected, until)) if total < expected && self.steady() < until => false,
            _ => {
                self.task.expected = None;
                true
            }
        }
    }

    pub(super) fn engine_failed(&mut self, code: &str, message: &str) {
        let options = &self.task.options;
        if !options.hoster.is_empty() && may_have_expired(code) && options.retries < MOST_LINKS {
            self.leave();
            self.task.options.retries += 1;
            self.task.options.direct = String::new();
            self.task.failed_at = self.task.down_total;
            return self.log("The download URL may have expired; getting a new one");
        }
        let proxied = matches!(self.proxy(), Ok(Some(_)));
        if proxied
            && ["Failed to establish connection", "Proxy"]
                .iter()
                .any(|s| message.contains(s))
        {
            return self.fail(
                "proxy_unreachable",
                "Cannot connect to the proxy server; the task will not fall back to a direct connection. Check Settings › Downloads › Proxy server.",
            );
        }
        let tries = options.auto_retries;
        let worth_it = is_transient(code, message) && !(proxied && code == code::UNKNOWN);
        if worth_it && tries < MOST_TRIES {
            return self.try_later(FIRST_WAIT << tries.max(0), message);
        }
        let (code, message) = describe(code, message);
        self.fail(code, message);
    }

    fn try_later(&mut self, wait: i64, message: &str) {
        self.leave_for_now();
        self.task.options.auto_retries += 1;
        self.task.options.retry_at = self.now() + wait;
        self.task.failed_at = self.task.down_total;
        self.task.state = if self.task.user_paused {
            State::Paused
        } else {
            State::Queued
        };
        // Its slot goes to others until then
        self.task.grant = None;
        self.no_rates();
        self.save(Save::Now);
        let message = truncate(message, 80);
        self.log(format!(
            "Temporarily unable to download ({message}); retrying in {wait} s"
        ));
    }
}
