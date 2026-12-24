//! Parsing of `.torrent` files and magnet links: strict bencoding with limits
//! on size and depth, info hashes (v1, v2, hybrid), file lists, magnet links
//! rebuilt from their checked parts, and what the id of a URL task is made of.
//!
//! Everything read here comes from the internet. No I/O.

#![forbid(unsafe_code)]

mod bencode;
pub mod link;
mod magnet;
mod meta;
mod name;

pub use magnet::{Magnet, MagnetError, is_hash, magnet_uri};
pub use meta::{File, InvalidTorrent, LONGEST_PATHS, MAX_GIVEN, MAX_SIZE, Torrent};
pub use name::safe_name;
