//! A small NAS on volumes that hold nothing else, and the moments between two
//! steps of the code.
//!
//! The volumes are file systems of their own at `/share/T0A_DATA`,
//! `/share/T0B_DATA` and `/share/T0S_DATA` (2 MiB), and the same with 1 to 3; in a
//! container: `--tmpfs /share/T0A_DATA:mode=755 …`. Without them, or without
//! root, there is nothing to test with. With `DC_TEST_NAS` set that is a failure.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, lchown};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, SystemTime};

use dcd_compat::text::lossy;
use dcd_qts::{Folders, Place, Qts, Share};
use dcd_store::FileRow;

use crate::files::nas::{Nas, text};
use crate::files::{Files, Notebook, Subject, clean, moving, prepare};
use crate::state::Kind;
use crate::step::{MoveError, Places, Tidy, Unprepared};
use crate::task::Task;

type Hook = Box<dyn FnMut()>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

/// Called between any two things that are done to files.
pub fn moment() {
    // Out of its place while it runs: what it does itself is no moment
    let Some(mut hook) = HOOK.take() else { return };
    hook();
    HOOK.replace(Some(hook));
}

/// Runs `f`, and at each of its moments `act` with the number of that, from 0.
/// Also tells how many there were.
pub fn at_moments<R>(act: impl Fn(usize) + 'static, f: impl FnOnce() -> R) -> (R, usize) {
    let seen = Rc::new(Cell::new(0));
    let count = seen.clone();
    HOOK.replace(Some(Box::new(move || {
        act(count.replace(count.get() + 1));
    })));
    let result = f();
    HOOK.take();
    (result, seen.get())
}

/// Runs `f`, and `act` at its nth moment.
pub fn acting<R>(n: usize, act: impl Fn() + 'static, f: impl FnOnce() -> R) -> (R, usize) {
    let act = move |at| {
        if at == n {
            act();
        }
    };
    at_moments(act, f)
}

/// What ends a call as if the daemon had been killed.
struct Killed;

/// Runs `f`, which ends at its nth moment; `None` when it did.
pub fn killed<R>(n: usize, f: impl FnOnce() -> R) -> Option<R> {
    let kill = || resume_unwind(Box::new(Killed) as Box<dyn Any + Send>);
    match catch_unwind(AssertUnwindSafe(|| acting(n, kill, f).0)) {
        Ok(result) => Some(result),
        Err(why) if why.is::<Killed>() => None,
        Err(why) => resume_unwind(why),
    }
}

pub const ALICE: u32 = 60_001;
pub const BOB: u32 = 60_002;
pub const GROUP: u32 = 60_100;
/// The id of most tasks here.
pub const ID: &str = "0123456789abcdef0123456789abcdef01234567";

const ACCOUNTS: &str = "admin:x:0:0::/root:/bin/sh
alice:x:60001:60100::/home:/bin/sh
bob:x:60002:60100::/home:/bin/sh
";
const GROUPS: &str = "administrators:x:0:admin\neveryone:x:60100:alice,bob\n";

static SLOTS: [Mutex<()>; 4] = [const { Mutex::new(()) }; 4];

/// The files of a NAS with these shares, and the homes and Public on volume `a`.
/// Its accounts are written below `etc`.
pub fn files(etc: &Path, accounts: &str, shares: &[(&str, PathBuf)], a: &Path) -> Files {
    fs::create_dir_all(etc.join("etc")).unwrap();
    fs::write(etc.join("etc/passwd"), accounts).unwrap();
    fs::write(etc.join("etc/group"), GROUPS).unwrap();
    let share = |(name, path): &(&str, PathBuf)| Share {
        name: (*name).to_owned(),
        path: path.clone(),
    };
    let folders = Arc::new(Folders {
        shares: shares.iter().map(share).collect(),
        homes: Some(a.join("homes")),
        public: a.join("Public"),
    });
    let accounts = Qts::new(Place {
        root: etc.to_owned(),
        ..Place::default()
    });
    let accounts = accounts.accounts();
    Files::looking(move || Nas {
        folders: folders.clone(),
        accounts: accounts.clone(),
        tops: Arc::default(),
    })
}

