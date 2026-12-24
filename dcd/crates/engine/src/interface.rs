//! What the task core uses an engine through.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::watch;

use crate::{Add, Added, Caps, Command, Error, Global, Peer, Status, Tracker};

/// An engine, whether it runs or not. Whoever implements this starts it and
/// keeps it running; the task core only hears how it is.
///
/// None of these functions waits.
pub trait Engine: Send + Sync + 'static {
    /// The name that is stored with its tasks: `builtin`, `libtorrent`.
    fn name(&self) -> &'static str;

    fn health(&self) -> watch::Receiver<Health>;

    /// The settings that count for all its tasks, from now on and after every
    /// start. An engine that has to be started again for them is
    /// [`Health::Starting`] meanwhile.
    fn apply(&self, settings: Global);
}

#[derive(Clone)]
pub enum Health {
    /// It is being started, at first or because of new settings. Nobody is told.
    Starting,
    /// It answers. Each connection is another one: what one was asked for is
    /// void on the next. That is so as well for what the daemon before this one
    /// asked for: it is done before this connection answers anything, or never.
    Up(Arc<dyn Connection>),
    /// It ended, or does not answer: why, for administrators.
    Down(String),
}

/// What an engine is asked for while it is connected.
///
/// The requests are made at once, whether anybody waits for the answers or not,
/// so none of these functions waits. An answer comes when the engine gives it,
/// however late that is, or is [`Error::Unreachable`] when the connection is
/// gone. That is also what an engine that hangs has to come to: whoever
/// implements this notices it. The task core gives up all open requests on the
/// first [`Error::Unreachable`]. If [`Engine::health`] goes on naming this
/// connection, it asks for the tasks every few seconds until they are answered,
/// and goes on with it then.
///
/// Requests about one task are made one after the other, each after the answer
/// to the one before. Those about others do not wait for that. A task is named
/// as in [`Added::reference`], or by its id, [`Add::hash`], as long as no answer
/// named it.
pub trait Connection: Send + Sync {
    fn caps(&self) -> Caps;

    /// The task is paused when it was added. One the engine has already is added
    /// once more like the first time.
    fn add(&self, add: Add, terms: Terms) -> Answer<Added>;

    /// `false` only for [`Command::RefreshPeers`], when that was not done because
    /// peers are connected.
    ///
    /// [`Command::Remove`] is done when nobody writes to the folders of the task
    /// any more; until then it is an error, and is asked for again. A task the
    /// engine does not have is [`Error::NotFound`]: what it has saved of it goes
    /// all the same, unless the task comes back.
    fn command(&self, reference: &str, command: Command) -> Answer<bool>;

    /// All tasks it has, by its names for them. What it looks up for somebody
    /// who has not added it yet is no task.
    ///
    /// Each status was taken after the request was made, so it knows of
    /// everything that was answered before. One that says the same as last time
    /// is the same [`Arc`]. `files`: those that are new name their files too. One
    /// that has become complete may do so without being asked.
    fn statuses(&self, files: bool) -> Answer<Statuses>;

    fn peers(&self, reference: &str) -> Answer<Vec<Peer>>;

    fn trackers(&self, reference: &str) -> Answer<Vec<Tracker>>;
}

pub type Answer<T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send>>;
pub type Statuses = BTreeMap<String, Arc<Status>>;

/// For whom a task is downloaded, and what else decides where its requests may
/// go. The URL engine needs it for the addresses that links lead to, which only
/// it sees. It has to be passed on as it is: in doubt something would be
/// allowed that is not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Terms {
    /// The owner is an administrator.
    pub admin: bool,
    /// It was added by something that acts for the owner: a token, a chat
    /// message, an import. The addresses of the NAS are off limits then, whoever
    /// the owner is.
    pub by_program: bool,
    /// The choice of a proxy as the task has it: empty for automatic, `none`, or
    /// the id of a profile. [`Add::proxy`] is what follows from it for the first
    /// address.
    pub proxy: String,
    /// The file in the folder is from the official package: without holes, so
    /// that its size says how much is there.
    pub official: bool,
}
