//! A task at its beginning.

use crate::event::Notice;
use crate::options::Options;
use crate::state::{Kind, State};
use crate::task::{AutoRemove, Task};

/// What is known about a task when it is added.
#[derive(Clone, Debug, Default)]
pub struct New {
    pub hash: String,
    pub owner: String,
    pub kind: Kind,
    pub source: String,
    pub name: String,
    pub temp_dir: String,
    pub move_dir: String,
    pub work_dir: String,
    /// Not to be started.
    pub paused: bool,
    /// `completed`, `seeded`, empty, or `default` for what the settings say.
    pub auto_remove: String,
    /// The program it is added from; empty for the interface.
    pub caller: String,
    pub options: Options,
    /// The list of files is not known: it is a magnet link.
    pub metadata: bool,
}

impl Task {
    /// A task that is added now, at the end of the queue.
    pub fn new(new: New, auto_remove: AutoRemove, position: i64, now: i64) -> Task {
        let auto_remove = match new.auto_remove.as_str() {
            "default" => auto_remove,
            name => AutoRemove::from_name(name).unwrap_or_default(),
        };
        let auto_remove = match (auto_remove, new.kind) {
            // Nothing else ends for a URL
            (AutoRemove::Seeded, Kind::Http | Kind::Ftp) => AutoRemove::Completed,
            (auto_remove, _) => auto_remove,
        };
        let caller = if new.caller.is_empty() {
            "Download Center".to_owned()
        } else {
            new.caller
        };
        Task {
            hash: new.hash,
            owner: new.owner,
            kind: new.kind,
            source: new.source,
            name: new.name,
            state: if new.metadata {
                State::Metadata
            } else {
                State::Queued
            },
            user_paused: new.paused,
            position,
            temp_dir: new.temp_dir,
            move_dir: new.move_dir,
            work_dir: new.work_dir,
            created_at: now,
            auto_remove,
            caller,
            options: new.options,
            ..Task::default()
        }
    }

    /// The event for a task that was added; `source` is `url`, `magnet` or
    /// `torrent`.
    pub fn added_notice(source: &str) -> Notice {
        Notice::Added {
            source: source.to_owned(),
        }
    }
}
