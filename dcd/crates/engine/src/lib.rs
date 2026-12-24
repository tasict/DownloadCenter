//! What the rest of the daemon knows about a download engine: the interface,
//! capability flags, states and error codes, and the supervisor that starts an
//! engine process, checks its version once, restarts it and queues commands.
//!
//! The task core depends on this crate only, never on a particular engine.

#![forbid(unsafe_code)]

mod caps;
pub mod code;
mod error;
mod interface;
mod request;
mod status;

pub use caps::Caps;
pub use error::Error;
pub use interface::{Answer, Connection, Engine, Health, Statuses, Terms};
pub use request::{Add, Added, Command, Folder, Global, Hop, HopKind};
pub use status::{File, Peer, State, Status, Tracker};
