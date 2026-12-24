//! Which services this daemon has. This is the one place that knows them all.
//!
//! A part is made in [`start`], from what is [`Started`]. What it does by
//! itself runs with `parts.spawn(…)`, and what it has to finish when the daemon
//! stops goes to `parts.at_the_end(…)`. In [`Parts::attach`] it puts itself on
//! the server:
//!
//! - `api.serve(routes::NAME, &state, handler)` for each of its routes; those
//!   nobody has answer `503 not_built_yet`;
//! - `api.tell(key, …)` or `api.tell_admins(key, …)` for what the page learns
//!   from `GET /me`.

use std::fs;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use dcd_analytics::{Analytics, Keys};
use dcd_api::{Api, Counter, Daemon, EngineKind};
use dcd_auth::Auth;
use dcd_core::{Handle, MemoryProfile, SystemClocks};
use dcd_diag::Diagnostics;
use dcd_hosters::{Hosters, Warning};
use dcd_importer::Importer;
use dcd_net::Net;
use dcd_notify::Notifications;
use dcd_phpbox::Sandbox;
use dcd_qts::Qts;
use dcd_search::Search;
use dcd_store::{Batch, Store};
use dcd_trackers::{Judge, META_KEY, Trackers};
use dcd_update::Updater;
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::JoinSet;

use crate::downloads::Downloads;
use crate::handlers::diagnostics::{self, Logs};
use crate::handlers::events::Listening;
use crate::handlers::{
    Backend, accounts, adding, analytics, events, folders, importer, notify, previews, search,
    settings, tasks, trackers, updates,
};
use crate::run_files::Data;
use crate::{VERSION, legacy};

/// What a part can build on.
#[allow(dead_code, reason = "used by the parts as they come")]
pub struct Started<'a> {
    /// The folder the package is installed in.
    pub root: &'a Path,
    pub data: &'a Data,
    pub store: &'a Store,
    pub qts: &'a Qts,
    pub auth: &'a Auth,
    pub net: &'a Net,
    pub memory: MemoryProfile,
    /// A development instance shares the NAS with the installed package: it
    /// changes nothing outside its own folder.
    pub development: bool,
    /// Programs made for Download Station could connect before this version.
    pub v4_removed: bool,
}

/// The parts that run.
pub struct Parts {
    analytics: Analytics,
    backend: Arc<Backend>,
    listening: Arc<Listening>,
    downloads: Arc<Downloads>,
    hosters: Hosters,
    importer: Importer,
    search: Search,
    trackers: Trackers,
    updater: Updater,
    logs: Arc<Logs>,
    notifications: Notifications,
    v4_removed: bool,
    running: JoinSet<()>,
    ends: Vec<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

pub async fn start(started: &Started<'_>) -> Result<Parts, String> {
    let database = |error: dcd_store::Error| format!("database: {error}");
    let (hosters, warnings) = hosters(started);
    let trackers = public_trackers(started).await.map_err(database)?;
    let downloads = Downloads::start(started, &hosters, &trackers).await;
    let downloads = Arc::new(downloads.map_err(database)?);
    let daemon: Arc<dyn Daemon> = downloads.clone();

    let search = torrent_search(started).map_err(|error| format!("search: {error}"))?;
    let updater = Updater::open(dcd_update::Setup {
        net: started.net.clone(),
        store: started.store.clone(),
        root: started.root,
        data: started.data.folder(),
        version: VERSION,
    });
    let analytics = statistics(started, &daemon, &search).await;
    let logs = Arc::new(logs(started, &daemon).await.map_err(database)?);
    let backend = Backend {
        downloads: downloads.clone(),
        store: started.store.clone(),
        net: started.net.clone(),
        qts: started.qts.clone(),
        trackers: trackers.clone(),
        logs: logs.clone(),
        lists: Arc::default(),
    };
    let lists = backend.lists.clone();
    let importer = official_data(started, &downloads).await;
    let listening = Listening::new(
        started.auth.clone(),
        started.qts.clock().clone(),
        downloads.handle.journal().clone(),
    );
    let backend = Arc::new(backend);
    let analytics = analytics.map_err(database)?;
    let mut parts = Parts {
        notifications: notifications(started, &backend, analytics.counter()),
        analytics,
        backend,
        listening: Arc::new(listening),
        downloads,
        hosters,
        importer,
        search,
        trackers,
        updater: updater.await.map_err(database)?,
        logs,
        v4_removed: started.v4_removed,
        running: JoinSet::new(),
        ends: Vec::new(),
    };
    let downloads = parts.downloads.clone();
    parts.at_the_end(async move { downloads.stop().await });
    let handle = parts.downloads.handle.clone();
    parts.spawn(announce(warnings, handle));
    let notifications = parts.notifications.clone();
    parts.spawn(async move { notifications.run().await });
    let notifications = parts.notifications.clone();
    parts.at_the_end(async move { notifications.stop().await });
    let updater = parts.updater.clone();
    parts.spawn(async move { updater.run().await });
    let search = parts.search.clone();
    search.begin();
    parts.at_the_end(async move { search.stop() });
    let analytics = parts.analytics.clone();
    parts.spawn(async move { analytics.run().await });
    let (analytics, events) = (parts.analytics.clone(), parts.downloads.handle.events());
    parts.spawn(async move { analytics.watch(events).await });
    let analytics = parts.analytics.clone();
    parts.at_the_end(async move { analytics.save().await });
    let trackers = parts.trackers.clone();
    parts.spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            trackers.tick(daemon.settings().torrent.public_trackers);
            lists.forget();
        }
    });
    Ok(parts)
}

