//! What has to be done now and then. Each routine has its own time, and only
//! while there is something to do for it.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

use dcd_logs::log;
use dcd_store::{Db, SourceRow};

use super::Message;
use super::entry::{Entry, Key};
use super::records::Record;
use super::run::Coordinator;
use crate::options::Options;
use crate::state::{Kind, Link, State};
use crate::step::{Command, Event};
use crate::task::Task;
use crate::watches::LowSpace;

const MINUTE: i64 = 60;
const DAY: i64 = 86_400;
const MIB: i64 = 1 << 20;

/// When they are due next, by the steady clock.
pub(super) struct Routines {
    /// Look at the free space of the folders that tasks fill.
    space: Option<i64>,
    /// Ask what the trackers say about torrents without sources.
    trackers: Option<i64>,
    /// Have torrents that get nothing go on with another source.
    sources: Option<i64>,
    /// Delete what is old, and what belongs to nobody.
    daily: i64,
    low: LowSpace,
    /// The disks have not said yet how much is free.
    is_measuring: bool,
}

impl Routines {
    /// The first time comes a minute after the start: then there is less to do
    /// for everybody.
    pub fn new(now: i64) -> Routines {
        Routines {
            space: None,
            trackers: None,
            sources: None,
            daily: now + MINUTE,
            low: LowSpace::default(),
            is_measuring: false,
        }
    }

    pub fn due(&self) -> Option<i64> {
        [self.space, self.trackers, self.sources, Some(self.daily)]
            .into_iter()
            .flatten()
            .min()
    }
}

/// Whether it is time for something that is needed once a minute. It is due a
/// minute after it was needed first.
fn is_time(due: &mut Option<i64>, is_needed: bool, now: i64) -> bool {
    if !is_needed {
        *due = None;
        return false;
    }
    let at = *due.get_or_insert(now + MINUTE);
    if at > now {
        return false;
    }
    *due = Some(now + MINUTE);
    true
}

impl Coordinator {
    pub(super) fn do_routines(&mut self) {
        let now = self.clock.steady;
        let settings = self.config.settings.clone();
        let tasks = || self.tasks().map(|(_, task)| task);

        let fills = settings.disk_low_mb > 0 && tasks().any(Task::needs_space);
        let has_silent = self
            .engines
            .caps(Kind::Bt)
            .is_some_and(|caps| caps.peer_refresh)
            && tasks().any(Task::wants_trackers);
        let has_choice = self.entries.values().any(|entry| entry.sources.len() > 1);
        if is_time(&mut self.routines.space, fills, now) {
            self.measure_space();
        }
        if is_time(&mut self.routines.trackers, has_silent, now) {
            self.ask_trackers();
        }
        if is_time(&mut self.routines.sources, has_choice, now) {
            self.switch_stalled(settings.torrent.stall_minutes.saturating_mul(MINUTE));
        }
        if self.routines.daily <= now {
            self.routines.daily = now + DAY;
            self.clean_up(settings.history_days);
        }
    }

    /// The tasks of the list.
    fn tasks(&self) -> impl Iterator<Item = (Key, &Task)> {
        self.listed
            .values()
            .filter_map(|key| Some((*key, &*self.entries.get(key)?.task)))
    }

    fn measure_space(&mut self) {
        // A disk that hangs is not asked once more
        if self.routines.is_measuring {
            return;
        }
        self.routines.is_measuring = true;
        let folders = self
            .routines
            .low
            .folders(self.tasks().map(|(_, task)| task));
        let (files, inbox) = (self.files.clone(), self.inbox.clone());
        // The daemon need not wait for it when it stops
        self.jobs.start(move || {
            let free = folders.into_iter().filter_map(|folder| {
                let free = catch_unwind(AssertUnwindSafe(|| files.free_space(&folder)));
                let free = free.inspect_err(|_| log!("internal error: free space of {folder}"));
                Some((folder, free.ok()??))
            });
            let _ = inbox.send(Message::Space(free.collect()));
        });
    }

