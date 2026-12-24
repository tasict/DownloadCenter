//! The task core put together: the two engines, the work on files, the file
//! hosters, and the coordinator in the middle.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dcd_api::{Activity, EngineKind};
use dcd_core::{
    Adder, AdderSetup, Asking, Error, Files, Handle, Host, HosterLink, Links, Loaded,
    MemoryProfile, Prober, Resolved, Resolving, Settings, Setup, Sites, Snapshot, SystemClocks,
    Task, Time,
};
use dcd_engine::{Answer, Caps, Engine, Status};
use dcd_engine_bt::{Session, TorrentEngine};
use dcd_engine_dl::{UrlEngine, least_caps};
use dcd_hosters::{Failure, Found, Hosters, Link};
use dcd_logs::log;
use dcd_qts::Qts;
use dcd_store::{Batch, Db, Store};
use dcd_trackers::{Judge, Trackers};
use serde_json::Value;
use tokio::time::timeout;

use crate::parts::Started;

/// So long the start waits for the engines. They answer in a moment, unless
/// something is wrong with them.
const ENGINES_START: Duration = Duration::from_secs(3);

/// So many seconds behind its work, the coordinator will not go on any more.
const HANGS: i64 = 60;

/// Whether the installation is new enough that a NAS with little memory limits
/// seeding by itself: decided at its first start, by version 1.4.1 or later.
const SEEDING_DEFAULT: &str = "seeding_default";
const BY_MEMORY: &str = "profile";
const UNLIMITED: &str = "unlimited";

pub struct Downloads {
    pub handle: Handle,
    /// The settings of a new installation.
    pub defaults: Settings,
    pub adder: Adder,
    pub files: Files,
    pub urls: Arc<UrlEngine>,
    /// `None` without dc-bt.
    pub torrents: Option<Arc<TorrentEngine>>,
}

impl Downloads {
    /// Starts the engines and goes on with the tasks of the database.
    pub async fn start(
        started: &Started<'_>,
        hosters: &Hosters,
        trackers: &Trackers,
    ) -> Result<Downloads, dcd_store::Error> {
        let Started {
            data, store, net, ..
        } = *started;
        let (defaults, settings, passwords) = settings(started).await?;
        let password = |id: &str| {
            let found = passwords.iter().find(|(known, _)| known == id);
            found
                .map(|(_, password)| password.clone())
                .unwrap_or_default()
        };
        let programs = started.root.join("bin");
        let global = settings.settings.engine(started.memory, password);
        let urls = UrlEngine::start(dcd_engine_dl::Setup {
            binary: programs.join("dc-dl"),
            data: data.folder().to_owned(),
            net: net.clone(),
            low_memory: started.memory == MemoryProfile::Low,
            development: started.development,
            task_log: Arc::new(log_of_tasks(store.clone())),
        });
        let urls = Arc::new(urls);
        let program = programs.join("dc-bt");
        // The private folders of torrents are for this account as well
        let user = match started.development {
            true => dcd_engine_bt::DEVELOPER,
            false => dcd_engine_bt::USER,
        };
        let account = dcd_sidecar::account(&program, user);
        let files = Files::new(started.qts.clone()).for_engine(account.user.unwrap_or(0));
        let torrents = TorrentEngine::start(&program, data.folder(), account, global, net.clone());
        let torrents = torrents.map(Arc::new);
        if torrents.is_none() {
            log!("dc-bt is missing: torrents cannot be downloaded");
        }

        let files = match started.development {
            true => files.for_development(),
            false => files,
        };
        let time: Arc<dyn Time> = Arc::new(SystemClocks::new());
        let accounts = Arc::new(Accounts {
            store: store.clone(),
            hosters: hosters.clone(),
            qts: started.qts.clone(),
            files: Files::from_memory(started.qts.clone()),
            runtime: tokio::runtime::Handle::current(),
        });
        let handle = Handle::start(Setup {
            store: store.clone(),
            settings,
            memory: started.memory,
            net: net.clone(),
            urls: Some(urls.clone()),
            torrents: torrents.clone().map(|engine| engine as Arc<dyn Engine>),
            files: Arc::new(files.clone()),
            sites: accounts.clone(),
            host: accounts.clone(),
            torrent_dir: data.path("torrents"),
            time: time.clone(),
            dev: started.development,
            ticks: false,
        });
        let handle = handle.await?;
        let public = trackers.clone();
        let adder = Adder::new(AdderSetup {
            handle: handle.clone(),
            files: files.clone(),
            net: net.clone(),
            judge: Judge::new(net.roots().clone()),
            public_trackers: Box::new(move || public.current()),
            links: accounts,
            prober: Arc::new(Probes(torrents.clone())),
            probe_dir: data.path("probe"),
            time,
        });
        // The page asks what can be downloaded as soon as it is there
        let mut snapshots = handle.watch();
        let answered = snapshots.wait_for(|now| now.engines.iter().all(|engine| engine.up));
        let _ = timeout(ENGINES_START, answered).await;
        Ok(Downloads {
            handle,
            defaults,
            adder,
            files,
            urls,
            torrents,
        })
    }

