//! What readers see: the tasks and everything around them as they were after the
//! last round of the coordinator. It never changes, so nobody waits for anybody.

use std::sync::Arc;

use dcd_engine::Caps;
use dcd_net::Proxies;

use super::torrents::Facts;
use crate::plan::in_order;
use crate::queue::ranks;
use crate::rates::RateHistory;
use crate::selection::{missing, union};
use crate::settings::Settings;
use crate::state::{Kind, State};
use crate::task::Task;
use crate::timetable::Mode;

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// The tasks of the list, by their id.
    pub(super) tasks: Arc<[Listed]>,
    pub settings: Arc<Settings>,
    /// With their passwords.
    pub proxies: Arc<Proxies>,
    pub engines: Vec<EngineView>,
    /// What the timetable says.
    pub mode: Mode,
    /// When that changes (Unix time), and to what.
    pub next_mode: Option<(i64, Mode)>,
    pub(super) rates: Arc<RateHistory>,
}

#[derive(Clone, Debug)]
pub(super) struct Listed {
    pub task: Arc<Task>,
    pub facts: Option<Arc<Facts>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineView {
    pub name: &'static str,
    /// For torrents, not for URLs.
    pub torrents: bool,
    /// It answers.
    pub up: bool,
    /// What it can do, or could when it answered last.
    pub caps: Caps,
}

/// Bytes a second, and how many tasks are downloading.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub down: i64,
    pub up: i64,
    pub downloading: usize,
}

/// The trackers of a torrent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackerInfo {
    /// Its own and those that were added.
    pub count: usize,
    /// So many of the public list does it not have.
    pub public_missing: usize,
}

impl Snapshot {
    /// The tasks of the list, in no order that means anything.
    pub fn tasks(&self) -> impl ExactSizeIterator<Item = &Arc<Task>> {
        self.tasks.iter().map(|listed| &listed.task)
    }

    /// As long as somebody holds the [`Arc`], the same one in a later snapshot
    /// is the same task with nothing changed: a change makes a new one. The list
    /// of the web page relies on that.
    pub fn task(&self, hash: &str) -> Option<&Arc<Task>> {
        self.find(hash).map(|listed| &listed.task)
    }

    /// What its `.torrent` file says. `None` for a task without one.
    pub fn facts(&self, hash: &str) -> Option<&Facts> {
        let facts = self.find(hash)?.facts.as_deref();
        facts.filter(|facts| facts.has_file())
    }

    /// `public` is the public list. `None` when there is no such torrent.
    pub fn tracker_info(&self, hash: &str, public: &[String]) -> Option<TrackerInfo> {
        let task = self.task(hash).filter(|task| task.kind == Kind::Bt)?;
        let own = task.own_trackers(self.facts(hash).map_or(&[], |facts| &facts.trackers));
        let options = &task.options;
        let all = union([&own[..], &options.trackers, &options.public_trackers]);
        Some(TrackerInfo {
            count: all.len(),
            public_missing: missing(public, &all).len(),
        })
    }

    fn find(&self, hash: &str) -> Option<&Listed> {
        let at = self
            .tasks
            .binary_search_by(|listed| listed.task.hash.as_str().cmp(hash));
        at.ok().map(|at| &self.tasks[at])
    }

    /// In the order of the queue.
    pub fn queue(&self) -> Vec<&Task> {
        in_order(self.tasks().map(|task| &**task))
    }

    /// The place of a task that waits for a slot among those of its kind, from 1;
    /// 0 for the others.
    pub fn rank(&self, hash: &str) -> i64 {
        ranks(&self.queue()).get(hash).copied().unwrap_or(0)
    }

    /// What the tasks of these owners do together.
    pub fn totals(&self, of: impl Fn(&str) -> bool) -> Totals {
        let mut totals = Totals::default();
        for task in self.tasks().filter(|task| of(&task.owner)) {
            totals.down += task.live.down_rate;
            totals.up += task.live.up_rate;
            totals.downloading += usize::from(task.state == State::Downloading);
        }
        totals
    }

    /// The download rates of the last 15 minutes, oldest first.
    pub fn rates(&self, now: i64, of: impl Fn(&str) -> bool) -> Vec<i64> {
        self.rates.sum(now, of)
    }
}
