//! A NAS with a coordinator, and engines that never answer.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use dcd_engine::{
    Add, Answer, Caps, Connection, Engine, Global, Health, Peer, Status, Statuses, Terms, Tracker,
};
use dcd_net::Net;
use dcd_store::Store;
use dcd_torrent::Torrent;
use dcd_trackers::Judge;
use tokio::sync::watch;

use super::super::{
    Added, Adder, Asking, Choices, Found, HosterLink, Links, Prober, Refused, Setup, Ways, Who,
};
use super::server;
use crate::coordinator::{self, Handle, Host, Resolving, Sites, Snapshot, SystemClocks};
use crate::error::Error;
use crate::files::tests::world::World as Nas;
use crate::memory::MemoryProfile;
use crate::settings::Settings;
use crate::step;
use crate::task::Task;

pub struct World {
    pub nas: Nas,
    pub adder: Adder,
    pub handle: Handle,
    store: Store,
    pub net: Net,
    pub urls: Arc<Still>,
    pub links: Arc<Shelf>,
    pub prober: Arc<Seeker>,
    pub public: Arc<Mutex<Vec<String>>>,
    folder: PathBuf,
}

impl World {
    /// `None` without volumes.
    pub async fn new() -> Option<World> {
        World::with(|_| ()).await
    }

    /// The engine for URLs is not there yet.
    pub async fn unconnected() -> Option<World> {
        World::build(|_| (), false).await
    }

    pub async fn with(change: impl FnOnce(&mut Settings)) -> Option<World> {
        World::build(change, true).await
    }

    async fn build(change: impl FnOnce(&mut Settings), is_up: bool) -> Option<World> {
        let nas = Nas::new()?;
        let folder = folder("adding");
        let mut settings = Settings::new(MemoryProfile::Normal, &text(&nas.download()));
        settings.disk_low_mb = 0;
        change(&mut settings);
        let store = Store::open(&folder.join("dc.db")).unwrap();
        let every = Caps {
            urls: true,
            ftp: true,
            sftp: true,
            ..Caps::default()
        };
        let urls = Still::new("builtin", every);
        let bt = Still::new(
            "libtorrent",
            Caps {
                torrents: true,
                move_while_seeding: true,
                adopt_data: true,
                ..Caps::default()
            },
        );
        if is_up {
            urls.connect();
        }
        bt.connect();
        let others = Arc::new(Others);
        let time = Arc::new(SystemClocks::new());
        let net = net();
        let handle = Handle::start(coordinator::Setup {
            store: store.clone(),
            settings: Settings::load(None, &settings, true),
            memory: MemoryProfile::Normal,
            urls: Some(urls.clone()),
            torrents: Some(bt),
            files: Arc::new(nas.files.clone()),
            sites: others.clone(),
            host: others,
            net: net.clone(),
            torrent_dir: folder.join("torrents"),
            time: time.clone(),
            dev: true,
            ticks: false,
        });
        let handle = handle.await.unwrap();
        // Until the engines are known
        let mut snapshots = handle.watch();
        let is_known = |engine: &coordinator::EngineView| engine.up || !is_up && !engine.torrents;
        let known = snapshots.wait_for(|snapshot| snapshot.engines.iter().all(is_known));
        assert!(known.await.is_ok());
        let public: Arc<Mutex<Vec<String>>> = Arc::default();
        let list = public.clone();
        let links = Arc::new(Shelf::default());
        let prober = Arc::new(Seeker::default());
        let adder = Adder::new(Setup {
            handle: handle.clone(),
            files: nas.files.clone(),
            net: net.clone(),
            judge: Judge::with(server::no_roots(), server::lookup(NAMES), server::own()),
            public_trackers: Box::new(move || list.lock().unwrap().clone()),
            links: links.clone(),
            prober: prober.clone(),
            probe_dir: folder.join("probe"),
            time,
        });
        Some(World {
            nas,
            adder,
            handle,
            store,
            net,
            urls,
            links,
            prober,
            public,
            folder,
        })
    }