    /// The connection to dc-bt, if there is one.
    pub fn session(&self) -> Option<Session> {
        self.torrents.as_ref()?.session()
    }

    /// Stores everything and ends the engines. The tasks first: they stop with
    /// the engines still there, which know how far each of them is.
    pub async fn stop(&self) {
        self.handle.stop().await;
        let torrents = async {
            if let Some(torrents) = &self.torrents {
                torrents.stop().await;
            }
        };
        tokio::join!(self.urls.stop(), torrents);
    }
}

/// The defaults, the settings, and the passwords of the proxies by their id.
async fn settings(
    started: &Started<'_>,
) -> Result<(Settings, Loaded, Vec<(String, String)>), dcd_store::Error> {
    let folders = started.qts.folders();
    let mut shares = folders.shares.iter();
    let share = shares.find(|share| share.name.eq_ignore_ascii_case("download"));
    let usual = share.map_or(&folders.public, |share| &share.path);
    let usual = Settings::new(started.memory, &usual.to_string_lossy());

    let read = |db: &Db<'_>| Ok((db.setting("config")?, db.meta(SEEDING_DEFAULT)?));
    let (row, seeding) = started.store.read(read).await?;
    let by_memory = match seeding.as_deref() {
        Some(BY_MEMORY) => true,
        Some(UNLIMITED) => false,
        _ => {
            let is_new = started.store.is_new();
            let mut batch = Batch::new();
            batch.set_meta(SEEDING_DEFAULT, if is_new { BY_MEMORY } else { UNLIMITED });
            started.store.write(batch).await?;
            is_new
        }
    };
    let loaded = Settings::load(row.as_deref(), &usual, by_memory);
    let profiles = loaded.settings.proxy.profiles.iter();
    let ids = Vec::from_iter(profiles.map(|profile| profile.id.clone()));
    let inherits = loaded.password_to.clone();
    let passwords = started.store.read(move |db| {
        let password = |id: String| {
            // Versions up to 0.9.1 had one proxy, and one password
            let name = match inherits.as_ref() == Some(&id) {
                true => "proxy:password".to_owned(),
                false => format!("proxy:{id}"),
            };
            Ok((id, db.secret(&name)?.unwrap_or_default()))
        };
        ids.into_iter().map(password).collect()
    });
    let passwords = passwords.await?;
    Ok((usual, loaded, passwords))
}

/// Writes what the engine for URLs says about a task into its log.
fn log_of_tasks(store: Store) -> impl Fn(&str, &str) {
    move |task, line| {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let mut batch = Batch::new();
        batch.add_log(task, now.map_or(0, |now| now.as_secs() as i64), line);
        // Nobody waits for it
        drop(store.write(batch));
    }
}

/// What the coordinator, and whoever adds tasks, asks about accounts: those of
/// the NAS, and those at file hosters.
struct Accounts {
    store: Store,
    hosters: Hosters,
    qts: Qts,
    /// Never waits for a disk.
    files: Files,
    runtime: tokio::runtime::Handle,
}

impl Host for Accounts {
    fn is_admin(&self, account: &str) -> bool {
        self.qts.is_admin(account)
    }

    fn shown_folder(&self, account: &str, folder: &str) -> String {
        self.files.shown_folder(account, Path::new(folder))
    }
}

impl Sites for Accounts {
    fn resolve(&self, task: Arc<Task>) -> Resolving {
        let hosters = self.hosters.clone();
        let admin = self.qts.is_admin(&task.owner);
        Box::pin(async move {
            let options = &task.options;
            let link = Link {
                url: &options.orig_url,
                owner: &task.owner,
                admin,
                proxy: &options.proxy,
                account: (options.account_mode != "none").then_some(&*options.hoster_account),
            };
            let found = hosters.resolve(&link).await;
            match found.map_err(|failure| failure.to_string())? {
                Some(found) if !found.url.is_empty() => Ok(resolved(found)),
                _ => Err(Failure::TryLater.to_string()),
            }
        })
    }

