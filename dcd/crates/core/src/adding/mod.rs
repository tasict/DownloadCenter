//! Adding tasks: addresses, magnet links and `.torrent` files, for everybody who
//! does it: the web interface, programs with a token, messages from a chat.
//!
//! [`Adder::add`] takes links of any kind, [`Adder::add_torrent`] a file. What
//! can be refused is looked at in a fixed order, because the first reason is the
//! answer: whether it is a source at all, the engine, the folders, whether the
//! task is there already and whose it is, the proxy, the file hoster. Whether it
//! is there is decided again by the coordinator, which does nothing else
//! meanwhile.
//!
//! - `check` says what is in the list, or in the folder, already;
//! - `extract` finds the links in a text or a web page;
//! - `make` turns a source and the [`Choices`] into a task;
//! - `fetch` gets the torrent behind a link that ends in `.torrent`;
//! - `probes` gets the files of a magnet link before it is added.

mod check;
mod extract;
mod fetch;
mod make;
mod probes;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use dcd_engine::Caps;
use dcd_net::Net;
use dcd_torrent::{Magnet, Torrent, link};
use dcd_trackers::Judge;
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{sleep, timeout};

use crate::coordinator::{
    EngineView, Facts, Handed, Handle, Held, NewSource, NewTask, SaveError, Snapshot, Time,
    Torrents,
};
use crate::error::{Error, Way};
use crate::files::{Files, FolderError};
use crate::selection::union;
use crate::settings::Settings;
use crate::state::Kind;
use crate::step::{Command, Resolved};
use crate::task::Task;

use fetch::Fetched;
use make::{Made, Source};
use probes::Probes;

pub use check::{Asked, Checked};
pub use extract::{FoundLink, PageError};
pub use probes::{Looked, Prober};

/// So many links are followed at the same time, to see whether they lead to a
/// torrent; what they lead to counts until it is added.
const AT_ONCE: usize = 12;
/// So many web pages are read at the same time.
const PAGES: usize = 4;

/// The engine for addresses has that long to say what it can do.
const ENGINE_STARTS: Duration = Duration::from_secs(5);

/// Adds tasks. Copies are the same.
#[derive(Clone)]
pub struct Adder(Arc<Inner>);

pub struct Setup {
    pub handle: Handle,
    pub files: Files,
    pub net: Net,
    pub judge: Judge,
    /// The public tracker list as it is now.
    pub public_trackers: Box<dyn Fn() -> Vec<String> + Send + Sync>,
    pub links: Arc<dyn Links>,
    pub prober: Arc<dyn Prober>,
    /// Where magnet links are looked up: `data/probe`. What is in it is deleted
    /// now.
    pub probe_dir: PathBuf,
    pub time: Arc<dyn Time>,
}

struct Inner {
    handle: Handle,
    files: Files,
    net: Net,
    judge: Judge,
    public_trackers: Box<dyn Fn() -> Vec<String> + Send + Sync>,
    links: Arc<dyn Links>,
    probes: Probes,
    time: Arc<dyn Time>,
    /// For the torrents behind links that are fetched ahead of their turn.
    ahead: Arc<Semaphore>,
    /// Large ones are fetched one after the other.
    large: Semaphore,
    pages: Semaphore,
}

/// The file hosters.
pub trait Links: Send + Sync + 'static {
    /// The name of the service each of these links belongs to, if any.
    fn services_of(&self, links: Vec<String>) -> Asking<Vec<Option<String>>>;

    /// Where the link leads. `None` when only an account could tell, and none is
    /// to be used.
    fn resolve(&self, link: HosterLink) -> Asking<Option<Found>>;
}

pub type Asking<T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send>>;

/// A link of a file hoster that somebody adds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HosterLink {
    pub url: String,
    pub owner: String,
    pub admin: bool,
    /// As in [`Choices::proxy`], and empty for automatic.
    pub proxy: String,
    /// The id of the account to use, empty for any that fits; `None` for no
    /// account at all.
    pub account: Option<String>,
}

