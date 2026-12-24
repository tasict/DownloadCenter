//! The coordinator: the one owner of all tasks, as the documentation of the
//! crate describes it. This is all that is asynchronous about them.
//!
//! - [`run`] is its loop: messages in, steps, what is due, the plan, a batch for
//!   the store, a new [`Snapshot`], and only then the answers to those who
//!   asked. It waits for nothing but the next message or the next moment
//!   something is due, whichever comes first.
//! - [`tasks`] steps a task and sees to what the step asks for; [`engines`]
//!   does it for all tasks of an engine. [`line`] is what stands between it and
//!   an engine: a task of the runtime for each, which asks and hears.
//! - [`jobs`] are the threads that work on files. What they do is [`FileWork`].
//! - [`records`] is what is to be stored, and [`journal`] how others hear of the
//!   events in it.
//! - [`Handle`] is what everybody else has of it.
//!
//! Everything it cannot answer by itself comes as a message, so there are no
//! locks, and what two users ask for at the same time happens one after the
//! other.

mod engines;
mod entry;
mod handle;
mod jobs;
mod journal;
mod line;
mod records;
mod routines;
mod run;
mod snapshot;
mod start;
mod tasks;
mod time;
mod torrents;
mod work;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use dcd_engine::Engine;
use dcd_net::Net;
use dcd_store::Store;

use crate::memory::MemoryProfile;
use crate::settings::Loaded;
use crate::state::Ticket;
use crate::step::{Outcome, Resolved, Tidy};
use crate::task::Task;

use engines::Which;
use entry::Key;
use handle::Ask;
use line::Said;
use tasks::Request;

pub use handle::{Handed, Handle, NewSource, NewTask, Pulse};
pub use journal::{Events, Journal, Page};
pub use snapshot::{EngineView, Snapshot, Totals, TrackerInfo};
pub use time::{SystemClocks, Time};
pub use torrents::{Facts, Held, SaveError, Torrents};
pub use work::{FileWork, Notes, Work};

/// What the coordinator works with.
pub struct Setup {
    pub store: Store,
    /// The settings as they are stored ([`Settings::load`](crate::Settings::load)).
    pub settings: Loaded,
    pub memory: MemoryProfile,
    /// The engine for URLs, and the one for torrents. `None` when the NAS cannot
    /// have it.
    pub urls: Option<Arc<dyn Engine>>,
    pub torrents: Option<Arc<dyn Engine>>,
    pub files: Arc<dyn FileWork>,
    pub sites: Arc<dyn Sites>,
    pub host: Arc<dyn Host>,
    /// It gets the proxies of the settings from here, always before anything is
    /// done with new ones.
    pub net: Net,
    /// Where the `.torrent` files are: `data/torrents`.
    pub torrent_dir: PathBuf,
    pub time: Arc<dyn Time>,
    /// A development instance: it leaves alone what older versions and tasks it
    /// does not know left behind.
    pub dev: bool,
    /// Do everything once a second whether something is due or not, as versions
    /// up to 1.5 did. Only to measure what the difference is.
    pub ticks: bool,
}

/// What the coordinator asks about accounts and folders, in the middle of its
/// work: the answers have to come from memory.
pub trait Host: Send + Sync + 'static {
    fn is_admin(&self, account: &str) -> bool;

    /// A folder as this account sees it: `home/Download`, `Media/films`. Without
    /// an account as everybody does.
    fn shown_folder(&self, account: &str, folder: &str) -> String;
}

/// The accounts at file-hosting sites and servers.
pub trait Sites: Send + Sync + 'static {
    /// Looks up the address behind the file-hosting link of a task, through the
    /// proxy that is for the task. It may take its time; when nobody waits for it
    /// any more, it is dropped.
    fn resolve(&self, task: Arc<Task>) -> Resolving;

    /// The user and password for the server of an ordinary URL: typed in, or of
    /// an account. It may block.
    fn login(&self, task: &Task) -> Option<(String, String)>;
}

/// The error is the text for the user.
pub type Resolving = Pin<Box<dyn Future<Output = Result<Resolved, String>> + Send>>;

/// What the coordinator hears.
enum Message {
    /// An engine.
    Said(Which, Said),
    /// A link was looked up.
    Done(Key, Ticket, Outcome),
    /// The work on the files of a task came to its end. With the result, if
    /// anybody waits for one.
    Worked(Key, Option<(Ticket, Outcome)>),
    Built(Key, Ticket, Result<Box<Request>, String>),
    /// That was done.
    Tidied(Key, Tidy),
    Learned(Key, Facts),
    Misplaced(Key),
    /// What became of the batch.
    Written(Result<(), dcd_store::Error>),
    /// The free bytes of folders.
    Space(BTreeMap<String, i64>),
    /// The line to an engine panicked.
    Fallen,
    /// Something that may have blocked is over.
    Ended,
    Ask(Ask),
}