/// The hosters, and what they have to say about accounts: they are there before
/// the coordinator, through which everybody hears of it.
fn hosters(started: &Started<'_>) -> (Hosters, UnboundedReceiver<Warning>) {
    let (tell, warnings) = unbounded_channel();
    let hosters = Hosters::new(dcd_hosters::Setup {
        net: started.net.clone(),
        store: started.store.clone(),
        announce: Box::new(move |warning| {
            let _ = tell.send(warning);
        }),
    });
    (hosters, warnings)
}

async fn announce(mut warnings: UnboundedReceiver<Warning>, handle: Handle) {
    while let Some(warning) = warnings.recv().await {
        if let Ok(Value::Object(data)) = serde_json::to_value(&warning) {
            handle.emit("account.expiring", &warning.owner, data);
        }
    }
}

fn torrent_search(started: &Started<'_>) -> io::Result<Search> {
    let low_memory = started.memory == MemoryProfile::Low;
    let sandbox = Sandbox::new(dcd_phpbox::Settings {
        folder: started.data.path("phpbox"),
        version: VERSION.to_owned(),
        net: started.net.clone(),
        low_memory,
        development: started.development,
    });
    Search::open(dcd_search::Setup {
        folder: started.data.path("search"),
        version: VERSION.to_owned(),
        net: started.net.clone(),
        runner: Some(Arc::new(sandbox)),
        low_memory,
    })
}

/// What the official Download Station left on the NAS.
async fn official_data(started: &Started<'_>, downloads: &Downloads) -> Importer {
    let importer = Importer::open(dcd_importer::Setup {
        store: started.store.clone(),
        qts: started.qts.clone(),
        auth: started.auth.clone(),
        files: downloads.files.clone(),
        core: downloads.handle.clone(),
        defaults: downloads.defaults.clone(),
        usual_caps: dcd_engine_bt::usual_caps(),
        time: Arc::new(SystemClocks::new()),
        folder: started.data.path("import"),
        root: "/".into(),
    });
    importer.await
}

fn notifications(started: &Started<'_>, backend: &Arc<Backend>, count: Counter) -> Notifications {
    let setup = dcd_notify::Setup {
        store: started.store.clone(),
        auth: started.auth.clone(),
        qts: started.qts.clone(),
        net: started.net.clone(),
        resolver: Net::new(started.net.roots().clone()),
        files: backend.downloads.files.clone(),
        downloads: Arc::new(notify::Chats(backend.clone())),
        time: Arc::new(SystemClocks::new()),
        count,
    };
    Notifications::new(setup, backend.downloads.handle.clone())
}

/// Where reports go. A build without these two never sends any.
fn receiver() -> Option<Keys> {
    let measurement_id = option_env!("DC_ANALYTICS_ID").filter(|id| !id.is_empty())?;
    let secret = option_env!("DC_ANALYTICS_SECRET").filter(|secret| !secret.is_empty())?;
    Some(Keys {
        measurement_id,
        secret,
    })
}

