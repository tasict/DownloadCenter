//! What notifications and chats need of the tasks.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;

use dcd_auth::Principal;
use dcd_core::{Added, Asking, Command, Events, Handle, LinkOutcome, Refused, Settings, Task};
use dcd_torrent::Torrent;
use serde_json::{Map, Value};

/// Adds what somebody writes to a chat, with the rights of that account and
/// nothing else chosen.
pub trait Downloads: Send + Sync + 'static {
    /// Adds what these links lead to and says what became of each, in their
    /// order. `None` when the caller has a token that is not for the folder they
    /// would go to.
    fn add(&self, by: &Principal, links: Vec<String>) -> Adding<Option<Vec<LinkOutcome>>>;

    fn add_torrent(&self, by: &Principal, torrent: Torrent) -> Adding<Result<Added, Refused>>;
}

pub type Adding<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The coordinator, as far as it is needed here.
pub(crate) trait Tasks: Send + Sync + 'static {
    /// Those of the list, in the order of the queue.
    fn list(&self) -> Vec<Arc<Task>>;
    fn settings(&self) -> Arc<Settings>;
    /// Asks at once, also when nobody waits for the answer.
    fn command(&self, hash: &str, command: Command) -> Asking<()>;
    fn save_settings(&self, settings: Settings) -> Asking<()>;
    fn emit(&self, kind: &str, owner: &str, data: Map<String, Value>);
    /// Everything that happened since the start.
    fn events(&self) -> Events;
}

impl Tasks for Handle {
    fn list(&self) -> Vec<Arc<Task>> {
        let snapshot = self.snapshot();
        let queue = snapshot.queue();
        let tasks = queue.iter().filter_map(|task| snapshot.task(&task.hash));
        tasks.cloned().collect()
    }

    fn settings(&self) -> Arc<Settings> {
        self.snapshot().settings.clone()
    }

    fn command(&self, hash: &str, command: Command) -> Asking<()> {
        let answer = Handle::command(self, hash, command);
        Box::pin(async move { answer.await.map(drop) })
    }

    fn save_settings(&self, settings: Settings) -> Asking<()> {
        let handle = self.clone();
        Box::pin(async move { Handle::save_settings(&handle, settings, BTreeMap::new()).await })
    }

    fn emit(&self, kind: &str, owner: &str, data: Map<String, Value>) {
        Handle::emit(self, kind, owner, data);
    }

    fn events(&self) -> Events {
        Handle::events(self)
    }
}
