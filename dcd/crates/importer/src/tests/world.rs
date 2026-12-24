//! A NAS with two volumes, on which the official package was used, and a
//! coordinator whose engines never answer a request.
//!
//! The volumes are file systems of their own, `/share/T0A_DATA` and
//! `/share/T0B_DATA`, and the same with 1 to 3; in a container:
//! `--tmpfs /share/T0A_DATA:mode=755 …`. Without them, or without root, there is
//! nothing to test with. With `DC_TEST_NAS` set that is a failure.

use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use dcd_auth::{Auth, Kind, Principal, ProxySecret};
use dcd_core::{
    EngineView, Files, Handle, Host, MemoryProfile, Resolving, Settings, Sites, SystemClocks, Task,
};
use dcd_engine::{
    Add, Added, Answer, Caps, Command, Connection, Engine, Global, Health, Peer, Statuses, Terms,
    Tracker,
};
use dcd_net::{Net, Roots};
use dcd_store::{Store, TaskRow};
use dcd_torrent::Torrent;
use rusqlite::{Connection as Sqlite, params};
use tokio::sync::watch;

use super::nas::Nas;
use crate::{Detection, Importer, Refused, Request, Setup, Summary};

pub const ALICE: u32 = 1002;
pub const JOE: u32 = 1003;
/// When the official tasks were added.
pub const BEGAN: i64 = 1_764_547_200;

static SLOTS: [Mutex<()>; 4] = [const { Mutex::new(()) }; 4];

/// Which engine for torrents there is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Bt {
    Up,
    /// It has not answered yet.
    Starting,
    Missing,
}

/// ```text
/// a/Download  a/Web  a/Public   shares, everybody may write
/// a/homes/alice/Download        a regular user who may use Download Center
/// a/homes/joe                   one who may not
/// a/.torrent                    the official package's
/// b/Media                       a share on another volume
/// ```
/// `admin` and `carol` are administrators.
pub struct World {
    pub a: PathBuf,
    pub b: PathBuf,
    pub nas: Nas,
    pub store: Store,
    pub core: Handle,
    pub importer: Importer,
    folder: PathBuf,
    _slot: Slot,
}

/// The volumes, empty, and the system's files around them.
pub struct Ground {
    pub a: PathBuf,
    pub b: PathBuf,
    pub nas: Nas,
    slot: Slot,
}

impl Ground {
    /// `None` without volumes.
    pub fn new() -> Option<Ground> {
        let (slot, number) = free_slot();
        let [a, b] = ["A", "B"].map(|name| PathBuf::from(format!("/share/T{number}{name}_DATA")));
        let is_root = fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0);
        if !is_root || !is_volume(&a) || !is_volume(&b) {
            let wanted = std::env::var_os("DC_TEST_NAS").is_some();
            assert!(!wanted, "there are no volumes at {}", a.display());
            println!("skipped: needs root and volumes of its own");
            return None;
        }
        empty(&a);
        empty(&b);
        let nas = Nas::default();
        let mut list = String::new();
        for (name, volume) in [("Download", &a), ("Web", &a), ("Public", &a), ("Media", &b)] {
            folder(&volume.join(name), 0, 0o777);
            list += &format!("[{name}]\npath = {}\n", volume.join(name).display());
        }
        nas.write("etc/config/smb.conf", &list);
        for share in ["Download", "Web", "Public", "homes"] {
            // That they are there is all that is looked for here
            fs::create_dir_all(in_nas(&nas, &a).join(share)).unwrap();
        }
        fs::create_dir_all(in_nas(&nas, &b).join("Media")).unwrap();
        symlink(in_nas(&nas, &a).join("homes"), nas.path("share/homes")).unwrap();
        for (name, uid) in [("alice", ALICE), ("joe", JOE)] {
            folder(&a.join("homes").join(name), uid, 0o755);
        }
        folder(&a.join("homes/alice/Download"), ALICE, 0o755);
        // The volumes as the search for official data finds them
        symlink(&a, nas.path("share/first")).unwrap();
        symlink(&b, nas.path("share/second")).unwrap();
        nas.register("DownloadCenter");
        nas.allow(&["alice"]);
        Some(Ground { a, b, nas, slot })
    }

    pub async fn world(self, bt: Bt) -> World {
        let Ground { a, b, nas, slot } = self;
        let folder = nas.root.join("data");
        fs::create_dir_all(&folder).unwrap();
        let store = Store::open(&folder.join("dc.db")).unwrap();
        let mut defaults = Settings::new(MemoryProfile::Normal, &text(&a.join("Download")));
        defaults.disk_low_mb = 0;
        let files = Files::new(nas.qts());
        let time = Arc::new(SystemClocks::new());
        let up = || Health::Up(Arc::new(Silence));
        let health = if bt == Bt::Up { up() } else { Health::Starting };
        let engine = Arc::new(Still("libtorrent", watch::Sender::new(health)));
        let urls = Arc::new(Still("builtin", watch::Sender::new(up())));
        let core = Handle::start(dcd_core::Setup {
            store: store.clone(),
            settings: Settings::load(None, &defaults, true),
            memory: MemoryProfile::Normal,
            urls: Some(urls),
            torrents: (bt != Bt::Missing).then_some(engine),
            files: Arc::new(files.clone()),
            sites: Arc::new(Others),
            host: Arc::new(Others),
            net: Net::new(Roots::load(Path::new("/nowhere"))),
            torrent_dir: folder.join("torrents"),
            time: time.clone(),
            dev: true,
            ticks: false,
        });
        let core = core.await.unwrap();
        // Until the engines are known
        let mut snapshots = core.watch();
        let is_known = |engine: &EngineView| engine.up || engine.torrents && bt == Bt::Starting;
        let known = snapshots.wait_for(|snapshot| snapshot.engines.iter().all(is_known));
        assert!(known.await.is_ok());
        let importer = Importer::open(Setup {
            store: store.clone(),
            qts: nas.qts(),
            auth: Auth::new(store.clone(), nas.qts(), ProxySecret::default(), None),
            files,
            core: core.clone(),
            defaults,
            usual_caps: CAPS,
            time,
            folder: folder.join("import"),
            root: nas.root.clone(),
        });
        let importer = importer.await;
        World {
            a,
            b,
            nas,
            store,
            core,
            importer,
            folder,
            _slot: slot,
        }
    }
}

