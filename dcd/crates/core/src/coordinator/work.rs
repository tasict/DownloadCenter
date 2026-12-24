//! What the coordinator has done to the files of tasks. `core::files` does it;
//! the coordinator itself never looks at a disk.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dcd_engine::Folder;
use dcd_store::{Batch, FileRow, Store};
use dcd_torrent::Torrent;

use crate::step::{HandedOver, MoveError, NotHandedOver, Places, TakenOver, Tidy, Unprepared};
use crate::task::Task;

/// Work on files, which may take as long as it has to.
///
/// - Every function may block. They run on threads of their own, at most eight
///   at a time (four with little memory), and for one task never two at a time,
///   in the order in which the steps asked for them.
/// - The daemon may end at any moment, and what was under way is done again
///   after the next start, with the task as the database has it. So each of
///   them has to be right also when it was done before, wholly or in part.
/// - A panic is the failure of this one job.
/// - The files in the daemon's own folder (`data/torrents`) are not meant here:
///   the coordinator looks after them.
pub trait FileWork: Send + Sync + 'static {
    /// [`Job::Prepare`](crate::Job::Prepare): makes or checks the private folder
    /// the engine works in, and says where everything is now. The engine does
    /// not have the task meanwhile, so what an older version keeps elsewhere can
    /// be moved.
    ///
    /// A torrent whose data is at its destination
    /// ([`Task::has_arrived`]) needs a private folder too: the engine seeds from
    /// there. It is [`Places::work_dir`] as well.
    fn prepare(&self, work: &Work) -> Result<Places, Unprepared>;

    /// [`Job::TakeOver`](crate::Job::TakeOver), with what the `.torrent` file
    /// says. It can take hours, at the lowest priority, and hears from
    /// [`Work::is_stopping`] that it is cancelled. The error says why nothing is
    /// taken over, for the log of the daemon.
    fn take_over(&self, work: &Work, torrent: &Torrent) -> Result<TakenOver, String>;

    /// [`Job::HandOver`](crate::Job::HandOver). Without the `.torrent` file the
    /// list of files has to do.
    fn hand_over(
        &self,
        work: &Work,
        torrent: Option<&Torrent>,
        was_begun: bool,
    ) -> Result<HandedOver, NotHandedOver>;

    /// The private folder of a torrent as the engine gets it. The error is the
    /// text for the user.
    fn folder(&self, work: &Work) -> Result<Folder, String>;

    /// [`Job::MoveFiles`](crate::Job::MoveFiles): from [`Options::move_src`] to
    /// [`Options::move_dst`]. Answers the path of the file, or of the top folder.
    /// The private folder it was in goes too.
    ///
    /// [`Options::move_src`]: crate::Options::move_src
    /// [`Options::move_dst`]: crate::Options::move_dst
    fn move_files(&self, work: &Work) -> Result<String, MoveError>;

    /// [`Job::CleanUp`](crate::Job::CleanUp). `resumed`: the daemon was started
    /// since the task was removed. What changed after [`Task::removed_at`] is
    /// somebody else's then, and stays. What cannot be deleted is for the log
    /// of the daemon; nobody asks for it again.
    fn clean_up(&self, work: &Work, resumed: bool);

    /// Something small, about which nobody needs to hear. It is repeated after a
    /// start when the daemon ended before it was done.
    fn tidy(&self, work: &Work, tidy: &Tidy);

    /// The free bytes where this folder is, or will be; `None` when they cannot
    /// be asked for.
    fn free_space(&self, folder: &str) -> Option<i64>;

    /// Whether an older version left the unfinished data of this task where the
    /// engine must not go on with it. It is asked once after each start, of the
    /// tasks the engine may still have: it drops them then, and
    /// [`prepare`](FileWork::prepare) moves the data.
    fn is_misplaced(&self, work: &Work) -> bool;

    /// Deletes private folders that belong to no task any more: a while after
    /// the start and then once a day. `known` are the ids of all tasks that have
    /// one, removed ones that wait to be cleaned up included. A task may have
    /// been added since that list was made, so what is new stays.
    fn sweep(&self, known: &BTreeSet<String>);

    /// The daemon stops: a [`sweep`](FileWork::sweep) ends soon. The other jobs
    /// hear it from [`Work::is_stopping`].
    fn stop_sweeping(&self) {}
}

