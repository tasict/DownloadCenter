//! Certificates that servers forgot to send. Browsers fetch them from the
//! address the server's certificate names, or have them from earlier visits;
//! libcurl does neither. dc-dl reports the certificate whose issuer is missing,
//! the issuer is fetched here, and dc-dl tries again with it as a candidate: it
//! can complete the chain, but is trusted no more than before, so the chain
//! still has to end at an authority the NAS knows.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use dcd_compat::url::Url;
use dcd_net::{Caller, Certificate, Net, Proxy, Purpose, Request, certificates};
use ring::digest::{SHA256, digest};
use tokio::time::Instant;

use crate::route::profile_of;
use crate::wire::MissingIssuer;

/// Issuers fetched for one request.
pub(crate) const MAX_LEVELS: usize = 3;
const MAX_ANSWER: u64 = 64 << 10;
const TIMEOUT: Duration = Duration::from_secs(10);
/// An address that gave nothing useful is left alone for so long.
const FAILED_FOR: Duration = Duration::from_secs(600);
const MAX_FAILED: usize = 256;
/// How many issuers are kept, and for how long.
const KEPT: usize = 64;
const KEPT_FOR: Duration = Duration::from_secs(24 * 3600);
/// Candidates for one host, and hosts.
const PER_HOST: usize = 4;
const HOSTS: usize = 256;

/// Fetches from an address, through this proxy or, without one, by the rule for
/// a regular user. `None` when there is no answer that can be used.
pub(crate) type Fetch = Arc<dyn Fn(String, Option<Proxy>) -> Fetching + Send + Sync>;
pub(crate) type Fetching = Pin<Box<dyn Future<Output = Option<Vec<u8>>> + Send>>;

pub(crate) struct Issuers {
    fetch: Fetch,
    known: Mutex<Known>,
}

#[derive(Default)]
struct Known {
    /// The newest last.
    issuers: VecDeque<Issuer>,
    /// The candidates of a host in base64. The newest host last.
    hosts: VecDeque<(String, Vec<String>)>,
    failed: VecDeque<(String, Instant)>,
    /// One at a time looks for the issuer of this name.
    searches: HashMap<Vec<u8>, Arc<tokio::sync::Mutex<()>>>,
}

struct Issuer {
    key: Vec<u8>,
    der: Vec<u8>,
    since: Instant,
}

/// How a certificate names its issuer: by the number of its key, else by name.
/// Whoever makes a certificate can write there what he likes, so this only finds
/// issuers; whether one is the right one is seen from the signature.
fn issuer_key(child: &Certificate<'_>) -> Vec<u8> {
    match child.authority_key_id {
        Some(id) if !id.is_empty() => [b"k:", id].concat(),
        _ => [b"n:", digest(&SHA256, child.issuer).as_ref()].concat(),
    }
}

/// Whether `der` is an authority that signed this certificate.
fn signed(child: &Certificate<'_>, der: &[u8]) -> bool {
    Certificate::read(der).is_some_and(|c| c.is_authority() && child.is_signed_by(&c))
}

impl Issuers {
    pub fn new(net: Net) -> Issuers {
        Issuers::with(Arc::new(move |url, proxy| {
            let net = net.clone();
            Box::pin(async move { fetch(&net, &url, proxy).await })
        }))
    }

