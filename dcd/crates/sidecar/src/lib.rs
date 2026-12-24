//! Starts the programs that do the downloads, dc-dl and dc-bt, with as few
//! rights as they need.
//!
//! They read what any server and any peer sends, in C++. So neither is root when
//! it does: the user is changed before the program is started, and before it
//! hears of anything to do it takes a filter for its system calls from here. An
//! engine is told what to do on one connection that it is born with, and ends
//! when that does. The other side of this is `dccommon/start.h`.
//!
//! [`Program`] starts one of them once. [`Supervisor`] keeps it running, or
//! starts it when there is something to do, and knows when it is gone. What is
//! said on the connection is up to the engine, which is a [`Service`]; how it is
//! cut into messages is the same for both ([`split`]).

#![cfg_attr(not(target_os = "linux"), allow(unused))]
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod etc;
#[cfg(target_os = "linux")]
mod filter;
#[cfg(target_os = "linux")]
mod link;
#[cfg(target_os = "linux")]
mod start;
#[cfg(target_os = "linux")]
mod supervisor;
#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::unwrap_used)]
mod tests;

#[cfg(target_os = "linux")]
pub use dcd_sys::{CapabilitySet, Limit, Resource, Signal};
#[cfg(target_os = "linux")]
pub use filter::{Call, FOR_OWNERS, Family};
#[cfg(target_os = "linux")]
pub use link::{Reader, Writer, split};
#[cfg(target_os = "linux")]
pub use start::{Account, Program, Running, account, alone, is_free};
#[cfg(target_os = "linux")]
pub use supervisor::{
    Busy, Health, Life, Patience, Rules, Runs, Service, Sign, Supervisor, Unfit, Up,
};
