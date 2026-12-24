use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dcd_engine::{
    Add, Added, Answer, Caps, Command, Connection, Engine, Error, Global, Health, Peer, Statuses,
    Tracker,
};
use dcd_net::Net;
use dcd_sidecar::{self as sidecars, Runs};
use tokio::sync::{Semaphore, oneshot, watch};
use tokio::task::{JoinSet, spawn_blocking};

use crate::hosts::KnownHosts;
use crate::issuers::Issuers;
use crate::route::{Router, Terms};
use crate::sidecar::{self, DcDl, Sidecar};
use crate::task::Task;
use crate::wire::About;

/// Writes a line into the log of a task: its id and the line.
pub type TaskLog = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// How long to wait for what. The values are only changed in tests.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Patience {
    /// For the first answer of a server.
    pub answer: Duration,
    /// Between two pieces of data.
    pub idle: Duration,
    /// Before a new connection, times the failures in a row.
    pub reconnect: Duration,
    /// Between two records of the progress, as often as the task core writes
    /// its own into the database: each one makes the disk write everything out.
    pub record: Duration,
    /// How often a run looks after its connections.
    pub tick: Duration,
    /// For a run that was told to stop.
    pub stop: Duration,
    pub runs: Runs,
    pub program: sidecars::Patience,
}

impl Default for Patience {
    fn default() -> Patience {
        Patience {
            answer: Duration::from_secs(60),
            idle: Duration::from_secs(60),
            reconnect: Duration::from_secs(3),
            record: Duration::from_secs(15),
            tick: Duration::from_millis(500),
            stop: Duration::from_secs(15),
            runs: sidecar::RUNS,
            program: sidecar::PATIENCE,
        }
    }
}

/// What is done with a data file, for tests that follow the order of it, or get
/// in the way.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// So many more bytes, as dc-dl says.
    Written(u64),
    Sync,
    Record,
}
#[cfg(test)]
pub(crate) type Watch = Arc<dyn Fn(Step) -> std::io::Result<()> + Send + Sync>;

/// What all tasks share.
pub(crate) struct Tools {
    pub sidecar: Sidecar,
    pub router: Router,
    pub issuers: Issuers,
    pub hosts: KnownHosts,
    pub patience: Patience,
    /// For each task over HTTP.
    pub connections: usize,
    pub task_log: TaskLog,
    #[cfg(test)]
    pub watch: Option<Watch>,
}

impl Tools {
    pub fn log(&self, reference: &str, line: &str) {
        (self.task_log)(reference, line);
    }
}

/// The name of this engine in tasks and answers.
pub const NAME: &str = "builtin";

/// The engine for URLs.
///
/// The downloads are in this process, so they are still there when dc-dl ends:
/// they stop, and go on where they were when it is back and somebody says so.
pub struct UrlEngine {
    desk: Arc<Desk>,
    health: watch::Receiver<Health>,
}

/// What the engine is started with.
pub struct Setup {
    /// `bin/dc-dl` of the package.
    pub binary: PathBuf,
    /// The data folder of the package.
    pub data: PathBuf,
    pub net: Net,
    /// This NAS has little memory.
    pub low_memory: bool,
    /// This is not the installed package, but runs beside it.
    pub development: bool,
    pub task_log: TaskLog,
}

impl UrlEngine {
    /// Runs dc-dl whenever there is something to download, until
    /// [`stop`](Self::stop). Needs a tokio runtime.
    pub fn start(setup: Setup) -> UrlEngine {
        let Setup {
            binary,
            data,
            net,
            low_memory,
            development,
            task_log,
        } = setup;
        let patience = Patience::default();
        let dcdl = DcDl::new(&binary, &data, net.clone(), low_memory, development);
        let desk = Desk::new(Tools {
            sidecar: Sidecar::start(dcdl, patience.runs, patience.program, patience.answer),
            router: Router(net.clone()),
            issuers: Issuers::new(net),
            hosts: KnownHosts::new(data.join("ssh_known_hosts")),
            patience,
            connections: 4,
            task_log,
            #[cfg(test)]
            watch: None,
        });
        UrlEngine::with(Arc::new(desk))
    }

    pub(crate) fn with(desk: Arc<Desk>) -> UrlEngine {
        let (tell, health) = watch::channel(Health::Starting);
        tokio::spawn(announce(desk.clone(), tell));
        UrlEngine { desk, health }
    }

    /// For the people: `dc-dl 2.0, curl 8.24.0`. `None` while it cannot be used.
    pub fn version(&self) -> Option<String> {
        let about = self.desk.about()?;
        Some(format!("dc-dl {}, curl {}", about.version, about.curl))
    }

    /// Pauses all tasks, which records their progress, and ends dc-dl.
    pub async fn stop(&self) {
        self.desk.stop().await;
    }
}