/// What a file hoster says about a link.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub at: Resolved,
    /// Empty when it says none.
    pub name: String,
    /// 0 when it is not known.
    pub size: i64,
}

/// Who asks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Who {
    /// The account. What it adds belongs to it.
    pub owner: String,
    pub admin: bool,
    /// Whoever asks may see and change the tasks of all owners.
    pub all_tasks: bool,
    /// Something acts for the owner: a token, a chat message, an agent, a link
    /// that opened the add window. The NAS itself is off limits then, whoever
    /// the owner is.
    pub by_program: bool,
    /// What a token may add.
    pub ways: Ways,
}

/// How a task is added. What is not chosen follows from the settings.
#[derive(Clone, Debug, Default)]
pub struct Choices {
    pub who: Who,
    /// As the owner sees it. Empty for the usual one; regular users have no
    /// other.
    pub folder: String,
    /// Where to move the data when it is complete: empty for nowhere, `None` for
    /// what the settings say.
    pub move_to: Option<String>,
    /// The files of a torrent, by their index; `None` for all.
    pub files: Option<Vec<i64>>,
    /// `completed`, `seeded`, empty, or `default` for what the settings say.
    pub auto_remove: String,
    pub account: AccountChoice,
    /// Not to be started.
    pub paused: bool,
    /// The program, as the details of the task name it.
    pub caller: String,
    /// `Name: value`, for the requests of a URL task.
    pub headers: Vec<String>,
    /// The name of the file; empty for its own.
    pub name: String,
    /// The task a torrent has the same content as, to be another source of it.
    pub content_of: String,
    /// For URL tasks: empty or `auto`, `none`, or the id of a profile.
    pub proxy: String,
    pub skip_cert_check: bool,
}

/// The login for the server, or the account at the file hoster, of a URL task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountChoice {
    /// Empty or `auto` for whatever fits, `none`, `id` or `manual`.
    pub mode: String,
    pub id: String,
    pub user: String,
    pub password: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ways {
    pub urls: bool,
    pub magnets: bool,
    pub torrents: bool,
}

impl Ways {
    pub const ALL: Ways = Ways {
        urls: true,
        magnets: true,
        torrents: true,
    };
}

/// A task that was added, or the one it became part of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Added {
    pub id: String,
    pub name: String,
    /// It was there already, and got what was new about this source.
    pub merged: bool,
}

/// Why nothing was added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub error: Error,
    /// The id and the name of the task that is there already.
    pub task: Option<(String, String)>,
}

impl From<Error> for Refused {
    fn from(error: Error) -> Refused {
        Refused { error, task: None }
    }
}

/// What became of one of several links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkOutcome {
    /// The link, taken out of that of a download manager if it was in one.
    pub source: String,
    pub result: Result<Added, Refused>,
}

/// Where the data of a task goes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Folders {
    temp: String,
    /// Empty when it stays there.
    move_to: String,
}

impl Adder {
    /// Needs a tokio runtime. It blocks for a moment, to clean up.
    pub fn new(setup: Setup) -> Adder {
        Adder(Arc::new(Inner {
            probes: Probes::new(setup.prober, setup.probe_dir),
            handle: setup.handle,
            files: setup.files,
            net: setup.net,
            judge: setup.judge,
            public_trackers: setup.public_trackers,
            links: setup.links,
            time: setup.time,
            ahead: Arc::new(Semaphore::new(AT_ONCE)),
            large: Semaphore::new(1),
            pages: Semaphore::new(PAGES),
        }))
    }

    /// Adds what these links lead to, one after the other in their order. All of
    /// them are added, also when nobody waits any more.
    pub async fn add(&self, links: Vec<String>, choices: Choices) -> Vec<LinkOutcome> {
        let adder = self.clone();
        let adding = tokio::spawn(async move { adder.add_all(links, &choices).await });
        match adding.await {
            Ok(outcomes) => outcomes,
            Err(error) => match error.try_into_panic() {
                Ok(panic) => std::panic::resume_unwind(panic),
                Err(_) => Vec::new(),
            },
        }
    }