async fn statistics(
    started: &Started<'_>,
    daemon: &Arc<dyn Daemon>,
    search: &Search,
) -> Result<Analytics, dcd_store::Error> {
    let (daemon, search) = (daemon.clone(), search.clone());
    let arch = fs::read_to_string(started.root.join("bin/arch")).unwrap_or_default();
    let setup = dcd_analytics::Setup {
        net: started.net.clone(),
        store: started.store.clone(),
        qts: started.qts.clone(),
        data: started.data.folder().to_owned(),
        version: VERSION,
        arch: arch.trim().to_owned(),
        keys: receiver(),
        hosters: &dcd_hosters::ACCOUNT_KINDS,
        channels: &dcd_notify::SERVICES,
        facts: Box::new(move || {
            let engines = daemon.engines();
            let counts = search.counts();
            let sources = dcd_analytics::Sources {
                enabled: counts.enabled as i64,
                custom: counts.custom as i64,
                torznab: counts.torznab as i64,
                programs: counts.programs as i64,
            };
            let of = |kind| engines.iter().find(|engine| engine.kind == kind);
            dcd_analytics::Facts {
                settings: daemon.settings(),
                torrents: of(EngineKind::Torrents).is_some(),
                urls: of(EngineKind::Urls).map(|engine| engine.caps),
                search: Some(sources),
            }
        }),
    };
    Analytics::open(setup).await
}

async fn logs(started: &Started<'_>, daemon: &Arc<dyn Daemon>) -> Result<Logs, dcd_store::Error> {
    let setup = dcd_diag::Setup {
        store: started.store.clone(),
        qts: started.qts.clone(),
        package: started.root.to_owned(),
        data: started.data.folder().to_owned(),
    };
    Ok(Logs {
        diagnostics: Diagnostics::open(setup).await?,
        daemon: daemon.clone(),
        memory: started.memory,
    })
}

async fn public_trackers(started: &Started<'_>) -> Result<Trackers, dcd_store::Error> {
    let kept = started.store.read(|db| db.meta(META_KEY)).await?;
    let store = started.store.clone();
    Ok(Trackers::new(dcd_trackers::Setup {
        net: started.net.clone(),
        judge: Judge::new(started.net.roots().clone()),
        data: started.data.folder(),
        version: VERSION,
        kept,
        keep: Box::new(move |state| {
            let mut batch = Batch::new();
            batch.set_meta(META_KEY, state);
            // Nobody waits for it: the list can be fetched again
            drop(store.write(batch));
        }),
    }))
}

impl Parts {
    pub fn daemon(&self) -> Arc<dyn Daemon> {
        self.downloads.clone()
    }

    pub fn attach(&self, api: &mut Api) {
        accounts::serve(api, &self.hosters);
        trackers::serve(api, &self.trackers);
        updates::serve(api, &self.updater);
        diagnostics::serve(api, &self.logs);
        analytics::serve(api, &self.analytics);
        notify::serve(api, &self.notifications);
        search::serve(api, &self.search);
        tasks::serve(api, &self.backend);
        previews::serve(api, &self.backend);
        events::serve(api, &self.listening);
        adding::serve(api, &self.backend);
        folders::serve(api, &self.backend);
        settings::serve(api, &self.backend);
        importer::serve(api, &self.importer);
        if self.v4_removed {
            legacy::tell(api);
        }
    }

    /// Counts for the usage statistics what the server is asked for.
    pub fn counter(&self) -> Counter {
        self.analytics.counter()
    }

    /// Runs beside the server and is dropped where it is when the daemon stops.
    pub fn spawn(&mut self, work: impl Future<Output = ()> + Send + 'static) {
        self.running.spawn(work);
    }

    pub fn at_the_end(&mut self, end: impl Future<Output = ()> + Send + 'static) {
        self.ends.push(Box::pin(end));
    }

    /// The last one first: it may still need those before it.
    pub async fn stop(mut self) {
        self.running.shutdown().await;
        for end in self.ends.into_iter().rev() {
            end.await;
        }
    }
}
