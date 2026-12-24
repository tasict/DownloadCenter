use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use dcd_logs::log;
use dcd_net::Net;
use dcd_release::{Feed, FeedRelease, PublicKey, compare, is_prerelease, is_version};
use dcd_store::{Batch, SCHEMA_VERSION, Store};
use tokio::time::sleep;

use crate::backups::Backups;
use crate::fetch::{Failure, Fetcher, Parts, Progress};
use crate::files::{first_line, unix_time};
use crate::install::{Failed, Installation, undo};
use crate::script::{forget, launch, outcome};
use crate::view::{Entry, Job, Last, Phase, Relation, View};

/// The index of the releases on the project's site.
pub const FEED_URL: &str = "https://tasict.github.io/DownloadCenter/updates.json";
/// Where the files of a release in it have to come from.
pub(crate) const FILES: &str = "https://github.com/tasict/DownloadCenter/releases/download/";
/// The content of `tools/release-key.pub`.
pub const PUBLIC_KEY: &str = "dcrelease-ed25519 Wz1hu8WDbdJwmbUh+EQ0R/aP0aXmqPp3vHk9gLtK/Hk=";

const MAX_FEED_SIZE: u64 = 4 << 20;
const FEED_IS_GOOD_FOR: i64 = 12 * 3600;
const FIRST_LOOK: Duration = Duration::from_secs(2 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(30 * 60);

const AUTO: &str = "update_auto";
const PRERELEASES: &str = "update_pre";
const SKIP: &str = "update_skip";
const CHECKED: &str = "update_checked";
const FEED: &str = "update_feed_cache";
const LAST: &str = "update_last";

/// What the updater works with.
pub struct Setup<'a> {
    pub net: Net,
    pub store: Store,
    /// The folder the package is installed in.
    pub root: &'a Path,
    /// Its folder `data`.
    pub data: &'a Path,
    pub version: &'a str,
}

/// What an administrator can set; `None` leaves it as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub auto_check: Option<bool>,
    pub prerelease: Option<bool>,
    /// A version that is not to be offered.
    pub skip: Option<String>,
}

/// Why an update does not start. The texts go into the log; the API has its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Another one is running.
    Busy,
    /// There is no such version, or no feed yet.
    NotFound,
    /// It is the version that runs.
    Same,
    /// It has no package for this NAS.
    NoPackage,
    /// Going back needs a backup, and there is none.
    NoBackup,
    /// Going back needs a backup, and nobody agreed to that.
    RestoreRequired,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refused::Busy => "an update is already running",
            Refused::NotFound => "no such release",
            Refused::Same => "that version is installed",
            Refused::NoPackage => "no package for this architecture",
            Refused::NoBackup => {
                "going back needs a database backup from that version, and there is none"
            }
            Refused::RestoreRequired => "going back needs the database backup restored",
        })
    }
}

impl std::error::Error for Refused {}

/// The feed could not be read. Why is in [`View::check_error`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckFailed;

/// The updater of an installation. Clones are the same one.
#[derive(Clone)]
pub struct Updater(Arc<Inner>);

struct Inner {
    fetcher: Fetcher,
    store: Store,
    root: PathBuf,
    data: PathBuf,
    version: String,
    arch: String,
    feed_url: String,
    inside: Inside,
    state: Mutex<Known>,
}

pub(crate) type Launch = Arc<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;
pub(crate) type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// What only the tests change.
pub(crate) struct Inside {
    pub(crate) key: &'static str,
    /// The layout of the database this version writes.
    pub(crate) schema: i64,
    pub(crate) parts: Parts,
    pub(crate) launch: Launch,
    pub(crate) now: Clock,
}

impl Default for Inside {
    fn default() -> Inside {
        Inside {
            key: PUBLIC_KEY,
            schema: SCHEMA_VERSION,
            parts: Parts::default(),
            launch: Arc::new(launch),
            now: Arc::new(unix_time),
        }
    }
}

