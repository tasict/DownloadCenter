//! The whole engine with the dc-bt in `$DC_BT`: what the rest of the daemon
//! relies on.

mod adding;
mod back;
mod certificates;
mod cost;
mod files;
pub mod guard;
mod idle;
mod life;
mod links;
mod many;
pub mod sources;
mod takeover;
mod threads;

use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use dcd_engine::{
    Add, Added, Command, Connection, Engine, Error, Folder, Global, Health, Status, Terms,
};
use dcd_net::{Lookup, Net, Roots};
use dcd_sidecar::Patience;
use tokio::time::{Instant, sleep, timeout};

use super::real::folder;
use super::world::Scratch;
use crate::engine::PATIENCE;
use crate::program::USER;
use crate::{Session, TorrentEngine};

pub const SOON: Duration = Duration::from_secs(30);
/// Of tests with several starts and downloads.
pub const TEST: Duration = Duration::from_secs(150);

/// Settings that stay away from the network, but for loopback.
pub fn global() -> Global {
    Global {
        port_from: 27430,
        port_to: 27439,
        memory_profile: "normal".to_owned(),
        ..Global::default()
    }
}

/// No waiting where it only makes a test longer.
pub fn hasty() -> Patience {
    Patience {
        restart: Duration::from_millis(50),
        longest: Duration::from_millis(500),
        ..PATIENCE
    }
}

fn net() -> Net {
    let lookup: Lookup = Arc::new(|_| Box::pin(std::future::ready(Err(io::Error::other("no")))));
    let own = Arc::new(|| Ok(Vec::<IpAddr>::new()));
    Net::with(Roots::load(Path::new("/nonexistent")), lookup, own)
}

/// The daemon's side with a dc-bt of its own.
pub struct Bt {
    pub engine: TorrentEngine,
    pub session: Session,
}

/// The folder with the daemon's data.
pub fn data() -> Scratch {
    let data = Scratch::new();
    for name in ["logs", "run", "torrents"] {
        fs::create_dir(data.join(name)).unwrap();
    }
    data
}

pub fn start(program: &Path, data: &Path, global: Global) -> TorrentEngine {
    let user = dcd_sidecar::account(program, USER);
    assert_eq!(user.user, Some(USER), "{:?}", user.why_root);
    TorrentEngine::with(program, data, user, global, net(), hasty())
}

/// The connection that comes after this one.
pub async fn up(engine: &TorrentEngine, last: Option<&Session>) -> Session {
    let mut health = engine.health();
    let is_next = |session: &Session| last.is_none_or(|last| !session.is(last));
    let find = async {
        loop {
            health.borrow_and_update();
            if let Some(session) = engine.session().filter(is_next) {
                return session;
            }
            health.changed().await.unwrap();
        }
    };
    let session = timeout(SOON, find).await;
    session.expect("dc-bt is not up")
}

impl Bt {
    pub async fn new(program: &Path, data: &Path) -> Bt {
        Bt::with(program, data, global()).await
    }

    pub async fn with(program: &Path, data: &Path, global: Global) -> Bt {
        let engine = start(program, data, global);
        let session = up(&engine, None).await;
        Bt { engine, session }
    }

    /// Waits for the dc-bt that comes after this one.
    pub async fn next(&mut self) {
        self.session = up(&self.engine, Some(&self.session)).await;
    }

    pub async fn add(&self, add: Add) -> Result<Added, Error> {
        self.session.add(add, admin()).await
    }

    /// Adds a torrent and starts it, as the core does.
    pub async fn run(&self, add: Add) -> String {
        let reference = self.add(add).await.unwrap().reference;
        self.ask(&reference, Command::Resume).await;
        reference
    }

    pub async fn ask(&self, torrent: &str, command: Command) {
        assert_eq!(self.session.command(torrent, command).await, Ok(true));
    }

    pub async fn remove(&self, torrent: &str, comes_back: bool) -> Result<bool, Error> {
        let remove = Command::Remove { comes_back };
        self.session.command(torrent, remove).await
    }

    pub async fn status(&self, torrent: &str) -> Arc<Status> {
        self.session.status(torrent).await.unwrap()
    }

    /// Waits for something to become true of a torrent.
    pub async fn until(
        &self,
        torrent: &str,
        what: &str,
        is: impl Fn(&Status) -> bool,
    ) -> Arc<Status> {
        let begun = Instant::now();
        loop {
            let status = self.session.status(torrent).await;
            if let Ok(status) = &status
                && is(status)
            {
                return status.clone();
            }
            assert!(begun.elapsed() < SOON, "not in time: {what}: {status:?}");
            sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn written(&self, torrent: &str) -> Arc<Status> {
        self.until(torrent, "it is written", |status| status.written)
            .await
    }

    pub async fn stop(self) {
        timeout(SOON, self.engine.stop())
            .await
            .expect("it does not end");
        assert!(self.engine.session().is_none());
    }

    /// The process there is now.
    pub fn pid(data: &Path) -> i32 {
        let pid = fs::read_to_string(data.join("run/dc-bt.pid")).unwrap();
        pid.split_whitespace().next().unwrap().parse().unwrap()
    }
}

pub fn admin() -> Terms {
    Terms {
        admin: true,
        ..Terms::default()
    }
}

/// An add as the core makes them for a new task, into a folder that is made for
/// it.
pub fn request(torrent: &(Vec<u8>, String), dir: &Path) -> Add {
    let opened = folder(dir);
    Add {
        hash: torrent.1.clone(),
        torrent: torrent.0.clone(),
        folder: Some(Folder {
            opened: Arc::new(opened),
            path: dir.to_str().unwrap().to_owned(),
            top: String::new(),
            has_theirs: false,
        }),
        ..Add::default()
    }
}

/// Puts the data of a torrent into its folder, as the core gives it to dc-bt.
pub fn put(path: &Path, content: &[u8]) {
    let own = |path: &Path| std::os::unix::fs::chown(path, Some(USER), Some(USER)).unwrap();
    let folder = path.parent().unwrap();
    if !folder.exists() {
        fs::create_dir(folder).unwrap();
        own(folder);
    }
    fs::write(path, content).unwrap();
    own(path);
}

/// What only the account of a program may read about it.
pub fn seen(pid: i32, name: &str) -> String {
    use std::os::unix::process::CommandExt;
    let mut cat = std::process::Command::new("cat");
    cat.arg(format!("/proc/{pid}/{name}")).uid(USER).gid(USER);
    let output = cat.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

pub fn log_of(data: &Path) -> String {
    fs::read_to_string(data.join("logs/dc-bt.log")).unwrap_or_default()
}

pub fn is_up(health: &Health) -> bool {
    matches!(health, Health::Up(_))
}

pub fn kill(pid: i32) {
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
}
