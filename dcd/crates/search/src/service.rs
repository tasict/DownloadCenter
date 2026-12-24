//! Searches run on their own; whoever has started one comes back to look.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dcd_logs::log;
use dcd_net::Net;
use dcd_phpbox::{Runner, Unavailable};
use serde::Serialize;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};

use crate::ask::Asker;
use crate::catalogue::Catalogues;
use crate::category::Category;
use crate::check::is_printable;
use crate::error::Error;
use crate::failure::Failure;
use crate::fetch::Fetcher;
use crate::job::{Job, TorrentFile, View};
use crate::limits::Limits;
use crate::source::Source;
use crate::store::Store;
use crate::views::categories;

const MINUTE: Duration = Duration::from_secs(60);
/// How long a search can be looked at when it is over.
const KEPT_FOR: Duration = Duration::from_secs(30 * 60);
/// The searches an account can start in a minute.
const STARTS: usize = 20;
/// The files an account can fetch at the same time.
const FILES_AT_ONCE: usize = 2;

/// What the searches need from the rest of the daemon.
pub struct Setup {
    /// The folder of the sources, `search` in the data folder. It is made when
    /// it is not there.
    pub folder: PathBuf,
    /// The version of Download Center, for the servers that are asked.
    pub version: String,
    pub net: Net,
    /// Without one, plugins of another NAS never run.
    pub runner: Option<Arc<dyn Runner>>,
    /// This NAS has little memory: less is done at once, and less is kept.
    pub low_memory: bool,
}

/// The torrent search. The routes under `/search` have a method each.
#[derive(Clone)]
pub struct Search(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
    limits: Limits,
    pub asker: Asker,
    jobs: Mutex<Jobs>,
    /// When it was last tried whether programs can run.
    checked: Mutex<Option<Instant>>,
}

#[derive(Default)]
struct Jobs {
    /// The oldest first.
    all: Vec<Arc<Job>>,
    /// When the searches of the last minute were started, by owner.
    starts: HashMap<String, Vec<Instant>>,
    /// The files on their way, by owner.
    fetching: HashMap<String, usize>,
}

/// A source as everybody sees it who may search.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceView {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub categories: Vec<&'static str>,
}

/// How many sources there are, for the usage statistics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Ready to be searched.
    pub enabled: usize,
    /// Plugin files.
    pub custom: usize,
    pub torznab: usize,
    /// Plugins of another NAS.
    pub programs: usize,
}

impl Search {
    /// Reads the sources. Only a folder that cannot be made is an error; a source
    /// that cannot be used is left out, and the log says so.
    pub fn open(setup: Setup) -> io::Result<Search> {
        let limits = if setup.low_memory {
            Limits::LOW
        } else {
            Limits::NORMAL
        };
        Ok(Search(Arc::new(Inner {
            limits,
            asker: Asker {
                fetcher: Fetcher::new(setup.net, &setup.version),
                runner: setup.runner,
                store: Store::open(setup.folder)?,
                catalogues: Catalogues::new(limits),
            },
            jobs: Mutex::default(),
            checked: Mutex::default(),
        })))
    }

    /// Finds out in the background whether plugins of another NAS can run here.
    /// Until then they cannot.
    pub fn begin(&self) {
        let Some(check) = self.check() else {
            return;
        };
        tokio::spawn(async move {
            if let Err(why) = check.await {
                let code = why.code();
                log!("search: plugins from another NAS cannot run here ({code})");
            }
        });
    }

    /// Ends every search.
    pub fn stop(&self) {
        for job in &self.0.jobs().all {
            job.cancel();
        }
    }

    /// Whether there is a source that this caller can search. `admin` is an
    /// administrator, or a token of one; so in all methods.
    pub fn is_available(&self, admin: bool) -> bool {
        !self.for_searches(admin).is_empty()
    }

    /// `GET /search/sources`
    pub fn sources(&self, admin: bool) -> Vec<SourceView> {
        let view = |source: Arc<Source>| SourceView {
            id: source.id().to_owned(),
            name: source.plugin.name().to_owned(),
            builtin: source.builtin,
            categories: categories(&source.plugin),
        };
        self.for_searches(admin).into_iter().map(view).collect()
    }

