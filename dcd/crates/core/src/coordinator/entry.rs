//! What the coordinator keeps about one task beside the task itself.

use std::collections::VecDeque;
use std::sync::Arc;

use dcd_store::SourceRow;
use tokio::task::AbortHandle;

use super::torrents::{Facts, Held};
use super::work::Cancel;
use crate::state::{Clock, Link, Ticket};
use crate::step::{Action, Job, Tidy};
use crate::task::{Removal, Task};
use crate::writes::Written;

/// So long a removed task is kept, because the user can bring it back.
pub(super) const UNDO_WITHIN: i64 = 60;

/// Names a task as long as the daemon runs. Its id does not: the same torrent
/// can be added again while the task that had it is still being cleaned up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Key(pub u64);

pub(super) struct Entry {
    /// Never changed in place: whoever holds on to one relies on that the same
    /// place in memory means the same content. A change is another value.
    pub task: Arc<Task>,
    /// What the database has of it.
    pub written: Written,
    /// The second of the steady clock in which it needs a look.
    pub due: Option<i64>,
    /// The last request about it that its engine answered. Every status that
    /// comes now knows of it.
    pub answered: Ticket,
    /// What waits for a batch to be stored, by its number, and what came after
    /// that. With the task as the step left it that asked for this. It may be
    /// nothing, when only what comes after it has to wait.
    pub waiting: VecDeque<(u64, Arc<Task>, Vec<Action>)>,
    /// Work on its files, one after the other.
    pub chores: VecDeque<Chore>,
    /// Such work is under way: for this task, or for the one that had its id
    /// before and its folder with it.
    pub is_working: bool,
    /// The job that is under way, and how it hears that nobody waits for it.
    pub job: Option<(Ticket, Cancel)>,
    /// What small things are still to be done. It is noted in the database, for
    /// no step asks for them again.
    pub tidying: Vec<Tidy>,
    pub resolving: Option<AbortHandle>,
    pub facts: Option<Arc<Facts>>,
    /// The torrents it can go on with, if it has more than one.
    pub sources: Vec<SourceRow>,
    /// It panicked. Time alone does not wake it any more.
    pub is_broken: bool,
    /// It was removed before the daemon started.
    pub removed_before: bool,
    /// Another task has its id, and waits until this one is gone.
    pub heir: Option<(Key, Ticket)>,
    /// The `.torrent` files of it and its sources stay as long as it is here.
    pub held: Vec<Held>,
}

/// Something to do on the files of a task.
pub(super) struct Chore {
    pub task: Arc<Task>,
    pub what: What,
}

pub(super) enum What {
    Job(Ticket, Job),
    Tidy(Tidy),
    /// Find out what its `.torrent` file says.
    Learn,
    /// Find out whether its unfinished data is where it may be.
    Locate,
}

impl Entry {
    /// The key of the note about [`Entry::tidying`].
    pub const TIDYING: &str = "tidying";

    pub fn new(task: Task, torrent: Held, clock: Clock) -> Entry {
        Entry {
            written: Written::new(&task, clock),
            task: Arc::new(task),
            due: Some(clock.steady),
            answered: Ticket::default(),
            waiting: VecDeque::new(),
            chores: VecDeque::new(),
            is_working: false,
            job: None,
            tidying: Vec::new(),
            resolving: None,
            facts: None,
            sources: Vec::new(),
            is_broken: false,
            removed_before: false,
            heir: None,
            held: vec![torrent],
        }
    }

    /// Whether it is in the list. One that has an heir is not, nor in the
    /// database.
    pub fn is_listed(&self) -> bool {
        !self.task.is_removed()
    }

    /// Whether nothing is under way: not in its engine, and not on its files.
    pub fn is_at_rest(&self) -> bool {
        self.task.link == Link::Out
            && self.waiting.is_empty()
            && self.chores.is_empty()
            && !self.is_working
    }

    /// Whether something of it may still be there, and nobody has its id again.
    pub fn is_being_cleaned_up(&self) -> bool {
        self.task.is_removed() && self.task.removal != Removal::Gone && self.heir.is_none()
    }

    /// Whether nothing is left to do about it.
    pub fn is_gone(&self) -> bool {
        self.task.removal == Removal::Gone && self.is_at_rest()
    }

    /// Whether the user can still bring it back.
    pub fn is_kept(&self, clock: Clock) -> bool {
        self.heir.is_none() && clock.unix - self.task.removed_at <= UNDO_WITHIN
    }

    /// Finds out when it needs a look.
    pub fn look_at_clock(&mut self, clock: Clock, connected: bool) {
        if self.is_broken {
            self.due = None;
            return;
        }
        let step = self.task.due_in(clock, connected);
        let write = self
            .heir
            .is_none()
            .then(|| self.written.due(&self.task, clock))
            .flatten();
        let forget = self.is_gone().then(|| {
            let kept = self.task.removed_at + UNDO_WITHIN + 1 - clock.unix;
            if self.is_kept(clock) { kept } else { 0 }
        });
        let next = [step, write, forget].into_iter().flatten().min();
        self.due = next.map(|seconds| clock.steady + seconds);
    }

    /// The connection is lost that its requests were meant for. Those that still
    /// wait for the database must not get to the next one. Removals are owed to
    /// any.
    pub fn drop_requests(&mut self) {
        for (_, _, actions) in &mut self.waiting {
            actions.retain(|action| match action {
                Action::Engine { command, .. } => command.is_removal(),
                Action::Start { .. } | Action::Cancel(_) | Action::Tidy(_) => true,
            });
        }
    }

    /// The hash of the torrent it is downloaded from.
    pub fn active_source(&self) -> &str {
        let active = self.sources.iter().find(|source| source.active);
        active.map_or(&self.task.hash, |source| &source.source_hash)
    }

    /// Whether this torrent is one of its own.
    pub fn has_source(&self, hash: &str) -> bool {
        self.task.hash == hash || self.sources.iter().any(|source| source.source_hash == hash)
    }
}
