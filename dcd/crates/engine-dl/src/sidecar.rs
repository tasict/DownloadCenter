//! dc-dl, the program that does the transfers, as this engine runs it: as a user
//! that owns nothing, only while there are transfers, and with nothing but its
//! connection to dcd and the files it is given.

use std::fs::{self, DirBuilder, File};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use dcd_engine::code;
use dcd_logs::log;
use dcd_net::Net;
use dcd_sidecar::{
    Account, Busy, CapabilitySet, FOR_OWNERS, Family, Health, Limit, Patience, Program, Resource,
    Rules, Runs, Service, Sign, Signal, Supervisor, Unfit, Up,
};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::task::spawn_blocking;

use crate::failure::{Failure, error_words};
use crate::session::{Session, Share, Transfer};
use crate::wire::{About, Ask};

/// The user dc-dl runs as, and the one for a development instance: programs of
/// the same user can reach each other.
const USER: u32 = 59997;
const DEVELOPER: u32 = 59993;
/// The memory for data on its way to the disk, for all transfers together.
const BUFFERS: u64 = 32 << 20;
const FEW_BUFFERS: u64 = 4 << 20;

pub(crate) const PATIENCE: Patience = Patience {
    answer: Duration::from_secs(10),
    look: Duration::from_secs(10),
    // The loop that answers never waits for a disk or a server
    silence: Duration::from_secs(30),
    sign: Sign::Answer,
    restart: Duration::from_secs(2),
    longest: Duration::from_secs(60),
    end: Duration::from_secs(2),
};
pub(crate) const RUNS: Runs = Runs::WhenNeeded(Duration::from_secs(60));

/// What dc-dl is started with.
pub(crate) struct DcDl {
    path: PathBuf,
    data: PathBuf,
    net: Net,
    user: Account,
    buffers: u64,
    families: Vec<Family>,
    /// The certificate authorities for the next start.
    authorities: Mutex<Option<File>>,
    /// Where they are from, when that was said last.
    said: Mutex<String>,
}

impl DcDl {
    /// `data` is the data folder of the package.
    pub fn new(path: &Path, data: &Path, net: Net, low_memory: bool, development: bool) -> DcDl {
        DcDl {
            path: path.to_owned(),
            data: data.to_owned(),
            net,
            user: dcd_sidecar::account(path, if development { DEVELOPER } else { USER }),
            buffers: if low_memory { FEW_BUFFERS } else { BUFFERS },
            // Netlink tells it the addresses of the NAS, which most transfers
            // must not reach
            families: vec![Family::Inet, Family::Inet6, Family::Netlink],
            authorities: Mutex::new(None),
            said: Mutex::new(String::new()),
        }
    }

    #[cfg(test)]
    pub fn without(mut self, family: Family) -> DcDl {
        self.families.retain(|one| *one as u32 != family as u32);
        self
    }

    pub fn rules(&self, runs: Runs, patience: Patience) -> Rules {
        Rules {
            subject: "url engine",
            runs,
            patience,
            pid_file: self.data.join("run/dc-dl.pid"),
        }
    }

    /// Writes all certificate authorities into a file only dc-dl gets to see.
    async fn write_authorities(&self) -> io::Result<()> {
        let (roots, folder) = (self.net.roots().clone(), self.data.join("run"));
        let (from, file) = spawn_blocking(move || {
            // Where dc-dl listened up to 1.x
            let _ = fs::remove_file(folder.join("dc-dl.sock"));
            let bundle = roots.bundle();
            Ok::<_, io::Error>((bundle.to_string(), share(&folder, &bundle.pem)?))
        })
        .await
        .map_err(io::Error::other)??;
        *lock(&self.authorities) = Some(file);
        let mut said = lock(&self.said);
        if *said != from {
            log!("url engine: certificate authorities: {from}");
            *said = from;
        }
        Ok(())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A file with this content that has no name any more. libcurl opens it by the
/// number of the descriptor, and the kernel asks then whether dc-dl may read it:
/// so everybody may, but nobody else can get into the folder where it was.
fn share(folder: &Path, content: &[u8]) -> io::Result<File> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    let path = folder.join("dc-dl-ca.pem");
    let remove = || match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    remove()?;
    let mut options = File::options();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&path)?;
    // Whatever the umask is
    file.set_permissions(fs::Permissions::from_mode(0o644))?;
    file.write_all(content)?;
    let file = File::open(&path)?;
    remove()?;
    Ok(file)
}

impl Service for DcDl {
    const NAME: &'static str = "dc-dl";
    type Session = Session;
    type About = About;

