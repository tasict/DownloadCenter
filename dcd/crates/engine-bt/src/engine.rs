//! dc-bt, the program that downloads torrents, as this engine runs it: always,
//! as a user that owns nothing but its own state, and with nothing but its
//! connection to dcd and the folders it is given.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use dcd_engine::{Engine, Global, Health};
use dcd_logs::log;
use dcd_net::Net;
use dcd_sidecar::{
    Account, Health as Sidecar, Patience, Program, Rules, Runs, Service, Sign, Supervisor, Unfit,
    split,
};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::task::spawn_blocking;

use crate::files::Passing;
use crate::session::{Around, Session, for_dc_bt};
use crate::settings::{is_low, ports};
use crate::state::{STATE, take_state};
use crate::wire::{About, Applied, LARGEST, PROTOCOL, Said, Say, Settings, read, read_hello};

/// The name of this engine in tasks and answers.
pub const NAME: &str = "libtorrent";

pub(crate) const PATIENCE: Patience = Patience {
    answer: Duration::from_secs(10),
    look: Duration::from_secs(10),
    // A disk that sleeps, and libtorrent has only one thread on some machines
    silence: Duration::from_secs(60),
    sign: Sign::Activity(Duration::from_secs(600)),
    restart: Duration::from_secs(2),
    longest: Duration::from_secs(60),
    // For the state of all torrents
    end: Duration::from_secs(30),
};

