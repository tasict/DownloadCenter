//! Log files that stay bounded: each one has a size limit and at most one older
//! copy (`.1`), so that logs never grow into wasted disk space. Nothing is
//! written, and nobody wakes up, while nothing happens, so the disks can sleep.
//!
//! - [`Log`] is dcd's own log. Any thread writes to it; the lines go to the
//!   file from a thread of their own, and the same message again within a
//!   minute is only counted.
//! - The functions are for the files other programs write: the engines' logs
//!   ([`copy_truncate`]), and those of the installer and the service script
//!   ([`keep_tail`]); [`maintain`] is the pass over all of them.

#![forbid(unsafe_code)]

mod dedup;
mod files;
mod log;

pub use files::{MAX, UPDATE_MAX, WATCHDOG_MAX, copy_truncate, keep_tail, maintain, rotate, tail};
pub use log::{Log, Output, set_global, write};

/// Writes a line to the log of the process, like `println!`.
#[macro_export]
macro_rules! log {
    ($($message:tt)*) => {
        $crate::write(::std::format_args!($($message)*))
    };
}
