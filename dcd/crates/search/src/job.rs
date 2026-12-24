//! One search while it runs and as long as it can be looked at.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use dcd_compat::json;
use serde::Serialize;
use tokio::sync::Notify;
use tokio::task::spawn_blocking;
use tokio::time::Instant;

use crate::ask::{Found, Link};
use crate::category::Category;
use crate::error::Error;
use crate::failure::{Failure, Reason};
use crate::hit::{Hit, merge};
use crate::limits::Limits;
use crate::random::random_hex;
use crate::source::Source;

/// How long a file that could not be had is not asked for again.
const FAILED_FOR: Duration = Duration::from_secs(60);

pub(crate) struct Job {
    pub id: String,
    pub owner: String,
    pub keyword: String,
    /// `None` for all.
    pub category: Option<Category>,
    state: Mutex<State>,
    ended: Notify,
}

struct State {
    parts: Vec<Part>,
    done: bool,
    /// Counts what can be seen to change.
    version: u64,
    /// Counts the answers with results in them.
    answers: u64,
    /// The results of all sources, until there are new ones.
    results: Option<Arc<Results>>,
    links: HashMap<String, Link>,
    files: HashMap<String, Kept>,
}

/// The search at one source.
struct Part {
    id: String,
    name: String,
    progress: Progress,
    hits: Arc<[Hit]>,
}

enum Progress {
    Running,
    Done(usize),
    Failed(Reason),
    Cancelled,
}

/// Results as they are sent: putting them together and writing them takes
/// longer than everything else about an answer, and most of the time nothing
/// has changed since the last one.
struct Results {
    json: Vec<u8>,
    total: usize,
}

/// The file of a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TorrentFile {
    File {
        data: Bytes,
        info_hash: String,
    },
    /// The source has sent a magnet link instead.
    Magnet(String),
}

struct Kept {
    /// `None` when it could not be had.
    file: Option<TorrentFile>,
    at: Instant,
}

/// A search as its owner sees it.
#[derive(Clone)]
pub struct View {
    head: Head,
    results: Arc<Results>,
    version: u64,
}

#[derive(Clone, Serialize)]
struct Head {
    id: String,
    q: String,
    category: &'static str,
    done: bool,
    sources: Vec<PartView>,
}

