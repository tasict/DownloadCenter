//! What there is to say to whoever runs plugins, and what comes back.

use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use crate::package::Format;

/// Runs installed plugins, each time in an environment of its own.
///
/// Dropping one of the futures ends what runs for it.
pub trait Runner: Send + Sync {
    /// What the last check has found.
    fn available(&self) -> Result<(), Unavailable>;

    /// Finds out whether plugins can run here, by running something.
    fn check(&self) -> RunFuture<'_, Result<(), Unavailable>>;

    /// Asks a plugin for results.
    fn search(&self, plugin: Plugin, query: Query) -> RunFuture<'_, Run<Vec<Found>>>;

    /// Asks a plugin whether its site takes the account.
    fn verify(&self, plugin: Plugin, account: Account) -> RunFuture<'_, Run<bool>>;
}

pub type RunFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Why no plugin can run on this NAS. The sentences are translated by their
/// words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// Nobody has looked yet.
    Unchecked,
    /// QTS has no PHP where it always has it.
    PhpMissing,
    PhpDoesNotStart,
    PhpLacksCurl,
    /// The kernel cannot close a program off.
    NoIsolation,
    /// It should be able to, and yet something got through.
    CheckFailed,
}

impl Unavailable {
    /// The word for programs.
    pub fn code(self) -> &'static str {
        match self {
            Unavailable::Unchecked => "unchecked",
            Unavailable::PhpMissing => "php_missing",
            Unavailable::PhpDoesNotStart | Unavailable::PhpLacksCurl => "php_broken",
            Unavailable::NoIsolation => "no_isolation",
            Unavailable::CheckFailed => "check_failed",
        }
    }

    /// The sentence for people.
    pub fn reason(self) -> &'static str {
        match self {
            Unavailable::Unchecked => "The NAS has not been checked yet",
            Unavailable::PhpMissing => {
                "QTS's built-in PHP was not found at /usr/local/apache/bin/php"
            }
            Unavailable::PhpDoesNotStart => {
                "QTS's built-in PHP at /usr/local/apache/bin/php does not start"
            }
            Unavailable::PhpLacksCurl => "QTS's built-in PHP lacks the curl extension",
            Unavailable::NoIsolation => "This system cannot isolate programs from the NAS",
            Unavailable::CheckFailed => "The isolation self-check did not pass",
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())
    }
}

impl std::error::Error for Unavailable {}

/// An installed plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plugin {
    pub format: Format,
    /// Where its files are.
    pub folder: PathBuf,
    pub entry: String,
    pub class: String,
    pub account: bool,
}

/// The account of a plugin at its site.
#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    pub username: String,
    pub password: String,
}

/// Neither of the two: this ends up in logs.
impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Account")
    }
}

/// A search.
#[derive(Clone, PartialEq, Eq)]
pub struct Query {
    pub keyword: String,
    /// `all`, `video`, `audio`, `software`, `books` or `other`.
    pub category: &'static str,
    pub limit: usize,
    pub account: Option<Account>,
}

/// Without the keyword.
impl fmt::Debug for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Query for {} {}", self.limit, self.category)
    }
}

/// A result as the plugin gave it: nothing of it has been checked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub title: String,
    /// A magnet link or the address of a `.torrent`.
    pub download: String,
    pub page: String,
    pub hash: String,
    /// In the words of the plugin.
    pub category: String,
    pub date: String,
    pub size: Option<u64>,
    pub seeders: Option<u64>,
    pub leechers: Option<u64>,
}

/// What came of running a plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run<T> {
    pub outcome: Result<T, RunError>,
    /// `None` when nothing was started.
    pub report: Option<Report>,
}

/// Why a run has no answer. What the plugin wrote about it is left out: that can
/// be the keyword or the account in any form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunError {
    Unavailable(Unavailable),
    TimedOut,
    /// It ended without an answer, or with one that cannot be read.
    Failed,
}

/// Numbers about a run, for the log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub duration: Duration,
    pub connections: u32,
    /// Connections that were not allowed.
    pub refused: u32,
    pub bytes: u64,
}
