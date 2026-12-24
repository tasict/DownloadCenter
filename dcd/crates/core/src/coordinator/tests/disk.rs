//! The files of tasks, as far as it matters where they are, and the work on
//! them. It complains about whatever must never happen.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use dcd_engine::Folder as WorkFolder;
use dcd_store::{EventRow, Store};
use dcd_torrent::Torrent;

use super::engine::SIZE;
use super::{BEGAN, Hand};
use crate::coordinator::{FileWork, Time, Work};
use crate::options::Options;
use crate::state::{Kind, State};
use crate::step::{HandedOver, MoveError, NotHandedOver, Places, TakenOver, Tidy, Unprepared};
use crate::task::Task;

pub const DOWNLOAD: &str = "/share/Download";
pub const STAGING: &str = "/share/@DownloadCenterTemp/";
/// A folder of a task that was added so many seconds ago is nobody's business.
const IS_NEW: i64 = 600;

#[derive(Default)]
pub struct Disk {
    /// The private folders.
    pub work: BTreeMap<String, Folder>,
    /// What arrived at the destination: for the task that was added at that time.
    /// Another one with the same id would get another name there.
    pub arrived: BTreeMap<String, i64>,
    /// The engines work in these folders.
    used: BTreeSet<String>,
    pub complaints: Vec<String>,
    /// Their destination is on another volume, until they are prepared again.
    pub far: BTreeSet<String>,
    /// Work on the folders of these panics.
    pub panics: BTreeSet<String>,
    /// What was done, by whomever. Shown when a test fails.
    pub trace: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Folder {
    /// When its task was added.
    pub of: i64,
    pub done: i64,
}

impl Disk {
    fn complain(&mut self, text: String) {
        self.tell(&format!("!! {text}"));
        self.complaints.push(text);
    }

    pub fn tell(&mut self, text: &str) {
        let short = text.replace(&"0".repeat(39), "#");
        self.trace.push(short);
    }

    pub fn is_added(&mut self, hash: &str, is_bt: bool, dir: &str) {
        self.used.insert(hash.to_owned());
        let Some(folder) = self.work.get(hash) else {
            return self.complain(format!("{hash} is added without its folder {dir}"));
        };
        if !is_bt && self.arrived.get(hash) == Some(&folder.of) {
            self.complain(format!("{hash} is downloaded once more"));
        }
    }

    pub fn is_used(&mut self, hash: &str) {
        self.used.insert(hash.to_owned());
    }

    /// The engine does not work in its folder any more.
    pub fn is_left(&mut self, hash: &str) {
        self.used.remove(hash);
    }

    pub fn has_of(&self, hash: &str) -> i64 {
        self.work.get(hash).map_or(0, |folder| folder.done)
    }

    /// So much is in its folder now. `false` when that is gone.
    pub fn progress(&mut self, hash: &str, done: i64) -> bool {
        if let Some(folder) = self.work.get_mut(hash) {
            folder.done = done;
            return true;
        }
        if self.used.contains(hash) {
            self.complain(format!("{hash} has no folder any more"));
        }
        false
    }

    fn deliver(&mut self, hash: &str) {
        if self.progress(hash, 0) {
            self.arrived.insert(hash.to_owned(), self.work[hash].of);
        }
    }
}

/// Does the work, when it is let to.
pub struct FakeFiles {
    pub disk: Arc<Mutex<Disk>>,
    store: Store,
    gate: Arc<Gate>,
    /// The tasks somebody is at work for.
    busy: Mutex<BTreeSet<String>>,
    /// When the tasks were added that have a folder since this daemon runs.
    prepared: Mutex<BTreeMap<String, i64>>,
    time: Hand,
    /// The daemon it belongs to is gone.
    dead: Mutex<bool>,
    pub sweeps: Mutex<usize>,
    /// A look at the data at the destination ends when nobody waits for it.
    pub looks_long: Mutex<bool>,
    pub free: Mutex<Option<i64>>,
}

/// Holds up those who come, for some tasks or for all.
#[derive(Default)]
pub struct Gate {
    closed: Mutex<Closed>,
    opened: Condvar,
}

#[derive(Default)]
struct Closed {
    all: bool,
    tasks: BTreeSet<String>,
    waiting: usize,
}

impl Gate {
    pub fn close(&self, hash: Option<&str>) {
        let mut closed = self.closed.lock().unwrap();
        match hash {
            Some(hash) => drop(closed.tasks.insert(hash.to_owned())),
            None => closed.all = true,
        }
    }

    pub fn open(&self) {
        let mut closed = self.closed.lock().unwrap();
        (closed.all, closed.tasks) = (false, BTreeSet::new());
        self.opened.notify_all();
    }

