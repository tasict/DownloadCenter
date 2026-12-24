//! Between a [`Task`] and its row in the database.

use dcd_engine::Command;
use dcd_store::TaskRow;

use crate::options::Options;
use crate::priority::by_index;
use crate::state::{Cause, Failure, FileMove, HandOver, Kind, Leaving, Link, Lost, Mover, State};
use crate::task::{AutoRemove, Removal, Task};

impl Task {
    /// The row of the task as it is now. One that is on its way into the engine
    /// or out of it is stored as one the engine does not have.
    pub fn row(&self) -> TaskRow {
        TaskRow {
            options: self.options.to_json(),
            ..self.row_without_options()
        }
    }

    pub(crate) fn row_without_options(&self) -> TaskRow {
        let engine_ref = match &self.link {
            Link::In(seat) => seat.reference.clone(),
            Link::Lost(lost) => lost.reference.clone(),
            Link::Out | Link::Resolving(_) | Link::Adding(_) | Link::Leaving(_) => String::new(),
        };
        let Failure { code, message } = match &self.state {
            State::Failed(failure) => failure.clone(),
            _ => Failure::default(),
        };
        TaskRow {
            hash: self.hash.clone(),
            owner: self.owner.clone(),
            kind: self.kind.name().to_owned(),
            source: self.source.clone(),
            name: self.name.clone(),
            engine: self.engine.clone(),
            engine_ref,
            state: self.state.name().to_owned(),
            user_paused: self.user_paused,
            wake_time: self.wake_time,
            position: self.position,
            temp_dir: self.temp_dir.clone(),
            move_dir: self.move_dir.clone(),
            work_dir: self.work_dir.clone(),
            data_path: self.data_path.clone(),
            size: self.size,
            done_bytes: self.done,
            down_total: self.down_total,
            up_total: self.up_total,
            up_base: self.up_base,
            down_base: self.down_base,
            files_total: self.files_total,
            files_chosen: self.files_chosen,
            is_folder: self.is_folder,
            error_code: code,
            error_msg: message,
            created_at: self.created_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
            seeded_at: self.seeded_at,
            active_secs: self.active_secs,
            auto_remove: self.auto_remove.name().to_owned(),
            account: self.account.clone(),
            options: String::new(),
            comment: self.comment.clone(),
            caller: self.caller.clone(),
            imported: self.imported,
            removed_at: self.removed_at,
        }
    }

    /// The task a row describes, as it is when the daemon starts: no engine is
    /// connected yet, and nothing is under way. `owed` is its removal from
    /// the engine, when that is still owed from before.
    pub fn from_row(row: TaskRow, owed: Option<Leaving>) -> Task {
        let mut task = Task {
            hash: row.hash,
            owner: row.owner,
            kind: Kind::from_name(&row.kind),
            source: row.source,
            name: row.name,
            engine: row.engine,
            state: State::Queued,
            user_paused: row.user_paused,
            wake_time: row.wake_time,
            position: row.position,
            temp_dir: row.temp_dir,
            move_dir: row.move_dir,
            work_dir: row.work_dir,
            data_path: row.data_path,
            size: row.size,
            done: row.done_bytes,
            down_total: row.down_total,
            up_total: row.up_total,
            up_base: row.up_base,
            down_base: row.down_base,
            files_total: row.files_total,
            files_chosen: row.files_chosen,
            is_folder: row.is_folder,
            created_at: row.created_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
            seeded_at: row.seeded_at,
            active_secs: row.active_secs,
            auto_remove: AutoRemove::from_name(&row.auto_remove).unwrap_or_default(),
            account: row.account,
            options: Options::parse(&row.options),
            comment: row.comment,
            caller: row.caller,
            imported: row.imported,
            removed_at: row.removed_at,
            failed_at: row.down_total,
            ..Task::default()
        };
        task.removal = if row.removed_at == 0 {
            Removal::None
        } else if task.options.cleanup {
            // The daemon ended before everything was deleted
            Removal::Engine
        } else {
            Removal::Gone
        };
        // The time to insist begins when the engine is back
        task.expected = (task.options.wanted > 0).then_some((task.options.wanted, 0));
        task.state = match row.state.as_str() {
            "metadata" => State::Metadata,
            "downloading" => State::Downloading,
            "checking" => State::Checking,
            "paused" => State::Paused,
            "seeding" => State::Seeding,
            "moving" if task.is_staged() => State::Moving(Mover::Torrent(HandOver::Open)),
            // Older versions moved without writing down where to
            "moving" if task.options.move_src.is_empty() || task.options.move_dst.is_empty() => {
                State::Downloading
            }
            "moving" => State::Moving(Mover::Files(FileMove {
                ticket: None,
                cause: Cause::Interrupted,
            })),
            "done" => State::Done,
            "error" => State::Failed(Failure {
                code: row.error_code,
                message: row.error_msg,
            }),
            _ => State::Queued,
        };
        // Versions before 2.0 do not say so. It does no harm to look once more
        if task.state == State::Downloading || task.options.follows {
            task.awaits_more();
        }
        let moved_here = matches!(task.state, State::Moving(Mover::Files(_)));
        if let Some(leaving) = owed {
            task.link = Link::Leaving(leaving);
        } else if !row.engine_ref.is_empty()
            && task.state != State::Done
            && !moved_here
            // What the engine still has of a removed one, it has to drop
            && !task.is_removed()
        {
            let later = if task.options.untold {
                task.settings_for_engine()
            } else {
                Vec::new()
            };
            task.link = Link::Lost(Lost {
                reference: row.engine_ref,
                later,
            });
        }
        task
    }

    /// What a user can change while the engine has the torrent.
    fn settings_for_engine(&self) -> Vec<Command> {
        let options = &self.options;
        let priorities = by_index(&options.priorities);
        let mut settings = vec![
            Command::SetSequential(options.sequential),
            // As they are when the engine is back
            Command::SetSeeding {
                ratio: 0.0,
                minutes: 0,
            },
        ];
        let select = if options.select.is_empty() && priorities.len() as i64 == self.files_total {
            // All of them: whoever chooses gives every file a priority
            priorities.keys().copied().collect()
        } else {
            options.select.clone()
        };
        // Otherwise nobody has chosen files since it was added
        if !select.is_empty() {
            settings.push(Command::SetFiles { select, priorities });
        }
        let (free, guarded) = self.given_trackers();
        for (trackers, guard) in [(free, false), (guarded, true)] {
            if !trackers.is_empty() {
                settings.push(Command::AddTrackers { trackers, guard });
            }
        }
        settings
    }
}