    pub(super) fn space_measured(&mut self, free: &BTreeMap<String, i64>) {
        self.routines.is_measuring = false;
        let least = self.config.settings.disk_low_mb.saturating_mul(MIB);
        let check = self.routines.low.check(free, least);
        for notice in &check.notices {
            self.tell(notice, None);
        }
        let is_low = |task: &Task| check.low.contains(task.final_dir());
        let filling: Vec<Key> = self
            .tasks()
            .filter(|(_, task)| task.needs_space() && is_low(task))
            .map(|(key, _)| key)
            .collect();
        for key in filling {
            let _ = self.step(key, Event::LowSpace);
        }
    }

    fn ask_trackers(&self) {
        let silent = self.tasks().filter(|(_, task)| task.wants_trackers());
        let references = silent.filter_map(|(_, task)| match &task.link {
            Link::In(seat) => Some(seat.reference.clone()),
            _ => None,
        });
        self.engines.ask_trackers(references);
    }

    /// Has torrents that got nothing for a while go on with another one that has
    /// the same content.
    fn switch_stalled(&mut self, patience: i64) {
        let now = self.clock.unix;
        let mut stalled = Vec::new();
        for (key, entry) in &self.entries {
            let task = &entry.task;
            let since = match task.options.last_active {
                0 => task.started_at,
                since => since,
            };
            if entry.sources.len() < 2
                || !entry.is_listed()
                || task.state != State::Downloading
                || now - since < patience
            {
                continue;
            }
            let at = entry.sources.iter().position(|source| source.active);
            let at = at.unwrap_or(0);
            let next = &entry.sources[(at + 1) % entry.sources.len()];
            let from = entry.sources[at].source_hash.clone();
            stalled.push((*key, from, next.source_hash.clone()));
        }
        for (key, from, to) in stalled {
            // It was added as a task of its own meanwhile, and the engine has it
            // only once
            if self.whose(&to, Some(key)).is_none() {
                self.switch_source(key, from, to);
            }
        }
    }

    fn switch_source(&mut self, key: Key, from: String, to: String) {
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        for source in &mut entry.sources {
            source.active = source.source_hash == to;
        }
        self.saver.next.others.push(Record::ActiveSource {
            hash: entry.task.hash.clone(),
            source: to.clone(),
        });
        let _ = self.step(key, Event::Command(Command::SwitchSource { from, to }));
    }

    /// The task of the list a torrent belongs to: its own, or one that has it as
    /// another source.
    pub(super) fn whose(&self, hash: &str, but: Option<Key>) -> Option<Key> {
        let has = |key: &Key| {
            Some(*key) != but
                && self
                    .entries
                    .get(key)
                    .is_some_and(|entry| entry.has_source(hash))
        };
        self.listed.values().copied().find(has)
    }

    /// Deletes what is too old, and files that belong to no task.
    fn clean_up(&mut self, history_days: i64) {
        let now = self.clock.unix;
        let history = history_days.saturating_mul(DAY);
        self.saver.next.others.push(Record::Expired {
            history: (history > 0).then(|| now.saturating_sub(history)),
            now,
        });
        // A task that is done has left its folder
        let has_folder = |entry: &&Entry| entry.task.state != State::Done || !entry.is_at_rest();
        let with_folder = self.entries.values().filter(has_folder);
        let known: BTreeSet<String> = with_folder.map(|entry| entry.task.hash.clone()).collect();
        let (files, torrents) = (self.files.clone(), self.torrents.clone());
        let (store, dev) = (self.store.clone(), self.dev);
        self.start_job(move || {
            // Those of the tasks that are here are held on to
            if let Ok(needed) = store.read(torrents_of_history).wait() {
                torrents.sweep(&needed);
            }
            if !dev {
                files.sweep(&known);
            }
            None
        });
    }
}

/// The ids of the `.torrent` files that are still of use: those of the tasks in
/// the list, and of the removed ones whose data is there.
fn torrents_of_history(db: &Db<'_>) -> Result<BTreeSet<String>, dcd_store::Error> {
    let removed = db.removed_tasks(None, usize::MAX >> 1)?;
    let removed = removed
        .into_iter()
        .filter(|row| row.finished_at > 0 && !Options::parse(&row.options).data_deleted);
    let mut known: BTreeSet<String> = removed.chain(db.tasks()?).map(|row| row.hash).collect();
    let sources = db.all_sources()?.into_iter();
    let sources: Vec<String> = sources
        .filter(|SourceRow { task_hash, .. }| known.contains(task_hash))
        .map(|source| source.source_hash)
        .collect();
    known.extend(sources);
    Ok(known)
}
