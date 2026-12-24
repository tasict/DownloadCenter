//! What users ask for.

use std::collections::BTreeMap;
use std::sync::Arc;

use dcd_engine as engine;
use dcd_store::FileRow;

use super::entry::COUNTS_WITHIN;
use super::{Answer, Command, Save, Turn};
use crate::error::Error;
use crate::event::Notice;
use crate::plan::Decision;
use crate::priority::by_index;
use crate::selection::{choose, missing, union};
use crate::state::{Cause, Grant, Hold, Link, Mover, Phase, State, Ticket};
use crate::task::AutoRemove;
use crate::watch::NoSearch;

/// How many trackers a task may get besides its own and the public list: it
/// is announced to every one of them.
const MOST_TRACKERS: usize = 200;

impl Turn<'_> {
    pub(super) fn command(&mut self, command: Command) -> Result<Answer, Error> {
        if self.task.is_removed() && !matches!(command, Command::Undo) {
            return Err(Error::NotFound);
        }
        match command {
            Command::Pause { minutes, by } => self.pause(minutes, by),
            Command::Resume { by } => self.resume(by),
            Command::Retry => self.retry(),
            Command::Remove { delete_data } => return self.remove(delete_data, false),
            Command::Undo => return self.undo(),
            Command::SetFiles { priorities, files } => return self.set_files(&priorities, &files),
            Command::SetLimits { down, up } => {
                self.task.options.max_down = down;
                self.task.options.max_up = up;
            }
            Command::SetSequential(on) => return self.set_sequential(on),
            Command::SetAutoRemove(value) => {
                let value = AutoRemove::from_name(&value).ok_or(Error::BadAutoRemove)?;
                self.task.auto_remove = value;
            }
            Command::SetProxy(choice) => return self.set_proxy(choice),
            Command::SkipCertificateCheck(skip) => return self.skip_certificate_check(skip),
            Command::AddTrackers {
                manual,
                public,
                guard,
            } => return self.add_trackers(&manual, &public, guard),
            Command::Merge {
                source,
                trackers,
                guard,
            } => self.merge(source, &trackers, guard),
            Command::SwitchSource { from, to } => self.switch_source(from, to),
            Command::FindPeers => return self.find_peers(),
            Command::SetPosition(position) => self.task.position = position,
        }
        Ok(Answer::Done)
    }

    /// Pausing what is over, or moves its files, is no error and does nothing.
    fn pause(&mut self, minutes: i64, by: String) {
        if self.task.state.is_over() || matches!(self.task.state, State::Moving(_)) {
            return;
        }
        self.task.wake_time = match minutes {
            1.. => self.now().saturating_add(minutes.saturating_mul(60)),
            _ => 0,
        };
        self.hold_for_user();
        self.save(Save::Now);
        self.publish(Notice::Paused { by, minutes });
    }

    fn hold_for_user(&mut self) {
        self.task.user_paused = true;
        self.task.state = State::Paused;
        self.task.grant = Some(Grant::Hold(Hold::User));
        self.no_rates();
    }

    pub(super) fn low_space(&mut self) {
        let waiting = self.task.state == State::Queued || self.task.state.is_loading();
        if !waiting || self.task.user_paused {
            return;
        }
        self.hold_for_user();
        self.log("Not enough free space; paused");
        self.publish(Notice::PausedForSpace);
    }

    fn resume(&mut self, by: String) {
        match self.task.state {
            State::Failed(_) => return self.retry(),
            State::Done => return,
            _ => {}
        }
        let paused = self.task.user_paused;
        self.release();
        self.save(Save::Now);
        if paused {
            self.publish(Notice::Resumed { by });
        }
    }

    pub(super) fn wake(&mut self) {
        if self.task.wake_time <= 0 || self.now() < self.task.wake_time {
            return;
        }
        self.release();
        self.publish(Notice::Resumed {
            by: "timer".to_owned(),
        });
    }

    /// Ends a pause. Whether it runs now is up to the scheduler.
    fn release(&mut self) {
        self.task.user_paused = false;
        self.task.wake_time = 0;
        if self.task.grant == Some(Grant::Hold(Hold::User)) {
            self.task.grant = None;
        }
        if self.task.state == State::Paused {
            self.task.state = self.task.resting();
        }
    }

    fn retry(&mut self) {
        let State::Failed(failure) = &self.task.state else {
            return;
        };
        if failure.code == "move" {
            // Some of it is not at the destination yet
            self.task.awaits_more();
        }
        self.leave_for_now();
        let task = &mut self.task;
        task.options.auto_retries = 0;
        task.options.retry_at = 0;
        task.options.retries = 0;
        task.user_paused = false;
        task.grant = None;
        task.quiet_until = None;
        self.save(Save::Now);
        if self.is_torrent() {
            self.task.options.check |= self.task.done > 0;
        } else if !self.task.work_dir.is_empty()
            && self.task.done > 0
            && self.task.done == self.task.size
        {
            // It was downloaded, and only the move failed
            let from = self.task.work_dir.clone();
            let to = self.task.final_dir().to_owned();
            return self.move_out(from, to, Cause::Retry);
        }
        self.task.state = State::Queued;
        self.log("Retry");
    }

    pub(super) fn decided(&mut self, decision: Decision) {
        let for_paused = decision.grant == Grant::Hold(Hold::User);
        // It was made for the task as it was before
        if !self.task.is_scheduled(self.now()) || self.task.user_paused != for_paused {
            return;
        }
        self.task.state = decision.state_of(&self.task);
        self.task.grant = Some(decision.grant);
        self.task.limits = decision.limits;
    }

    fn set_files(
        &mut self,
        priorities: &BTreeMap<i64, i64>,
        stored: &Arc<[FileRow]>,
    ) -> Result<Answer, Error> {
        if !self.is_torrent() {
            return Err(Error::Unsupported);
        }
        let files = self
            .task
            .live
            .files
            .clone()
            .unwrap_or_else(|| stored.clone());
        let choice = choose(&files, priorities)?;
        let changed = files
            .iter()
            .any(|file| choice.priority(file.index) != file.priority);
        let adds = files
            .iter()
            .any(|file| file.priority <= 0 && choice.priority(file.index) > 0);
        if self.task.state == State::Done {
            // It is out of the engine, and nothing would download the files
            return if changed {
                Err(Error::Unsupported)
            } else {
                Ok(Answer::Done)
            };
        }
        let rows: Arc<[FileRow]> = files
            .iter()
            .map(|file| FileRow {
                priority: choice.priority(file.index),
                ..file.clone()
            })
            .collect();
        let wanted: i64 = rows.iter().filter(|f| f.priority > 0).map(|f| f.size).sum();
        self.task.files_chosen = choice.select.len() as i64;
        let command = engine::Command::SetFiles {
            select: choice.select.clone(),
            priorities: by_index(&choice.priorities),
        };
        self.task.options.select = if choice.all {
            Vec::new()
        } else {
            choice.select
        };
        self.task.options.priorities = choice.priorities;
        self.store_files(rows);
        if adds {
            self.task.chose_more();
        }
        self.save(Save::Now);
        if self.task.state == State::Metadata {
            return Ok(Answer::Done);
        }
        self.task.expected = Some((wanted, self.steady() + COUNTS_WITHIN));
        let asked = self.tell(command);
        if self.task.state == State::Seeding {
            // It is seeded again, and reported again, once it has them
            self.task.state = State::Downloading;
        }
        Ok(asked.map_or(Answer::Done, Answer::Asked))
    }

    fn set_sequential(&mut self, on: bool) -> Result<Answer, Error> {
        // While the engine is away nobody knows, and every one of them can
        if !self.is_torrent() || self.context.engine.is_some_and(|caps| !caps.sequential) {
            return Err(Error::Unsupported);
        }
        self.task.options.sequential = on;
        let asked = self.tell(engine::Command::SetSequential(on));
        Ok(asked.map_or(Answer::Done, Answer::Asked))
    }

    fn set_proxy(&mut self, choice: String) -> Result<Answer, Error> {
        if self.is_torrent() {
            return Err(Error::Unsupported);
        }
        let choice = if choice == "auto" {
            String::new()
        } else {
            choice
        };
        let link = self.task.proxy_link().as_bytes();
        self.context
            .proxies
            .choose(&choice, link, self.context.admin)?;
        // Choosing it again is a way to restart what stopped over its proxy
        if self.task.options.proxy == choice && !matches!(self.task.state, State::Failed(_)) {
            return Ok(Answer::Done);
        }
        self.task.options.proxy = choice;
        if !self.task.options.hoster.is_empty() {
            // Links are often bound to the address that asked for them
            self.task.options.direct = String::new();
        }
        self.reconnect();
        self.log("Proxy setting changed");
        Ok(Answer::Done)
    }

    fn skip_certificate_check(&mut self, skip: bool) -> Result<Answer, Error> {
        if self.is_torrent() {
            return Err(Error::Unsupported);
        }
        let changed = self.task.options.skip_cert_check != skip;
        if !changed && !matches!(self.task.state, State::Failed(_)) {
            return Ok(Answer::Done);
        }
        self.task.options.skip_cert_check = skip;
        // Looking up the address goes on: it has nothing to do with it
        if !matches!(self.task.link, Link::Resolving(_)) {
            self.reconnect();
        }
        if changed {
            let state = if skip { "off" } else { "on" };
            self.log(format!("Certificate check turned {state} for this task"));
        }
        Ok(Answer::Done)
    }

    /// Goes on with a new connection, from where it is; a failed task is tried
    /// again.
    fn reconnect(&mut self) {
        if matches!(
            self.task.state,
            State::Done | State::Moving(Mover::Files(_))
        ) {
            return;
        }
        self.renew();
        if matches!(self.task.state, State::Failed(_)) {
            self.task.state = State::Queued;
            self.task.state = self.task.resting();
            self.task.grant = None;
            self.task.options.auto_retries = 0;
            self.task.options.retry_at = 0;
        }
    }

    /// Takes it out of the engine, to be added again with what is new.
    pub(super) fn renew(&mut self) {
        self.no_rates();
        match &mut self.task.link {
            Link::Adding(adding) if adding.phase == Phase::Asked => adding.outdated = true,
            Link::Resolving(_) => self.task.link = Link::Out,
            Link::In(_) | Link::Lost(_) => self.leave_for_now(),
            Link::Out | Link::Adding(_) | Link::Leaving(_) => {}
        }
    }

    pub(super) fn settings_changed(&mut self, seeding: bool) {
        if self.is_torrent() {
            if seeding {
                let (ratio, minutes) = self.context.seeding;
                self.tell(engine::Command::SetSeeding { ratio, minutes });
            }
            return;
        }
        // Nothing keeps going through a proxy that is not to be used any more
        let current = self.proxy().map(Option::unwrap_or_default);
        if current.is_ok_and(|url| url == self.task.live.proxy) {
            return;
        }
        if !matches!(
            self.task.state,
            State::Done | State::Moving(Mover::Files(_))
        ) {
            self.renew();
        }
    }

    fn add_trackers(
        &mut self,
        manual: &[String],
        public: &[String],
        guard: bool,
    ) -> Result<Answer, Error> {
        if !self.is_torrent() {
            return Err(Error::Unsupported);
        }
        if self.context.private {
            return Err(Error::PrivateTrackers);
        }
        let own = self.own_trackers();
        let options = &self.task.options;
        let mut have = union([&own[..], &options.trackers, &options.public_trackers]);
        let manual = missing(&union([manual]), &have);
        have.extend_from_slice(&manual);
        let public = missing(public, &have);
        let answer = Answer::Trackers {
            added: manual.len() as i64,
            public: !public.is_empty(),
        };
        if manual.is_empty() && public.is_empty() {
            return Ok(answer);
        }
        if options.trackers.len() + manual.len() > MOST_TRACKERS {
            return Err(Error::TooManyTrackers);
        }
        self.task.options.trackers.extend_from_slice(&manual);
        self.task.options.public_trackers.extend_from_slice(&public);
        // The names in the public list come from strangers: the engine must
        // refuse the addresses of the NAS before it announces to them
        self.sync_guard();
        self.give_trackers(&manual, guard);
        self.give_trackers(&public, false);
        self.save(Save::Now);
        if !manual.is_empty() {
            self.log(format!("Added {} trackers", manual.len()));
        }
        if !public.is_empty() {
            self.log(format!("Added the public tracker list ({})", public.len()));
        }
        Ok(answer)
    }

    fn give_trackers(&mut self, trackers: &[String], guard: bool) {
        if trackers.is_empty() {
            return;
        }
        if guard {
            let guarded = &mut self.task.options.guarded_trackers;
            guarded.extend_from_slice(trackers);
            self.sync_guard();
        }
        if self.task.state != State::Done {
            self.tell(engine::Command::AddTrackers {
                trackers: trackers.to_vec(),
                guard,
            });
        }
    }

    /// The trackers the torrent came with.
    pub(super) fn own_trackers(&self) -> Vec<String> {
        self.task.own_trackers(self.context.trackers)
    }

    fn merge(&mut self, source: String, trackers: &[String], guard: bool) {
        let options = &self.task.options;
        let have = union([&options.trackers[..], &options.public_trackers]);
        let mut new = missing(&union([trackers]), &have);
        new.truncate(MOST_TRACKERS.saturating_sub(options.trackers.len()));
        let trackers_added = new.len() as i64;
        if !new.is_empty() {
            self.task.options.trackers.extend_from_slice(&new);
            self.give_trackers(&new, guard);
        }
        self.save(Save::Now);
        self.log(format!(
            "Merged another source of the same torrent ({trackers_added} trackers added)"
        ));
        self.publish(Notice::Merged {
            source,
            trackers_added,
        });
    }

    fn switch_source(&mut self, from: String, to: String) {
        self.leave();
        self.task.options.check = true;
        self.task.options.last_active = self.now();
        self.save(Save::Now);
        self.log("Current source stalled; switched to another torrent with the same content (rechecking downloaded data)");
        self.publish(Notice::SourceSwitched { from, to });
    }

    fn find_peers(&mut self) -> Result<Answer, Error> {
        if !self.is_torrent() || !self.context.engine.is_some_and(|caps| caps.peer_refresh) {
            return Err(Error::Unsupported);
        }
        let running = match &self.task.link {
            Link::In(seat) => seat.running && !matches!(self.task.state, State::Failed(_)),
            _ => false,
        };
        let steady = self.steady();
        match self.task.watch.allows_search(running, steady) {
            Err(why) => Ok(Answer::NoSearch(why)),
            Ok(()) => Ok(self
                .search(true)
                .map_or(Answer::NoSearch(NoSearch::NotRunning), Answer::Asked)),
        }
    }

    pub(super) fn search(&mut self, manual: bool) -> Option<Ticket> {
        let Link::In(seat) = &self.task.link else {
            return None;
        };
        let ticket = self.ask(seat.reference.clone(), engine::Command::RefreshPeers);
        let steady = self.steady();
        self.task.watch.searching(ticket, manual, steady);
        Some(ticket)
    }
}
