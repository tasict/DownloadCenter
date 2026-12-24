//! The public tracker list, which torrents get when somebody asks for it: the
//! snapshot built into the executable, and the current one from the project's
//! site, fetched when it is used.
//!
//! What comes from elsewhere must not make torrents announce inside the local
//! network. [`Judge`] is the one place that says what is inside: for the names
//! of the list, and for trackers that a program adds to somebody's torrent.

#![forbid(unsafe_code)]

mod judge;
mod list;
mod service;
#[cfg(test)]
mod tests;

pub use judge::Judge;
pub use list::{
    Feed, FeedError, MAX_FEED_SIZE, MAX_TRACKERS, Refused, builtin, check, clean, missing, parse,
};
pub use service::{FEED_URL, Info, META_KEY, Setup, Trackers};
