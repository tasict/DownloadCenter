use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rustls::ClientConfig;

use crate::accounts::Accounts;
use crate::clock::{Clock, SystemClock};
use crate::flights::Flights;
use crate::folders::Folders;
use crate::programs::{Output, RunError};

/// Where QTS is, and how long it may take. The default is the NAS this runs
/// on; tests build a small one in a folder.
#[derive(Clone)]
pub struct Place {
    /// In front of every path: QTS's files, its programs and `/proc`.
    pub root: PathBuf,
    /// Where `authLogin.cgi` is asked first, on 127.0.0.1.
    pub login_port: u16,
    /// For one run of a program.
    pub program_limit: Duration,
    /// For one question over HTTP.
    pub answer_limit: Duration,
    pub clock: Arc<dyn Clock>,
}

impl Default for Place {
    fn default() -> Place {
        Place {
            root: "/".into(),
            login_port: 58080,
            program_limit: Duration::from_secs(5),
            answer_limit: Duration::from_secs(15),
            clock: Arc::new(SystemClock::default()),
        }
    }
}

/// The NAS's system. Copies share what they know.
#[derive(Clone)]
pub struct Qts(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
    pub place: Place,
    pub asked: Flights<Vec<String>, Result<Output, RunError>>,
    pub accounts: Mutex<Kept<Accounts>>,
    pub folders: Mutex<Kept<Folders>>,
    /// The last folders that were found, and when they are to be looked for
    /// again by themselves.
    pub known_folders: Mutex<(Option<Arc<Folders>>, Duration)>,
    pub firmware: OnceLock<String>,
    /// The second port for sessions, and until when it is not asked for again.
    pub second_port: Mutex<Option<(Option<u16>, Duration)>>,
    /// The listening sockets whose process was found to be root's, by port.
    pub trusted: Mutex<HashMap<u16, u64>>,
    pub tls: OnceLock<Option<Arc<ClientConfig>>>,
    pub answer_seen: OnceLock<()>,
}

impl Default for Qts {
    fn default() -> Qts {
        Qts::new(Place::default())
    }
}

impl Qts {
    pub fn new(place: Place) -> Qts {
        Qts(Arc::new(Inner {
            place,
            asked: Flights::default(),
            accounts: Mutex::new(None),
            folders: Mutex::new(None),
            known_folders: Mutex::default(),
            firmware: OnceLock::new(),
            second_port: Mutex::new(None),
            trusted: Mutex::default(),
            tls: OnceLock::new(),
            answer_seen: OnceLock::new(),
        }))
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.0.place.clock
    }

    /// Where a path of the NAS is.
    pub(crate) fn path(&self, path: &str) -> PathBuf {
        self.0.place.root.join(path.trim_start_matches('/'))
    }
}

/// What a file looked like, to notice that it changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    file: u64,
    size: u64,
    time: (i64, i64),
}

impl Stamp {
    pub(crate) fn of(path: &Path) -> Option<Stamp> {
        let file = std::fs::metadata(path).ok()?;
        Some(Stamp {
            file: file.ino(),
            size: file.size(),
            time: (file.mtime(), file.mtime_nsec()),
        })
    }
}

/// What was read from files, with their stamps and until when it counts even
/// if they stay the same.
pub(crate) type Kept<T> = Option<(Arc<T>, Vec<Option<Stamp>>, Duration)>;

/// What is kept, or what `read` finds when a file changed or half a minute is
/// over: some of it depends on more than the files.
pub(crate) fn kept<T>(
    kept: &Mutex<Kept<T>>,
    files: &[&Path],
    clock: &dyn Clock,
    read: impl FnOnce() -> T,
) -> Arc<T> {
    // Before reading: a change while it is read is then seen the next time
    let stamps: Vec<_> = files.iter().map(|file| Stamp::of(file)).collect();
    let now = clock.elapsed();
    let mut kept = crate::lock(kept);
    if let Some((value, seen, until)) = &*kept
        && *seen == stamps
        && now < *until
    {
        return value.clone();
    }
    let value = Arc::new(read());
    *kept = Some((value.clone(), stamps, now + Duration::from_secs(30)));
    value
}