    async fn program(&self) -> Result<Program, String> {
        self.write_authorities()
            .await
            .map_err(|e| format!("dc-dl: start: {}", error_words(&e)))?;
        Ok(Program {
            name: Self::NAME,
            path: self.path.clone(),
            arguments: Vec::new(),
            log: self.data.join("logs/dc-dl.log"),
            user: self.user.clone(),
            keep: CapabilitySet::empty(),
            limits: vec![
                (Resource::CoreFile, Limit::both(0)),
                // Two connections, a file and what looks up names, for each
                // transfer there can be
                (Resource::OpenFiles, Limit::both(2048)),
            ],
            at_the_end: Signal::KILL,
            families: self.families.clone(),
            refused: &FOR_OWNERS,
            writes_files: false,
            view: Some(self.data.join("run/dc-dl.view")),
        })
    }

    async fn greet(&self, link: UnixStream) -> Result<(Session, About), Unfit> {
        let authorities = lock(&self.authorities).take();
        let authorities = authorities.ok_or(io::Error::from(io::ErrorKind::NotFound))?;
        Session::greet(link, authorities, self.buffers).await
    }

    fn describe(&self, about: &About) -> String {
        format!("dc-dl {}, curl {}", about.version, about.curl)
    }

    async fn broken(&self, session: &Session) -> String {
        session.broken().await
    }

    async fn look(&self, session: &Session) {
        session.look().await;
    }

    async fn quit(&self, session: &Session) {
        session.close();
    }
}

pub(crate) struct Sidecar {
    source: Source,
    /// How long a transfer may be without an answer. A server that takes the
    /// connection and then says nothing would hold the task for ever.
    answer: Duration,
}

enum Source {
    Program(Supervisor<DcDl>),
    /// One that is not started here.
    #[cfg(test)]
    Attached(watch::Receiver<Health<DcDl>>),
}

/// dc-dl is needed, as long as this is kept.
pub(crate) struct Work(Option<Busy>);

impl Sidecar {
    pub fn start(program: DcDl, runs: Runs, patience: Patience, answer: Duration) -> Sidecar {
        let rules = program.rules(runs, patience);
        Sidecar {
            source: Source::Program(Supervisor::start(program, rules)),
            answer,
        }
    }

    #[cfg(test)]
    pub fn attached(health: watch::Receiver<Health<DcDl>>, answer: Duration) -> Sidecar {
        Sidecar {
            source: Source::Attached(health),
            answer,
        }
    }

    /// What it is, also while there is nothing to do for it; `None` while it
    /// cannot be used.
    pub fn about(&self) -> Option<Arc<About>> {
        match &*self.watch().borrow() {
            Health::Up(up) => Some(up.about.clone()),
            Health::Down(_) => None,
            Health::Starting | Health::Resting => match &self.source {
                Source::Program(supervisor) => supervisor.about(),
                #[cfg(test)]
                Source::Attached(_) => None,
            },
        }
    }

    /// To be told when it is started, and when it ends.
    pub fn watch(&self) -> watch::Receiver<Health<DcDl>> {
        match &self.source {
            Source::Program(supervisor) => supervisor.watch(),
            #[cfg(test)]
            Source::Attached(health) => health.clone(),
        }
    }

    /// Says that there will be transfers for a task, and waits until they can
    /// begin.
    pub async fn ready(&self, share: &Share) -> Result<Work, Failure> {
        self.up(share).await.map(|(work, _)| work)
    }

    async fn up(&self, share: &Share) -> Result<(Work, Up<DcDl>), Failure> {
        match &self.source {
            Source::Program(supervisor) => {
                let busy = supervisor.begin(share.name());
                let up = supervisor.ready(&busy).await.map_err(Failure::away)?;
                Ok((Work(Some(busy)), up))
            }
            #[cfg(test)]
            Source::Attached(health) => {
                let mut health = health.clone();
                let settled = |now: &Health<DcDl>| matches!(now, Health::Up(_) | Health::Down(_));
                match health.wait_for(settled).await.as_deref() {
                    Ok(Health::Up(up)) => Ok((Work(None), up.clone())),
                    Ok(Health::Down(why)) => Err(Failure::away(why.clone())),
                    _ => Err(Failure::away("dc-dl is not running".to_owned())),
                }
            }
        }
    }

    pub async fn transfer(&self, ask: &Ask, share: &Share) -> Result<Transfer, Failure> {
        let (Work(busy), up) = self.up(share).await?;
        let scheme = crate::request::scheme(&ask.url);
        if !up.about.protocols.contains(&scheme) {
            return Err(Failure::new(code::UNKNOWN, "unsupported protocol"));
        }
        up.session
            .transfer(ask, share, busy, up.process, self.answer)
            .await
    }

    /// Passes on that a task has another rate.
    pub fn tell_rate(&self, share: &Share) {
        if let Health::Up(up) = &*self.watch().borrow() {
            up.session.tell_rate(share);
        }
    }

    pub async fn stop(&self) {
        match &self.source {
            Source::Program(supervisor) => supervisor.stop().await,
            #[cfg(test)]
            Source::Attached(_) => {}
        }
    }
}
