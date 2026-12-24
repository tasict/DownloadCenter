//! Requests of the daemon to other machines (hosters, notifications, search
//! sources, updates). One component decides which addresses a request may
//! reach, checks the resolved address and connects to exactly that one, picks
//! the proxy, and never falls back to a connection that was not checked.
//!
//! A request says who wants it ([`Caller`]) and what for ([`Purpose`]). From
//! that follow its proxy and one of three levels; whoever sends it cannot
//! choose them:
//!
//! - open: any address.
//! - guard: not this NAS itself. Loopback, link-local, multicast and the NAS's
//!   own addresses are left out of what a name stands for.
//! - strict: public addresses only, at ports 80 and 443. One refused address
//!   refuses the whole name.
//!
//! Redirects are not followed: [`Request::redirect`] makes the next request,
//! which is checked like the first one. An [`Error`] names the host and a fixed
//! reason, never the URL, which can hold a password or a key.
//!
//! Downloads do not pass through here: the engines make their own connections,
//! to the addresses that [`Net::target`] checked. When a server forgot to send
//! the certificate of its issuer, [`Certificate`] says where to fetch it, and
//! whether what came back really signed the one that was sent.

#![forbid(unsafe_code)]

mod address;
mod bundle;
mod certificate;
mod client;
mod dial;
mod error;
mod policy;
mod pool;
mod proxy;
mod request;
mod roots;
mod tracker;
mod tunnel;
mod url;
mod verify;

#[cfg(test)]
mod tests;

pub use address::{host_ip, is_public_host};
pub use bundle::Bundle;
pub use certificate::{Certificate, certificates};
pub use client::{Net, ProxyTest, Response, Target};
pub use error::{CertificateProblem, Error, ErrorKind, SocksError};
pub use policy::{Caller, Lookup, LookupFuture, OwnAddresses, Purpose, Reach, ShareLink};
pub use proxy::{Profile, Proxies, Proxy, ProxyKind, ProxyProblem, host_in_list};
pub use request::Request;
pub use roots::Roots;
pub use tracker::{TrackerProblem, tracker_is_valid};
pub use url::join;
