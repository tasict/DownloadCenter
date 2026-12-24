//! What is told once until it is over: folders without space, engines that are
//! gone.

use std::collections::{BTreeMap, BTreeSet};

use crate::event::Notice;
use crate::state::State;
use crate::task::Task;

/// Which folders run out of space.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LowSpace {
    /// Told, and not better since.
    told: BTreeSet<String>,
}

/// What a look at the free space says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpaceCheck {
    /// Tasks that go there get [`Event::LowSpace`](crate::Event::LowSpace).
    pub low: BTreeSet<String>,
    pub notices: Vec<Notice>,
}

impl LowSpace {
    /// The folders to look at, which is due once a minute: where the data of
    /// tasks goes that download, or would.
    pub fn folders<'a>(&self, tasks: impl IntoIterator<Item = &'a Task>) -> BTreeSet<String> {
        let folders = tasks
            .into_iter()
            .filter(|task| task.needs_space())
            .map(Task::final_dir);
        folders
            .map(str::to_owned)
            .chain(self.told.iter().cloned())
            .collect()
    }

    /// Takes in the free bytes of these folders (without those that cannot be
    /// asked). `least` is what has to stay free, 0 for nothing.
    pub fn check(&mut self, free: &BTreeMap<String, i64>, least: i64) -> SpaceCheck {
        let low = free.iter().filter(|(_, free)| **free < least);
        let mut check = SpaceCheck::default();
        for (folder, free) in low {
            check.low.insert(folder.clone());
            if !self.told.contains(folder) {
                check.notices.push(Notice::DiskLow {
                    folder: folder.clone(),
                    free: *free,
                });
            }
        }
        // Told again only once the space has come back: tasks that were paused
        // for it do not count here any more, and a new one would say it again
        self.told.clone_from(&check.low);
        check
    }
}

impl Task {
    /// Whether it downloads, or would if it had a slot.
    pub(crate) fn needs_space(&self) -> bool {
        self.state == State::Queued || self.state.is_loading()
    }
}

/// Whether an engine is there, as far as was told. After `engine.down` there is
/// always an `engine.up`, however it came back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Presence {
    told: bool,
}

impl Presence {
    /// The connection is lost. `on_purpose`: it is being restarted for new
    /// settings, which is nothing to tell.
    pub fn lost(&mut self, engine: &str, error: &str, on_purpose: bool) -> Option<Notice> {
        if on_purpose || self.told {
            return None;
        }
        self.told = true;
        Some(Notice::EngineDown {
            engine: engine.to_owned(),
            error: error.to_owned(),
        })
    }

    pub fn back(&mut self, engine: &str) -> Option<Notice> {
        std::mem::take(&mut self.told).then(|| Notice::EngineUp {
            engine: engine.to_owned(),
        })
    }
}