    async fn add_all(&self, links: Vec<String>, choices: &Choices) -> Vec<LinkOutcome> {
        let mut outcomes = Vec::with_capacity(links.len());
        let links = links.into_iter().map(|link| link::unwrap_link(&link));
        let mut links = links.peekable();
        let mut ahead = VecDeque::new();
        loop {
            while ahead.len() < AT_ONCE
                && let Some(link) = links.peek()
            {
                let may_be_torrent = choices.who.ways.urls && fetch::may_be_torrent(link);
                let torrent = if may_be_torrent {
                    let slots = self.0.ahead.clone();
                    let slot = if ahead.is_empty() {
                        slots.acquire_owned().await.ok()
                    } else {
                        // Whoever waited here would keep others waiting
                        slots.try_acquire_owned().ok()
                    };
                    let Some(slot) = slot else {
                        break;
                    };
                    let (adder, link) = (self.clone(), link.clone());
                    let choices = choices.clone();
                    let fetching = async move { adder.fetch(&link, &choices, fetch::SMALL).await };
                    Some((tokio::spawn(fetching), slot))
                } else {
                    None
                };
                ahead.extend(links.next().map(|link| (link, torrent)));
            }
            let Some((source, torrent)) = ahead.pop_front() else {
                return outcomes;
            };
            let (torrent, _slot) = torrent.unzip();
            let result = self.add_link(&source, torrent, choices).await;
            outcomes.push(LinkOutcome { source, result });
        }
    }

    async fn add_link(
        &self,
        link: &str,
        torrent: Option<JoinHandle<Fetched>>,
        choices: &Choices,
    ) -> Result<Added, Refused> {
        if starts_with(link, "magnet:") {
            if !choices.who.ways.magnets {
                return Err(Error::NotForToken(Way::Magnet).into());
            }
            return self.add_magnet(link, choices).await;
        }
        if !choices.who.ways.urls {
            return Err(Error::NotForToken(Way::Url).into());
        }
        let fetched = match torrent {
            Some(torrent) => torrent.await.unwrap_or(Fetched::NoTorrent),
            None => Fetched::NoTorrent,
        };
        let fetched = match fetched {
            Fetched::Large => {
                let _turn = self.0.large.acquire().await;
                self.fetch(link, choices, fetch::LARGE).await
            }
            fetched => fetched,
        };
        match fetched {
            Fetched::Torrent(torrent) => self.add_torrent(*torrent, choices).await,
            Fetched::NoTorrent | Fetched::Large => self.add_url(link, choices).await,
        }
    }

    /// Adds a torrent from its file.
    pub async fn add_torrent(&self, torrent: Torrent, choices: &Choices) -> Result<Added, Refused> {
        self.add_parsed(torrent, None, choices).await
    }

    async fn add_url(&self, url: &str, choices: &Choices) -> Result<Added, Refused> {
        let kind = Kind::from_name(link::kind(url).ok_or(Error::BadUrl)?);
        let snapshot = self.0.handle.snapshot();
        self.check_engine(url).await?;
        let folders = self.folders(choices, &snapshot.settings).await?;
        let hash = link::url_id(url);
        if let Some(task) = snapshot.task(&hash) {
            return Err(in_list(task, &choices.who));
        }
        let proxy = match choices.proxy.as_str() {
            "auto" => "",
            proxy => proxy,
        };
        let proxies = self.0.net.proxies();
        let proxy_for = proxies.choose(proxy, url.as_bytes(), choices.who.admin);
        proxy_for.map_err(Error::Proxy)?;
        // The hoster is asked over the network, and nothing else waits for that
        let hoster = self.ask_hoster(url, proxy, choices).await?;
        let source = Source::Url {
            url,
            kind,
            proxy,
            hoster,
        };
        let made = make::task(hash, source, folders, choices, self.settings(), self.now());
        match self.hand_over(made, None, choices).await? {
            Handed::New(task) => Ok(added(&task, false)),
            Handed::Taken(task) => Err(in_list(&task, &choices.who)),
        }
    }

