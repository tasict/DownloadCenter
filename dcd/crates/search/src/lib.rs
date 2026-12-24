//! Searching for torrents: the sources with their definitions and settings,
//! sources written as plugins, searches that run in the background, and the
//! code plugins, which run in `phpbox`.
#![forbid(unsafe_code)]

mod answer;
mod ask;
mod builtin;
mod catalogue;
mod category;
mod check;
mod code;
mod definition;
mod entities;
mod error;
mod failure;
mod feed;
mod fetch;
mod hit;
mod job;
mod limits;
mod manage;
mod mapping;
mod messages;
mod plugin;
mod program;
mod random;
mod request;
mod service;
mod source;
mod store;
mod template;
#[cfg(test)]
mod tests;
mod value;
mod views;

pub use error::{Error, Invalid, NotFetched};
pub use job::{TorrentFile, View};
pub use manage::{Change, Export, Offer, Server};
pub use service::{Counts, Search, Setup, SourceView};
pub use views::{
    FileInspection, Inspection, PluginView, Plugins, ProgramInspection, RuntimeView, Tested,
    Verified,
};

// The helpers of the tests of `net` look for it here
#[cfg(test)]
use dcd_net::Roots;
