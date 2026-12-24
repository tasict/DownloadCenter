//! Notifications and chats: what happens to the tasks goes to the channels
//! people made, and commands come back from those that are chats.
//!
//! What happens is read from the table of events, and every channel that wants
//! an event gets a row for it (`queue`). The rows of a channel are sent one at a
//! time, so a slow one only holds up itself; when nothing is due, nothing runs.
//!
//! - `channel` is a channel, with the rules for what it can be; `channels` is
//!   what the API does with them, `pairing` how a chat account becomes that of
//!   an account.
//! - `message` says what happened in the language of the channel, `template`
//!   and `escape` put it into somebody's own words and into those of the
//!   service. `services`, `outgoing` and `adapters` know what each is sent,
//!   `send` to whom, and `client` sends it.
//! - `bot` (of Telegram) and `line` hear what is written in a chat, `chat`
//!   decides whose it is, and `commands` does it.
//!
//! The addresses of channels hold keys: neither they nor the settings of a
//! channel may get into a log, an event or an answer.

#![forbid(unsafe_code)]

mod adapters;
mod bot;
mod channel;
mod channels;
mod chat;
mod client;
mod commands;
mod escape;
mod event_log;
mod format;
mod line;
mod message;
mod outgoing;
mod pairing;
mod queue;
mod quiet;
mod send;
mod services;
mod tasks;
mod telegram;
mod template;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use dcd_auth::Auth;
use dcd_core::{Files, Handle, Time};
use dcd_i18n::Language;
use dcd_net::Net;
use dcd_qts::Qts;
use dcd_store::Store;
use dcd_sys::LocalTime;
use tokio::sync::{Notify, watch};

use client::Client;
use tasks::Tasks;

pub use channel::ChannelInput;
pub use channels::{AdapterView, ChannelView, Made, Refused, Sent, ServiceView};
pub use commands::{Reply, TaskReference};
pub use line::Unheard;
pub use message::{Button, EVENTS};
pub use pairing::{ChatLink, Link, Pair};
pub use services::{Field, FieldKind, NAMES as SERVICES};
pub use tasks::{Adding, Downloads};

/// What was said up to 1.4, and still is while nobody chose a language.
const FORMER_LANGUAGE: &str = "TCH";

/// Notifications and chats. Copies are the same.
#[derive(Clone)]
pub struct Notifications(Arc<Inner>);

pub struct Setup {
    pub store: Store,
    pub auth: Auth,
    pub qts: Qts,
    pub net: Net,
    /// The same network without proxies, to look up where a host is.
    pub resolver: Net,
    pub files: Files,
    pub downloads: Arc<dyn Downloads>,
    pub time: Arc<dyn Time>,
    /// Counts the commands of chats, by names out of the code.
    pub count: Count,
}

pub type Count = Arc<dyn Fn(&str) + Send + Sync>;

/// Where the services are that have one place for everybody.
struct Places {
    telegram: String,
    line: String,
    event_log: PathBuf,
}

struct Inner {
    store: Store,
    auth: Auth,
    qts: Qts,
    client: Client,
    tasks: Arc<dyn Tasks>,
    files: Files,
    downloads: Arc<dyn Downloads>,
    time: Arc<dyn Time>,
    count: Count,
    places: Places,
    /// Held by whoever reads a channel and writes it again.
    changes: tokio::sync::Mutex<()>,
    /// There may be something to send.
    news: Notify,
    /// Channels were changed.
    changed: Notify,
    stopping: watch::Sender<bool>,
    /// The channels something is being sent to.
    busy: watch::Sender<HashSet<String>>,
    /// The tasks a chat was told the numbers of last.
    lists: Mutex<HashMap<String, commands::list::Listed>>,
    /// The events of LINE that were seen, and when.
    seen: Mutex<HashMap<String, i64>>,
    guesses: Mutex<HashMap<String, pairing::Guesses>>,
}

impl Notifications {
    /// `handle` leads to the tasks.
    pub fn new(setup: Setup, handle: Handle) -> Notifications {
        let places = Places {
            telegram: telegram::BASE.to_owned(),
            line: line::BASE.to_owned(),
            event_log: event_log::PROGRAM.into(),
        };
        Notifications::with(setup, Arc::new(handle), places)
    }

    fn with(setup: Setup, tasks: Arc<dyn Tasks>, places: Places) -> Notifications {
        Notifications(Arc::new(Inner {
            store: setup.store,
            auth: setup.auth,
            qts: setup.qts,
            client: Client {
                net: setup.net,
                resolver: setup.resolver,
            },
            tasks,
            files: setup.files,
            downloads: setup.downloads,
            time: setup.time,
            count: setup.count,
            places,
            changes: tokio::sync::Mutex::default(),
            news: Notify::new(),
            changed: Notify::new(),
            stopping: watch::Sender::new(false),
            busy: watch::Sender::default(),
            lists: Mutex::default(),
            seen: Mutex::default(),
            guesses: Mutex::default(),
        }))
    }

    /// Passes on what happens and hears what is written to chats, for as long as
    /// it is polled.
    pub async fn run(&self) {
        tokio::join!(
            self.hand_out_events(),
            self.send_what_is_due(),
            self.listen_to_chats(),
        );
    }

    /// Lets what is being sent arrive, but not for ever.
    pub async fn stop(&self) {
        self.0.stopping.send_replace(true);
        let mut busy = self.0.busy.subscribe();
        let done = busy.wait_for(HashSet::is_empty);
        let _ = tokio::time::timeout(client::PATIENCE + Duration::from_secs(2), done).await;
    }

    fn now(&self) -> i64 {
        self.0.time.now().unix
    }

    /// Sleeps so many seconds.
    async fn sleep(&self, seconds: i64) {
        let time = &self.0.time;
        time.reach(time.now().steady + seconds).await;
    }

    /// The address of the web interface from outside; empty when it is not
    /// known.
    fn ui(&self) -> String {
        match self.0.tasks.settings().external_url.trim_end_matches('/') {
            "" => String::new(),
            base => format!("{base}/DownloadCenter/"),
        }
    }

    /// The address of the NAS from outside, if it has one with https.
    fn public_base(&self) -> Option<String> {
        let settings = self.0.tasks.settings();
        let base = settings.external_url.trim_end_matches('/');
        base.starts_with("https://").then(|| base.to_owned())
    }

    /// The language an account has the web interface in.
    async fn language_of(&self, account: &str) -> Language {
        let user = self.0.auth.user(account).await.ok().flatten();
        let code = user
            .as_ref()
            .and_then(|user| user.prefs.get("lang")?.value().as_str());
        match code.as_deref() {
            None | Some("") => Language::of_request(FORMER_LANGUAGE),
            Some(code) => Language::of_request(code),
        }
    }
}

fn local(unix: i64) -> LocalTime {
    let since = Duration::from_secs(u64::try_from(unix).unwrap_or(0));
    LocalTime::from(UNIX_EPOCH + since)
}

/// So many seconds local time is ahead of UTC then.
fn offset(unix: i64) -> i64 {
    local(unix).offset.into()
}

/// The database failed, or the system has no random numbers to give.
type Trouble = Box<dyn std::error::Error + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing that holds one of these can stop halfway
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
