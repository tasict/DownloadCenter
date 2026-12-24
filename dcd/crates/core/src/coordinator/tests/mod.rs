//! The coordinator with a real database, and engines and files that only exist
//! as figures.

mod chaos;
mod commands;
mod crashes;
mod disk;
mod engine;
mod events;
mod giving;
mod idle;
mod jobs;
mod panics;
mod slow;
mod torrents;

use std::fs;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use dcd_net::{Net, Roots};
use dcd_store::{Faults, Store};
use dcd_torrent::Torrent;
use tokio::sync::watch;

use super::records::login_of;
use super::{
    Facts, Handed, Handle, Host, NewSource, NewTask, Resolving, Setup, Sites, Snapshot, Time,
};
use crate::create::New;
use crate::event::EventRecord;
use crate::memory::MemoryProfile;
use crate::settings::Settings;
use crate::state::{Clock, Kind};
use crate::step::{Command, Resolved};
use crate::task::{AutoRemove, Task};

use disk::{DOWNLOAD, Disk, FakeFiles, Gate};
use engine::{FakeEngine, SIZE};

/// Nothing in these tests takes that long.
const PATIENCE: Duration = Duration::from_secs(20);

/// The time at which every world begins.
const BEGAN: i64 = 1_760_000_000;

/// Clocks that only go on when they are told to.
#[derive(Clone)]
struct Hand(Arc<watch::Sender<Clock>>);

impl Hand {
    fn new() -> Hand {
        Hand(Arc::new(watch::Sender::new(Clock {
            unix: BEGAN,
            steady: 100,
        })))
    }

    fn pass(&self, seconds: i64) {
        self.0.send_modify(|clock| {
            clock.unix += seconds;
            clock.steady += seconds;
        });
    }
}

impl Time for Hand {
    fn now(&self) -> Clock {
        *self.0.borrow()
    }

    fn reach(&self, steady: i64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let mut clock = self.0.subscribe();
        Box::pin(async move {
            let _ = clock.wait_for(|clock| clock.steady >= steady).await;
        })
    }
}

/// Accounts and sites.
#[derive(Default)]
struct FakeNas {
    /// This question about the account `unlucky` panics, counted from now; 0 for
    /// none.
    panics: AtomicUsize,
    /// Questions about this account take as long as somebody likes.
    gate: Gate,
    /// Where the logins are.
    store: Mutex<Option<Store>>,
}

impl Host for FakeNas {
    fn is_admin(&self, account: &str) -> bool {
        self.gate.pass(account);
        let count = |left: usize| left.checked_sub(1);
        let panics = account == "unlucky"
            && self
                .panics
                .try_update(Ordering::Relaxed, Ordering::Relaxed, count)
                == Ok(1);
        assert!(!panics, "nobody thought of this");
        account == "admin"
    }

    fn shown_folder(&self, _: &str, folder: &str) -> String {
        folder.trim_start_matches("/share/").to_owned()
    }
}

impl Sites for FakeNas {
    fn resolve(&self, task: Arc<Task>) -> Resolving {
        Box::pin(async move {
            assert_ne!(task.options.hoster, "panics", "nobody thought of this");
            if task.options.hoster == "hangs" {
                std::future::pending::<()>().await;
            }
            Ok(Resolved {
                url: "https://cdn.example/1".to_owned(),
                ..Resolved::default()
            })
        })
    }

    fn login(&self, task: &Task) -> Option<(String, String)> {
        let (store, name) = (self.store.lock().unwrap().clone()?, login_of(&task.hash));
        let secret = store.read(move |db| db.secret(&name)).wait().ok()??;
        let (user, password) = secret.split_once('\0')?;
        Some((user.to_owned(), password.to_owned()))
    }
}

/// A daemon, and the world around it that outlives it.
struct World {
    folder: PathBuf,
    time: Hand,
    disk: Arc<Mutex<Disk>>,
    gate: Arc<Gate>,
    nas: Arc<FakeNas>,
    net: Net,
    urls: Arc<FakeEngine>,
    bt: Arc<FakeEngine>,
    faults: Faults,
    settings: Settings,
    ticks: bool,
    dev: bool,
    running: Option<Running>,
}

struct Running {
    handle: Handle,
    store: Store,
    files: Arc<FakeFiles>,
}

impl World {
    /// With nothing in it, and engines that are there.
    async fn new() -> World {
        let mut world = World::unstarted();
        world.start().await;
        world.settle().await;
        world
    }

