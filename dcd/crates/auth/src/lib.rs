//! Who is asking, and what they may do.
//!
//! [`Auth`] turns a request into a [`Principal`]: a session of QTS, an access
//! token, a linked chat. A principal only comes from here, and nothing can be
//! added to it afterwards. Code that must not be reached by just anybody asks
//! for a proof instead of looking at the principal itself: a [`Session`], a
//! [`Person`], an [`Admin`] or an [`AdminInPerson`]. A proof is only had from a
//! principal that is one, so a route that needs an administrator in front of
//! the page does not compile with a token:
//!
//! ```compile_fail,E0308
//! # use dcd_auth::{AdminInPerson, Principal};
//! fn read_a_page_of_the_nas(_: AdminInPerson<'_>) {}
//! fn route(caller: &Principal) {
//!     read_a_page_of_the_nas(caller);
//! }
//! ```
//!
//! nor with a proof of less:
//!
//! ```compile_fail,E0308
//! # use dcd_auth::{Admin, AdminInPerson};
//! fn read_a_page_of_the_nas(_: AdminInPerson<'_>) {}
//! fn route(caller: Admin<'_>) {
//!     read_a_page_of_the_nas(caller);
//! }
//! ```
//!
//! It has to be asked for:
//!
//! ```
//! # use dcd_auth::{AdminInPerson, Principal};
//! fn read_a_page_of_the_nas(_: AdminInPerson<'_>) {}
//! fn route(caller: &Principal) {
//!     if let Some(admin) = caller.admin_in_person() {
//!         read_a_page_of_the_nas(admin);
//!     }
//! }
//! ```
//!
//! Nobody else can make one:
//!
//! ```compile_fail,E0423
//! # use dcd_auth::{AdminInPerson, Principal};
//! fn forge(caller: &Principal) -> AdminInPerson<'_> {
//!     AdminInPerson(caller)
//! }
//! ```

#![forbid(unsafe_code)]

mod address;
mod audit;
mod keep;
mod principal;
mod proxy;
mod random;
mod recent;
mod refusal;
mod rights;
mod scope;
mod sessions;
#[cfg(test)]
mod tests;
mod tokens;
mod users;
#[cfg(test)]
#[path = "../../compat/tests/vectors/mod.rs"]
mod vectors;

use std::hint::black_box;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dcd_qts::Qts;
use dcd_store::Store;
use http::HeaderMap;
use ring::digest::{SHA256, digest};

pub use address::Address;
pub use audit::AuditEntry;
pub use principal::{Admin, AdminInPerson, Kind, Person, Principal, Session};
pub use proxy::{PROXY_AUTH_FILE, ProxySecret, cookie};
pub use random::{NoRandom, random_digits, random_id};
pub use refusal::{Denied, Refusal};
pub use rights::{Access, Member};
pub use scope::{Scope, Scopes};
pub use tokens::{Token, TokenError};
pub use users::{Pref, PrefsError, User};

/// Knows who may do what. Copies are the same one.
#[derive(Clone)]
pub struct Auth(Arc<Inner>);

struct Inner {
    store: Store,
    qts: Qts,
    proxy: ProxySecret,
    /// Whom requests from this machine act as, in a development instance.
    developer: Option<String>,
    sessions: sessions::Sessions,
    tokens: tokens::Tokens,
    rights: rights::Rights,
    users: users::Users,
    audit: audit::Audit,
    keep: keep::Keep,
}

impl Auth {
    /// `developer` is only for a development instance: requests that come
    /// straight from this machine act as this account, and nothing of QTS's
    /// privileges is changed.
    pub fn new(store: Store, qts: Qts, proxy: ProxySecret, developer: Option<String>) -> Auth {
        Auth(Arc::new(Inner {
            store,
            qts,
            proxy,
            developer: developer.filter(|name| !name.is_empty()),
            sessions: Default::default(),
            tokens: Default::default(),
            rights: Default::default(),
            users: Default::default(),
            audit: Default::default(),
            keep: Default::default(),
        }))
    }