    pub fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for source in self.0.asker.store.all() {
            counts.enabled += usize::from(source.is_ready());
            match source.kind() {
                "builtin" => {}
                "custom" => counts.custom += 1,
                "torznab" => counts.torznab += 1,
                _ => counts.programs += 1,
            }
        }
        counts
    }

    /// `POST /search`: starts a search in all sources, or in those of `wanted`, and
    /// returns its id. A search of the same owner that is still running ends.
    pub fn start(
        &self,
        owner: &str,
        admin: bool,
        keyword: &str,
        category: &str,
        wanted: &[String],
    ) -> Result<String, Error> {
        let keyword = keyword.trim();
        if !(2..=200).contains(&keyword.chars().count()) || !is_printable(keyword) {
            return Err(Error::Keyword);
        }
        let category = match category {
            "" | "all" => None,
            name => Some(Category::parse(name).ok_or(Error::Category)?),
        };
        let mut sources = self.for_searches(admin);
        sources.retain(|source| {
            source.plugin.asks(category)
                && (wanted.is_empty() || wanted.iter().any(|id| id == source.id()))
        });
        if sources.is_empty() {
            return Err(Error::NoSources);
        }
        let job = Arc::new(Job::new(owner, keyword, category, &sources)?);
        self.0.jobs().add(&job, &self.0.limits)?;
        tokio::spawn(self.0.clone().run(job.clone(), sources));
        Ok(job.id.clone())
    }

    /// `GET /search/{id}`
    pub async fn view(&self, owner: &str, id: &str) -> Result<View, Error> {
        self.0.job(owner, id)?.view().await
    }

    /// `DELETE /search/{id}`: what was found so far can still be looked at.
    pub fn cancel(&self, owner: &str, id: &str) -> Result<(), Error> {
        self.0.job(owner, id)?.cancel();
        Ok(())
    }

    /// `GET /search/{id}/torrent/{ref}`: the file a result stands for, while its
    /// source is on and this caller may search it.
    pub async fn torrent(
        &self,
        owner: &str,
        admin: bool,
        id: &str,
        code: &str,
    ) -> Result<TorrentFile, Error> {
        let job = self.0.job(owner, id)?;
        let link = job.link(code).ok_or(Error::NoSearch)?;
        let source = self.0.asker.store.get(&link.source);
        let source = source.filter(|source| source.enabled && source.is_for(admin));
        let source = source.ok_or(Error::NoSearch)?;
        if let Some(file) = job.file(code) {
            return file.ok_or(Error::NoTorrent);
        }
        let _place = Place::take(&self.0, owner)?;
        let file = self.0.asker.torrent(&source, &link).await;
        let file = file.inspect_err(|failure| failed(&source, failure)).ok();
        job.keep(code, file.clone(), &self.0.limits);
        file.ok_or(Error::NoTorrent)
    }

    fn for_searches(&self, admin: bool) -> Vec<Arc<Source>> {
        let mut sources = self.0.asker.store.all();
        sources.retain(|source| {
            source.is_ready()
                && source.is_for(admin)
                && (source.plugin.program().is_none() || self.runtime().is_ok())
        });
        sources
    }

    /// Whether programs can run. When they cannot, that is tried again from time
    /// to time, as long as somebody wants to know.
    pub(crate) fn runtime(&self) -> Result<(), Unavailable> {
        let runner = self.0.asker.runner.as_ref();
        let state = runner.ok_or(Unavailable::NoIsolation)?.available();
        if state.is_err() {
            let checked = *self.0.checked();
            if checked.is_none_or(|checked| checked.elapsed() >= MINUTE)
                && let Some(check) = self.check()
            {
                tokio::spawn(check);
            }
        }
        state
    }

    /// Tries it now; `None` when there is nothing to try.
    pub(crate) fn check(
        &self,
    ) -> Option<impl Future<Output = Result<(), Unavailable>> + Send + use<>> {
        let runner = self.0.asker.runner.clone()?;
        *self.0.checked() = Some(Instant::now());
        Some(async move {
            let checked = timeout(MINUTE, runner.check()).await;
            checked.unwrap_or_else(|_| runner.available())
        })
    }
}