/// The volumes of a NAS at their usual places, empty, for one test at a time.
/// Only in a container of its own: `None` without `DC_TEST_NAS`.
pub fn usual_volumes() -> Option<MutexGuard<'static, ()>> {
    static ONE: Mutex<()> = Mutex::new(());
    if std::env::var_os("DC_TEST_NAS").is_none() {
        println!("skipped: needs a container of its own");
        return None;
    }
    let guard = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    for name in ["CACHEDEV1_DATA", "CACHEDEV2_DATA", "external/DEV3301_1"] {
        let volume = Path::new("/share").join(name);
        assert!(is_volume(&volume), "{} is none", volume.display());
        empty(&volume);
    }
    Some(guard)
}

/// ```text
/// a/Public                 a share, everybody may write
/// a/Download               a share, everybody may write
/// a/homes/alice/Download   alice, regular
/// a/homes/bob/Download     bob, regular
/// a/homes/bob/secret       bob, 0600, "ORIGINAL"
/// a/.system/conf           root, 0600 in 0700, "ORIGINAL"
/// b/Media                  a share on another volume
/// small                    2 MiB, a drive that is shared as a whole
/// (Gone)                   a share whose volume is not there
/// ```
pub struct World {
    pub a: PathBuf,
    pub b: PathBuf,
    pub small: PathBuf,
    pub files: Files,
    etc: PathBuf,
    _slot: MutexGuard<'static, ()>,
}

impl World {
    pub fn new() -> Option<World> {
        let (slot, number) = free_slot();
        let volume = |name: &str| PathBuf::from(format!("/share/T{number}{name}_DATA"));
        let [a, b, small] = ["A", "B", "S"].map(volume);
        let ready = fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0)
            && [&a, &b, &small].into_iter().all(|volume| is_volume(volume));
        if !ready {
            let wanted = std::env::var_os("DC_TEST_NAS").is_some();
            assert!(!wanted, "there are no volumes at {}", a.display());
            println!("skipped: needs root and volumes of its own");
            return None;
        }
        for volume in [&a, &b, &small] {
            empty(volume);
        }
        let etc = std::env::temp_dir().join(format!("dcd-files-{}-{number}", std::process::id()));
        for share in ["Public", "Download", "homes"] {
            folder(&a.join(share), 0, 0o777);
        }
        folder(&b.join("Media"), 0, 0o777);
        for (name, uid) in [("alice", ALICE), ("bob", BOB)] {
            folder(&a.join("homes").join(name), uid, 0o755);
            folder(&a.join("homes").join(name).join("Download"), uid, 0o755);
        }
        put(&a.join("homes/bob/secret"), "ORIGINAL", BOB, 0o600);
        folder(&a.join(".system"), 0, 0o700);
        put(&a.join(".system/conf"), "ORIGINAL", 0, 0o600);

        let shares = [
            ("Download", a.join("Download")),
            ("Media", b.join("Media")),
            ("Public", a.join("Public")),
            ("USB", small.clone()),
            // Its volume is not mounted
            ("Gone", volume("G").join("Gone")),
        ];
        let files = files(&etc, ACCOUNTS, &shares, &a);
        Some(World {
            a,
            b,
            small,
            files,
            etc,
            _slot: slot,
        })
    }

    pub(in crate::files) fn nas(&self) -> Nas {
        self.files.nas()
    }

    pub fn download(&self) -> PathBuf {
        self.a.join("Download")
    }

    pub fn home(&self, name: &str) -> PathBuf {
        self.a.join("homes").join(name).join("Download")
    }

    pub fn media(&self) -> PathBuf {
        self.b.join("Media")
    }

    pub fn gone(&self) -> PathBuf {
        let share = |share: &&Share| share.name == "Gone";
        self.nas()
            .folders
            .shares
            .iter()
            .find(share)
            .unwrap()
            .path
            .clone()
    }

    /// The private folder of a task on the first volume.
    pub fn work(&self) -> PathBuf {
        self.a.join("@DownloadCenterTemp").join(ID)
    }

    pub fn work_b(&self) -> PathBuf {
        self.b.join("@DownloadCenterTemp").join(ID)
    }

    /// Nothing happened to what belongs to others, wherever somebody put it.
    pub fn intact(&self, context: &str) {
        for (name, uid) in [("secret", BOB), ("conf", 0)] {
            let mut found = Vec::new();
            for volume in [&self.a, &self.b, &self.small] {
                walk(volume, &mut |path, st| {
                    if path.file_name().unwrap() == name
                        && (st.uid(), st.mode() & 0o777) == (uid, 0o600)
                        && fs::read(path).unwrap() == b"ORIGINAL"
                    {
                        found.push(path.to_owned());
                    }
                });
            }
            assert_eq!(found.len(), 1, "{context}: {name} is at {found:?}");
        }
    }

    /// Nothing is left of any private folder or copy.
    pub fn is_tidy(&self, context: &str) {
        for volume in [&self.a, &self.b, &self.small] {
            walk(volume, &mut |path, _| {
                let name = text(path.file_name().unwrap());
                let above = path.parent().unwrap();
                let left = name.starts_with(".dc-part") || above.ends_with("@DownloadCenterTemp");
                assert!(!left, "{context}: {} was left", path.display());
            });
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for volume in [&self.a, &self.b, &self.small] {
            empty(volume);
        }
        let _ = fs::remove_dir_all(&self.etc);
    }
}

