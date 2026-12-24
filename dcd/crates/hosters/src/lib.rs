//! File hosters: turns share links into downloads with the accounts of the
//! task's owner (1fichier, Rapidgator, Real-Debrid, AllDebrid, the cookies of a
//! browser) or without one (public files at Google Drive), and keeps the
//! accounts.
//!
//! A link is asked about through the proxy its download takes, and only with an
//! account of the task's owner. No error has an address, a password or a key in
//! it: errors are stored with the task, sent to notification services and shown
//! to administrators.
//!
//! For a task: [`Hosters::services_of`] when it is added, [`Hosters::resolve`]
//! then and whenever its address has ended, [`Hosters::site_login`] for a link
//! that no service handles.

#![forbid(unsafe_code)]

mod accounts;
mod ask;
mod catalogue;
mod cookies;
mod disposition;
mod error;
mod link;
mod resolver;
mod services;
#[cfg(test)]
mod tests;
mod value;

pub use accounts::{ACCOUNT_KINDS, Account, AccountChange, Login, NewAccount, Refused};
pub use ask::Link;
pub use catalogue::{ServiceInfo, services};
pub use error::Failure;
pub use link::Service;
pub use resolver::{Hosters, Setup, Warning};
pub use services::Found;

/// What is known about an account: `plan`, `premium`, `expires_at` (0 when it
/// does not end), `traffic_left` (-1 when it is not known), `verified_at`, for
/// cookies also `cookies` and `domains`, and `error`.
pub type Info = serde_json::Map<String, serde_json::Value>;

fn info(plan: &str, premium: bool, expires_at: i64, traffic_left: i64) -> Info {
    let mut info = Info::new();
    info.insert("plan".into(), plan.into());
    info.insert("premium".into(), premium.into());
    info.insert("expires_at".into(), expires_at.into());
    info.insert("traffic_left".into(), traffic_left.into());
    info
}