    pub fn waiting(&self) -> usize {
        self.closed.lock().unwrap().waiting
    }

    pub fn pass(&self, hash: &str) {
        let mut closed = self.closed.lock().unwrap();
        closed.waiting += 1;
        while closed.all || closed.tasks.contains(hash) {
            closed = self.opened.wait(closed).unwrap();
        }
        closed.waiting -= 1;
    }
}

impl FakeFiles {
    pub fn new(
        disk: &Arc<Mutex<Disk>>,
        store: &Store,
        gate: &Arc<Gate>,
        time: &Hand,
    ) -> Arc<FakeFiles> {
        Arc::new(FakeFiles {
            disk: disk.clone(),
            store: store.clone(),
            gate: gate.clone(),
            busy: Mutex::default(),
            prepared: Mutex::default(),
            time: time.clone(),
            dead: Mutex::new(false),
            sweeps: Mutex::new(0),
            looks_long: Mutex::new(false),
            free: Mutex::new(None),
        })
    }

    /// The daemon ends: what was not done is never done.
    pub fn die(&self) {
        *self.dead.lock().unwrap() = true;
    }

    /// Does something in one go, unless the daemon is gone.
    fn work<T>(&self, what: &str, hash: &str, work: impl FnOnce(&mut Disk) -> T) -> Option<T> {
        if !self.busy.lock().unwrap().insert(hash.to_owned()) {
            let mut disk = self.disk.lock().unwrap();
            disk.complain(format!("{what} {hash}, while something else is under way"));
        }
        self.gate.pass(hash);
        self.busy.lock().unwrap().remove(hash);
        let dead = self.dead.lock().unwrap();
        if *dead {
            return None;
        }
        let mut disk = self.disk.lock().unwrap();
        disk.tell(&format!("{what} {hash}"));
        if disk.panics.contains(hash) {
            drop((disk, dead));
            panic!("nobody thought of this");
        }
        Some(work(&mut disk))
    }

    /// Whether the database knows where its files are on the way to.
    fn moves(&self, task: &Task) -> bool {
        let hash = task.hash.clone();
        let row = self.store.read(move |db| db.task(&hash)).wait();
        // It is closed when the daemon is gone
        let Ok(row) = row else { return true };
        row.is_none_or(|row| !Options::parse(&row.options).move_dst.is_empty())
    }

    /// Whether the database knows that it was removed, now or once.
    fn was_removed(&self, task: &Task) -> bool {
        let events = self.store.read(|db| db.events_after(0, 1_000_000)).wait();
        let is_removal = |event: &EventRow| {
            event.kind == "task.removed"
                && event.time >= task.created_at
                && event.data.contains(&task.hash)
        };
        events.map_or(true, |events| events.iter().any(is_removal))
    }
}

impl FileWork for FakeFiles {
    fn prepare(&self, work: &Work) -> Result<Places, Unprepared> {
        let task = &work.task;
        let done = self.work("prepare", &task.hash, |disk| {
            let of = task.created_at;
            disk.tell(&format!("  for the task of {}", of - BEGAN));
            let mut prepared = self.prepared.lock().unwrap();
            prepared.insert(task.hash.clone(), of);
            let folder = disk.work.entry(task.hash.clone()).or_default();
            if folder.of != of {
                *folder = Folder { of, done: 0 };
            }
            let is_empty = folder.done == 0;
            if matches!(task.state, State::Moving(_)) {
                disk.far.remove(&task.hash);
            }
            Places {
                temp_dir: task.temp_dir.clone(),
                move_dir: task.move_dir.clone(),
                work_dir: format!("{STAGING}{}", task.hash),
                data_path: task.data_path.clone(),
                root: task.options.root.clone(),
                adopt_from: task.options.adopt_from.clone(),
                check: false,
                take_over: task.kind == Kind::Bt
                    && match task.in_temp() {
                        true => !task.options.adopt_from.is_empty(),
                        false => is_empty,
                    },
            }
        });
        done.ok_or_else(|| Unprepared::Other("dead".to_owned()))
    }

    fn take_over(&self, work: &Work, _: &Torrent) -> Result<TakenOver, String> {
        let hash = &work.task.hash;
        while *self.looks_long.lock().unwrap() && !work.is_stopping() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let of = work.task.created_at;
        let done = self.work("take over", hash, |disk| {
            if disk.used.contains(hash) {
                disk.complain(format!("{hash} is taken over under its engine"));
            }
            let is_there = disk.arrived.get(hash) == Some(&of);
            is_there && disk.progress(hash, SIZE)
        });
        match done {
            Some(true) => Ok(TakenOver::New),
            _ => Err("nothing there".to_owned()),
        }
    }