    /// Where the link leads, when it is one of a file hoster and does not lead
    /// to itself.
    async fn ask_hoster(
        &self,
        url: &str,
        proxy: &str,
        choices: &Choices,
    ) -> Result<Option<(String, Found)>, Error> {
        let mut services = self.0.links.services_of(vec![url.to_owned()]).await?;
        let Some(service) = services.pop().flatten() else {
            return Ok(None);
        };
        let account = &choices.account;
        let link = HosterLink {
            url: url.to_owned(),
            owner: choices.who.owner.clone(),
            admin: choices.who.admin,
            proxy: proxy.to_owned(),
            account: (account.mode != "none").then(|| account.id.clone()),
        };
        let found = self.0.links.resolve(link).await?;
        // An account with cookies keeps the address and adds a header
        let leads = |found: &Found| {
            !found.at.url.is_empty() && (found.at.url != url || !found.at.headers.is_empty())
        };
        Ok(found.filter(leads).map(|found| (service, found)))
    }

    async fn add_magnet(&self, link: &str, choices: &Choices) -> Result<Added, Refused> {
        let link = link.trim();
        let magnet = Magnet::parse(link).map_err(|_| Error::BadMagnet)?;
        let snapshot = self.0.handle.snapshot();
        let engine = torrent_engine(&snapshot).ok_or(Error::NoTorrentEngine)?;
        if let Some(torrent) = self.0.probes.torrent(&magnet).await {
            return self
                .add_parsed(torrent, Some((link, &magnet)), choices)
                .await;
        }
        // The task fetches the files itself, and the engine has a torrent once
        self.0.probes.end(magnet.info_hash());
        let folders = self.folders(choices, &snapshot.settings).await?;
        let hash = magnet.info_hash();
        let trackers = || Vec::from_iter(magnet.trackers().map(|tracker| tracker.into_owned()));
        if let Some(task) = self.0.handle.whose(hash).await? {
            return self
                .add_to(&task, hash, false, trackers(), link, choices)
                .await;
        }
        let source = Source::Magnet {
            link,
            magnet: &magnet,
            public: self.public_trackers(&snapshot.settings),
            engine: engine.name,
        };
        let made = make::task(
            hash.to_owned(),
            source,
            folders,
            choices,
            self.settings(),
            self.now(),
        );
        match self.hand_over(made, None, choices).await? {
            Handed::New(task) => Ok(added(&task, false)),
            Handed::Taken(task) => {
                self.add_to(&task, hash, false, trackers(), link, choices)
                    .await
            }
        }
    }

