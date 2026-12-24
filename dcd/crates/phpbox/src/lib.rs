//! The sandbox for search plugins written in PHP: reading their packages and
//! checking the signature, the launcher that builds the closed environment, and
//! the relay that is its only way out.
//!
//! Reading a package is here and not in `search`, because `search` uses this
//! crate and not the other way round, and because what a package may contain is
//! decided by what the sandbox does with it.
//!
//! [`Package::read`] tells what an uploaded file says about itself, without
//! running anything of it. A [`Runner`] runs an installed plugin; there is no
//! other way to do that. [`Sandbox`] is the one there is, and [`launcher`] what
//! dcd does as its first process.
//!
//! A plugin is a program somebody else wrote. It runs as PHP in namespaces of
//! its own, as a user without any rights, in a root that has nothing but PHP
//! and the plugin, and with a filter on its system calls. dcd makes sure of all
//! that from outside before it says a word to PHP (`inspect.rs`). When anything
//! is not as it has to be, nothing runs.

#![forbid(unsafe_code)]

mod archive;
mod authorities;
mod config;
mod elf;
mod error;
mod filter;
mod head;
mod inspect;
mod launcher;
mod layout;
mod metadata;
mod package;
mod php;
mod probe;
mod process;
mod relay;
mod request;
mod root;
mod run;
mod sandbox;
mod signature;
mod slots;
#[cfg(test)]
mod tests;

pub use error::PackageError;
pub use launcher::launcher;
pub use package::{Format, MAX_SIZE, Package};
pub use run::{
    Account, Found, Plugin, Query, Report, Run, RunError, RunFuture, Runner, Unavailable,
};
pub use sandbox::{Sandbox, Settings};
