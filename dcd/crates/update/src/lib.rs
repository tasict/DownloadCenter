//! Software updates: reading the feed, verifying a release, the backup of the
//! database and the script that installs the package.
//!
//! - The feed is only an index. What is installed is what `SHA256SUMS` lists,
//!   signed with the key that is built in: the name of the package has the
//!   version and the architecture in it, and `release.json`, which is listed
//!   too, has the layout of the database.
//! - The installer replaces the program that started it, so a script does that
//!   part, and the dcd that starts next says how it went.
//! - [`recover`] has to be called before the database is opened.

#![forbid(unsafe_code)]

mod backups;
mod fetch;
mod files;
mod install;
mod script;
mod service;
mod view;

#[cfg(test)]
mod tests;

pub use script::recover;
pub use service::{CheckFailed, FEED_URL, PUBLIC_KEY, Preferences, Refused, Setup, Updater};
pub use view::{Entry, Job, Last, Phase, Relation, View};
