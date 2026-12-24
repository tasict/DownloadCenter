use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dcd_compat::json;
use dcd_logs::log;
use dcd_net::{Caller, Net, Purpose, Request};
use serde::Serialize;
use tokio::runtime::Handle;
use tokio::time::timeout;

use crate::Judge;
use crate::list::{FeedError, MAX_FEED_SIZE, builtin, parse};

/// Where the list is.
pub const FEED_URL: &str = "https://tasict.github.io/DownloadCenter/trackers.json";
/// The note of the daemon to itself that has the list between two starts.
pub const META_KEY: &str = "public_trackers";

/// A list is fetched again when it is that old.
const STALE_AFTER: i64 = 24 * 60 * 60;
/// Between two attempts, also when they fail.
const MIN_GAP: i64 = 60 * 60;
/// For the list and for what its names stand for.
const PATIENCE: Duration = Duration::from_secs(60);
const REDIRECTS: u32 = 10;

/// What the list and its state look like to the API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Info {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trackers: Vec<String>,
    pub count: usize,
    /// `feed`: from the site; `builtin`.
    pub source: &'static str,
    /// When the list was fetched, 0 for the built-in one.
    pub updated_at: i64,
    /// When that was tried last.
    pub checked_at: i64,
    /// Why it failed.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// What is kept between two starts, under the names of version 1.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
struct State {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    trackers: Vec<String>,
    #[serde(skip_serializing_if = "is_zero")]
    updated_at: i64,
    #[serde(skip_serializing_if = "is_zero")]
    checked_at: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

dcd_compat::json_fields!(State {
    trackers,
    updated_at,
    checked_at,
    error,
});

fn is_zero(number: &i64) -> bool {
    *number == 0
}

/// What [`Trackers`] works with.
pub struct Setup<'a> {
    pub net: Net,
    pub judge: Judge,
    /// The folder `data` of the package.
    pub data: &'a Path,
    /// The version of Download Center.
    pub version: &'a str,
    /// What was kept under [`META_KEY`].
    pub kept: Option<String>,
    /// Keeps a new state there.
    pub keep: Box<dyn Fn(String) + Send + Sync>,
}

/// The public tracker list. Copies are the same one.
#[derive(Clone)]
pub struct Trackers(Arc<Inner>);

struct Inner {
    net: Net,
    judge: Judge,
    url: String,
    /// The file `data/trackers_feed` replaced the site.
    custom: bool,
    agent: String,
    keep: Box<dyn Fn(String) + Send + Sync>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    state: Mutex<Known>,
    /// One fetch at a time.
    fetching: tokio::sync::Mutex<()>,
}

struct Known {
    state: State,
    /// A fetch that nobody waits for is under way.
    running: bool,
}

impl Trackers {
    /// The list as it was kept. The first line of the file `data/trackers_feed`
    /// replaces the address of the site, for tests: http, https or `file://`.
    pub fn new(setup: Setup<'_>) -> Trackers {
        Trackers::with_clock(setup, Box::new(unix_time))
    }

    pub(crate) fn with_clock(
        setup: Setup<'_>,
        now: Box<dyn Fn() -> i64 + Send + Sync>,
    ) -> Trackers {
        let custom = first_line(&setup.data.join("trackers_feed"));
        if let Some(url) = &custom {
            log!(
                "trackers: public tracker list from {url} (data/trackers_feed), not from the site"
            );
        }
        let mut state = State::default();
        if let Some(kept) = &setup.kept {
            // Whatever of it can be read
            let _ = json::decode(kept.as_bytes(), &mut state);
        }
        Trackers(Arc::new(Inner {
            net: setup.net,
            judge: setup.judge,
            custom: custom.is_some(),
            url: custom.unwrap_or_else(|| FEED_URL.to_owned()),
            agent: format!("DownloadCenter/{}", setup.version),
            keep: setup.keep,
            now,
            state: Mutex::new(Known {
                state,
                running: false,
            }),
            fetching: tokio::sync::Mutex::new(()),
        }))
    }

    /// The list to use now. An old one is fetched again in the background, for
    /// the next call.
    pub fn current(&self) -> Vec<String> {
        self.info().trackers
    }

    /// The same with its state.
    pub fn info(&self) -> Info {
        let mut known = self.0.known();
        let now = (self.0.now)();
        let state = &known.state;
        let stale = state.updated_at == 0 || now.saturating_sub(state.updated_at) >= STALE_AFTER;
        if stale && now.saturating_sub(state.checked_at) >= MIN_GAP {
            self.fetch_later(&mut known);
        }
        info(&known.state, true)
    }

    /// The state without fetching anything, and the list if it is wanted.
    pub fn peek(&self, with_list: bool) -> Info {
        info(&self.0.known().state, with_list)
    }

    /// For the pass every minute: a list that new torrents get by themselves is
    /// fetched once a day.
    pub fn tick(&self, for_new_torrents: bool) {
        if !for_new_torrents {
            return;
        }
        let mut known = self.0.known();
        if (self.0.now)().saturating_sub(known.state.checked_at) >= STALE_AFTER {
            self.fetch_later(&mut known);
        }
    }