    pub async fn link(&self, link: &str, choices: &Choices) -> Result<Added, Refused> {
        let outcomes = self.adder.add(vec![link.to_owned()], choices.clone());
        outcomes.await.remove(0).result
    }

    pub async fn torrent(&self, content: &[u8], choices: &Choices) -> Result<Added, Refused> {
        let torrent = Torrent::parse(content).unwrap();
        self.adder.add_torrent(torrent, choices).await
    }

    /// The task once it is in the list.
    pub fn task(&self, id: &str) -> Arc<Task> {
        self.snapshot().task(id).expect("no such task").clone()
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.handle.snapshot()
    }

    pub fn torrent_file(&self, id: &str) -> Vec<u8> {
        fs::read(self.folder.join("torrents").join(format!("{id}.torrent"))).unwrap()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // Or it goes on making folders while the volumes are emptied
        let runtime = tokio::runtime::Handle::current();
        tokio::task::block_in_place(|| runtime.block_on(self.handle.stop()));
        self.store.close();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

pub fn folder(name: &str) -> PathBuf {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let name = format!("dc-{name}-{}-{number}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    folder
}

pub fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// The administrator, in the web interface.
pub fn admin() -> Choices {
    Choices {
        who: Who {
            owner: "admin".to_owned(),
            admin: true,
            all_tasks: true,
            by_program: false,
            ways: Ways::ALL,
        },
        auto_remove: "default".to_owned(),
        caller: "Web".to_owned(),
        ..Choices::default()
    }
}

/// A regular user, in the web interface.
pub fn user(name: &str) -> Choices {
    let mut choices = admin();
    choices.who = Who {
        owner: name.to_owned(),
        admin: false,
        all_tasks: false,
        ..choices.who
    };
    choices
}

/// The administrator, through a token that sees only their own tasks.
pub fn program() -> Choices {
    let mut choices = admin();
    choices.who.by_program = true;
    choices.who.all_tasks = false;
    choices
}

pub fn refusal(result: Result<Added, Refused>) -> Error {
    result.expect_err("it was added").error
}

/// A torrent with these files, in a folder of that name unless there is only
/// one that is called like it.
pub fn torrent(name: &str, files: &[(&str, i64)], tracker: &str, is_private: bool) -> Vec<u8> {
    let string = |text: &str| format!("{}:{text}", text.len());
    let mut info = String::from("d");
    match files {
        [(file, size)] if *file == name => info += &format!("6:lengthi{size}e"),
        files => {
            info += "5:filesl";
            for (path, size) in files {
                let parts: String = path.split('/').map(string).collect();
                info += &format!("d6:lengthi{size}e4:pathl{parts}ee");
            }
            info += "e";
        }
    }
    info += &format!(
        "4:name{}12:piece lengthi1048576e6:pieces20:{}",
        string(name),
        "x".repeat(20)
    );
    if is_private {
        info += "7:privatei1e";
    }
    info += "e";
    format!("d8:announce{}4:info{info}e", string(tracker)).into_bytes()
}

pub fn hash_of(content: &[u8]) -> String {
    Torrent::parse(content).unwrap().info_hash().to_owned()
}

/// An engine that takes what it gets, and never answers.
pub struct Still {
    name: &'static str,
    caps: Caps,
    health: watch::Sender<Health>,
}

impl Still {
    fn new(name: &'static str, caps: Caps) -> Arc<Still> {
        let health = watch::Sender::new(Health::Starting);
        Arc::new(Still { name, caps, health })
    }

    pub fn connect(&self) {
        let up = Health::Up(Arc::new(Silence(self.caps)));
        self.health.send_replace(up);
    }
}

impl Engine for Still {
    fn name(&self) -> &'static str {
        self.name
    }

    fn health(&self) -> watch::Receiver<Health> {
        self.health.subscribe()
    }

    fn apply(&self, _: Global) {}
}

struct Silence(Caps);

impl Connection for Silence {
    fn caps(&self) -> Caps {
        self.0
    }

    fn add(&self, _: Add, _: Terms) -> Answer<dcd_engine::Added> {
        Box::pin(std::future::pending())
    }

    fn command(&self, _: &str, _: dcd_engine::Command) -> Answer<bool> {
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

/// A file hoster at `https://shelf.example/`.
#[derive(Default)]
pub struct Shelf {
    pub answer: Mutex<Option<Result<Option<Found>, Error>>>,
    pub asked: Mutex<Vec<HosterLink>>,
}

impl Shelf {
    pub fn says(&self, answer: Result<Option<Found>, Error>) {
        *self.answer.lock().unwrap() = Some(answer);
    }
}

impl Links for Shelf {
    fn services_of(&self, links: Vec<String>) -> Asking<Vec<Option<String>>> {
        let is_ours = |link: &String| link.starts_with("https://shelf.example/");
        let services = links.iter();
        let services = services.map(|link| is_ours(link).then(|| "shelf".to_owned()));
        Box::pin(std::future::ready(Ok(services.collect())))
    }

    fn resolve(&self, link: HosterLink) -> Asking<Option<Found>> {
        self.asked.lock().unwrap().push(link);
        let answer = self.answer.lock().unwrap().clone();
        Box::pin(std::future::ready(answer.expect("nobody should ask")))
    }
}

pub fn found(url: &str, name: &str, size: i64) -> Found {
    Found {
        at: step::Resolved {
            url: url.to_owned(),
            account: "a1".to_owned(),
            ..step::Resolved::default()
        },
        name: name.to_owned(),
        size,
    }
}

/// The part of an engine that looks for the files of magnet links.
#[derive(Default)]
pub struct Seeker {
    pub state: Mutex<Seeking>,
}

#[derive(Default)]
pub struct Seeking {
    /// The torrents there are.
    pub known: HashMap<String, Vec<u8>>,
    /// Those that are being looked for, and where.
    pub probes: HashMap<String, PathBuf>,
    pub asked: Vec<(String, bool)>,
    pub ended: Vec<String>,
    pub away: bool,
    /// It has the torrent for a task.
    pub busy: bool,
    pub fails: bool,
}

impl Seeker {
    pub fn state(&self) -> MutexGuard<'_, Seeking> {
        self.state.lock().unwrap()
    }
}

impl Prober for Seeker {
    fn probe(&self, magnet: &str, dir: &Path, guard: bool) -> Answer<bool> {
        let mut state = self.state();
        let hash = dcd_torrent::Magnet::parse(magnet)
            .unwrap()
            .info_hash()
            .to_owned();
        let answer = if state.away {
            Err(dcd_engine::Error::Unreachable)
        } else if state.busy {
            Ok(false)
        } else {
            assert!(dir.is_dir(), "{} is not there", dir.display());
            state.asked.push((magnet.to_owned(), guard));
            state.probes.insert(hash, dir.to_owned());
            Ok(true)
        };
        Box::pin(std::future::ready(answer))
    }

    fn status(&self, info_hash: &str) -> Answer<Arc<Status>> {
        let mut state = self.state();
        let answer = if state.away {
            Err(dcd_engine::Error::Unreachable)
        } else if let Some(dir) = state.probes.get(info_hash) {
            let is_known = state.known.get(info_hash).inspect(|content| {
                fs::write(dir.join(format!("{info_hash}.torrent")), content).unwrap();
            });
            if is_known.is_some() {
                state.probes.remove(info_hash);
                Err(dcd_engine::Error::NotFound)
            } else if state.fails {
                Ok(Arc::new(Status {
                    state: dcd_engine::State::Error,
                    ..Status::default()
                }))
            } else {
                Ok(Arc::default())
            }
        } else {
            Err(dcd_engine::Error::NotFound)
        };
        Box::pin(std::future::ready(answer))
    }

    fn end(&self, info_hash: &str) -> Answer<()> {
        let mut state = self.state();
        state.ended.push(info_hash.to_owned());
        state.probes.remove(info_hash);
        Box::pin(std::future::ready(Ok(())))
    }
}

/// `inside.example` is this NAS.
pub fn net() -> Net {
    server::net(NAMES)
}

const NAMES: &[(&str, &[&str])] = &[
    ("inside.example", &["10.77.0.1"]),
    ("files.example", &["93.184.215.14"]),
];