impl Inner {
    fn jobs(&self) -> MutexGuard<'_, Jobs> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn checked(&self) -> MutexGuard<'_, Option<Instant>> {
        self.checked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Somebody else's search is as unknown as one that never was.
    fn job(&self, owner: &str, id: &str) -> Result<Arc<Job>, Error> {
        let jobs = self.jobs();
        let job = jobs
            .all
            .iter()
            .find(|job| job.id == id && job.owner == owner);
        job.cloned().ok_or(Error::NoSearch)
    }

    /// Runs a search, and forgets it when it was over for long enough.
    async fn run(self: Arc<Inner>, job: Arc<Job>, sources: Vec<Arc<Source>>) {
        tokio::select! {
            () = job.cancelled() => {}
            () = self.clone().ask(job.clone(), sources) => {}
        }
        job.finish();
        let id = job.id.clone();
        drop(job);
        let all = Arc::downgrade(&self);
        drop(self);
        sleep(KEPT_FOR).await;
        if let Some(all) = all.upgrade() {
            all.jobs().all.retain(|job| job.id != id);
        }
    }

    /// Asks a few sources at a time. When this is dropped, their requests end.
    async fn ask(self: Arc<Inner>, job: Arc<Job>, sources: Vec<Arc<Source>>) {
        let mut waiting = sources.into_iter().enumerate();
        let mut asked = JoinSet::new();
        loop {
            while asked.len() < self.limits.parallel
                && let Some((part, source)) = waiting.next()
            {
                let (all, job) = (self.clone(), job.clone());
                asked.spawn(async move {
                    let found = all.asker.search(&source, &job.keyword, job.category).await;
                    job.put(part, found.inspect_err(|failure| failed(&source, failure)));
                });
            }
            if asked.join_next().await.is_none() {
                return;
            }
        }
    }
}

#[cfg(test)]
impl Inner {
    /// How many searches and catalogues are kept.
    pub(crate) fn kept(&self) -> (usize, usize) {
        (self.jobs().all.len(), self.asker.catalogues.count())
    }
}

impl Jobs {
    fn add(&mut self, job: &Arc<Job>, limits: &Limits) -> Result<(), Error> {
        self.starts.retain(|_, starts| {
            starts.retain(|start| start.elapsed() < MINUTE);
            !starts.is_empty()
        });
        let starts = self.starts.entry(job.owner.clone()).or_default();
        if starts.len() >= STARTS {
            return Err(Error::TooOften);
        }
        starts.push(Instant::now());
        for other in self.all.iter().filter(|other| other.owner == job.owner) {
            other.cancel();
        }
        self.all.push(job.clone());
        self.keep(limits.per_owner, |other| other.owner == job.owner);
        self.keep(limits.searches, |_| true);
        Ok(())
    }

    /// Drops the oldest of these until there are no more than `most`.
    fn keep(&mut self, most: usize, of: impl Fn(&Job) -> bool) {
        let count = self.all.iter().filter(|job| of(job)).count();
        let mut drop = count.saturating_sub(most);
        self.all.retain(|job| {
            let keep = drop == 0 || !of(job);
            if !keep {
                drop -= 1;
                job.cancel();
            }
            keep
        });
    }
}

/// One of the files an account can fetch at the same time.
struct Place<'a> {
    all: &'a Inner,
    owner: &'a str,
}

impl<'a> Place<'a> {
    fn take(all: &'a Inner, owner: &'a str) -> Result<Place<'a>, Error> {
        let mut jobs = all.jobs();
        let fetching = jobs.fetching.entry(owner.to_owned()).or_default();
        if *fetching >= FILES_AT_ONCE {
            return Err(Error::TooOften);
        }
        *fetching += 1;
        Ok(Place { all, owner })
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut jobs = self.all.jobs();
        let left = jobs
            .fetching
            .get(self.owner)
            .map_or(0, |n| n.saturating_sub(1));
        if left == 0 {
            jobs.fetching.remove(self.owner);
        } else {
            jobs.fetching.insert(self.owner.to_owned(), left);
        }
    }
}

pub(crate) fn failed(source: &Source, failure: &Failure) {
    log!(
        "search: source {} failed: {}",
        source.id(),
        failure.for_log()
    );
}