/// A task, and what else a job may need.
#[derive(Clone, Debug)]
pub struct Work {
    /// As the step left it that started the job.
    pub task: Arc<Task>,
    /// Its files as they are stored: the paths are those in the torrent, and
    /// [`Options::root`](crate::Options::root) is what the first folder of them
    /// is called instead. Empty when nobody knows them yet.
    pub files: Arc<[FileRow]>,
    /// They also say how much there is of each. What is stored may be older.
    pub is_counted: bool,
    /// The owner is an administrator.
    pub admin: bool,
    pub notes: Notes,
    /// The torrent it is downloaded from, when that is not its own.
    pub(super) source: Option<String>,
    pub(super) stop: Stop,
}

impl Work {
    /// Reads the files if they were not known. Blocks.
    pub(super) fn fill(&mut self) {
        if self.files.is_empty() {
            let hash = self.task.hash.clone();
            let files = self.notes.store.read(move |db| db.files(&hash)).wait();
            self.files = files.unwrap_or_default().into();
        }
    }

    /// Whether to give up, because the daemon stops or nobody waits for it any
    /// more. To be asked now and then by whatever takes more than a second, such
    /// as copying. Once it has answered `true`, whatever the job answers is
    /// thrown away; when it is the daemon, the job is done again after the next
    /// start.
    pub fn is_stopping(&self) -> bool {
        let stopping = self.stop.asked.load(Ordering::Relaxed)
            || self.stop.cancelled.0.load(Ordering::Relaxed);
        if stopping {
            self.stop.heard.store(true, Ordering::Relaxed);
        }
        stopping
    }
}

/// How a job hears that the daemon stops, and whether it did.
#[derive(Clone, Debug, Default)]
pub(super) struct Stop {
    /// For all jobs.
    asked: Arc<AtomicBool>,
    /// For this one.
    pub cancelled: Cancel,
    /// By this one.
    heard: Arc<AtomicBool>,
}

/// Tells one job that nobody waits for it any more.
#[derive(Clone, Debug, Default)]
pub(super) struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Stop {
    pub fn new(asked: Arc<AtomicBool>) -> Stop {
        Stop {
            asked,
            cancelled: Cancel::default(),
            heard: Arc::default(),
        }
    }

    pub fn was_heard(&self) -> bool {
        self.heard.load(Ordering::Relaxed)
    }
}

/// What jobs write down about a task for the next one, or for themselves when
/// the daemon ends in between: under which name the files arrived, and how to
/// tell them from others.
///
/// It is gone when another version wrote the task since, and when the task is
/// added again, so it may only hold what can be found out in another way, if
/// less surely.
#[derive(Clone, Debug)]
pub struct Notes {
    store: Store,
    hash: String,
    /// What the keys begin with, so that they are not taken for notes of the
    /// coordinator, nor for those of a task that had the same id before.
    prefix: String,
}

impl Notes {
    pub(super) fn new(store: Store, task: &Task) -> Notes {
        Notes {
            store,
            hash: task.hash.clone(),
            prefix: format!("files.{}.", task.created_at),
        }
    }

    fn key(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }

    /// Blocks. `None` also when the database cannot be read.
    pub fn get(&self, key: &str) -> Option<String> {
        let (hash, key) = (self.hash.clone(), self.key(key));
        let found = self.store.read(move |db| db.extra(&hash, &key)).wait();
        found.ok().flatten()
    }

    /// Blocks until it is stored for good. What is to be found after a crash, or
    /// a loss of power, has to be noted before it is done.
    pub fn set(&self, key: &str, value: &str) -> Result<(), dcd_store::Error> {
        let mut batch = Batch::new();
        batch.set_extra(&self.hash, self.key(key), value);
        self.store.write(batch.lasting()).wait().map(drop)
    }

    pub fn forget(&self, key: &str) -> Result<(), dcd_store::Error> {
        let mut batch = Batch::new();
        batch.delete_extra(&self.hash, self.key(key));
        self.store.write(batch).wait().map(drop)
    }
}