/// Whether there is a program that can be started.
pub fn is_installed(program: &Path) -> bool {
    let status = program.metadata();
    status.is_ok_and(|status| status.is_file() && status.permissions().mode() & 0o111 != 0)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What dc-bt is started with.
pub(crate) struct DcBt {
    path: PathBuf,
    data: PathBuf,
    user: Account,
    net: Net,
    around: Arc<Around>,
    global: Arc<Mutex<Global>>,
    /// The settings the next one is started for.
    next: Mutex<Global>,
    /// The certificate authorities for it.
    authorities: Mutex<Option<OwnedFd>>,
    /// Where they are from, when that was said last.
    said: Mutex<String>,
}

impl DcBt {
    /// Puts all certificate authorities into a file only dc-bt gets to see. It
    /// opens it once more by the number of the descriptor, so everybody may read
    /// it.
    async fn write_authorities(&self) -> io::Result<()> {
        let (roots, around) = (self.net.roots().clone(), self.around.clone());
        let writing = spawn_blocking(move || {
            let bundle = roots.bundle();
            let file = around.passing.give(bundle.pem.as_ref(), 0o644)?;
            Ok::<_, io::Error>((bundle.to_string(), file))
        });
        let (from, file) = writing.await.map_err(io::Error::other)??;
        *lock(&self.authorities) = Some(file);
        let mut said = lock(&self.said);
        if *said != from {
            log!("torrent engine: certificate authorities: {from}");
            *said = from;
        }
        Ok(())
    }
}

/// An error of the system in its own words.
fn words(error: &io::Error) -> String {
    let text = error.to_string();
    text.split(" (os error").next().unwrap_or(&text).to_owned()
}

impl Service for DcBt {
    const NAME: &'static str = "dc-bt";
    type Session = Session;
    type About = About;

    async fn program(&self) -> Result<Program, String> {
        let written = self.write_authorities().await;
        written.map_err(|e| format!("dc-bt: start: {}", words(&e)))?;
        let global = lock(&self.global).clone();
        let (first, _) = ports(&global);
        *lock(&self.next) = global;
        let user = self.user.clone();
        Ok(crate::program::program(
            &self.path,
            &self.data,
            user,
            is_low(first),
        ))
    }

    /// The state folder is only given to it now: nobody else has it any more.
    async fn greet(&self, link: UnixStream) -> Result<(Session, About), Unfit> {
        let authorities = lock(&self.authorities).take();
        let authorities = authorities.ok_or(io::Error::from(io::ErrorKind::NotFound))?;
        let (data, user) = (self.data.clone(), self.user.user);
        let taking = spawn_blocking(move || take_state(&data, user.unwrap_or(0)));
        let state = taking.await.map_err(io::Error::other)?;
        let state = state.map_err(|e| io::Error::other(format!("data/{STATE}: {e}")))?;
        let state = for_dc_bt(&state, &self.data.join(STATE))?.unwrap_or(state);

        let (mut reader, mut writer) = split(link, LARGEST);
        let gone = || io::Error::from(io::ErrorKind::UnexpectedEof);
        let text = |say: &Say<'_>| serde_json::to_vec(say).map_err(io::Error::other);
        let hello = text(&Say::Hello { protocol: PROTOCOL })?;
        writer
            .send(&hello, &[state.as_fd(), authorities.as_fd()])
            .await?;
        let about = read_hello(&reader.next().await?.ok_or_else(gone)?)?;
        let global = lock(&self.next).clone();
        let settings = Settings::new(&global, &about.libtorrent);
        writer.send(&text(&Say::Settings(&settings))?, &[]).await?;
        let answer = reader.next().await?.ok_or_else(gone)?;
        match read(&answer).map_err(Unfit::Answer)? {
            Said::Settings {
                result: Applied::Done,
            } => {}
            Said::Settings {
                result: Applied::Field(name),
            } => return Err(Unfit::Answer(format!("it refuses the setting {name}"))),
            _ => return Err(Unfit::Answer("no answer to the settings".to_owned())),
        }
        let around = self.around.clone();
        let session = Session::new(reader, writer, about.clone(), settings, around, 2);
        Ok((session, about))
    }

    fn describe(&self, about: &About) -> String {
        format!("dc-bt {}, libtorrent {}", about.version, about.libtorrent)
    }

    async fn broken(&self, session: &Session) -> String {
        session.broken().await
    }

    async fn look(&self, session: &Session) {
        session.look().await;
    }

    async fn quit(&self, session: &Session) {
        session.quit();
    }
}

/// The torrent engine. Dropping it ends dc-bt, without anybody waiting for that.
pub struct TorrentEngine {
    supervisor: Arc<Supervisor<DcBt>>,
    global: Arc<Mutex<Global>>,
    health: watch::Receiver<Health>,
    session: watch::Receiver<Option<Session>>,
    /// Told when the settings are others.
    changed: watch::Sender<()>,
}

impl TorrentEngine {
    /// Begins to keep dc-bt running. `None` when it is not installed. `data` is
    /// the folder with all of the daemon's data, `user` what
    /// [`account`](dcd_sidecar::account) says for [`USER`](crate::USER), or for
    /// [`DEVELOPER`](crate::DEVELOPER). Needs a tokio runtime.
    pub fn start(
        program: &Path,
        data: &Path,
        user: Account,
        global: Global,
        net: Net,
    ) -> Option<TorrentEngine> {
        let start = || TorrentEngine::with(program, data, user, global, net, PATIENCE);
        is_installed(program).then(start)
    }

    pub(crate) fn with(
        program: &Path,
        data: &Path,
        user: Account,
        global: Global,
        net: Net,
        patience: Patience,
    ) -> TorrentEngine {
        let supervisor: Arc<OnceLock<Weak<Supervisor<DcBt>>>> = Arc::default();
        let begin = {
            let supervisor = supervisor.clone();
            move |name: &str| Some(supervisor.get()?.upgrade()?.begin(name))
        };
        let next = Mutex::new(global.clone());
        let global = Arc::new(Mutex::new(global));
        let service = DcBt {
            path: program.to_owned(),
            data: data.to_owned(),
            user,
            net,
            around: Arc::new(Around {
                passing: Passing::new(data.join("run")),
                torrents: data.join("torrents"),
                begin: Box::new(begin),
            }),
            global: global.clone(),
            next,
            authorities: Mutex::new(None),
            said: Mutex::new(String::new()),
        };
        let rules = Rules {
            subject: "torrent engine",
            runs: Runs::Always,
            patience,
            pid_file: data.join("run/dc-bt.pid"),
        };
        let started = Arc::new(Supervisor::start(service, rules));
        let _ = supervisor.set(Arc::downgrade(&started));

        let (tell_health, health) = watch::channel(Health::Starting);
        let (tell_session, session) = watch::channel(None);
        let (changed, settings) = watch::channel(());
        let bridge = Bridge {
            of: started.watch(),
            supervisor: Arc::downgrade(&started),
            global: global.clone(),
            health: tell_health,
            session: tell_session,
        };
        tokio::spawn(bridge.run(settings));
        TorrentEngine {
            supervisor: started,
            global,
            health,
            session,
            changed,
        }
    }

    /// The connection there is now, for what only this engine can do.
    pub fn session(&self) -> Option<Session> {
        self.session.borrow().clone()
    }

    /// Lets dc-bt save its state and ends it, and returns when it is gone.
    pub async fn stop(&self) {
        self.supervisor.stop().await;
        let mut health = self.health.clone();
        // Until everybody can see it
        while health.changed().await.is_ok() {}
    }
}

impl Engine for TorrentEngine {
    fn name(&self) -> &'static str {
        NAME
    }

    fn health(&self) -> watch::Receiver<Health> {
        self.health.clone()
    }

    /// dc-bt takes them while it runs, or is started again when it cannot: for
    /// peer exchange, and for the client identity.
    fn apply(&self, settings: Global) {
        *lock(&self.global) = settings;
        self.changed.send_replace(());
    }
}