    fn unstarted() -> World {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!("dc-coordinator-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let disk = Arc::default();
        static ROOTS: LazyLock<Roots> = LazyLock::new(|| Roots::load(Path::new("none")));
        let net = Net::new(ROOTS.clone());
        let world = World {
            folder,
            time: Hand::new(),
            urls: FakeEngine::new("builtin", &disk, &net),
            bt: FakeEngine::new("libtorrent", &disk, &net),
            disk,
            gate: Arc::default(),
            nas: Arc::default(),
            net,
            faults: Faults::default(),
            settings: Settings {
                disk_low_mb: 0,
                ..Settings::new(MemoryProfile::Normal, DOWNLOAD)
            },
            ticks: false,
            dev: false,
            running: None,
        };
        world.urls.connect();
        world.bt.connect();
        world
    }

    fn database(&self) -> PathBuf {
        self.folder.join("dc.db")
    }

    fn torrent_dir(&self) -> PathBuf {
        self.folder.join("torrents")
    }

    async fn start(&mut self) {
        let store = Store::open_with(&self.database(), self.faults.clone()).unwrap();
        *self.nas.store.lock().unwrap() = Some(store.clone());
        let files = FakeFiles::new(&self.disk, &store, &self.gate, &self.time);
        let row = store.read(|db| db.setting("config")).await.unwrap();
        let rows = store.read(|db| Ok((db.tasks()?, db.removed_tasks(None, 1000)?)));
        let (listed, removed) = rows.await.unwrap();
        for row in listed.into_iter().chain(removed) {
            let (added, gone) = (row.created_at - BEGAN, row.removed_at.max(BEGAN) - BEGAN);
            let line = format!("stored: {} of {added}, removed {gone}", row.hash);
            self.disk().tell(&line);
        }
        let handle = Handle::start(Setup {
            store: store.clone(),
            settings: Settings::load(row.as_deref(), &self.settings, true),
            memory: MemoryProfile::Normal,
            urls: Some(self.urls.clone()),
            torrents: Some(self.bt.clone()),
            files: files.clone(),
            sites: self.nas.clone(),
            host: self.nas.clone(),
            net: self.net.clone(),
            torrent_dir: self.torrent_dir(),
            time: Arc::new(self.time.clone()),
            dev: self.dev,
            ticks: self.ticks,
        });
        self.running = Some(Running {
            handle: handle.await.unwrap(),
            store,
            files,
        });
    }

    fn running(&self) -> &Running {
        self.running.as_ref().unwrap()
    }

    fn handle(&self) -> &Handle {
        &self.running().handle
    }

    fn store(&self) -> &Store {
        &self.running().store
    }

    fn disk(&self) -> MutexGuard<'_, Disk> {
        self.disk.lock().unwrap()
    }

    /// The daemon is killed. What it had handed to the database is stored, but
    /// for the last of it when `loses`.
    /// The engines did `heard` more things it asked for.
    async fn crash(&mut self, loses: bool, heard: usize) {
        let Running {
            handle,
            store,
            files,
        } = self.running.take().unwrap();
        files.die();
        if loses {
            self.faults.fail_commits(1);
        }
        drop(handle);
        yields(5).await;
        self.urls.lose_daemon(heard);
        self.bt.lose_daemon(heard);
        self.gate.open();
        // Blocks until all is written
        store.close();
        self.faults.fail_commits(0);
    }

    /// The daemon is stopped as it should be.
    async fn stop(&mut self) {
        let Running { handle, store, .. } = self.running.take().unwrap();
        handle.stop().await;
        store.close();
    }

    /// The same, unless something is held up.
    async fn settle_unless_held(&self) {
        let handle = self.handle();
        for _ in 0..20 {
            yields(5).await;
            if handle.is_idle() {
                return;
            }
            tokio::time::sleep(Duration::from_micros(100)).await;
        }
    }

    /// Waits until nothing goes on any more that ends by itself.
    async fn settle(&self) {
        let handle = self.handle();
        let began = Instant::now();
        loop {
            let rounds = handle.pulse().rounds;
            yields(12).await;
            let is_idle = handle.is_idle();
            if is_idle && handle.pulse().rounds == rounds {
                return;
            }
            let more = handle.pulse().rounds - rounds;
            let waited = began.elapsed();
            assert!(
                waited < PATIENCE,
                "restless: {more} rounds, idle: {is_idle}"
            );
            if !is_idle {
                tokio::time::sleep(Duration::from_micros(200)).await;
            }
        }
    }

    /// Waits in real time, while other threads do something.
    async fn wait_for(&self, is_so: impl Fn() -> bool) {
        let began = Instant::now();
        while !is_so() {
            assert!(began.elapsed() < PATIENCE, "it never comes to that");
            self.wait_a_little().await;
        }
    }

    async fn wait_a_little(&self) {
        yields(5).await;
        tokio::time::sleep(Duration::from_millis(1)).await;
        yields(5).await;
    }

    /// Lets time pass, a second at a time as far as the engines are concerned.
    async fn pass(&self, seconds: i64) {
        for _ in 0..seconds {
            self.urls.pass(1);
            self.bt.pass(1);
            self.time.pass(1);
            self.settle().await;
        }
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        self.handle().snapshot()
    }

    fn task(&self, hash: &str) -> Arc<Task> {
        let snapshot = self.snapshot();
        snapshot
            .task(hash)
            .unwrap_or_else(|| panic!("no {hash}"))
            .clone()
    }