/// A folder of a volume, as this NAS shows it.
fn in_nas(nas: &Nas, volume: &Path) -> PathBuf {
    nas.root.join(volume.strip_prefix("/").unwrap())
}

impl World {
    pub async fn detect(&self) -> Detection {
        self.importer.detect().await.unwrap()
    }

    pub async fn try_import(&self, request: Request) -> Result<Summary, Refused> {
        let by = Principal::pretend("admin", true, Kind::Person);
        self.importer.import(by.admin().unwrap(), request).await
    }

    pub async fn import(&self, request: Request) -> Summary {
        self.try_import(request).await.unwrap()
    }

    /// The task as it is stored. The coordinator does that in its own time.
    pub async fn row(&self, id: &str) -> TaskRow {
        for _ in 0..2000 {
            let id = id.to_owned();
            let row = self.store.read(move |db| db.task(&id)).await.unwrap();
            if let Some(row) = row {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no task {id}");
    }

    /// How many tasks there are in the list and in the history.
    pub async fn count(&self) -> (usize, usize) {
        let removed = self.store.read(|db| db.removed_tasks(None, 100));
        let removed = removed.await.unwrap().len();
        (self.core.snapshot().tasks().len(), removed)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // Or it goes on making folders while the volumes are emptied
        let runtime = tokio::runtime::Handle::current();
        tokio::task::block_in_place(|| runtime.block_on(self.core.stop()));
        self.store.close();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// The volumes are of one test at a time.
struct Slot {
    _guard: MutexGuard<'static, ()>,
}

fn free_slot() -> (Slot, usize) {
    loop {
        for (number, slot) in SLOTS.iter().enumerate() {
            let guard = match slot.try_lock() {
                Ok(guard) => guard,
                Err(TryLockError::Poisoned(guard)) => guard.into_inner(),
                Err(TryLockError::WouldBlock) => continue,
            };
            return (Slot { _guard: guard }, number);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A file system of its own that a test may empty: in memory, and at that place.
fn is_volume(path: &Path) -> bool {
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    mounts.lines().any(|line| {
        let mut words = line.split(' ').skip(1);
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

pub fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

pub fn folder(path: &Path, uid: u32, mode: u32) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    chown(path, Some(uid), Some(uid)).unwrap();
}

/// Makes a file, and the folders above it.
pub fn put(path: &Path, content: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// A torrent with these files of 40000 bytes, in a folder of its name.
pub fn torrent(name: &str, files: &[&str]) -> Torrent {
    let string = |text: &str| format!("{}:{text}", text.len());
    let list: String = files
        .iter()
        .map(|file| format!("d6:lengthi40000e4:pathl{}ee", string(file)))
        .collect();
    let info = format!(
        "d5:filesl{list}e4:name{}12:piece lengthi1048576e6:pieces20:{}e",
        string(name),
        "x".repeat(20)
    );
    let comment = string(&format!("about {name}"));
    let content = format!("d7:comment{comment}4:info{info}e");
    Torrent::parse(content.into_bytes()).unwrap()
}

/// 40 digits that name nothing.
pub fn hash(number: u8) -> String {
    format!("{number:02x}").repeat(20)
}

/// The files of the official package on a volume.
pub struct Package {
    pub folder: PathBuf,
    pub db: Sqlite,
}

/// A task of the official package.
#[derive(Clone, Default)]
pub struct Row {
    pub hash: String,
    /// The number of the account.
    pub uid: i64,
    pub kind: i64,
    pub source: String,
    pub size: f64,
    pub state: i64,
    pub finished: i64,
    pub temp: &'static str,
    pub move_to: &'static str,
}

impl Package {
    pub fn on(volume: &Path) -> Package {
        let folder = volume.join(".torrent");
        self::folder(&folder, 0, 0o755);
        let db = Sqlite::open(folder.join("ds.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE UserInfo (uid INTEGER PRIMARY KEY, username TEXT);
             CREATE TABLE UserTask (task_hash TEXT PRIMARY KEY, uid INTEGER, create_time DATE,
                 temp TEXT, move TEXT, caller TEXT);
             CREATE TABLE Task (hash TEXT PRIMARY KEY, type INTEGER, source TEXT, size REAL,
                 state INTEGER, start_time DATE, finish_time DATE, total_files INTEGER);
             CREATE TABLE TaskFile (hash TEXT, no INTEGER, priority INTEGER);
             CREATE TABLE UserAccount (id INTEGER PRIMARY KEY, uid INTEGER, host TEXT, huser TEXT,
                 hpass TEXT, enable BOOLEAN);
             INSERT INTO UserInfo VALUES (0, 'admin'), (1002, 'alice'), (1003, 'joe'),
                 (1099, 'ghost');",
        )
        .unwrap();
        Package { folder, db }
    }

    pub fn task(&self, row: &Row) {
        self.db
            .execute(
                "INSERT INTO Task VALUES (?, ?, ?, ?, ?, ?, ?, 1)",
                params![
                    row.hash,
                    row.kind,
                    row.source,
                    row.size,
                    row.state,
                    BEGAN,
                    row.finished
                ],
            )
            .unwrap();
        self.db
            .execute(
                "INSERT INTO UserTask VALUES (?, ?, ?, ?, ?, 'DS')",
                params![row.hash, row.uid, BEGAN, row.temp, row.move_to],
            )
            .unwrap();
    }

    /// Which files of a torrent are wanted.
    pub fn files(&self, hash: &str, priorities: &[i64]) {
        for (number, priority) in priorities.iter().enumerate() {
            let values = params![hash, number as i64, priority];
            let sql = "INSERT INTO TaskFile VALUES (?, ?, ?)";
            self.db.execute(sql, values).unwrap();
        }
    }

    pub fn account(&self, uid: i64, host: &str, user: &str, password: &str, enabled: bool) {
        let sql =
            "INSERT INTO UserAccount (uid, host, huser, hpass, enable) VALUES (?, ?, ?, ?, ?)";
        let values = params![uid, host, user, password, enabled];
        self.db.execute(sql, values).unwrap();
    }

    pub fn torrent(&self, torrent: &Torrent) {
        let name = format!("{}.torrent", torrent.info_hash());
        put(&self.folder.join(name), torrent.data());
    }
}

const CAPS: Caps = Caps {
    socks5_peers: true,
    move_while_seeding: true,
    adopt_data: true,
    torrents: true,
    socks5_trackers: false,
    http_proxy: false,
    upnp: false,
    file_priority_levels: false,
    global_conn_limit: false,
    sequential: false,
    webseeds: false,
    resume_import_official: false,
    urls: false,
    ftp: false,
    sftp: false,
    scp: false,
    socks5_urls: false,
    peer_refresh: false,
};

/// An engine that takes what it gets, and never answers.
struct Still(&'static str, watch::Sender<Health>);

impl Engine for Still {
    fn name(&self) -> &'static str {
        self.0
    }

    fn health(&self) -> watch::Receiver<Health> {
        self.1.subscribe()
    }

    fn apply(&self, _: Global) {}
}

struct Silence;

impl Connection for Silence {
    fn caps(&self) -> Caps {
        CAPS
    }

    fn add(&self, _: Add, _: Terms) -> Answer<Added> {
        Box::pin(std::future::pending())
    }

    fn command(&self, _: &str, _: Command) -> Answer<bool> {
        Box::pin(std::future::ready(Ok(true)))
    }

    fn statuses(&self, _: bool) -> Answer<Statuses> {
        Box::pin(std::future::ready(Ok(BTreeMap::new())))
    }

    fn peers(&self, _: &str) -> Answer<Vec<Peer>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn trackers(&self, _: &str) -> Answer<Vec<Tracker>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }
}

struct Others;

impl Host for Others {
    fn is_admin(&self, account: &str) -> bool {
        account == "admin"
    }

    fn shown_folder(&self, _: &str, folder: &str) -> String {
        folder.to_owned()
    }
}

impl Sites for Others {
    fn resolve(&self, _: Arc<Task>) -> Resolving {
        Box::pin(std::future::pending())
    }

    fn login(&self, _: &Task) -> Option<(String, String)> {
        None
    }
}
