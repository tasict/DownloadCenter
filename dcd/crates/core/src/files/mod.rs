//! The files of tasks: the shared folders, the private folders downloads are
//! made in, and moving, opening and deleting what a task owns.
//!
//! dcd runs as root in folders that other accounts can change, so nothing here
//! goes by a path that could have been swapped since it was looked at: every
//! change is made through `dcd_safefs`. Its other rules:
//!
//! - **What is unfinished is private.** A download is made in
//!   `<volume>/@DownloadCenterTemp/<task>`, which only root can enter, on the
//!   volume its data ends up on. What older versions keep elsewhere is brought
//!   there before the engine goes on with it.
//! - **Only what the task put there is its own.** Files are given to their owner
//!   while they are still private. What was moved is written down with its
//!   identity just before it appears at its destination, and is found, and
//!   deleted, by that: something else that has the name meanwhile is left
//!   alone. Where only the list of files says what belongs to a task, a file
//!   must also belong to an account the data was given to.
//! - **Everything can be done again.** A job that was cut off anywhere, or
//!   stopped, goes on from what is there.
//!
//! What can take long asks between files, and every few megabytes of a copy,
//! whether the daemon stops.

mod adopt;
mod clean;
mod complete;
mod delete;
mod handing;
mod moving;
mod nas;
mod open;
mod own;
mod pickers;
mod prepare;
mod private;
mod sweep;
mod torrent;
mod work;

#[cfg(test)]
pub(crate) mod tests;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use dcd_qts::{Folders, Place, Qts};
use dcd_store::FileRow;

use crate::task::Task;
use nas::{Nas, Tops};

pub use open::{NotOpened, Shown};
pub use pickers::{Folder, FolderError};
pub use prepare::Start;

/// The files of all tasks. Copies are the same.
#[derive(Clone)]
pub struct Files {
    look: Arc<dyn Fn() -> Nas + Send + Sync>,
    /// Only heard by the sweep.
    stopping: Arc<AtomicBool>,
    /// The account of the engine for torrents.
    engine: u32,
    /// A development instance shares the volumes with the installed package
    /// and does not know its tasks.
    sweeps: bool,
}

impl Files {
    pub fn new(qts: Qts) -> Files {
        Files::with(qts, Qts::folders)
    }

    /// Knows the shared folders as they were found last, so that it can say
    /// where a folder is while a disk does not answer.
    pub fn from_memory(qts: Qts) -> Files {
        Files::with(qts, Qts::known_folders)
    }

    fn with(qts: Qts, folders: fn(&Qts) -> Arc<Folders>) -> Files {
        let tops = Arc::<Tops>::default();
        Files::looking(move || Nas {
            folders: folders(&qts),
            accounts: qts.accounts(),
            tops: tops.clone(),
        })
    }

    /// Reads the shared folders and accounts anew each time, as versions up to
    /// 1.5 did. Only to measure what keeping them gains.
    pub fn uncached(place: Place) -> Files {
        Files::looking(move || {
            let qts = Qts::new(place.clone());
            Nas {
                folders: qts.folders(),
                accounts: qts.accounts(),
                tops: Arc::default(),
            }
        })
    }

    fn looking(look: impl Fn() -> Nas + Send + Sync + 'static) -> Files {
        Files {
            look: Arc::new(look),
            stopping: Arc::default(),
            engine: 0,
            sweeps: true,
        }
    }

    /// The engine for torrents runs as this account, with the group of the same
    /// number. Otherwise it is taken to be root.
    pub fn for_engine(self, account: u32) -> Files {
        Files {
            engine: account,
            ..self
        }
    }

    /// Never deletes folders of tasks it does not know.
    pub fn for_development(self) -> Files {
        Files {
            sweeps: false,
            ..self
        }
    }

    /// With the shared folders and accounts as they are now, for one answer that
    /// names many folders.
    pub fn at_this_moment(&self) -> Files {
        let nas = self.nas();
        Files {
            look: Arc::new(move || nas.clone()),
            ..self.clone()
        }
    }

    /// Whether both show folders the same way, because they know the same
    /// shares. For [`Files::at_this_moment`].
    pub fn shows_like(&self, other: &Files) -> bool {
        self.nas().folders == other.nas().folders
    }

    fn nas(&self) -> Nas {
        (self.look)()
    }
}

/// The task a job is about.
struct Subject<'a> {
    task: &'a Task,
    files: &'a [FileRow],
    /// Its owner is an administrator.
    admin: bool,
    /// The account of the engine for torrents: 0 when it is root.
    engine: u32,
    notes: &'a dyn Notebook,
    stopping: &'a dyn Fn() -> bool,
}

/// What is written down about a task until it is removed.
trait Notebook {
    fn get(&self, key: &str) -> Option<String>;
    /// It is stored when this returns.
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
}

/// In tests, the moment at which somebody else acts, or at which the daemon
/// ends. It is called between any two things that are done to files here; what
/// happens within one of them is for the tests of `safefs`.
#[cfg(not(test))]
fn moment() {}
#[cfg(test)]
use tests::world::moment;