    /// `link`: the magnet link this torrent was found with.
    async fn add_parsed(
        &self,
        torrent: Torrent,
        link: Option<(&str, &Magnet)>,
        choices: &Choices,
    ) -> Result<Added, Refused> {
        if link.is_none() && !choices.who.ways.torrents {
            return Err(Error::NotForToken(Way::Torrent).into());
        }
        let snapshot = self.0.handle.snapshot();
        let engine = torrent_engine(&snapshot).ok_or(Error::NoTorrentEngine)?;
        if !choices.content_of.is_empty() {
            return self.add_source(torrent, &snapshot, choices).await;
        }
        let folders = self.folders(choices, &snapshot.settings).await?;
        let hash = torrent.info_hash().to_owned();
        let extra = link.map_or_else(Vec::new, |(_, magnet)| {
            magnet.trackers().map(|t| t.into_owned()).collect()
        });
        let is_private = torrent.is_private();
        let trackers = {
            let mut trackers = Vec::from_iter(torrent.trackers().map(|t| t.into_owned()));
            trackers.extend_from_slice(&extra);
            trackers
        };
        if let Some(task) = self.0.handle.whose(&hash).await? {
            return self
                .add_to(&task, &hash, is_private, trackers, "", choices)
                .await;
        }
        let public = if is_private {
            Vec::new()
        } else {
            self.public_trackers(&snapshot.settings)
        };
        // With hundreds of thousands of files that takes a while
        let (choices, settings, now) = (choices.clone(), self.settings(), self.now());
        let (link, name) = (link.map(|(link, _)| link.to_owned()), engine.name);
        let making = {
            let (hash, choices) = (hash.clone(), choices.clone());
            spawn_blocking(move || {
                let source = Source::Torrent {
                    torrent: &torrent,
                    link: link.as_deref(),
                    extra,
                    public,
                    engine: name,
                };
                let made = make::task(hash, source, folders, &choices, settings, now);
                (made, Facts::new(&torrent), torrent)
            })
        };
        let (made, facts, torrent) = making.await.map_err(broken)?;
        let with = Some((torrent, facts));
        match self.hand_over(made, with, &choices).await? {
            Handed::New(task) => Ok(added(&task, false)),
            Handed::Taken(task) => {
                self.add_to(&task, &hash, is_private, trackers, "", &choices)
                    .await
            }
        }
    }

    /// Hands a task to the coordinator, with the file it is made from.
    async fn hand_over(
        &self,
        made: Made,
        torrent: Option<(Torrent, Facts)>,
        choices: &Choices,
    ) -> Result<Handed, Error> {
        let (files, torrents) = (self.0.files.clone(), self.0.handle.torrents().clone());
        let admin = choices.who.admin;
        let hash = made.task.hash.clone();
        let placing = spawn_blocking(move || -> Result<_, Error> {
            let mut new = NewTask {
                task: made.task,
                files: made.files,
                torrent: None,
                login: made.login,
                log: made.log,
            };
            if let Some((torrent, facts)) = torrent {
                let Some(held) = save(&torrents, &new.task.hash, &torrent)? else {
                    return Ok(None);
                };
                new.torrent = Some((held, facts));
            }
            let start = files.start(&new.task, admin);
            new.task.work_dir = start.work_dir;
            new.task.options.adopt_from = start.adopt_from;
            Ok(Some(new))
        });
        let Some(new) = placing.await.map_err(broken)?? else {
            return self.who_took(&hash).await;
        };
        match self.0.handle.add(new).await {
            Err(Error::Duplicate) => self.who_took(&hash).await,
            handed => handed,
        }
    }

    /// The task that has a torrent which was free a moment ago. Whoever adds it
    /// right now may not have handed it over yet.
    async fn who_took(&self, hash: &str) -> Result<Handed, Error> {
        for _ in 0..50 {
            if let Some(task) = self.0.handle.whose(hash).await? {
                return Ok(Handed::Taken(task));
            }
            sleep(Duration::from_millis(100)).await;
        }
        Err(Error::Duplicate)
    }

    /// Whether there is an engine for this address. Right after a start that
    /// takes a moment to find out.
    async fn check_engine(&self, url: &str) -> Result<(), Error> {
        let mut snapshots = self.0.handle.watch();
        let answered = snapshots.wait_for(|snapshot| can_download(snapshot, url).is_some());
        match timeout(ENGINE_STARTS, answered).await {
            Ok(Ok(snapshot)) if can_download(&snapshot, url) == Some(true) => Ok(()),
            _ => Err(Error::NoUrlEngine),
        }
    }

