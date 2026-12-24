//! Files in places other accounts can write to. dcd runs as root, so every
//! path is opened from `/` one component at a time without following links, and
//! every change is made on an open descriptor, never on a path that could have
//! been swapped since it was checked.
//!
//! - [`Dir`] is an open folder; entries are named relative to it, one
//!   component at a time.
//! - Moving never replaces anything ([`Dir::rename_new`], [`Dir::move_into`]),
//!   also on kernels and file systems that cannot promise that by themselves.
//! - [`Dir::take`] and [`carry`] bring files out of a folder somebody else can
//!   change: what was opened and checked is what arrives.
//! - [`Dir::hand_over`] gives the files of a private folder a second name where
//!   the user gets them.
//! - [`TempRoot`] is the chain of folders only root can change, in which
//!   downloads are made, and [`sweep`] what clears it.
//!
//! Every system call is in `kernel.rs`. In tests a step in front of each of
//! them lets another account act between any two.
//!
//! One of the two crates that may contain `unsafe` (the other is `sys`): a few
//! file system calls have no safe wrapper.

#![allow(unsafe_code, reason = "some file system calls have no safe wrapper")]

mod dir;
mod error;
mod hand_over;
mod kernel;
mod moves;
mod staging;
mod stat;
mod tree;

#[cfg(test)]
mod tests;

pub use dir::{Access, Create, Dir, Entries, fd_path, is_open_to_all, open_owned};
pub use error::{Error, Result};
pub use hand_over::{Already, HandOver, NotHanded, Part};
pub use moves::{Moved, Take, Taking, unique_name};
pub use staging::{Sweep, TempRoot, carry, mount_root, sweep};
pub use stat::{FileId, Kind, Snapshot, Stat};
