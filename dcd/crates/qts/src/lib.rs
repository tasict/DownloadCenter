//! The interface to the NAS's own system: sessions of QTS, accounts and
//! groups, application privileges, shared folders, settings.
//!
//! Everything goes through a [`Qts`]. What it asks other programs has a time
//! limit, and equal questions asked at the same time are asked once
//! ([`Flights`]). A question nobody waits for any more is given up.
//!
//! Before a session id is sent anywhere, the program that listens on the port
//! has to be one of root's: QTS's port is one that any program may take while
//! QTS restarts, and what answers there decides who is an administrator.

#![forbid(unsafe_code)]

mod accounts;
mod answer;
mod clock;
mod flights;
mod folders;
mod listeners;
mod place;
mod privileges;
mod programs;
mod session;
mod settings;

#[cfg(test)]
#[path = "../../compat/tests/vectors/mod.rs"]
mod vectors;

use std::sync::{Mutex, MutexGuard, PoisonError};

pub use accounts::{Account, Accounts};
pub use clock::{Clock, SystemClock};
pub use flights::Flights;
pub use folders::{Folders, Share};
pub use place::{Place, Qts, Stamp};
pub use privileges::{APP, Grant, Kind, PrivilegeError};
pub use programs::{Output, RunError, run};
pub use session::{Login, NoAnswer, Picture, SessionId};
pub use settings::Package;

/// Nothing here is left half done by a panic, so a lock that saw one is fine.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