/// Tells the rest of the daemon how dc-bt is, and dc-bt what the settings are.
struct Bridge {
    of: watch::Receiver<Sidecar<DcBt>>,
    supervisor: Weak<Supervisor<DcBt>>,
    global: Arc<Mutex<Global>>,
    health: watch::Sender<Health>,
    session: watch::Sender<Option<Session>>,
}

impl Bridge {
    async fn run(mut self, mut settings: watch::Receiver<()>) {
        loop {
            let now = self.of.borrow_and_update().clone();
            settings.mark_unchanged();
            let session = match &now {
                Sidecar::Up(up) => Some(up.session.clone()),
                _ => None,
            };
            let is_right = match &session {
                Some(session) => self.adjust(session).await,
                None => true,
            };
            if is_right {
                self.tell(&now);
            } else {
                // Nobody should begin anything on this one any more
                self.tell(&Sidecar::Starting);
                if let Some(supervisor) = self.supervisor.upgrade() {
                    supervisor.restart();
                }
            }
            let ended = tokio::select! {
                changed = self.of.changed() => changed.is_err(),
                changed = settings.changed() => changed.is_err(),
            };
            if ended {
                // The engine is stopped, or nobody has it any more
                while self.of.changed().await.is_ok() {}
                self.session.send_replace(None);
                return;
            }
        }
    }

    /// Gives dc-bt the settings, if it has others. `false` when it has to be
    /// started again for them.
    async fn adjust(&self, session: &Session) -> bool {
        let global = lock(&self.global).clone();
        let settings = Settings::new(&global, &session.about().libtorrent);
        let before = session.settings();
        settings == before || (!settings.need_a_start(&before) && session.apply(settings).await)
    }

    fn tell(&self, now: &Sidecar<DcBt>) {
        let is_same = |session: &Option<Session>| match (session, now) {
            (Some(session), Sidecar::Up(up)) => session.is(&up.session),
            _ => false,
        };
        if is_same(&self.session.borrow()) {
            // Each connection is told of once
            return;
        }
        match now {
            Sidecar::Up(up) => {
                let session = Session::clone(&up.session);
                self.session.send_replace(Some(session.clone()));
                self.health.send_replace(Health::Up(Arc::new(session)));
            }
            Sidecar::Starting | Sidecar::Resting => {
                self.session.send_replace(None);
                self.health.send_replace(Health::Starting);
            }
            Sidecar::Down(why) => {
                self.session.send_replace(None);
                self.health.send_replace(Health::Down(why.clone()));
            }
        }
    }
}
