//! The HTTP server behind the NAS's own: the web UI, the REST API v1 and the
//! event stream. One table ([`routes`]) says which route needs which method,
//! scope and kind of caller; the order of the checks decides which error a
//! request gets.
//!
//! Services register their routes here; this crate names none of them:
//!
//! ```no_run
//! # use std::sync::Arc;
//! use dcd_api::{Answer, Api, Call, Error, routes};
//! use dcd_auth::Principal;
//!
//! struct Search;
//!
//! async fn start(search: &Search, by: &Principal, call: &mut Call) -> Result<Answer, Error> {
//!     Ok(Answer::ok())
//! }
//!
//! fn attach(api: &mut Api) {
//!     api.serve(routes::START_SEARCH, &Arc::new(Search), start);
//! }
//! ```
//!
//! What a handler gets of the caller is the proof the table asks for. One that
//! needs an administrator does not fit on a route that lets everybody in:
//!
//! ```compile_fail,E0631
//! # use std::sync::Arc;
//! use dcd_api::{Answer, Api, Call, Error, routes};
//! use dcd_auth::Admin;
//!
//! async fn start(_: &(), by: Admin<'_>, call: &mut Call) -> Result<Answer, Error> {
//!     Ok(Answer::ok())
//! }
//!
//! fn attach(api: &mut Api) {
//!     api.serve(routes::START_SEARCH, &Arc::new(()), start);
//! }
//! ```

#![forbid(unsafe_code)]

mod accounts;
mod answer;
mod app;
mod body;
mod call;
mod compact;
mod connection;
mod endpoint;
pub mod file;
mod form;
mod hooks;
mod mux;
mod route;
pub mod routes;
mod server;
#[cfg(test)]
mod tests;
mod usage;
#[cfg(test)]
#[path = "../../compat/tests/vectors/mod.rs"]
mod vectors;
mod web;
mod widget;

pub use answer::{Answer, Error, Object};
pub use app::{Api, Setup};
pub use call::{Call, Counter};
pub use compact::Wishes;
pub use endpoint::Handler;
pub use file::disposition;
pub use form::{Form, Upload};
pub use hooks::{Activity, Daemon, Engine, EngineKind};
pub use route::{AdminSession, Level, Route, level};
pub use server::{listen, run};

/// The path of the package in the NAS's web server.
pub const BASE: &str = "/DownloadCenter";