impl Engine for UrlEngine {
    fn name(&self) -> &'static str {
        NAME
    }

    fn health(&self) -> watch::Receiver<Health> {
        self.health.clone()
    }

    /// None of them is about URLs: the limits of their kind come with each task,
    /// and which proxy an address takes is asked for when it is needed.
    fn apply(&self, _: Global) {}
}

/// Makes a connection of dc-dl, and a new one after each time it ended by itself:
/// the tasks have stopped then, and somebody has to start them again. That it
/// rests, and is started again for the next transfer, is nobody's business.
async fn announce(desk: Arc<Desk>, tell: watch::Sender<Health>) {
    use sidecars::Health as Program;

    let mut sidecar = desk.tools.sidecar.watch();
    let mut requests: Option<Arc<Semaphore>> = None;
    let mut rested = false;
    loop {
        let health = sidecar.borrow_and_update().clone();
        let goes_on = match &health {
            Program::Resting => true,
            Program::Starting | Program::Up(_) => rested,
            Program::Down(_) => false,
        };
        // Until it is up again
        rested = goes_on && !matches!(health, Program::Up(_));
        if !(goes_on && requests.is_some()) {
            tell.send_replace(match &health {
                Program::Down(why) => Health::Down(why.clone()),
                _ => Health::Starting,
            });
            if let Some(requests) = requests.take()
                && let Ok(all) = requests.acquire_many(MOST_REQUESTS).await
            {
                // From the moment this waits nobody gets in, and now all are
                // done: none of them can surprise the next connection
                all.forget();
                desk.end_runs();
            }
            let about = match &health {
                Program::Up(up) => Some(up.about.clone()),
                Program::Resting => desk.about(),
                _ => None,
            };
            if let Some(about) = about {
                let open = Arc::new(Semaphore::new(MOST_REQUESTS as usize));
                requests = Some(open.clone());
                tell.send_replace(Health::Up(Arc::new(Session {
                    desk: desk.clone(),
                    caps: caps(&about),
                    requests: open,
                })));
            }
        }
        if sidecar.changed().await.is_err() {
            return;
        }
    }
}

/// Far more than there are ever open at a time.
const MOST_REQUESTS: u32 = 1 << 20;

/// What this engine can do with any dc-dl.
pub fn least_caps() -> Caps {
    Caps {
        http_proxy: true,
        socks5_urls: true,
        ..Caps::default()
    }
}

/// What this engine can do with this dc-dl.
pub(crate) fn caps(about: &About) -> Caps {
    let has = |scheme: &str| about.protocols.iter().any(|p| p == scheme);
    Caps {
        urls: has("https"),
        ftp: has("ftp"),
        sftp: has("sftp"),
        scp: has("scp"),
        ..least_caps()
    }
}

/// One run of dc-dl.
struct Session {
    desk: Arc<Desk>,
    caps: Caps,
    /// Each request holds one permit. None is left when dc-dl is gone.
    requests: Arc<Semaphore>,
}

impl Session {
    /// Does it whether or not anybody waits for the answer.
    fn ask<T: Send + 'static>(
        &self,
        request: impl Future<Output = Result<T, Error>> + Send + 'static,
    ) -> Answer<T> {
        let (reply, answer) = oneshot::channel();
        if let Ok(permit) = self.requests.clone().try_acquire_owned() {
            tokio::spawn(async move {
                let _permit = permit;
                let _ = reply.send(request.await);
            });
        }
        Box::pin(async { answer.await.unwrap_or(Err(Error::Unreachable)) })
    }
}

impl Connection for Session {
    fn caps(&self) -> Caps {
        self.caps
    }

    fn add(&self, add: Add, terms: dcd_engine::Terms) -> Answer<Added> {
        let desk = self.desk.clone();
        self.ask(async move { desk.add(add, terms.into()).await })
    }

    fn command(&self, reference: &str, command: Command) -> Answer<bool> {
        let (desk, reference) = (self.desk.clone(), reference.to_owned());
        self.ask(async move { desk.command(&reference, command).await.map(|()| true) })
    }

    /// A URL has only one file, so it is always named.
    fn statuses(&self, _files: bool) -> Answer<Statuses> {
        let desk = self.desk.clone();
        self.ask(async move { Ok(desk.statuses()) })
    }

    fn peers(&self, _: &str) -> Answer<Vec<Peer>> {
        self.ask(async { Err(Error::Unsupported) })
    }

    fn trackers(&self, _: &str) -> Answer<Vec<Tracker>> {
        self.ask(async { Err(Error::Unsupported) })
    }
}

