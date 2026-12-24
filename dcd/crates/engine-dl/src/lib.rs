//! The engine for HTTP, HTTPS, FTP, FTPS, SFTP and SCP: pieces, control files,
//! redirects, retries, stall detection, rate limits and certificates. dc-dl
//! (libcurl) moves the bytes.
//!
//! [`UrlEngine`] is an [`Engine`](dcd_engine::Engine). dc-dl writes the files
//! itself, into descriptors it is given; everything that is decided about a
//! download is decided here.
//!
//! - `task`: one download and its run; `plan`: what it has to fetch; `request`:
//!   what it asks servers.
//! - `session`: the link to dc-dl and what may be said on it; `wire`: the
//!   messages; `sidecar`: how dc-dl is run.
//! - `route`: proxy, guard and checked addresses for each address, redirects
//!   included.
//! - `control`: the record of the progress beside the data.
//! - `hosts`: the keys of SFTP servers; `issuers`: certificates that servers
//!   forgot to send.
//! - `answer`, `failure`, `redirect`: what their names say.

#![forbid(unsafe_code)]

mod answer;
mod control;
mod engine;
mod failure;
mod hosts;
mod issuers;
mod plan;
mod redirect;
mod request;
mod route;
mod session;
mod sidecar;
mod task;
mod wire;

#[cfg(test)]
mod tests;

pub use control::is_control_file;
pub use engine::{NAME, Setup, TaskLog, UrlEngine, least_caps};
