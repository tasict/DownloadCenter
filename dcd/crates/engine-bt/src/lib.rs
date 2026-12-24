//! dcd's half of the torrent engine: keeps `dc-bt` (libtorrent) running and
//! talks to it.
//!
//! [`TorrentEngine`] runs from the start of the daemon to its end, and is an
//! [`Engine`](dcd_engine::Engine). Each run of dc-bt is a [`Session`]: requests
//! are made on it, and are void when it is gone, so nothing is ever carried out
//! that was decided before a restart. Besides what every
//! [`Connection`](dcd_engine::Connection) does, it looks for the metadata of
//! magnet links nobody has added yet.
//!
//! dc-bt parses what strangers send, and what it says is full of that. Nothing
//! of it is believed before [`wire`] and [`book`] have looked at it.

#![forbid(unsafe_code)]

mod book;
mod engine;
mod files;
mod program;
mod request;
mod session;
mod settings;
mod state;
mod wire;

#[cfg(test)]
mod tests;

pub use engine::{NAME, TorrentEngine, is_installed};
pub use program::{DEVELOPER, USER};
pub use session::{Session, TRACKER_CERTIFICATE, usual_caps};
pub use settings::Identity;
pub use wire::About;
