//! Adds what somebody writes or sends.

use std::sync::Arc;

use dcd_auth::Principal;
use dcd_core::{Added, Error, LinkOutcome, Refused, State, Task, Way};
use dcd_i18n::{Language, text, translate};
use dcd_torrent::Torrent;
use tokio::task::spawn_blocking;

use super::{Reply, Talk, TaskReference};
use crate::Notifications;
use crate::message::button;

/// How many links one message can have.
const LINKS: usize = 50;

/// How the links start that can be added, those of download managers too.
const STARTS: [&str; 11] = [
    "http://",
    "https://",
    "ftp://",
    "ftps://",
    "sftp://",
    "sftps://",
    "scp://",
    "thunder://",
    "flashget://",
    "qqdl://",
    "magnet:?",
];

/// The links in a text. Nothing but white space ends one, and what stands right
/// before it does not matter.
pub(super) fn links(text: &str) -> impl Iterator<Item = &str> {
    text.split_ascii_whitespace().filter_map(|word| {
        let lower = word.to_ascii_lowercase();
        let starts = STARTS.iter().filter_map(|start| {
            let at = lower.find(start)?;
            (at + start.len() < word.len()).then_some(at)
        });
        starts.min().map(|at| &word[at..])
    })
}

impl Talk<'_> {
    pub async fn add(&self, message: &str) -> Reply {
        let links = Vec::from_iter(links(message).take(LINKS).map(str::to_owned));
        if links.is_empty() {
            return Reply::no(self.say("No URL or magnet link found. Usage: /add <URL>"));
        }
        let outcomes = self.notifications.0.downloads.add(self.by, links).await;
        let Some(outcomes) = outcomes else {
            return Reply::no(self.say("This token may not download to the default folder"));
        };
        let tasks = self.notifications.0.tasks.list();
        let lines = outcomes.iter().map(|outcome| self.outcome(outcome, &tasks));
        let lines = Vec::from_iter(lines).join("\n");
        let mut added = outcomes
            .iter()
            .filter_map(|outcome| outcome.result.as_ref().ok());
        match added.next_back() {
            None => Reply::no(lines),
            Some(last) => self.about_added(Reply::yes(lines), last, &tasks),
        }
    }

    fn outcome(&self, outcome: &LinkOutcome, tasks: &[Arc<Task>]) -> String {
        match &outcome.result {
            Ok(added) => {
                let place = place(self.language, &added.id, tasks);
                said(self.language, added, &outcome.source, &place)
            }
            Err(Refused {
                error: Error::NotForToken(way),
                ..
            }) => self.say(match way {
                Way::Url => "URLs are not allowed",
                Way::Magnet => "Magnet links are not allowed",
                Way::Torrent => ".torrent files are not allowed",
            }),
            Err(Refused {
                error: Error::Duplicate,
                task,
            }) => {
                let name = task.as_ref().map(|(_, name)| name.as_str());
                let name = name.filter(|name| !name.is_empty());
                let name = name.unwrap_or(&outcome.source);
                self.fill("Already on the list: {0}", &[name])
            }
            Err(refused) => not_added(self.language, &refused.error),
        }
    }

    fn about_added(&self, reply: Reply, added: &Added, tasks: &[Arc<Task>]) -> Reply {
        match tasks.iter().find(|task| task.hash == added.id) {
            Some(task) => {
                reply
                    .about(task)
                    .with_button(button(self.language, "Pause", "/pause", &task.hash))
            }
            None => Reply {
                task: Some(TaskReference {
                    id: added.id.clone(),
                    name: added.name.clone(),
                    state: None,
                }),
                ..reply
            },
        }
    }
}

impl Notifications {
    /// Adds the torrent in a file somebody sent. The answer is for them.
    pub(crate) async fn add_file(
        &self,
        language: Language,
        by: &Principal,
        data: Vec<u8>,
    ) -> String {
        // A large one takes a while to read
        let torrent = spawn_blocking(move || Torrent::parse(data)).await;
        let Ok(Ok(torrent)) = torrent else {
            return not_added(language, &Error::BadTorrent);
        };
        match self.0.downloads.add_torrent(by, torrent).await {
            Ok(added) => {
                let place = place(language, &added.id, &self.0.tasks.list());
                said(language, &added, "", &place)
            }
            Err(refused) => not_added(language, &refused.error),
        }
    }
}

fn said(language: Language, added: &Added, source: &str, place: &str) -> String {
    if added.merged {
        return text(
            language,
            "Merged into an existing task: {0}",
            &[&added.name],
        );
    }
    let name = match added.name.as_str() {
        "" => source,
        name => name,
    };
    text(language, "Added: {0} ({1})", &[name, place])
}

/// Where a new task waits among those of its kind that run or will.
fn place(language: Language, id: &str, tasks: &[Arc<Task>]) -> String {
    let Some(at) = tasks.iter().position(|task| task.hash == id) else {
        return text(language, "Waiting", &[]);
    };
    if tasks[at].user_paused {
        return text(language, "Paused", &[]);
    }
    let is_active = |task: &&Arc<Task>| {
        let state = &task.state;
        task.kind == tasks[at].kind
            && !task.user_paused
            && matches!(state, State::Queued | State::Downloading | State::Metadata)
    };
    let place = tasks[..=at].iter().filter(is_active).count();
    text(language, "Waiting, #{0}", &[&place.to_string()])
}

fn not_added(language: Language, error: &Error) -> String {
    let why = reason(language, error);
    text(language, "Could not add: {0}", &[&why])
}

/// Why something was not added. For some reasons chats have words of their own.
/// Of others they only ever said the code, and programs may go by it.
fn reason(language: Language, error: &Error) -> String {
    let key = match error {
        Error::BadUrl => "This kind of URL is not supported",
        Error::BadMagnet => "The magnet link is not valid",
        Error::Folder => "This folder cannot be used",
        Error::BadTorrent => "The torrent file is not valid",
        Error::NoUrlEngine => {
            "This NAS cannot download this kind of URL (the download component dc-dl is not available)"
        }
        Error::NoTorrentEngine => "This NAS cannot download torrents (it has no torrent engine)",
        Error::OtherOwner
        | Error::Moving
        | Error::Unsupported
        | Error::Private
        | Error::ReadOnly
        | Error::NotOwner => return error.code().to_owned(),
        error => return translate(language, &error.to_string()).into_owned(),
    };
    text(language, key, &[])
}
