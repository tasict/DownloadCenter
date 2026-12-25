//! The routes that need more of the daemon than the server knows: those about
//! tasks, folders and settings, and those of the services.

pub mod accounts;
pub mod adding;
pub mod analytics;
pub mod diagnostics;
pub mod events;
pub mod folders;
pub mod importer;
pub mod lists;
pub mod notify;
pub mod previews;
pub mod search;
pub mod settings;
pub mod tasks;
pub mod trackers;
pub mod updates;

use std::path::Path;
use std::sync::Arc;

use dcd_api::Error;
use dcd_auth::Principal;
use dcd_core::{Files, Handle, Snapshot, Task, Ways, Who};
use dcd_net::Net;
use dcd_qts::Qts;
use dcd_store::Store;
use dcd_trackers::Trackers;
use tokio::task::spawn_blocking;

use crate::downloads::Downloads;
use diagnostics::Logs;

/// What the routes about tasks, folders and settings work with.
pub struct Backend {
    pub downloads: Arc<Downloads>,
    pub store: Store,
    pub net: Net,
    pub qts: Qts,
    pub trackers: Trackers,
    pub logs: Arc<Logs>,
    pub lists: Arc<lists::Lists>,
}

impl Backend {
    fn handle(&self) -> &Handle {
        &self.downloads.handle
    }

    fn files(&self) -> &Files {
        &self.downloads.files
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        self.handle().snapshot()
    }

    /// A task of the list, if the caller may see it.
    fn task(&self, by: &Principal, hash: &str) -> Result<Arc<Task>, Error> {
        let task = self.snapshot().task(hash).cloned();
        let task = task.filter(|task| by.sees_owner(&task.owner));
        task.ok_or_else(|| dcd_core::Error::NotFound.into())
    }
}

/// Whose tasks the caller means when it acts on several, `None` for all.
fn owner_of(by: &Principal) -> Option<&str> {
    (!by.sees_all()).then(|| by.user())
}

/// The caller as somebody who adds tasks.
fn who(by: &Principal) -> Who {
    Who {
        owner: by.user().to_owned(),
        admin: by.is_admin(),
        all_tasks: by.sees_all(),
        by_program: by.person().is_none(),
        ways: Ways {
            urls: by.may_add_from("url"),
            magnets: by.may_add_from("magnet"),
            torrents: by.may_add_from("torrent"),
        },
    }
}

/// Whether a folder is one of those the token of the caller is limited to, or
/// below one. It looks at the disks.
fn may_use(files: &Files, by: &Principal, folder: &Path) -> bool {
    let allowed = by.folders();
    let holds = |allowed: &String| {
        let allowed = files.find_folder(by.user(), allowed);
        allowed.is_some_and(|allowed| folder.starts_with(allowed))
    };
    allowed.is_empty() || allowed.iter().any(holds)
}

fn not_allowed() -> Error {
    let message = "The token may not use this folder";
    Error::new(403, "folder_not_allowed", message)
}

/// Runs what looks at the disks where that holds nobody up.
async fn looking<T: Send + 'static>(look: impl FnOnce() -> T + Send + 'static) -> Result<T, Error> {
    spawn_blocking(look).await.map_err(|_| Error::internal())
}

/// A whole number out of a query; 0 for anything else.
fn number(text: &str) -> i64 {
    text.parse().unwrap_or(0)
}
