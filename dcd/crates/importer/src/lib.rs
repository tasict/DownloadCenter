//! Taking over settings and tasks from the official Download Station, which is
//! no longer made. Its files are only read:
//!
//! - `/etc/config/ds.conf` with its settings,
//! - at the top of each volume `.torrent/ds.db` with its tasks and accounts, and
//!   the `.torrent` files of its torrents beside it,
//! - in each share `@DownloadStationTempFiles` with what it has of incomplete
//!   tasks.
//!
//! All of that may be damaged, and users had a hand in it. `official`,
//! `database` and `temp` say what is read at all; `conf` and `plan` decide what
//! becomes of it, without reading or writing anything; `run` does it. It can be
//! done again: what is there already is left out.
//!
//! An incomplete task goes on with the data the official package has of it,
//! where that is, so that nothing is moved before it is complete.

#![forbid(unsafe_code)]

mod conf;
mod database;
mod official;
mod plan;
mod run;
mod service;
mod temp;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use dcd_auth::{Admin, Auth};
use dcd_compat::json_fields;
use dcd_core::{Files, Handle, Settings, Snapshot, Time};
use dcd_engine::Caps;
use dcd_qts::Qts;
use dcd_store::Store;
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::sync::{Mutex, oneshot};

use database::Database;
use official::{Failure, Official, Scratch, volumes};
use run::Owners;

/// The official package, for QTS.
const PACKAGE: &str = "DownloadStation";
const CONF: &str = "/etc/config/ds.conf";
/// The row of the settings with the summary of the last import.
const LAST: &str = "import_last";

pub struct Setup {
    pub store: Store,
    pub qts: Qts,
    pub auth: Auth,
    pub files: Files,
    pub core: Handle,
    /// The settings of a new installation.
    pub defaults: Settings,
    /// What the engine for torrents can do, for as long as it has not answered.
    pub usual_caps: Caps,
    pub time: Arc<dyn Time>,
    /// For copies of the databases: `data/import`. What is in it is deleted.
    pub folder: PathBuf,
    /// In front of the paths of the official package: `/`.
    pub root: PathBuf,
}

impl Setup {
    fn path(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    fn now(&self) -> i64 {
        self.time.now().unix
    }

    fn volumes(&self) -> Vec<PathBuf> {
        let is_volume = |folder: &Path| self.files.is_volume(folder);
        volumes(&self.path("/share"), is_volume)
    }

    /// The name of the engine for torrents, and what it can do. `None` when
    /// there is none, not when it has not answered yet.
    fn torrent_engine(&self, snapshot: &Snapshot) -> Option<(&'static str, Caps)> {
        let engine = snapshot.engines.iter().find(|engine| engine.torrents)?;
        let has_answered = engine.caps != Caps::default();
        let caps = if has_answered {
            engine.caps
        } else {
            self.usual_caps
        };
        Some((engine.name, caps))
    }
}

/// Copies are the same.
#[derive(Clone)]
pub struct Importer {
    setup: Arc<Setup>,
    is_offered: bool,
    /// Held while the official data is read or taken over.
    busy: Arc<Mutex<()>>,
}

/// What there is to take over: the answer of `GET /import`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Detection {
    /// The page for it is shown.
    pub available: bool,
    pub official: OfficialPackage,
    pub settings: FoundSettings,
    pub volumes: Vec<FoundVolume>,
    /// Accounts with tasks or logins that may not use Download Center.
    pub users_missing: BTreeSet<String>,
    /// `None` for none.
    pub warnings: Option<Vec<String>>,
    /// The summary of the last import.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<Map<String, Value>>,
    pub migrated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct OfficialPackage {
    pub enabled: bool,
    pub installed: bool,
    pub running: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FoundSettings {
    pub found: bool,
}

/// How much there is on a volume.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FoundVolume {
    pub path: String,
    pub tasks: usize,
    pub unfinished: usize,
    pub completed: usize,
    pub accounts: usize,
}

/// What is to be taken over: the body of `POST /import`.
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub settings: bool,
    pub unfinished: bool,
    pub completed: bool,
    pub accounts: bool,
    /// Accounts that may use Download Center from now on.
    pub add_users: Vec<String>,
}

json_fields!(Request {
    settings,
    unfinished,
    completed,
    accounts,
    add_users
});

/// What was taken over. The texts are in English.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub settings: bool,
    pub tasks_added: usize,
    pub tasks_skipped: usize,
    pub history_added: usize,
    pub accounts_added: usize,
    pub users_added: usize,
    pub warnings: Vec<String>,
    pub time: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The official package runs, and would write to the same files.
    OfficialRuns,
    /// It could not be stopped; why, for the administrator.
    NotStopped(String),
    /// The work ended before it was done.
    Broken,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::OfficialRuns => f.write_str("Stop the official Download Station first"),
            Refused::NotStopped(why) => f.write_str(why),
            Refused::Broken => f.write_str("the import was interrupted"),
        }
    }
}

impl std::error::Error for Refused {}

impl Importer {
    pub async fn open(setup: Setup) -> Importer {
        let setup = Arc::new(setup);
        let shared = setup.clone();
        let is_offered = apart(async move || is_offered(&shared).await);
        Importer {
            setup,
            // The daemon starts without an answer, too
            is_offered: is_offered.await.unwrap_or_default(),
            busy: Arc::default(),
        }
    }