#[derive(Default)]
struct Known {
    auto_check: bool,
    prerelease: bool,
    skip: String,
    feed: Option<Feed>,
    checked: i64,
    check_error: String,
    job: Job,
    started: Option<Instant>,
    progress: Arc<Progress>,
    last: Option<Last>,
}
impl Updater {
    /// Reads what is kept, and stores how the update went that this start
    /// completes.
    ///
    /// The first line of the file `update_feed` in the data folder replaces the
    /// address of the feed, to try the updater: http and files of this NAS are
    /// taken then too, though nothing without a valid signature. With the file
    /// `update_dryrun` the script is written and not run.
    pub async fn open(setup: Setup<'_>) -> Result<Updater, dcd_store::Error> {
        Updater::with(setup, Inside::default()).await
    }

    pub(crate) async fn with(
        setup: Setup<'_>,
        mut inside: Inside,
    ) -> Result<Updater, dcd_store::Error> {
        let Setup { store, data, .. } = setup;
        let kept = store.read(|db| {
            let keys = [AUTO, PRERELEASES, SKIP, CHECKED, FEED, LAST];
            let values = keys.map(|key| db.meta(key));
            let values: Result<Vec<_>, _> = values.into_iter().collect();
            Ok(values?.into_iter().map(Option::unwrap_or_default))
        });
        let mut kept = kept.await?;
        let mut next = || kept.next().unwrap_or_default();
        let on = |value: String, default| match &*value {
            "1" => true,
            "0" => false,
            _ => default,
        };
        let state = Known {
            auto_check: on(next(), true),
            prerelease: on(next(), false),
            skip: next(),
            checked: next().parse().unwrap_or(0),
            feed: Feed::parse(next().as_bytes()).ok(),
            last: serde_json::from_str(&next()).ok(),
            ..Known::default()
        };
        if data.join("update_dryrun").exists() {
            inside.launch = Arc::new(|script| {
                log!("update: dry run, not running {}", script.display());
                Ok(())
            });
        }
        let custom = first_line(&data.join("update_feed"));
        if custom.is_some() {
            log!("update: the feed is the one in data/update_feed, not the project's");
        }
        let updater = Updater(Arc::new(Inner {
            fetcher: Fetcher {
                net: setup.net,
                agent: format!("DownloadCenter/{}", setup.version),
                custom: custom.is_some(),
                parts: inside.parts,
            },
            store,
            root: setup.root.to_owned(),
            data: data.to_owned(),
            version: setup.version.to_owned(),
            arch: architecture(setup.root),
            feed_url: custom.unwrap_or_else(|| FEED_URL.to_owned()),
            inside,
            state: Mutex::new(state),
        }));
        updater.0.backups().clear();
        updater.finish().await;
        Ok(updater)
    }

    /// Stores how the update went that was running when the last dcd ended.
    async fn finish(&self) {
        let inner = &self.0;
        let last = outcome(&inner.data, &inner.version, (inner.inside.now)());
        if let Some(last) = last {
            log!("update {} -> {}: ok={}", last.from, last.to, last.ok);
            let text = serde_json::to_string(&last).unwrap_or_default();
            inner.known().last = Some(last);
            if let Err(error) = inner.keep([(LAST, text)]).await {
                // The next start tries it again
                log!("update: the outcome is not stored: {error}");
                return;
            }
        }
        forget(&inner.data);
    }

    /// Looks for new versions twice a day, when that is wanted, and deletes old
    /// backups. It never ends; whoever ends the daemon drops it.
    pub async fn run(&self) {
        let mut pruned = 0;
        let mut pause = FIRST_LOOK;
        loop {
            sleep(pause).await;
            pause = LOOK_EVERY;
            self.tick(&mut pruned).await;
        }
    }

    pub(crate) async fn tick(&self, pruned: &mut i64) {
        let inner = &self.0;
        let now = (inner.inside.now)();
        let due = |since: i64, seconds| !(0..seconds).contains(&now.saturating_sub(since));
        let check = {
            let known = inner.known();
            // Nothing starts meanwhile that could need one of the backups
            if due(*pruned, 86_400) && !known.is_busy() {
                inner.backups().prune(now, None);
                *pruned = now;
            }
            known.auto_check && due(known.checked, FEED_IS_GOOD_FOR)
        };
        if check && self.check().await.is_err() {
            log!("update check: {}", inner.known().check_error);
        }
    }

