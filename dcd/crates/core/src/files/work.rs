//! What the coordinator has done to files.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::Ordering;

use dcd_engine::Folder;
use dcd_torrent::Torrent;

use super::{Files, Notebook, Subject, clean, moving, pickers, prepare, torrent};
use crate::coordinator::{FileWork, Notes, Work};
use crate::step::{HandedOver, MoveError, NotHandedOver, Places, TakenOver, Tidy, Unprepared};

impl FileWork for Files {
    fn prepare(&self, work: &Work) -> Result<Places, Unprepared> {
        self.about(work, |subject| prepare::prepare(&self.nas(), subject))
    }

    fn take_over(&self, work: &Work, torrent: &Torrent) -> Result<TakenOver, String> {
        self.about(work, |subject| {
            torrent::take_over(&self.nas(), subject, torrent)
        })
    }

    fn hand_over(
        &self,
        work: &Work,
        torrent: Option<&Torrent>,
        was_begun: bool,
    ) -> Result<HandedOver, NotHandedOver> {
        self.about(work, |subject| {
            torrent::give(&self.nas(), subject, torrent, work.is_counted, was_begun)
        })
    }

    fn folder(&self, work: &Work) -> Result<Folder, String> {
        self.about(work, |subject| torrent::folder(&self.nas(), subject))
    }

    fn move_files(&self, work: &Work) -> Result<String, MoveError> {
        self.about(work, |subject| moving::deliver(&self.nas(), subject))
    }

    fn clean_up(&self, work: &Work, resumed: bool) {
        self.about(work, |subject| {
            clean::clean_up(&self.nas(), subject, resumed);
        });
    }

    fn tidy(&self, work: &Work, tidy: &Tidy) {
        self.about(work, |subject| clean::tidy(subject, tidy));
    }

    fn free_space(&self, folder: &str) -> Option<i64> {
        pickers::free_space(Path::new(folder))
    }

    fn is_misplaced(&self, work: &Work) -> bool {
        self.about(work, |subject| prepare::is_misplaced(&self.nas(), subject))
    }

    fn sweep(&self, known: &BTreeSet<String>) {
        self.sweep_folders(known);
    }

    fn stop_sweeping(&self) {
        self.stopping.store(true, Ordering::Relaxed);
    }
}

impl Files {
    fn about<R>(&self, work: &Work, does: impl FnOnce(&Subject<'_>) -> R) -> R {
        does(&Subject {
            task: &work.task,
            files: &work.files,
            admin: work.admin,
            engine: self.engine,
            notes: &work.notes,
            stopping: &|| work.is_stopping(),
        })
    }
}

impl Notebook for Notes {
    fn get(&self, key: &str) -> Option<String> {
        Notes::get(self, key)
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        Notes::set(self, key, value).map_err(|error| error.to_string())
    }
}