    /// For a torrent that is there already: its task gets the trackers.
    async fn add_to(
        &self,
        task: &Task,
        hash: &str,
        is_private: bool,
        trackers: Vec<String>,
        link: &str,
        choices: &Choices,
    ) -> Result<Added, Refused> {
        let snapshot = self.0.handle.snapshot();
        let facts = snapshot.facts(&task.hash);
        let is_private = is_private || facts.is_some_and(|facts| facts.private);
        let is_other = task.owner != choices.who.owner && !choices.who.all_tasks;
        // One that has it as a source of its own content, or a private torrent,
        // whose only trackers are its own
        if is_other || task.hash != hash || is_private {
            return Err(in_list(task, &choices.who));
        }
        let trackers = union([&trackers[..]]);
        let guard = choices.who.by_program;
        let trackers = if guard {
            // The task may have no guard, and would announce to the NAS itself
            self.0.judge.for_merging(trackers).await
        } else {
            trackers
        };
        let source = link.to_owned();
        let merge = Command::Merge {
            source,
            trackers,
            guard,
        };
        self.0.handle.command(&task.hash, merge).await?;
        Ok(added(task, true))
    }

    /// Adds a torrent with the same files as another source of a task.
    async fn add_source(
        &self,
        torrent: Torrent,
        snapshot: &Snapshot,
        choices: &Choices,
    ) -> Result<Added, Refused> {
        let of = snapshot.task(&choices.content_of);
        let of = of.filter(|task| task.kind == Kind::Bt);
        let of = of.ok_or(Error::NotFound)?;
        if !choices.who.all_tasks && of.owner != choices.who.owner {
            return Err(Error::NotOwner.into());
        }
        let known = snapshot.facts(&of.hash).ok_or(Error::NotFound)?;
        let hash = torrent.info_hash().to_owned();
        let (facts, torrent) = spawn_blocking(move || (Facts::new(&torrent), torrent))
            .await
            .map_err(broken)?;
        if !known.has_content_of(&facts) {
            return Err(Error::OtherFiles.into());
        }
        // A private torrent has peers only through its own tracker, which counts
        // what it seeds
        if facts.private || known.private {
            return Err(Error::Private.into());
        }
        if let Some(task) = self.0.handle.whose(&hash).await? {
            return match task.hash == of.hash && hash != of.hash {
                // It is one already
                true => Ok(added(&task, true)),
                false => Err(in_list(&task, &choices.who)),
            };
        }
        let torrents = self.0.handle.torrents().clone();
        let name = torrent.name().to_owned();
        let saving = {
            let hash = hash.clone();
            spawn_blocking(move || save(&torrents, &hash, &torrent))
        };
        let handed = match saving.await.map_err(broken)?? {
            Some(held) => {
                let source = NewSource {
                    task: of.hash.clone(),
                    hash,
                    name,
                    torrent: held,
                };
                self.0.handle.add_source(source).await?
            }
            None => self.who_took(&hash).await?,
        };
        match handed {
            Handed::New(task) => Ok(added(&task, true)),
            Handed::Taken(task) if task.hash == of.hash => Ok(added(&task, true)),
            Handed::Taken(task) => Err(in_list(&task, &choices.who)),
        }
    }

    async fn folders(&self, choices: &Choices, settings: &Settings) -> Result<Folders, Error> {
        let files = self.0.files.clone();
        let (choices, settings) = (choices.clone(), settings.clone());
        spawn_blocking(move || find_folders(&files, &choices, &settings))
            .await
            .map_err(broken)?
    }

    fn settings(&self) -> Arc<Settings> {
        self.0.handle.snapshot().settings.clone()
    }

    fn now(&self) -> i64 {
        self.0.time.now().unix
    }

    fn public_trackers(&self, settings: &Settings) -> Vec<String> {
        if settings.torrent.public_trackers {
            (self.0.public_trackers)()
        } else {
            Vec::new()
        }
    }
}

/// Whether a text starts with that, in letters of either case.
fn starts_with(text: impl AsRef<[u8]>, start: &str) -> bool {
    let text = text.as_ref().get(..start.len());
    text.is_some_and(|text| text.eq_ignore_ascii_case(start.as_bytes()))
}