    /// Whether administrators are asked once if they want to import. Decided
    /// when the daemon starts.
    pub fn is_offered(&self) -> bool {
        self.is_offered
    }

    pub async fn detect(&self) -> Result<Detection, Refused> {
        let importer = self.clone();
        apart(async move || {
            let _busy = importer.busy.lock().await;
            detect(&importer.setup).await
        })
        .await
    }

    /// Goes on to the end when nobody waits for it any more.
    pub async fn import(&self, by: Admin<'_>, request: Request) -> Result<Summary, Refused> {
        let importer = self.clone();
        let by = (*by).clone();
        apart(async move || {
            // The two would write to the same files
            if service::is_running(&importer.setup.root) {
                return Err(Refused::OfficialRuns);
            }
            let _busy = importer.busy.lock().await;
            let by = by.admin().ok_or(Refused::Broken)?;
            Ok(run::import(&importer.setup, by, request).await)
        })
        .await?
    }

    /// Stops the official package and turns it off. Says whether it still runs.
    pub async fn stop_official(&self, _: Admin<'_>) -> Result<bool, Refused> {
        let importer = self.clone();
        apart(async move || {
            let stopped = service::stop(&importer.setup).await;
            stopped.map_err(Refused::NotStopped)?;
            Ok(service::is_running(&importer.setup.root))
        })
        .await?
    }
}

/// Does something on a thread of its own, whether or not the request that wants
/// it is still there: it can wait for disks for a long time, and must not take
/// the place of others while it does.
async fn apart<T: Send + 'static>(
    work: impl AsyncFnOnce() -> T + Send + 'static,
) -> Result<T, Refused> {
    let (done, answer) = oneshot::channel();
    let runtime = tokio::runtime::Handle::current();
    let thread = thread::Builder::new().name("import".to_owned());
    let started = thread.spawn(move || {
        let _ = done.send(runtime.block_on(work()));
    });
    started.map_err(|_| Refused::Broken)?;
    answer.await.map_err(|_| Refused::Broken)
}

/// A volume whose database could be read.
struct Volume {
    path: PathBuf,
    official: Official,
    database: Database,
}

/// Reads what is on the volumes, with a warning for each that cannot be read.
fn open_volumes(setup: &Setup) -> (Vec<Volume>, Vec<String>) {
    let (mut volumes, mut warnings) = (Vec::new(), Vec::new());
    for (index, path) in setup.volumes().into_iter().enumerate() {
        match open_volume(setup, &path) {
            Ok((official, database)) => volumes.push(Volume {
                path,
                official,
                database,
            }),
            Err(why) => warnings.push(format!(
                "Cannot read the official database on volume {}: {why}",
                index + 1
            )),
        }
    }
    (volumes, warnings)
}

fn open_volume(setup: &Setup, path: &Path) -> Result<(Official, Database), Failure> {
    let official = Official::open(path)?;
    let scratch = Scratch::new(&setup.folder)?;
    let copy = official.copy_database(scratch.0)?;
    let database = database::read(&copy, setup.now())?;
    Ok((official, database))
}

async fn is_offered(setup: &Setup) -> bool {
    let is_installed = setup.qts.package(PACKAGE).await.installed;
    is_installed
        && !is_migrated(last_import(setup).await.as_ref())
        && (setup.path(CONF).exists() || !setup.volumes().is_empty())
}

async fn detect(setup: &Setup) -> Detection {
    let package = setup.qts.package(PACKAGE).await;
    let found = setup.path(CONF).exists();
    let (volumes, warnings) = open_volumes(setup);
    let mut owners = Owners::new(setup);
    let mut users_missing = BTreeSet::new();
    for Volume { database, .. } in &volumes {
        let tasks = database.tasks.iter().map(|task| &task.owner);
        let logins = database.logins.iter().map(|login| &login.owner);
        for owner in tasks.chain(logins).filter(|owner| !owner.is_empty()) {
            if !owners.may(owner).await {
                users_missing.insert(owner.clone());
            }
        }
    }
    let last = last_import(setup).await;
    let migrated = is_migrated(last.as_ref());
    Detection {
        available: package.installed && (found || !volumes.is_empty()) && !migrated,
        official: OfficialPackage {
            enabled: package.enabled,
            installed: package.installed,
            running: service::is_running(&setup.root),
        },
        settings: FoundSettings { found },
        volumes: volumes.iter().map(FoundVolume::of).collect(),
        users_missing,
        warnings: Some(warnings).filter(|warnings| !warnings.is_empty()),
        last,
        migrated,
    }
}

impl FoundVolume {
    fn of(volume: &Volume) -> FoundVolume {
        let tasks = &volume.database.tasks;
        let completed = tasks.iter().filter(|task| task.is_complete()).count();
        FoundVolume {
            path: volume.path.display().to_string(),
            tasks: tasks.len(),
            unfinished: tasks.len() - completed,
            completed,
            accounts: volume.database.logins.len(),
        }
    }
}

async fn last_import(setup: &Setup) -> Option<Map<String, Value>> {
    let row = setup.store.read(|db| db.setting(LAST)).await.ok()??;
    serde_json::from_str(&row).ok()
}

/// Whether something was taken over already.
fn is_migrated(last: Option<&Map<String, Value>>) -> bool {
    let time = last.and_then(|last| last.get("time")?.as_f64());
    time.is_some_and(|time| time > 0.0)
}