    fn hand_over(
        &self,
        work: &Work,
        _: Option<&Torrent>,
        _: bool,
    ) -> Result<HandedOver, NotHandedOver> {
        let hash = &work.task.hash;
        let is_stored = self.moves(&work.task);
        let of = work.task.created_at;
        let done = self.work("hand over", hash, |disk| {
            if !is_stored && work.task.in_temp() {
                disk.complain(format!("{hash} is handed over before that is stored"));
            }
            if disk.work.get(hash) != Some(&Folder { of, done: SIZE }) {
                disk.complain(format!("{hash} is handed over, and is not complete"));
            }
            if disk.far.contains(hash) {
                return Err(NotHandedOver::OtherVolume);
            }
            disk.arrived.insert(hash.clone(), of);
            Ok(HandedOver {
                path: format!("{DOWNLOAD}/movie"),
                root: String::new(),
                seed: format!("{STAGING}{hash}.seed"),
            })
        });
        done.unwrap_or_else(|| Err(NotHandedOver::Failed("dead".to_owned())))
    }

    fn folder(&self, work: &Work) -> Result<WorkFolder, String> {
        Ok(WorkFolder {
            opened: Arc::new(File::open("/").unwrap().into()),
            path: work.task.work_dir.clone(),
            top: String::new(),
            has_theirs: false,
        })
    }

    fn move_files(&self, work: &Work) -> Result<String, MoveError> {
        let hash = &work.task.hash;
        let is_stored = self.moves(&work.task);
        let of = work.task.created_at;
        let done = self.work("move files", hash, |disk| {
            if !is_stored {
                disk.complain(format!("{hash} moves before that is stored"));
            }
            if disk.used.contains(hash) {
                disk.complain(format!("{hash} moves under its engine"));
            }
            if disk.work.get(hash) == Some(&Folder { of, done: SIZE }) {
                disk.deliver(hash);
            }
            let is_there = disk.arrived.get(hash) == Some(&of);
            if is_there {
                disk.work.remove(hash);
            }
            is_there
        });
        match done {
            Some(true) => Ok(format!("{DOWNLOAD}/movie")),
            _ => Err(MoveError {
                missing: true,
                text: "nothing there".to_owned(),
            }),
        }
    }

    fn clean_up(&self, work: &Work, _: bool) {
        let hash = &work.task.hash;
        let is_stored = self.was_removed(&work.task);
        let of = work.task.created_at;
        self.work("clean up", hash, |disk| {
            if !is_stored {
                disk.complain(format!("{hash} is deleted before that is stored"));
            }
            if disk.used.contains(hash) {
                disk.complain(format!("{hash} is deleted under its engine"));
            }
            // An empty one from before the last start is nobody's: its task was
            // never stored
            let is_known = self.prepared.lock().unwrap().contains_key(hash);
            let is_newer = |folder: &&Folder| folder.of > of && (is_known || folder.done > 0);
            if let Some(folder) = disk.work.get(hash).filter(is_newer) {
                let (new, old) = (folder.of - BEGAN, of - BEGAN);
                return disk.complain(format!("{hash} of {old} belongs to that of {new} now"));
            }
            disk.work.remove(hash);
            if work.task.options.data_deleted && disk.arrived.get(hash) == Some(&of) {
                disk.arrived.remove(hash);
            }
        });
    }

    fn tidy(&self, work: &Work, tidy: &Tidy) {
        let hash = &work.task.hash;
        self.work("tidy", hash, |disk| match tidy {
            Tidy::LeaveTemp(folder) if folder.ends_with(hash.as_str()) => {
                if work.task.kind != Kind::Bt && disk.used.contains(hash) {
                    disk.complain(format!("{hash} loses its folder under its engine"));
                }
                disk.work.remove(hash);
            }
            Tidy::LeaveTemp(_) | Tidy::PartFiles(_) => {}
        });
    }

    fn free_space(&self, folder: &str) -> Option<i64> {
        let panics = self.disk.lock().unwrap().panics.contains(folder);
        assert!(!panics, "nobody thought of this");
        *self.free.lock().unwrap()
    }

    fn is_misplaced(&self, _: &Work) -> bool {
        false
    }

    fn sweep(&self, known: &BTreeSet<String>) {
        *self.sweeps.lock().unwrap() += 1;
        let new = self.time.now().unix - IS_NEW;
        self.work("sweep", "", |disk| {
            disk.work
                .retain(|hash, folder| known.contains(hash) || folder.of >= new);
        });
    }
}