    fn login(&self, task: &Task) -> Option<(String, String)> {
        let options = &task.options;
        let chosen = match options.account_mode.as_str() {
            "none" => return None,
            "manual" => {
                let name = format!("task:{}", task.hash);
                let secret = self.store.read(move |db| db.secret(&name));
                let secret = self.runtime.block_on(secret);
                let secret = secret.ok().flatten().filter(|secret| !secret.is_empty())?;
                let (user, password) = secret.split_once('\0').unwrap_or((&secret, ""));
                return Some((user.to_owned(), password.to_owned()));
            }
            "id" => Some(options.account_id.as_str()),
            _ => None,
        };
        let login = self.hosters.site_login(&task.owner, chosen, &task.source);
        match self.runtime.block_on(login) {
            Ok(login) => login.map(|login| (login.username, login.password)),
            Err(failure) => {
                log!("the login of a task cannot be read: {failure}");
                None
            }
        }
    }
}

impl Links for Accounts {
    fn services_of(&self, links: Vec<String>) -> Asking<Vec<Option<String>>> {
        let hosters = self.hosters.clone();
        Box::pin(async move {
            let services = hosters.services_of(&links).await.map_err(refused)?;
            let names = services.into_iter();
            Ok(names
                .map(|service| Some(service?.id().to_owned()))
                .collect())
        })
    }

    fn resolve(&self, link: HosterLink) -> Asking<Option<dcd_core::Found>> {
        let hosters = self.hosters.clone();
        Box::pin(async move {
            let link = Link {
                url: &link.url,
                owner: &link.owner,
                admin: link.admin,
                proxy: &link.proxy,
                account: link.account.as_deref(),
            };
            let found = hosters.resolve(&link).await.map_err(refused)?;
            Ok(found.map(|found| dcd_core::Found {
                name: found.name.clone(),
                size: found.size,
                at: resolved(found),
            }))
        })
    }
}

fn refused(failure: Failure) -> Error {
    match failure {
        Failure::Proxy(problem) => Error::Proxy(problem),
        failure => Error::Other(failure.to_string()),
    }
}

fn resolved(found: Found) -> Resolved {
    Resolved {
        url: found.url,
        headers: found.headers,
        expires_at: found.expires_at,
        no_pages: found.no_pages,
        account: found.account,
    }
}

/// Looks for the files of magnet links with dc-bt.
struct Probes(Option<Arc<TorrentEngine>>);

impl Probes {
    fn ask<T: Send + 'static>(&self, ask: impl FnOnce(Session) -> Answer<T>) -> Answer<T> {
        match self.0.as_ref().and_then(|engine| engine.session()) {
            Some(session) => ask(session),
            None => Box::pin(async { Err(dcd_engine::Error::Unreachable) }),
        }
    }
}

impl Prober for Probes {
    fn probe(&self, magnet: &str, dir: &Path, guard: bool) -> Answer<bool> {
        let dir = dir.to_string_lossy();
        self.ask(|session| session.probe(magnet, &dir, guard))
    }

    fn status(&self, hash: &str) -> Answer<Arc<Status>> {
        self.ask(|session| session.status(hash))
    }

    fn end(&self, hash: &str) -> Answer<()> {
        self.ask(|session| session.end_probe(hash))
    }
}

impl dcd_api::Daemon for Downloads {
    fn is_alive(&self) -> bool {
        self.handle.pulse().late < HANGS
    }

    fn engines(&self) -> Vec<dcd_api::Engine> {
        let engines = self.handle.snapshot().engines.clone().into_iter();
        let engine = |engine: dcd_core::EngineView| {
            let (kind, least) = match engine.torrents {
                true => (EngineKind::Torrents, Caps::default()),
                false => (EngineKind::Urls, least_caps()),
            };
            // What one that never answered can do is not known
            let known = engine.caps != Caps::default();
            dcd_api::Engine {
                name: engine.name,
                kind,
                up: engine.up,
                caps: if known { engine.caps } else { least },
            }
        };
        engines.map(engine).collect()
    }

    fn settings(&self) -> Arc<Settings> {
        self.handle.snapshot().settings.clone()
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        self.handle.snapshot()
    }

    fn activity(&self, of: &dyn Fn(&str) -> bool) -> Activity {
        let totals = self.handle.snapshot().totals(of);
        Activity {
            down: totals.down,
            up: totals.up,
            downloading: totals.downloading,
        }
    }

    fn shown_folder(&self, account: &str, folder: &Path) -> String {
        self.files.shown_folder(account, folder)
    }

    fn find_folder(&self, account: &str, shown: &str) -> Option<PathBuf> {
        self.files.find_folder(account, shown)
    }

    fn download_folder(&self, account: &str) -> PathBuf {
        self.files.download_folder(account)
    }

    fn emit(&self, kind: &'static str, owner: &str, data: Value) {
        match data {
            Value::Object(data) => self.handle.emit(kind, owner, data),
            _ => log!("the event {kind} has no data"),
        }
    }
}