/// The tasks.
///
/// Its calls for one task are to be made one after the other; those for
/// different tasks do not wait for each other.
pub(crate) struct Desk {
    tools: Arc<Tools>,
    tasks: Mutex<HashMap<String, Arc<Task>>>,
}

impl Desk {
    pub fn new(tools: Tools) -> Desk {
        Desk {
            tools: Arc::new(tools),
            tasks: Mutex::default(),
        }
    }

    fn tasks(&self) -> MutexGuard<'_, HashMap<String, Arc<Task>>> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn task(&self, reference: &str) -> Option<Arc<Task>> {
        self.tasks()
            .get(reference)
            .filter(|t| !t.is_removed())
            .cloned()
    }

    /// What dc-dl says about itself, `None` while it cannot be used.
    pub fn about(&self) -> Option<Arc<About>> {
        self.tools.sidecar.about()
    }

    #[cfg(test)]
    pub fn watch(&self) -> watch::Receiver<sidecars::Health<DcDl>> {
        self.tools.sidecar.watch()
    }

    /// Adds a task, paused, with the progress its folder has. Adding it again
    /// does nothing. While a removed one of the same id is still writing, this
    /// waits for the end of that as long as `Remove` does, and then fails like
    /// it. That is no [`Error::Unreachable`], which would say that no task can
    /// be asked about.
    pub async fn add(&self, add: Add, terms: Terms) -> Result<Added, Error> {
        if add.hash.is_empty() {
            return Err(Error::Other("dl: task hash required".to_owned()));
        }
        if add.urls.is_empty() || add.dir.is_empty() {
            return Err(Error::Other("dl: URL and folder required".to_owned()));
        }
        let reference = add.hash.clone();
        let former = self.tasks().get(&reference).cloned();
        if let Some(former) = former {
            if !former.is_removed() {
                return Ok(added(reference));
            }
            if !former.is_over().await {
                return Err(still_stopping());
            }
        }
        let (name, tools) = (reference.clone(), self.tools.clone());
        let task = spawn_blocking(move || Task::load(name, add, terms, tools))
            .await
            .map_err(|_| Error::Other("dl: the task cannot be loaded".to_owned()))?;
        let mut tasks = self.tasks();
        if tasks.get(&reference).is_none_or(|t| t.is_removed()) {
            tasks.insert(reference.clone(), Arc::new(task));
        }
        Ok(added(reference))
    }

    /// Does something with a task.
    ///
    /// `Pause` and `Remove` return once nobody writes to the file any more. When
    /// a disk does not let go of it in time, `Remove` fails and is to be
    /// repeated; until it succeeds the folder must be left alone.
    pub async fn command(&self, reference: &str, command: Command) -> Result<(), Error> {
        if command.is_removal() {
            let Some(task) = self.tasks().get(reference).cloned() else {
                return Ok(());
            };
            if !task.remove().await {
                return Err(still_stopping());
            }
            let mut tasks = self.tasks();
            if tasks.get(reference).is_some_and(|t| Arc::ptr_eq(t, &task)) {
                tasks.remove(reference);
            }
            return Ok(());
        }
        let task = self.task(reference).ok_or(Error::NotFound)?;
        match command {
            Command::Resume => task.resume(),
            Command::Pause => {
                task.halt().await;
            }
            Command::SetLimits { down, .. } => task.limit(down),
            _ => return Err(Error::Unsupported),
        }
        Ok(())
    }

    /// The runs that dc-dl ended are over, or soon will be. Whoever starts a task
    /// from now on means a new one.
    fn end_runs(&self) {
        for task in self.tasks().values() {
            task.request_stop();
        }
    }

    pub fn statuses(&self) -> Statuses {
        let tasks: Vec<Arc<Task>> = self.tasks().values().cloned().collect();
        tasks
            .iter()
            .filter(|t| !t.is_removed())
            .map(|t| (t.reference.clone(), t.status()))
            .collect()
    }

    #[cfg(test)]
    pub fn status(&self, reference: &str) -> Result<Arc<dcd_engine::Status>, Error> {
        self.task(reference)
            .map(|t| t.status())
            .ok_or(Error::NotFound)
    }

    /// Pauses all tasks, which records their progress, and ends dc-dl.
    pub async fn stop(&self) {
        let tasks: Vec<Arc<Task>> = self.tasks().values().cloned().collect();
        let mut stopping: JoinSet<bool> = tasks
            .into_iter()
            .map(|task| async move { task.halt().await })
            .collect();
        while stopping.join_next().await.is_some() {}
        self.tools.sidecar.stop().await;
    }
}

/// A disk does not let go of the file.
fn still_stopping() -> Error {
    Error::Other("dl: the task is still stopping".to_owned())
}

fn added(reference: String) -> Added {
    Added {
        reference,
        uploaded: 0,
    }
}
