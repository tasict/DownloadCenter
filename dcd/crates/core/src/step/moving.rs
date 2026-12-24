//! From the last byte to the end: hand-over, seeding, moving, done.

use std::sync::Arc;

use dcd_engine::{Command, State as EngineState, Status};
use dcd_store::FileRow;

use super::{HandedOver, Job, MoveError, NotHandedOver, Save, Tidy, Turn};
use crate::event::Notice;
use crate::state::{Cause, Ended, FileMove, HandOver, Late, Link, Mover, State, Ticket};
use crate::task::{AutoRemove, Task, join};

/// A task that removes itself stays in the list for a moment.
const LEAVES_AFTER: i64 = 1;

impl Turn<'_> {
    /// All data that was asked for is there; a torrent goes on seeding. Data in
    /// a private folder is handed over first, and only reported when it has
    /// arrived.
    pub(super) fn downloaded(&mut self, status: &Status) {
        // After a pause or a restart it is complete again, which was told before
        let known = self.task.finished_at != 0 && self.task.state != State::Downloading;
        self.task.done = self.task.size;
        if self.task.in_temp() {
            self.task.state = State::Moving(Mover::Torrent(HandOver::Open));
            self.no_rates();
            return self.save(Save::Now);
        }
        self.task.state = State::Seeding;
        if !known {
            self.seeds(status.state == EngineState::Complete);
        }
    }

    /// Files that were chosen after the others were handed over, or that these
    /// lacked, follow when all of them are there. Until then nothing else is made
    /// of the status.
    pub(super) fn hand_over_late(&mut self, status: &Status) -> bool {
        if self.task.late == Late::None || self.task.in_temp() {
            return false;
        }
        if !has_all_of_it(status) || !self.counts_as_complete(status.total) {
            return false;
        }
        if !status.written {
            // In a moment
            return true;
        }
        if self.task.late == Late::Awaited {
            self.store_complete_files();
            let ticket = self.start(Job::HandOver { was_begun: false });
            self.task.late = Late::Giving {
                ticket,
                more: false,
            };
        }
        true
    }

    /// All that was asked for is there, and where it belongs. `ended`: the engine
    /// has more to say, about the end of its seeding.
    fn seeds(&mut self, ended: bool) {
        if self.task.finished_at == 0 {
            self.task.finished_at = self.now();
        }
        self.store_complete_files();
        self.log("Download finished; seeding started");
        self.publish(Notice::Completed);
        self.leave_later(ended);
    }

    fn store_complete_files(&mut self) {
        let Some(files) = self.task.live.files.clone() else {
            return;
        };
        let complete = |file: &FileRow| {
            let done = if file.priority > 0 {
                file.size
            } else {
                file.done
            };
            FileRow {
                done,
                ..file.clone()
            }
        };
        self.store_files(files.iter().map(complete).collect::<Arc<[_]>>());
    }

    /// A task that is removed once it is downloaded goes now, unless the engine
    /// has something to add about the end of its seeding.
    fn leave_later(&mut self, ended: bool) {
        if self.task.auto_remove == AutoRemove::Completed && !ended {
            self.task.leaves_at = Some(self.steady() + LEAVES_AFTER);
        }
    }

    /// Hands the data over, while the engine goes on seeding.
    pub(super) fn give(&mut self) {
        let to = self.task.final_dir().to_owned();
        let now = self.now();
        let options = &mut self.task.options;
        let was_begun = options.move_at != 0;
        // As versions before 2.0 write it down, which go on from there
        options.move_dst = to;
        options.move_at = now;
        if !was_begun {
            self.log("Download finished; moving files");
        }
        // What is chosen from now on is not, and follows later
        self.store_complete_files();
        let ticket = self.start(Job::HandOver { was_begun });
        self.task.state = State::Moving(Mover::Torrent(HandOver::Giving(ticket)));
        self.save(Save::First);
    }

    pub(super) fn given(&mut self, ticket: Ticket, result: Result<HandedOver, NotHandedOver>) {
        if let Late::Giving { ticket: late, more } = self.task.late
            && late == ticket
        {
            if self.task.is_removed() {
                // Its private folder goes. Should it come back, all of it is
                // looked at once more
                self.task.late = Late::Awaited;
                return;
            }
            self.task.late = Late::None;
            return self.given_late(result, more);
        }
        if self.task.state != State::Moving(Mover::Torrent(HandOver::Giving(ticket))) {
            return;
        }
        let HandedOver { path, root, seed } = match result {
            Ok(handed) => handed,
            Err(NotHandedOver::Failed(why)) => return self.hand_over_failed(&why),
            Err(NotHandedOver::OtherVolume) => {
                // Out of the engine, brought there, checked, and handed over then
                self.task.state = State::Moving(Mover::Torrent(HandOver::Open));
                self.save(Save::Now);
                return self.leave_for_now();
            }
        };
        let options = &mut self.task.options;
        options.move_dst = String::new();
        options.move_at = 0;
        options.root = root;
        self.task.data_path = path;
        // Files may have been chosen meanwhile: they are still to come
        let complete = self.has_all() && self.task.late == Late::None;
        self.task.state = if complete {
            State::Seeding
        } else {
            self.task.awaits_more();
            State::Downloading
        };
        // Imported ones may have been complete long ago
        let news = self.task.finished_at == 0;
        if news {
            self.task.finished_at = self.now();
        }
        self.save(Save::First);
        if complete {
            self.store_complete_files();
        }
        self.log("Files moved");
        if news {
            self.publish(Notice::Completed);
            if !self.task.move_dir.is_empty() {
                self.publish(Notice::Moved {
                    path: self.task.data_path.clone(),
                });
            }
            if complete {
                self.leave_later(self.has_ended());
            }
        }
        self.see_to_the_end();
        self.has_moved(seed);
    }

    /// The engine goes on in the same folder, which has another name now.
    fn has_moved(&mut self, folder: String) {
        if matches!(self.task.link, Link::In(_)) {
            self.request(Command::SetPath(folder));
        }
    }

    /// What was chosen since the hand-over is at the destination too.
    fn given_late(&mut self, result: Result<HandedOver, NotHandedOver>, more: bool) {
        let seed = match result {
            Ok(handed) => handed.seed,
            // Out of the private folder it would be gone when the seeding ends
            Err(NotHandedOver::Failed(why)) => return self.hand_over_failed(&why),
            Err(NotHandedOver::OtherVolume) => {
                return self.hand_over_failed("the destination is on another volume");
            }
        };
        self.has_followed(more);
        self.has_moved(seed);
    }

    fn has_followed(&mut self, more: bool) {
        if more || !self.has_all() {
            return self.task.awaits_more();
        }
        if self.task.state == State::Paused {
            return;
        }
        let known = self.task.finished_at != 0 && self.task.state != State::Downloading;
        self.task.state = State::Seeding;
        if !known {
            self.seeds(self.has_ended());
        }
        self.see_to_the_end();
    }

    /// Whether all that is asked for now is there, as far as the engine has
    /// counted it.
    fn has_all(&self) -> bool {
        let Task { size, done, .. } = self.task;
        let is_counted = |(wanted, _)| size >= wanted;
        done >= size && self.task.expected.is_none_or(is_counted)
    }

    fn has_ended(&self) -> bool {
        matches!(&self.task.link, Link::In(seat) if seat.ended == Some(Ended::Complete))
    }

    /// The engine may have said meanwhile that it is through with the task.
    fn see_to_the_end(&mut self) {
        let Link::In(seat) = &self.task.link else {
            return;
        };
        match seat.ended.clone() {
            Some(Ended::Complete) if self.task.state == State::Seeding => {
                self.seeded_enough();
            }
            Some(Ended::Error { code, message }) => self.engine_failed(&code, &message),
            _ => {}
        }
    }

    /// Nobody seeds from the private folder any more.
    pub(super) fn leave_private_folder(&mut self) {
        if !self.is_torrent() || self.task.in_temp() {
            return;
        }
        let work = self.task.work_dir.trim_end_matches('/').to_owned();
        if !work.is_empty() {
            self.tidy(Tidy::LeaveTemp(format!("{work}.seed")));
            self.tidy(Tidy::LeaveTemp(work));
        }
    }

    /// Before the hand-over begins the engine has to have all of it still.
    pub(super) fn check_hand_over(&mut self, status: &Status) {
        let is_open = self.task.state == State::Moving(Mover::Torrent(HandOver::Open));
        if is_open && !(has_all_of_it(status) && status.written) {
            // It has lost some of it since, or has to look at it first, which it
            // only does with one that runs
            self.task.state = match status.verifying {
                true => State::Checking,
                false => State::Downloading,
            };
        }
    }

    /// The data stays in its private folder; trying again checks it and hands
    /// it over again.
    pub(super) fn hand_over_failed(&mut self, why: &str) {
        self.leave_for_now();
        self.task.options.move_dst = String::new();
        self.task.options.move_at = 0;
        self.fail("move", format!("Failed to move files: {why}"));
    }

    /// The engine is through with it: a URL is downloaded, a torrent has seeded
    /// enough.
    pub(super) fn completed(&mut self, status: &Status) {
        if !self.is_torrent() {
            self.task.done = self.task.size;
            // The last progress that was stored is not the end
            self.store_complete_files();
            let from = self.task.work_dir.clone();
            let to = self.task.final_dir().to_owned();
            return self.move_out(from, to, Cause::Finished);
        }
        if self.task.state != State::Seeding || self.task.in_temp() {
            if !self.counts_as_complete(status.total) {
                return;
            }
            if self.task.in_temp() && !status.written {
                return;
            }
            self.downloaded(status);
            if self.task.state != State::Seeding {
                return;
            }
        }
        self.seeded_enough();
    }

    fn seeded_enough(&mut self) {
        self.task.seeded_at = self.now();
        self.publish(Notice::SeedingFinished {
            ratio: self.task.ratio(),
        });
        self.leave();
        self.seeding_ended();
    }

    pub(super) fn seeding_ended(&mut self) {
        let task = &self.task;
        if task.data_path.is_empty() && !task.name.is_empty() {
            let at = join(&task.temp_dir, &task.name);
            if !task.move_dir.is_empty() && task.move_dir != task.temp_dir {
                // One of 0.9.x: it was seeded from where it was downloaded
                let to = task.move_dir.clone();
                return self.move_out(at, to, Cause::Finished);
            }
            self.task.data_path = at;
        }
        self.finished();
    }

    pub(super) fn start_moving_files(&mut self) {
        if let State::Moving(Mover::Files(FileMove {
            ticket: None,
            cause,
        })) = self.task.state
        {
            let ticket = Some(self.start(Job::MoveFiles));
            self.task.state = State::Moving(Mover::Files(FileMove { ticket, cause }));
            self.save(Save::First);
        }
    }

    pub(super) fn files_moved(&mut self, ticket: Ticket, result: Result<String, MoveError>) {
        let cause = match self.task.state {
            State::Moving(Mover::Files(FileMove {
                ticket: Some(asked),
                cause,
            })) if asked == ticket => cause,
            _ => return,
        };
        let path = match result {
            Ok(path) => path,
            Err(MoveError { missing: true, .. }) if cause == Cause::Interrupted => {
                return self.fail(
                    "move",
                    "Download Center restarted while moving files; the files being moved cannot be found",
                );
            }
            Err(MoveError { missing: true, .. }) if cause == Cause::Retry => {
                self.task.state = State::Queued;
                return self.log("Retry");
            }
            Err(MoveError { text, .. }) => {
                return self.fail("move", format!("Failed to move files: {text}"));
            }
        };
        if !self.is_torrent() {
            if self.task.finished_at == 0 {
                self.task.finished_at = self.now();
            }
            if self.task.name.is_empty() {
                self.task.name = path.rsplit('/').next().unwrap_or_default().to_owned();
            }
            if self.task.live.files.is_none() && self.task.files_total > 0 {
                // The daemon ended meanwhile, maybe that of an older version,
                // which stored the last progress it had seen
                let (path, size) = (self.task.name.clone(), self.task.size);
                self.store_files(Arc::new([FileRow {
                    index: 0,
                    path,
                    size,
                    done: size,
                    priority: 1,
                }]));
            }
            self.publish(Notice::Completed);
        }
        if !self.task.move_dir.is_empty() {
            self.publish(Notice::Moved { path: path.clone() });
        }
        self.task.data_path = path;
        self.finished();
    }

    fn finished(&mut self) {
        self.task.state = State::Done;
        self.no_rates();
        self.task.live.peers = 0;
        self.task.live.seeds = 0;
        self.save(Save::Now);
        self.log("Done");
        if self.task.auto_remove != AutoRemove::Never {
            self.task.leaves_at = Some(self.steady() + LEAVES_AFTER);
        }
    }
}

/// Whether the engine has all that it is to have, and has looked at it.
fn has_all_of_it(status: &Status) -> bool {
    status.total > 0 && status.completed >= status.total && !status.verifying
}
