//! What the server asks the rest of the daemon for.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dcd_core::{Settings, Snapshot};
use dcd_engine::Caps;
use serde_json::Value;

/// The part of the daemon that has the tasks and the folders. Its functions
/// may look at a disk that sleeps, so the server calls them where that holds
/// nobody up.
pub trait Daemon: Send + Sync + 'static {
    /// Whether the tasks go on. Answers at once.
    fn is_alive(&self) -> bool;

    /// The engines there are.
    fn engines(&self) -> Vec<Engine>;

    fn settings(&self) -> Arc<Settings>;

    /// The tasks as they were a moment ago.
    fn snapshot(&self) -> Arc<Snapshot>;

    /// What the tasks of these owners are doing.
    fn activity(&self, of: &dyn Fn(&str) -> bool) -> Activity;

    /// A folder as this account sees it: `home/Download`, `Media/films`.
    fn shown_folder(&self, account: &str, folder: &Path) -> String;

    /// The folder this account means by that. `None` when there is none, or it
    /// is not in a shared folder.
    fn find_folder(&self, account: &str, shown: &str) -> Option<PathBuf>;

    /// Where the downloads of an account go that does not choose.
    fn download_folder(&self, account: &str) -> PathBuf;

    /// Tells everybody who listens for events, those of `owner` or of nobody
    /// in particular.
    fn emit(&self, kind: &'static str, owner: &str, data: Value);
}

#[derive(Clone, Debug)]
pub struct Engine {
    pub name: &'static str,
    pub kind: EngineKind,
    /// It answers.
    pub up: bool,
    pub caps: Caps,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineKind {
    Urls,
    Torrents,
}

/// Bytes a second, and how many tasks are downloading.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub down: i64,
    pub up: i64,
    pub downloading: usize,
}
