use std::fmt;

use dcd_logs::log;
use dcd_phpbox::{PackageError, Unavailable};

use crate::failure::Failure;
use crate::messages;

/// What a caller is told. [`Error::code`] has the status and the code of the
/// API; the text is English and is translated by its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The words of a search are too few, too many, or cannot be searched for.
    Keyword,
    Category,
    /// No source could answer the search.
    NoSources,
    /// The account searches, or fetches files, more often than it may.
    TooOften,
    NoSearch,
    /// The torrent file of a result could not be had. Why is not told: that
    /// would say something about addresses in the network of the NAS.
    NoTorrent,

    NoSource,
    /// A plugin file or a value breaks a rule.
    Invalid(Invalid),
    Package(PackageError),
    /// The file at an address could not be had.
    NotFetched(NotFetched),
    /// An address was given without the hash of the file that was checked.
    CheckFirst,
    /// It is not the file that was checked.
    Changed,
    /// Nobody agreed to run this very program.
    Consent,
    CannotRun(Unavailable),
    Builtin,
    /// Another source has the id.
    Taken,
    TooMany,
    /// Not one of those who may use a source.
    Audience(String),
    NoAccount,
    /// A program has no plugin file.
    NoFile,
    /// The reason is in the log.
    Internal,
}

/// Why a file could not be fetched, in one of our own sentences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotFetched(pub(crate) Failure);

impl Error {
    /// The status of the answer and its code.
    pub fn code(&self) -> (u16, &'static str) {
        match self {
            Error::Keyword
            | Error::Category
            | Error::CheckFirst
            | Error::Audience(_)
            | Error::NoAccount
            | Error::NoFile => (400, "invalid_request"),
            Error::Invalid(_) | Error::Package(_) => (400, "search_plugin_invalid"),
            Error::Consent => (400, "search_consent_required"),
            Error::NoSearch | Error::NoSource => (404, "not_found"),
            Error::NoSources => (409, "search_no_sources"),
            Error::Builtin => (409, "search_plugin_builtin"),
            Error::Changed => (409, "search_plugin_changed"),
            Error::Taken => (409, "search_plugin_exists"),
            Error::TooMany => (409, "search_plugin_limit"),
            Error::CannotRun(_) => (409, "search_runtime_unavailable"),
            Error::TooOften => (429, "rate_limited"),
            Error::Internal => (500, "internal"),
            Error::NotFetched(_) => (502, "fetch_failed"),
            Error::NoTorrent => (502, "search_torrent_failed"),
        }
    }

    /// Something is wrong here and not with the request.
    pub(crate) fn internal(why: impl fmt::Display) -> Error {
        log!("search: {why}");
        Error::Internal
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Invalid(problem) => return problem.fmt(f),
            Error::Package(problem) => return problem.fmt(f),
            Error::CannotRun(why) => return why.fmt(f),
            Error::NotFetched(NotFetched(failure)) => {
                return write!(f, "Could not get the plugin: {}", failure.reason);
            }
            Error::Audience(given) => {
                return Invalid::with(messages::UNSUPPORTED, &["audience", given]).fmt(f);
            }
            Error::Keyword => "Search for 2 to 200 characters",
            Error::Category => "Unknown category",
            Error::NoSources => "No search source is enabled",
            Error::TooOften => "Too many requests",
            Error::NoSearch => "Search not found",
            Error::NoTorrent => "This source did not give a valid .torrent file",
            Error::NoSource => "Search source not found",
            Error::CheckFirst => {
                "Check the plugin at this address first, then install it with the sha256 that the check returned"
            }
            Error::Changed => {
                "The plugin at this address is not the one that was checked. Check it again."
            }
            Error::Consent => "Agree to the terms for this exact file before installing it",
            Error::Builtin => "Built-in search sources cannot be deleted or replaced",
            Error::Taken => "A search source with this id already exists",
            Error::TooMany => "There can be at most 50 search sources",
            Error::NoAccount => "This source has no account to check",
            Error::NoFile => "This source has no plugin file to export",
            Error::Internal => "Internal error",
        })
    }
}

impl std::error::Error for Error {}

impl From<Invalid> for Error {
    fn from(problem: Invalid) -> Error {
        Error::Invalid(problem)
    }
}

impl From<PackageError> for Error {
    fn from(problem: PackageError) -> Error {
        Error::Package(problem)
    }
}

/// A plugin file or a value that cannot be accepted: a fixed sentence and what
/// is filled into it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invalid {
    text: &'static str,
    arguments: Vec<String>,
}

impl Invalid {
    pub(crate) fn new(text: &'static str) -> Invalid {
        Invalid::with(text, &[])
    }

    pub(crate) fn with(text: &'static str, arguments: &[&str]) -> Invalid {
        Invalid {
            text,
            arguments: arguments.iter().map(|a| (*a).to_owned()).collect(),
        }
    }

    /// The rule that is broken, without anything the file says.
    pub(crate) fn rule(&self) -> &'static str {
        self.text
    }
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fill(f, self.text, &self.arguments)
    }
}

impl std::error::Error for Invalid {}

/// Writes a sentence with its arguments. What an argument says is not looked
/// at: a value of a plugin file can have braces in it.
fn fill(f: &mut fmt::Formatter<'_>, text: &str, arguments: &[String]) -> fmt::Result {
    let mut rest = text;
    for (index, argument) in arguments.iter().enumerate() {
        let Some((before, after)) = rest.split_once(&format!("{{{index}}}")) else {
            break;
        };
        write!(f, "{before}{argument}")?;
        rest = after;
    }
    f.write_str(rest)
}