    /// Who sent this request. The credentials that count are, in this order,
    /// a token in `Authorization`, the header `X-NAS-SID`, and the cookie
    /// `NAS_SID`; a token that is wrong is not made up for by the others.
    pub async fn authenticate(
        &self,
        headers: &HeaderMap,
        peer: std::net::SocketAddr,
    ) -> Result<Principal, Denied> {
        let via = Kind::of_session(proxy::header(headers, "x-dc-via"));
        let authorization = proxy::header(headers, "authorization");
        if let Some(developer) = &self.0.developer
            && peer.ip() == std::net::Ipv4Addr::LOCALHOST
            && proxy::header(headers, "x-dc-remote").is_empty()
            && authorization.is_empty()
            && !self.0.proxy.vouches_for(headers)
        {
            return Ok(self.developer(developer, via).await?);
        }
        let address = self.client(headers, peer);
        if !authorization.is_empty() {
            let token = authorization.strip_prefix(b"Bearer ");
            let token = token.ok_or(Refusal::TokenInvalid)?;
            let token = dcd_compat::text::lossy(dcd_compat::text::trim(token));
            let caller = self.from_token(&token, &address).await;
            return caller.map_err(|why| self.denied(why, &address));
        }
        let session = match proxy::header(headers, "x-nas-sid") {
            b"" => proxy::cookie(headers, "NAS_SID"),
            session => session,
        };
        let agent = proxy::header(headers, "user-agent");
        Ok(self
            .from_session(
                &dcd_compat::text::lossy(session),
                &address,
                &dcd_compat::text::lossy(agent),
                via,
            )
            .await?)
    }

    /// The address a request came from: what the NAS's web server says, or the
    /// other side of the connection when it is not the web server's.
    pub fn client(&self, headers: &HeaderMap, peer: std::net::SocketAddr) -> Address {
        self.0.proxy.client(headers, peer)
    }

    /// Derives a caller again from what QTS and the token say now, for a
    /// connection that lasts longer than a request. It is refused once the
    /// session or the token is over, the token has another value, or may not
    /// be used from this address any more.
    pub async fn refresh(
        &self,
        caller: &Principal,
        address: &Address,
        agent: &str,
    ) -> Result<Principal, Refusal> {
        if let Some(token) = caller.token() {
            return self.refresh_token(token, address).await;
        }
        match (caller.session_id(), &self.0.developer) {
            (Some(id), _) => {
                self.from_session(id.as_str(), address, agent, caller.kind())
                    .await
            }
            (None, Some(name)) if caller.session().is_some() => {
                self.developer(name, caller.kind()).await
            }
            (None, _) => Ok(caller.clone()),
        }
    }

    /// Does what has to be done regularly, for as long as it is polled. The
    /// first round is at once.
    pub async fn run(&self) {
        loop {
            self.keep_privileges().await;
            for _ in 0..2 {
                tokio::time::sleep(Duration::from_secs(30)).await;
                // What could not be written is kept for the next time
                let _ = self.flush().await;
            }
        }
    }

    /// Whether this is a development instance, which changes nothing in QTS.
    pub fn in_development(&self) -> bool {
        self.0.developer.is_some()
    }

    fn now(&self) -> Duration {
        self.0.qts.clock().elapsed()
    }

    fn unix(&self) -> i64 {
        self.0.qts.clock().unix()
    }
}

/// Nothing here is left half done by a panic, so a lock that saw one is fine.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether two secrets are equal, in a time that does not tell how much of
/// them is.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    let difference = a
        .iter()
        .zip(b)
        .fold(0, |sum, (a, b)| black_box(sum | (a ^ b)));
    a.len() == b.len() && difference == 0
}

fn sha256(text: &str) -> [u8; 32] {
    let mut hash = [0; 32];
    hash.copy_from_slice(digest(&SHA256, text.as_bytes()).as_ref());
    hash
}