    /// Reads the feed now. One that cannot be used leaves the last one.
    pub async fn check(&self) -> Result<(), CheckFailed> {
        let inner = &self.0;
        let found = inner.read_feed().await;
        let now = (inner.inside.now)();
        let mut values = vec![(CHECKED, now.to_string())];
        let result = {
            let mut known = inner.known();
            known.checked = now;
            match found {
                Ok((feed, text)) => {
                    known.feed = Some(feed);
                    known.check_error.clear();
                    values.push((FEED, text));
                    Ok(())
                }
                Err(error) => {
                    known.check_error = error;
                    Err(CheckFailed)
                }
            }
        };
        if let Err(error) = inner.keep(values).await {
            log!("update: the feed is not stored: {error}");
        }
        result
    }

    pub async fn set(&self, preferences: Preferences) -> Result<(), dcd_store::Error> {
        let inner = &self.0;
        let digit = |on: bool| if on { "1" } else { "0" }.to_owned();
        let Preferences {
            auto_check,
            prerelease,
            skip,
        } = preferences;
        let values = [
            (AUTO, auto_check.map(digit)),
            (PRERELEASES, prerelease.map(digit)),
            (SKIP, skip.clone()),
        ];
        let values = values.into_iter();
        let values = values.filter_map(|(key, value)| Some((key, value?)));
        inner.keep(values).await?;
        let mut known = inner.known();
        known.auto_check = auto_check.unwrap_or(known.auto_check);
        known.prerelease = prerelease.unwrap_or(known.prerelease);
        if let Some(skip) = skip {
            known.skip = skip;
        }
        Ok(())
    }

    /// Everything the settings and the toolbar show.
    pub fn status(&self) -> View {
        self.0.view(&self.0.known())
    }

    /// The update that is running.
    pub fn job(&self) -> Job {
        self.0.known().job()
    }

    /// Starts updating, or going back, to a version of the feed. Going back to
    /// one with an older layout of the database needs `restore`: the backup of
    /// that time takes its place, and what changed since then is lost. Gives
    /// back what [`status`](Self::status) says at the beginning.
    ///
    /// To be called in a tokio runtime, which does the work.
    pub fn install(&self, version: &str, restore: bool) -> Result<View, Refused> {
        let inner = &self.0;
        let mut known = inner.known();
        if known.is_busy() {
            return Err(Refused::Busy);
        }
        let mut releases = known.feed.iter().flat_map(|feed| &feed.releases);
        let release = releases
            .rfind(|release| release.version == version && is_version(version))
            .ok_or(Refused::NotFound)?
            .clone();
        if version == inner.version {
            return Err(Refused::Same);
        }
        let entry = inner.entry(&release);
        let asset = release.assets.get(&inner.arch).cloned();
        let asset = asset.filter(|_| entry.installable);
        let asset = asset.ok_or(Refused::NoPackage)?;
        if entry.needs_restore && entry.backup_at.is_none() {
            return Err(Refused::NoBackup);
        }
        if entry.needs_restore && !restore {
            return Err(Refused::RestoreRequired);
        }
        let progress = Arc::new(Progress::default());
        let size = u64::try_from(asset.size).unwrap_or(0);
        progress.total.store(size, Ordering::Relaxed);
        known.progress = progress.clone();
        known.started = Some(Instant::now());
        known.job = Job {
            phase: Phase::Download,
            target: version.to_owned(),
            ..Job::default()
        };
        let view = inner.view(&known);
        let updater = self.clone();
        tokio::spawn(async move {
            if let Err(Failed(step, detail)) =
                updater.update(release, asset, restore, progress).await
            {
                log!("update: {step}: {detail}");
                let mut known = updater.0.known();
                known.job.phase = Phase::Failed;
                known.job.error = step;
                known.job.detail = detail;
                known.job.at = Some((updater.0.inside.now)());
            }
        });
        Ok(view)
    }

    async fn update(
        &self,
        release: FeedRelease,
        asset: dcd_release::FeedAsset,
        restore: bool,
        progress: Arc<Progress>,
    ) -> Result<(), Failed> {
        let inner = &self.0;
        let key = PublicKey::parse(inner.inside.key.as_bytes());
        let version = release.version.clone();
        let installation = Installation {
            fetcher: inner.fetcher.clone(),
            key: key.map_err(|error| Failed("signature", error.to_string()))?,
            store: inner.store.clone(),
            root: inner.root.clone(),
            data: inner.data.clone(),
            version: inner.version.clone(),
            arch: inner.arch.clone(),
            schema: inner.inside.schema,
            release,
            asset,
            restore,
            progress,
            now: (inner.inside.now)(),
        };
        let phase = |phase| inner.known().job.phase = phase;
        let script = installation.prepare(phase).await?;
        log!("update: installing {version} (from {})", inner.version);
        (inner.inside.launch)(&script).map_err(|error| {
            undo(&inner.data);
            Failed("install", error.to_string())
        })
    }
}