fn torrent_engine(snapshot: &Snapshot) -> Option<&EngineView> {
    snapshot.engines.iter().find(|engine| engine.torrents)
}

/// Whether the engine can download this address; `None` when it has not
/// answered since the start.
fn can_download(snapshot: &Snapshot, url: &str) -> Option<bool> {
    let engine = snapshot.engines.iter().find(|engine| !engine.torrents);
    let Some(caps) = engine.map(|engine| engine.caps) else {
        return Some(false);
    };
    let scheme = url.trim_start().split(':').next().unwrap_or_default();
    let can = match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => caps.urls,
        "ftp" | "ftps" => caps.ftp,
        "sftp" => caps.sftp,
        "scp" => caps.scp,
        _ => false,
    };
    (caps != Caps::default()).then_some(can)
}

/// Stores the file of a torrent; `None` when somebody else has it.
fn save(torrents: &Arc<Torrents>, hash: &str, torrent: &Torrent) -> Result<Option<Held>, Error> {
    match torrents.save(hash, torrent.data()) {
        Ok(held) => Ok(Some(held)),
        Err(SaveError::Taken) => Ok(None),
        Err(SaveError::Failed(error)) => Err(Error::Other(error.to_string())),
    }
}

/// Which task has it already is only for those who may see that task.
fn in_list(task: &Task, who: &Who) -> Refused {
    if task.owner != who.owner && !who.all_tasks {
        return Error::OtherOwner.into();
    }
    Refused {
        error: Error::Duplicate,
        task: Some((task.hash.clone(), task.name.clone())),
    }
}

fn added(task: &Task, merged: bool) -> Added {
    Added {
        id: task.hash.clone(),
        name: task.name.clone(),
        merged,
    }
}

/// The work on another thread came to no end.
fn broken(error: tokio::task::JoinError) -> Error {
    dcd_logs::log!("adding a task: {error}");
    Error::Other("Download Center is stopping. Try again in a moment.".to_owned())
}

/// Blocks: a disk may have to wake up.
fn find_folders(files: &Files, choices: &Choices, settings: &Settings) -> Result<Folders, Error> {
    let find = |shown: &str| -> Result<PathBuf, Error> {
        files
            .find_folder(&choices.who.owner, shown)
            .ok_or(Error::Folder)
    };
    let move_to = choices.move_to.as_deref();
    if !choices.who.admin {
        let home = files.download_folder(&choices.who.owner);
        // The folder may be named all the same
        for shown in [&*choices.folder, move_to.unwrap_or_default()] {
            if !shown.is_empty() && !is_same(&find(shown)?, &home) {
                return Err(Error::Folder);
            }
        }
        return Ok(Folders {
            temp: home.to_string_lossy().into_owned(),
            move_to: String::new(),
        });
    }
    let usable = |folder: &Path| {
        files.usable(folder).map_err(|error| match error {
            FolderError::ReadOnly => Error::ReadOnly,
            _ => Error::Folder,
        })
    };
    let temp = if choices.folder.is_empty() {
        PathBuf::from(&settings.temp_dir)
    } else {
        find(&choices.folder)?
    };
    if !temp.is_dir() {
        return Err(Error::Folder);
    }
    usable(&temp)?;
    let move_to = match move_to {
        Some("") => None,
        Some(shown) => Some(find(shown)?),
        None => Some(PathBuf::from(&settings.move_dir)),
    };
    let move_to = move_to.filter(|folder| !folder.as_os_str().is_empty());
    if let Some(folder) = &move_to {
        usable(folder)?;
    }
    let move_to = move_to.filter(|folder| *folder != temp);
    let text = |folder: PathBuf| folder.to_string_lossy().into_owned();
    Ok(Folders {
        temp: text(temp),
        move_to: move_to.map(text).unwrap_or_default(),
    })
}

/// Whether two paths are the same folder, once links are followed.
fn is_same(a: &Path, b: &Path) -> bool {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    real(a) == real(b)
}
