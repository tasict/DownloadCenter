//! Why a request about tasks is refused.

use std::fmt;

/// A refused request. The API answers with [`Error::code`] and
/// [`Error::status`]; the message is what [`Display`](fmt::Display) gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The task is in the list already.
    Duplicate,
    TooManyTrackers,
    /// Trackers for a private torrent.
    PrivateTrackers,
    /// Another torrent for a private one.
    Private,
    Folder,
    ReadOnly,
    NotFound,
    NotOwner,
    BadUrl,
    BadTorrent,
    BadMagnet,
    OtherOwner,
    /// The chosen proxy does not exist any more, is not for the owner, or there
    /// is none although one is demanded.
    Proxy(dcd_net::ProxyProblem),
    NoUrlEngine,
    NoTorrentEngine,
    BadPosition,
    /// Its files are being moved.
    Moving,
    Unsupported,
    TooManyProbes,
    NothingSelected,
    BadAutoRemove,
    /// The torrents are not the same, so one cannot stand in for the other.
    OtherFiles,
    /// The token that asks is not for this kind of source.
    NotForToken(Way),
    /// What an engine or a file operation said.
    Other(String),
}

/// What a task is made from, and a token may be limited to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Url,
    Magnet,
    Torrent,
}

impl Error {
    /// The status of the HTTP answer.
    pub fn status(&self) -> u16 {
        match self {
            Error::NotFound => 404,
            Error::Folder | Error::ReadOnly | Error::NotOwner | Error::NotForToken(_) => 403,
            Error::Proxy(dcd_net::ProxyProblem::Gone) => 400,
            Error::Proxy(_) => 403,
            Error::Duplicate
            | Error::PrivateTrackers
            | Error::Private
            | Error::OtherOwner
            | Error::Moving => 409,
            Error::TooManyProbes => 429,
            Error::TooManyTrackers
            | Error::BadUrl
            | Error::BadTorrent
            | Error::BadMagnet
            | Error::NoUrlEngine
            | Error::NoTorrentEngine
            | Error::BadPosition
            | Error::Unsupported
            | Error::NothingSelected
            | Error::BadAutoRemove
            | Error::OtherFiles
            | Error::Other(_) => 400,
        }
    }

    /// The code programs go by.
    pub fn code(&self) -> &'static str {
        match self {
            Error::Duplicate => "duplicate",
            Error::TooManyTrackers => "too_many_trackers",
            Error::PrivateTrackers | Error::Private => "private_torrent",
            Error::Folder => "folder_not_allowed",
            Error::ReadOnly => "folder_read_only",
            Error::NotFound => "not_found",
            Error::NotOwner => "not_owner",
            Error::BadUrl => "url_not_supported",
            Error::BadTorrent => "torrent_invalid",
            Error::BadMagnet => "magnet_invalid",
            Error::OtherOwner => "duplicate_other_owner",
            Error::Proxy(dcd_net::ProxyProblem::Gone) => "proxy_gone",
            Error::Proxy(dcd_net::ProxyProblem::NotAllowed) => "proxy_not_allowed",
            Error::Proxy(dcd_net::ProxyProblem::Required) => "proxy_required",
            Error::NoUrlEngine => "url_unavailable",
            Error::NoTorrentEngine => "bt_unavailable",
            Error::BadPosition => "bad_request",
            Error::Moving => "task_moving",
            Error::Unsupported => "unsupported",
            Error::TooManyProbes => "probe_limit",
            Error::NotForToken(_) => "source_not_allowed",
            Error::NothingSelected | Error::BadAutoRemove | Error::OtherFiles | Error::Other(_) => {
                "failed"
            }
        }
    }
}

/// The message for people, in English; it is the key of its translations.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Duplicate => "This task is already in the list",
            Error::TooManyTrackers => "A task can have up to 200 added trackers",
            Error::PrivateTrackers => "Private torrents only use their own trackers",
            Error::Private => "Private torrents are not merged with other torrents",
            Error::Folder => "This folder cannot be used",
            Error::ReadOnly => "This folder cannot be written to",
            Error::NotFound => "Task not found",
            Error::NotOwner => "This is not your task",
            Error::BadUrl => "This type of URL is not supported",
            Error::BadTorrent => "Invalid torrent file format",
            Error::BadMagnet => "Invalid magnet link format",
            Error::OtherOwner => "Another user is already downloading this torrent",
            Error::Proxy(problem) => return problem.fmt(f),
            Error::NoUrlEngine => {
                "This NAS cannot download this kind of URL (the download component dc-dl is unavailable)"
            }
            Error::NoTorrentEngine => "This NAS cannot download torrents (the BT engine is missing)",
            Error::BadPosition => "Invalid position",
            Error::Moving => {
                "The files of this task are being moved. Try again when the move has finished."
            }
            Error::Unsupported => "The current engine does not support this operation",
            Error::TooManyProbes => {
                "You are already looking up three magnet links. Wait for one to finish."
            }
            Error::NothingSelected => "Select at least one file",
            Error::BadAutoRemove => "invalid auto_remove",
            Error::OtherFiles => "The file lists differ, so they cannot be merged",
            Error::NotForToken(Way::Url) => "The token may not add URLs",
            Error::NotForToken(Way::Magnet) => "The token may not add magnet links",
            Error::NotForToken(Way::Torrent) => "The token may not add torrent files",
            Error::Other(text) => text,
        })
    }
}

impl std::error::Error for Error {}

impl From<dcd_net::ProxyProblem> for Error {
    fn from(problem: dcd_net::ProxyProblem) -> Error {
        Error::Proxy(problem)
    }
}

impl From<dcd_engine::Error> for Error {
    fn from(error: dcd_engine::Error) -> Error {
        match error {
            dcd_engine::Error::Unsupported => Error::Unsupported,
            error => Error::Other(error.to_string()),
        }
    }
}