impl Known {
    fn is_busy(&self) -> bool {
        !matches!(self.job.phase, Phase::Idle | Phase::Failed)
    }

    fn job(&self) -> Job {
        let started = self.started.filter(|_| self.is_busy());
        Job {
            done: self.progress.done.load(Ordering::Relaxed),
            total: self.progress.total.load(Ordering::Relaxed),
            elapsed: started.map(|started| started.elapsed().as_secs()),
            ..self.job.clone()
        }
    }
}

impl Inner {
    fn view(&self, known: &Known) -> View {
        let releases = known.feed.iter().flat_map(|feed| &feed.releases);
        let releases: Vec<Entry> = releases
            .filter(|release| {
                let version = &release.version;
                known.prerelease || !is_prerelease(version) || *version == self.version
            })
            .map(|release| self.entry(release))
            .collect();
        let newer = |entry: &&Entry| entry.relation == Relation::Newer && entry.installable;
        let latest = releases.iter().find(newer).cloned();
        // A version somebody built has no place in the order
        let latest = latest.filter(|_| is_version(&self.version));
        View {
            current: self.version.clone(),
            arch: self.arch.clone(),
            schema: self.inside.schema,
            auto_check: known.auto_check,
            prerelease: known.prerelease,
            skip: known.skip.clone(),
            checked_at: known.checked,
            check_error: known.check_error.clone(),
            feed: if self.fetcher.custom {
                self.feed_url.clone()
            } else {
                String::new()
            },
            available: latest
                .as_ref()
                .is_some_and(|latest| latest.version != known.skip),
            latest,
            releases,
            job: known.job(),
            last: known.last.clone(),
        }
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn backups(&self) -> Backups {
        Backups::new(&self.data)
    }

    async fn keep(
        &self,
        values: impl IntoIterator<Item = (&'static str, String)>,
    ) -> Result<(), dcd_store::Error> {
        let mut batch = Batch::new();
        for (key, value) in values {
            batch.set_meta(key, value);
        }
        self.store.write(batch).await.map(drop)
    }

    async fn read_feed(&self) -> Result<(Feed, String), String> {
        let text = self.fetcher.small(&self.feed_url, MAX_FEED_SIZE).await;
        let text = text.map_err(|error: Failure| error.to_string())?;
        let feed = Feed::parse(&text).map_err(|error| error.to_string())?;
        let text = String::from_utf8(text).map_err(|error| error.to_string())?;
        Ok((feed, text))
    }

    fn entry(&self, release: &FeedRelease) -> Entry {
        let version = &release.version;
        let schema = release.schema.max(1);
        let relation = if *version == self.version {
            Relation::Current
        } else if compare(version, &self.version).is_gt() {
            Relation::Newer
        } else {
            Relation::Older
        };
        let asset = release.assets.get(&self.arch);
        let asset = asset.filter(|_| !self.arch.is_empty());
        let ours = |url: &str| self.fetcher.custom || url.starts_with(FILES);
        let needs_restore = relation == Relation::Older && schema < self.inside.schema;
        let backup = needs_restore.then(|| self.backups().newest_for(schema));
        Entry {
            version: version.clone(),
            date: release.date.clone(),
            prerelease: is_prerelease(version),
            notes: release.notes.clone(),
            url: release.url.clone(),
            schema,
            relation,
            size: asset.map_or(0, |asset| asset.size),
            installable: relation != Relation::Current
                && asset.is_some_and(|asset| ours(&asset.url)),
            needs_restore,
            backup_at: backup.flatten().map(|backup| backup.at),
        }
    }
}

/// The architecture of the package, which the build writes beside dcd: two of
/// them share one processor.
fn architecture(root: &Path) -> String {
    let built_in = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "arm_64",
        _ => "",
    };
    first_line(&root.join("bin/arch")).unwrap_or_else(|| built_in.to_owned())
}