    pub fn with(fetch: Fetch) -> Issuers {
        Issuers {
            fetch,
            known: Mutex::default(),
        }
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What requests to a host carry.
    pub fn for_host(&self, host: &str) -> Vec<String> {
        let host = host.to_lowercase();
        let known = self.known();
        let list = known.hosts.iter().find(|(h, _)| *h == host);
        list.map(|(_, list)| list.clone()).unwrap_or_default()
    }

    /// Finds the issuer of the certificate dc-dl reported and adds it to the
    /// candidates of the host. `proxy` is the one of the request: the server
    /// that is asked must not learn the address of the NAS when the server of
    /// the download did not.
    pub async fn complete(
        &self,
        host: &str,
        missing: &MissingIssuer,
        proxy: Option<&Proxy>,
    ) -> bool {
        let Ok(child) = STANDARD.decode(&missing.cert) else {
            return false;
        };
        let Some(child) = Certificate::read(&child) else {
            return false;
        };
        let key = issuer_key(&child);
        if self.add_known(host, &key, &child) {
            return true;
        }
        let search = Search::begin(self, key.clone());
        let _turn = search.lock.lock().await;
        // The one before may have found it
        if self.add_known(host, &key, &child) {
            return true;
        }
        let Some(der) = self.find(&child, &missing.urls, proxy).await else {
            return false;
        };
        let mut known = self.known();
        known.add_candidate(host, &der);
        known.issuers.push_back(Issuer {
            key,
            der,
            since: Instant::now(),
        });
        if known.issuers.len() > KEPT {
            known.issuers.pop_front();
        }
        true
    }

    fn add_known(&self, host: &str, key: &[u8], child: &Certificate<'_>) -> bool {
        let mut known = self.known();
        known.issuers.retain(|i| i.since.elapsed() < KEPT_FOR);
        let found = known
            .issuers
            .iter()
            .find(|i| i.key == key && signed(child, &i.der));
        let Some(der) = found.map(|i| i.der.clone()) else {
            return false;
        };
        known.add_candidate(host, &der);
        true
    }

    async fn find(
        &self,
        child: &Certificate<'_>,
        urls: &[String],
        proxy: Option<&Proxy>,
    ) -> Option<Vec<u8>> {
        for url in urls {
            // An encrypted connection would need a certificate again
            let plain = Url::parse(url).is_ok_and(|u| u.scheme == "http" && u.user.is_none());
            if !plain || self.known().has_failed(url) {
                continue;
            }
            let answer = (self.fetch)(url.clone(), proxy.cloned()).await;
            let found = answer
                .iter()
                .flat_map(|a| certificates(a))
                .find(|der| signed(child, der));
            if let Some(der) = found {
                return Some(der.to_vec());
            }
            let mut known = self.known();
            known.failed.push_back((url.clone(), Instant::now()));
            if known.failed.len() > MAX_FAILED {
                known.failed.pop_front();
            }
        }
        None
    }
}

impl Known {
    fn add_candidate(&mut self, host: &str, der: &[u8]) {
        let host = host.to_lowercase();
        let text = STANDARD.encode(der);
        let i = match self.hosts.iter().position(|(h, _)| *h == host) {
            Some(i) => i,
            None => {
                self.hosts.push_back((host, Vec::new()));
                if self.hosts.len() > HOSTS {
                    self.hosts.pop_front();
                }
                self.hosts.len() - 1
            }
        };
        let list = &mut self.hosts[i].1;
        if !list.contains(&text) {
            list.push(text);
            if list.len() > PER_HOST {
                list.remove(0);
            }
        }
    }

    fn has_failed(&mut self, url: &str) -> bool {
        self.failed.retain(|(_, at)| at.elapsed() < FAILED_FOR);
        self.failed.iter().any(|(u, _)| u == url)
    }
}

/// Somebody who looks for an issuer or waits for the one who does. Goes away
/// however that ends.
struct Search<'a> {
    issuers: &'a Issuers,
    key: Vec<u8>,
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl<'a> Search<'a> {
    fn begin(issuers: &'a Issuers, key: Vec<u8>) -> Search<'a> {
        let lock = issuers
            .known()
            .searches
            .entry(key.clone())
            .or_default()
            .clone();
        Search { issuers, key, lock }
    }
}

impl Drop for Search<'_> {
    fn drop(&mut self) {
        let mut known = self.issuers.known();
        // The entry's own and this one: nobody else is there
        if Arc::strong_count(&self.lock) <= 2 {
            known.searches.remove(&self.key);
        }
    }
}

async fn fetch(net: &Net, url: &str, proxy: Option<Proxy>) -> Option<Vec<u8>> {
    let (caller, choice) = match proxy {
        // Nothing is fetched when the settings no longer have this proxy, or
        // would leave it out for that address
        Some(proxy) => {
            let id = profile_of(&net.proxies(), &proxy, url)?;
            (Caller::Program { admin: true }, Some(id))
        }
        None => (Caller::System, None),
    };
    let request = Request::get(url, caller, Purpose::Certificate { proxy: choice })
        .ok()?
        .header("User-Agent", "DownloadCenter/1.0")
        .ok()?
        .timeout(TIMEOUT)
        .limit(MAX_ANSWER);
    let answer = net.send(&request).await.ok()?;
    if answer.status.as_u16() != 200 {
        return None;
    }
    answer.bytes().await.ok().map(|b| b.to_vec())
}

#[cfg(test)]
impl Issuers {
    /// How many issuers, searches and failed addresses are remembered.
    pub fn counts(&self) -> (usize, usize, usize) {
        let known = self.known();
        (
            known.issuers.len(),
            known.searches.len(),
            known.failed.len(),
        )
    }
}