fn free_slot() -> (MutexGuard<'static, ()>, usize) {
    loop {
        for (number, slot) in SLOTS.iter().enumerate() {
            match slot.try_lock() {
                Ok(guard) => return (guard, number),
                Err(TryLockError::Poisoned(guard)) => return (guard.into_inner(), number),
                Err(TryLockError::WouldBlock) => {}
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A file system of its own that a test may empty: in memory, and at that place.
fn is_volume(path: &Path) -> bool {
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    mounts.lines().any(|line| {
        let mut words = line.split(' ');
        words.next();
        words.next().map(Path::new) == Some(path) && words.next() == Some("tmpfs")
    })
}

fn empty(volume: &Path) {
    for entry in fs::read_dir(volume).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() && !path.is_symlink() {
            fs::remove_dir_all(path).unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }
}

/// Notes that outlive a kill.
#[derive(Default)]
pub struct Paper(Mutex<HashMap<String, String>>);

impl Notebook for Paper {
    fn get(&self, key: &str) -> Option<String> {
        self.lock().get(key).cloned()
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.lock().insert(key.to_owned(), value.to_owned());
        Ok(())
    }
}

impl Paper {
    pub fn lock(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A task and what the coordinator knows of it.
pub struct Job {
    pub task: Task,
    pub files: Vec<FileRow>,
    pub admin: bool,
    /// The account of the engine for torrents.
    pub engine: u32,
    pub paper: Paper,
    pub stopping: Rc<Cell<bool>>,
    /// The daemon was started since the task was removed.
    pub resumed: bool,
}

impl Job {
    fn new(kind: Kind, owner: &str, temp: &Path, name: &str) -> Job {
        let task = Task {
            hash: ID.to_owned(),
            owner: owner.to_owned(),
            kind,
            name: name.to_owned(),
            temp_dir: text(temp),
            created_at: 1_760_000_000,
            ..Task::default()
        };
        Job {
            task,
            files: Vec::new(),
            admin: owner == "admin",
            engine: 0,
            paper: Paper::default(),
            stopping: Rc::default(),
            resumed: false,
        }
    }

    pub fn url(owner: &str, temp: &Path, name: &str) -> Job {
        Job::new(Kind::Http, owner, temp, name)
    }

    /// Its files are the paths in the torrent.
    pub fn torrent(owner: &str, temp: &Path, name: &str, files: &[&str]) -> Job {
        let mut job = Job::new(Kind::Bt, owner, temp, name);
        job.files = files.iter().map(|path| row(path)).collect();
        job.task.is_folder = files.iter().any(|path| path.contains('/'));
        job
    }

    /// Goes to another folder once it is complete.
    pub fn moved_to(mut self, folder: &Path) -> Job {
        self.task.move_dir = text(folder);
        self
    }

    pub(in crate::files) fn about<R>(&self, does: impl FnOnce(&Subject<'_>) -> R) -> R {
        does(&Subject {
            task: &self.task,
            files: &self.files,
            admin: self.admin,
            engine: self.engine,
            notes: &self.paper,
            stopping: &|| self.stopping.get(),
        })
    }

    pub fn prepare(&self, world: &World) -> Result<Places, Unprepared> {
        self.about(|subject| prepare::prepare(&world.nas(), subject))
    }

    /// Prepares it, and stores what came of it, as the step does.
    pub fn prepared(&mut self, world: &World) {
        let places = self.prepare(world).unwrap();
        self.store(places);
    }

    pub fn store(&mut self, places: Places) {
        self.task.temp_dir = places.temp_dir;
        self.task.move_dir = places.move_dir;
        self.task.work_dir = places.work_dir;
        self.task.data_path = places.data_path;
        self.task.options.root = places.root;
        self.task.options.adopt_from = places.adopt_from;
        self.task.options.check = places.check;
    }

    pub fn is_misplaced(&self, world: &World) -> bool {
        self.about(|subject| prepare::is_misplaced(&world.nas(), subject))
    }

    /// As the step does before a move is asked for.
    pub fn moving(&mut self) {
        let from = match self.task.kind {
            Kind::Bt => crate::task::join(&self.task.temp_dir, &self.task.name),
            _ => self.task.work_dir.clone(),
        };
        self.task.options.move_src = from;
        self.task.options.move_dst = self.task.final_dir().to_owned();
    }

    pub fn deliver(&self, world: &World) -> Result<String, MoveError> {
        self.about(|subject| moving::deliver(&world.nas(), subject))
    }

    pub fn tidy(&self, tidy: &Tidy) {
        self.about(|subject| clean::tidy(subject, tidy));
    }

    /// As the step does when a task is removed.
    pub fn removed(&mut self, with_data: bool) {
        self.task.removed_at = now();
        self.task.options.data_deleted = with_data;
    }

    pub fn clean_up(&self, world: &World, resumed: bool) {
        self.about(|subject| clean::clean_up(&world.nas(), subject, resumed));
    }
}

pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.unwrap().as_secs() as i64
}

pub fn row(path: &str) -> FileRow {
    FileRow {
        index: 0,
        path: path.to_owned(),
        size: 1,
        done: 0,
        priority: 1,
    }
}

pub fn folder(path: &Path, uid: u32, mode: u32) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    chown(path, Some(uid), Some(group(uid))).unwrap();
}

/// A file, with the folders it needs.
pub fn put(path: &Path, content: &str, uid: u32, mode: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    chown(path, Some(uid), Some(group(uid))).unwrap();
}

/// Gives a file an access control list with an account in it. The permission bits
/// go on saying that others can read it.
pub fn put_list(p: &Path) {
    let entries: [(u16, u16, u32); 5] = [
        (0x01, 6, u32::MAX),
        (0x02, 6, 4242),
        (0x04, 4, u32::MAX),
        (0x10, 6, u32::MAX),
        (0x20, 4, u32::MAX),
    ];
    let mut list = 2u32.to_le_bytes().to_vec();
    for (tag, may, id) in entries {
        list.extend(tag.to_le_bytes().into_iter().chain(may.to_le_bytes()));
        list.extend(id.to_le_bytes());
    }
    let name = "system.posix_acl_access";
    rustix::fs::setxattr(p, name, &list, rustix::fs::XattrFlags::empty()).unwrap();
}

/// As the engines make them.
pub fn data(path: &Path, content: &str) {
    put(path, content, 0, 0o644);
}

pub fn give(path: &Path, uid: u32) {
    lchown(path, Some(uid), Some(group(uid))).unwrap();
}

fn group(uid: u32) -> u32 {
    if uid == 0 { 0 } else { GROUP }
}

pub fn uid(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().uid()
}

pub fn there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

pub fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Sets the time of a file or folder to `days` ago.
pub fn age(path: &Path, days: u64) {
    let then = SystemTime::now() - Duration::from_secs(days * 86400);
    fs::File::open(path).unwrap().set_modified(then).unwrap();
}

pub fn walk(dir: &Path, f: &mut dyn FnMut(&Path, &fs::Metadata)) {
    let Ok(list) = fs::read_dir(dir) else { return };
    for entry in list {
        let path = entry.unwrap().path();
        let Ok(st) = fs::symlink_metadata(&path) else {
            continue;
        };
        f(&path, &st);
        if st.is_dir() {
            walk(&path, f);
        }
    }
}

/// What is in a folder: each path below it with its owner, and for a file what
/// is in it, for a link where it leads.
pub fn tree(dir: &Path) -> BTreeMap<String, (u32, String)> {
    let mut all = BTreeMap::new();
    walk(dir, &mut |path, st| {
        let below = text(path.strip_prefix(dir).unwrap());
        let what = if st.is_dir() {
            "/".to_owned()
        } else if st.is_symlink() {
            format!("-> {}", fs::read_link(path).unwrap().display())
        } else {
            lossy(&fs::read(path).unwrap()).into_owned()
        };
        all.insert(below, (st.uid(), what));
    });
    all
}

/// The names in a folder.
pub fn names(dir: &Path) -> BTreeSet<String> {
    let list = fs::read_dir(dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
    list.map(|entry| text(entry.unwrap().file_name())).collect()
}

pub fn set<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
    names.map(str::to_owned).into()
}