    /// Fetches the list now. When that fails the old one stays, and the answer
    /// says why.
    pub async fn refresh(&self) -> Info {
        // An error is part of the state
        let _ = self.0.fetch().await;
        self.peek(true)
    }

    fn fetch_later(&self, known: &mut Known) {
        if known.running {
            return;
        }
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        known.running = true;
        let inner = self.0.clone();
        runtime.spawn(async move {
            // Also when the fetch is abandoned
            let _running = Running(&inner);
            if let Err(error) = inner.fetch().await {
                log!("trackers: {error}");
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn is_fetching(&self) -> bool {
        self.0.known().running
    }
}

struct Running<'a>(&'a Inner);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.known().running = false;
    }
}

fn info(state: &State, with_list: bool) -> Info {
    let fetched = !state.trackers.is_empty();
    let list = if fetched {
        state.trackers.clone()
    } else {
        builtin()
    };
    Info {
        count: list.len(),
        trackers: if with_list { list } else { Vec::new() },
        source: if fetched { "feed" } else { "builtin" },
        updated_at: if fetched { state.updated_at } else { 0 },
        checked_at: state.checked_at,
        error: state.error.clone(),
    }
}

/// Why the list was not fetched. It has the host, not the address.
enum Failure {
    Net(dcd_net::Error),
    Status(String, u16),
    File(io::Error),
    Feed(FeedError),
    /// The address is of a kind that is not taken.
    Refused,
    TimedOut,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Net(error) => error.fmt(f),
            Failure::Status(host, status) => write!(f, "{host}: HTTP {status}"),
            Failure::File(error) => error.fmt(f),
            Failure::Feed(error) => error.fmt(f),
            Failure::Refused => f.write_str("the address of the list is not an https one"),
            Failure::TimedOut => f.write_str("timed out"),
        }
    }
}

impl From<dcd_net::Error> for Failure {
    fn from(error: dcd_net::Error) -> Failure {
        Failure::Net(error)
    }
}

impl From<FeedError> for Failure {
    fn from(error: FeedError) -> Failure {
        Failure::Feed(error)
    }
}

impl Inner {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn fetch(&self) -> Result<(), Failure> {
        let _one = self.fetching.lock().await;
        let found = timeout(PATIENCE, self.read_list())
            .await
            .unwrap_or(Err(Failure::TimedOut));
        let mut known = self.known();
        let now = (self.now)();
        let state = &mut known.state;
        state.checked_at = now;
        let result = match found {
            Ok(list) => {
                state.trackers = list;
                state.updated_at = now;
                state.error.clear();
                Ok(())
            }
            Err(error) => {
                state.error = error.to_string();
                Err(error)
            }
        };
        if let Ok(text) = json::string(state) {
            (self.keep)(text);
        }
        result
    }

    async fn read_list(&self) -> Result<Vec<String>, Failure> {
        let list = parse(&self.get().await?)?;
        let list = self.judge.outside(list).await;
        if list.is_empty() {
            return Err(FeedError::Empty.into());
        }
        Ok(list)
    }

    async fn get(&self) -> Result<Vec<u8>, Failure> {
        if self.custom
            && let Some(path) = self.url.strip_prefix("file://")
        {
            return read_file(Path::new(path)).map_err(Failure::File);
        }
        let http = self.custom && self.url.starts_with("http://");
        if !http && !self.url.starts_with("https://") {
            return Err(Failure::Refused);
        }
        let mut request = Request::get(&self.url, Caller::System, Purpose::Project)?
            .header("User-Agent", &self.agent)?
            .limit(MAX_FEED_SIZE as u64);
        let answer = loop {
            let answer = self.net.send(&request).await?;
            match request.redirect(&answer, REDIRECTS) {
                Some(next) => request = next?,
                None => break answer,
            }
        };
        if !answer.status.is_success() {
            let host = request.url().hostname().into_owned();
            return Err(Failure::Status(host, answer.status.as_u16()));
        }
        answer.bytes().await.map_err(|error| match error.kind() {
            dcd_net::ErrorKind::TooLarge => FeedError::TooLarge.into(),
            _ => error.into(),
        })
    }
}

/// As much of a file as is needed to see that it is too large.
fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut text = Vec::new();
    let most = MAX_FEED_SIZE as u64 + 1;
    File::open(path)?.take(most).read_to_end(&mut text)?;
    Ok(text)
}

/// The first line of a file that only root can write, when there is something
/// in it.
fn first_line(path: &Path) -> Option<String> {
    let mut text = Vec::new();
    File::open(path)
        .ok()?
        .take(4096)
        .read_to_end(&mut text)
        .ok()?;
    let text = String::from_utf8_lossy(&text);
    let line = text.lines().next()?.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

fn unix_time() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs() as i64)
}