#[derive(Clone, Serialize)]
struct PartView {
    id: String,
    name: String,
    state: &'static str,
    count: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

impl Job {
    pub(crate) fn new(
        owner: &str,
        keyword: &str,
        category: Option<Category>,
        sources: &[Arc<Source>],
    ) -> Result<Job, Error> {
        let part = |source: &Arc<Source>| Part {
            id: source.id().to_owned(),
            name: source.plugin.name().to_owned(),
            progress: Progress::Running,
            hits: Arc::default(),
        };
        Ok(Job {
            id: random_hex(12).map_err(Error::internal)?,
            owner: owner.to_owned(),
            keyword: keyword.to_owned(),
            category,
            state: Mutex::new(State {
                parts: sources.iter().map(part).collect(),
                done: false,
                version: 0,
                answers: 0,
                results: None,
                links: HashMap::new(),
                files: HashMap::new(),
            }),
            ended: Notify::new(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes what a source has answered, unless nobody waits for it any more.
    pub(crate) fn put(&self, part: usize, found: Result<Found, Failure>) {
        let mut state = self.state();
        let state = &mut *state;
        let Some(part) = state.parts.get_mut(part) else {
            return;
        };
        if !matches!(part.progress, Progress::Running) {
            return;
        }
        state.version += 1;
        match found {
            Err(failure) => part.progress = Progress::Failed(failure.reason),
            Ok((hits, links)) => {
                part.progress = Progress::Done(hits.len());
                if !hits.is_empty() {
                    part.hits = hits.into();
                    state.answers += 1;
                    state.results = None;
                }
                state.links.extend(links);
            }
        }
    }

    /// Everybody has answered.
    pub(crate) fn finish(&self) {
        self.end(|| Progress::Failed(Reason::NotConnected));
    }

    /// Nobody wants to know any more. Whoever runs it learns of it from
    /// [`Job::cancelled`].
    pub(crate) fn cancel(&self) {
        self.end(|| Progress::Cancelled);
        self.ended.notify_one();
    }

    pub(crate) async fn cancelled(&self) {
        self.ended.notified().await;
    }

    /// `rest` is what becomes of the sources that have not answered.
    fn end(&self, rest: impl Fn() -> Progress) {
        let mut state = self.state();
        if state.done {
            return;
        }
        state.done = true;
        state.version += 1;
        for part in &mut state.parts {
            if matches!(part.progress, Progress::Running) {
                part.progress = rest();
            }
        }
        state.tidy();
    }

    pub(crate) async fn view(&self) -> Result<View, Error> {
        let (mut view, lists, answers) = {
            let state = self.state();
            let view = View {
                head: self.head(&state),
                version: state.version,
                results: match &state.results {
                    Some(results) => results.clone(),
                    None => Arc::new(Results {
                        json: Vec::new(),
                        total: 0,
                    }),
                },
            };
            if state.results.is_some() {
                return Ok(view);
            }
            let lists = Vec::from_iter(state.parts.iter().map(|part| part.hits.clone()));
            (view, lists, state.answers)
        };
        let results = spawn_blocking(move || Results::of(&lists)).await;
        view.results = Arc::new(results.map_err(Error::internal)?.map_err(Error::internal)?);
        let mut state = self.state();
        if state.answers == answers {
            state.results = Some(view.results.clone());
            state.tidy();
        }
        Ok(view)
    }

    fn head(&self, state: &State) -> Head {
        let part = |part: &Part| {
            let (state, count) = match part.progress {
                Progress::Running => ("running", 0),
                Progress::Done(count) => ("done", count),
                Progress::Failed(_) => ("failed", 0),
                Progress::Cancelled => ("cancelled", 0),
            };
            PartView {
                id: part.id.clone(),
                name: part.name.clone(),
                state,
                count,
                error: match &part.progress {
                    Progress::Failed(reason) => reason.to_string(),
                    _ => String::new(),
                },
            }
        };
        Head {
            id: self.id.clone(),
            q: self.keyword.clone(),
            category: self.category.map_or("all", Category::name),
            done: state.done,
            sources: state.parts.iter().map(part).collect(),
        }
    }

    pub(crate) fn link(&self, code: &str) -> Option<Link> {
        self.state().links.get(code).cloned()
    }

    /// The file of a result when it is here already, or `Some(None)` when it could
    /// not be had a moment ago.
    pub(crate) fn file(&self, code: &str) -> Option<Option<TorrentFile>> {
        let state = self.state();
        let kept = state.files.get(code)?;
        let counts = kept.file.is_some() || kept.at.elapsed() < FAILED_FOR;
        counts.then(|| kept.file.clone())
    }

    /// Keeps a file for the next time. The oldest ones make room for it.
    pub(crate) fn keep(&self, code: &str, file: Option<TorrentFile>, limits: &Limits) {
        let kept = Kept {
            file,
            at: Instant::now(),
        };
        if kept.bytes() > limits.torrent_bytes / 2 {
            return;
        }
        let files = &mut self.state().files;
        files.insert(code.to_owned(), kept);
        while files.len() > limits.torrents
            || files.values().map(Kept::bytes).sum::<usize>() > limits.torrent_bytes
        {
            let oldest = files.iter().min_by_key(|(_, kept)| kept.at);
            let Some(oldest) = oldest.map(|(code, _)| code.clone()) else {
                return;
            };
            files.remove(&oldest);
        }
    }
}

impl State {
    /// Once everybody has answered and the results are written, nobody needs them
    /// in another form.
    fn tidy(&mut self) {
        if self.done && self.results.is_some() {
            for part in &mut self.parts {
                part.hits = Arc::default();
            }
        }
    }
}

impl Kept {
    fn bytes(&self) -> usize {
        match &self.file {
            Some(TorrentFile::File { data, .. }) => data.len(),
            _ => 0,
        }
    }
}

impl Results {
    fn of(lists: &[Arc<[Hit]>]) -> serde_json::Result<Results> {
        let hits = merge(lists.iter().map(|list| &**list));
        let mut json = Vec::new();
        json::append(&mut json, &hits)?;
        Ok(Results {
            json,
            total: hits.len(),
        })
    }
}

impl View {
    /// Puts the reasons why sources have failed into another language. The rest
    /// is the same in all.
    pub fn translate(&mut self, say: impl Fn(&str) -> String) {
        for source in &mut self.head.sources {
            if !source.error.is_empty() {
                source.error = say(&source.error);
            }
        }
    }

    /// Another number whenever something can be seen to have changed since.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_done(&self) -> bool {
        self.head.done
    }

    /// The body of an answer: JSON and a line end.
    pub fn to_json(&self) -> Result<Vec<u8>, Error> {
        let mut text = Vec::with_capacity(self.results.json.len() + 1024);
        json::append(&mut text, &self.head).map_err(Error::internal)?;
        // Two more fields go before the last brace
        text.pop();
        text.extend_from_slice(b",\"results\":");
        text.extend_from_slice(&self.results.json);
        text.extend_from_slice(format!(",\"total\":{}}}\n", self.results.total).as_bytes());
        Ok(text)
    }
}

#[cfg(test)]
impl View {
    /// Whether nothing was put together or written again between the two.
    pub(crate) fn shares_results(&self, other: &View) -> bool {
        Arc::ptr_eq(&self.results, &other.results)
    }
}