    fn state(&self, hash: &str) -> &'static str {
        self.task(hash).state.name()
    }

    async fn add(&self, hash: &str, kind: Kind) -> Handed {
        self.handle().add(self.new_task(hash, kind)).await.unwrap()
    }

    fn new_task(&self, hash: &str, kind: Kind) -> NewTask {
        let mut new = new_task(hash, kind);
        new.task.created_at = self.time.now().unix;
        new
    }

    /// Adds a torrent with its file, and returns its id.
    async fn add_torrent(&self, content: &[u8]) -> String {
        let torrent = Torrent::parse(content).unwrap();
        let hash = torrent.info_hash().to_owned();
        let held = self.handle().torrents().save(&hash, content).unwrap();
        let mut new = self.new_task(&hash, Kind::Bt);
        new.task.source = "movie.torrent".to_owned();
        new.torrent = Some((held, Facts::new(&torrent)));
        self.handle().add(new).await.unwrap();
        hash
    }

    async fn command(&self, hash: &str, command: Command) {
        self.handle().command(hash, command).await.unwrap();
    }

    /// The names of the events of a task, in their order.
    async fn told(&self, hash: &str) -> Vec<String> {
        let events = self.events().await.into_iter();
        let events = events.filter(|event| event.task.as_ref().is_some_and(|t| t.id == hash));
        events.map(|event| event.kind).collect()
    }

    async fn events(&self) -> Vec<EventRecord> {
        let read = self.store().read(|db| db.events_after(0, 1_000_000)).await;
        read.unwrap().into_iter().map(EventRecord::from).collect()
    }

    fn check(&self) {
        let complaints = &self.disk().complaints;
        assert!(complaints.is_empty(), "{complaints:#?}");
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // Or threads that wait there would never end
        self.gate.open();
        if std::thread::panicking() {
            let disk = self.disk.lock().unwrap_or_else(PoisonError::into_inner);
            println!("{}", disk.trace.join("\n"));
        }
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn hash(number: usize) -> String {
    format!("{number:040x}")
}

fn new_task(hash: &str, kind: Kind) -> NewTask {
    let source = match kind {
        Kind::Bt => format!("magnet:?xt=urn:btih:{hash}"),
        Kind::Http | Kind::Ftp => format!("https://files.example/{hash}"),
    };
    let new = New {
        hash: hash.to_owned(),
        owner: "admin".to_owned(),
        kind,
        source,
        name: "movie".to_owned(),
        temp_dir: DOWNLOAD.to_owned(),
        metadata: kind == Kind::Bt,
        ..New::default()
    };
    NewTask {
        task: Task::new(new, AutoRemove::Never, 0, BEGAN),
        files: Vec::new(),
        torrent: None,
        login: None,
        log: Vec::new(),
    }
}

/// The content of a `.torrent` file. Those with different numbers are different
/// torrents of the same file.
fn torrent(number: i64) -> Vec<u8> {
    let tracker = ["https://one.example/", "https://two.example/"][number as usize - 1];
    let length = number << 20;
    let pieces = "x".repeat((SIZE / length * 20) as usize);
    let torrent = format!(
        "d8:announce{}:{tracker}4:infod6:lengthi{SIZE}e4:name5:movie12:piece lengthi{length}e\
         6:pieces{}:{pieces}ee",
        tracker.len(),
        pieces.len(),
    );
    torrent.into_bytes()
}

fn pause() -> Command {
    Command::Pause {
        minutes: 0,
        by: "user".to_owned(),
    }
}

fn resume() -> Command {
    Command::Resume {
        by: "user".to_owned(),
    }
}

fn remove(delete_data: bool) -> Command {
    Command::Remove { delete_data }
}

async fn yields(count: usize) {
    for _ in 0..count {
        tokio::task::yield_now().await;
    }
}

/// A database with whatever this writes in it.
fn prepared(path: &Path, write: impl FnOnce(&mut dcd_store::Batch)) {
    let store = Store::open(path).unwrap();
    let mut batch = dcd_store::Batch::new();
    write(&mut batch);
    store.write(batch).wait().unwrap();
    store.close();
}

#[tokio::test]
async fn a_download_goes_its_way() {
    let world = World::new().await;
    let (url, torrent) = (hash(1), hash(2));
    world.add(&url, Kind::Http).await;
    world.add(&torrent, Kind::Bt).await;
    world.pass(2).await;
    assert_eq!(world.state(&url), "downloading");
    assert_eq!(world.state(&torrent), "metadata");
    world.pass(80).await;
    assert_eq!(world.state(&url), "done");
    assert_eq!(world.state(&torrent), "done");
    let expected = ["task.added", "task.started", "task.completed"];
    assert_eq!(world.told(&url).await, expected);
    let told = world.told(&torrent).await;
    assert_eq!(told[..3], expected);
    assert_eq!(told[3..], ["task.seeding_finished"]);
    let disk = world.disk();
    assert!(disk.work.is_empty(), "{:?}", disk.work);
    assert_eq!(disk.arrived.len(), 2);
    drop(disk);
    world.check();
}
