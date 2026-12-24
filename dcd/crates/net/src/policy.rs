use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, ToSocketAddrs};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout};

use crate::address::{host_ip, is_local, is_local_name, is_public};
use crate::error::ErrorKind;

/// Who wants a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller {
    /// Somebody at the web interface, or at a widget of theirs.
    Session { admin: bool },
    /// Something that acts for somebody: a token, a chat message, an agent, a
    /// link that opened the add window, an import.
    Program { admin: bool },
    /// Download Center by itself.
    System,
}

impl Caller {
    fn is_admin(self) -> bool {
        matches!(
            self,
            Caller::Session { admin: true } | Caller::Program { admin: true }
        )
    }
}

/// What a request is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// The download of a task, with the proxy chosen for it; also the
    /// `.torrent` file a task is made from.
    Download { proxy: String },
    /// A web page whose links are wanted.
    Page,
    /// A webhook or a message to a chat service. The caller is the owner of the
    /// channel.
    Notification,
    /// A file hoster's own addresses; `None` for the check of an account.
    Hoster { about: Option<ShareLink> },
    /// Something of Download Center itself: updates, the list of trackers,
    /// statistics.
    Project,
    /// The search of a source.
    Search,
    /// The torrent file of a search result. The host of a server the
    /// administrator set up may be in the LAN.
    SearchTorrent { trusted_host: Option<String> },
    /// What a search plugin asks for.
    Plugin,
    /// A certificate that a server should have sent, with the proxy of the
    /// task's download.
    Certificate { proxy: Option<String> },
}

/// A link a file hoster is asked about. The question goes the way of its
/// download, wherever the hoster and its redirects are: many give an address
/// only to the one who asked for it, and they must not see another one.
#[derive(Clone, PartialEq, Eq)]
pub struct ShareLink {
    pub url: String,
    /// The proxy chosen for the task.
    pub proxy: String,
}

/// Not the address, which can hold a password.
impl fmt::Debug for ShareLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a link with the proxy {:?}", self.proxy)
    }
}

/// Which addresses a request may reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reach {
    /// Any.
    Open,
    /// All but this NAS and what is only reachable from it.
    Guard,
    /// Public ones, at the ports of the web.
    Strict,
}

/// How the proxy of a request is found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProxyRule {
    /// The rules for downloads, with a choice (empty for none) and the rights of
    /// an administrator or of a regular user. They are applied to the address of
    /// the request, or to this one.
    Download {
        choice: String,
        admin: bool,
        url: Option<String>,
    },
    /// The default proxy of downloads, whatever the address.
    Default,
    /// The proxy for notifications.
    Notification,
}

impl Purpose {
    /// The one place where it is decided.
    pub(crate) fn reach(&self, caller: Caller, host: &str) -> Reach {
        let unless = |open| if open { Reach::Open } else { Reach::Guard };
        match self {
            // Only an administrator's own hand reaches the NAS itself
            Purpose::Download { .. } | Purpose::Page => {
                unless(caller == Caller::Session { admin: true })
            }
            Purpose::Notification => unless(caller.is_admin()),
            Purpose::Hoster { .. } | Purpose::Project => Reach::Open,
            Purpose::Search => Reach::Guard,
            Purpose::SearchTorrent {
                trusted_host: Some(trusted),
            } if trusted.eq_ignore_ascii_case(host) => Reach::Guard,
            Purpose::SearchTorrent { .. } | Purpose::Plugin | Purpose::Certificate { .. } => {
                Reach::Strict
            }
        }
    }

    pub(crate) fn proxy(&self, caller: Caller) -> ProxyRule {
        let download = |choice: &str, admin| ProxyRule::Download {
            choice: choice.into(),
            admin,
            url: None,
        };
        match self {
            Purpose::Download { proxy } => download(proxy, caller.is_admin()),
            Purpose::Page => download("", caller.is_admin()),
            Purpose::Notification | Purpose::Project => ProxyRule::Notification,
            Purpose::Certificate { proxy: Some(proxy) } => download(proxy, caller.is_admin()),
            Purpose::Hoster { about: Some(link) } => ProxyRule::Download {
                choice: link.proxy.clone(),
                admin: caller.is_admin(),
                url: Some(link.url.clone()),
            },
            Purpose::Hoster { about: None } => ProxyRule::Default,
            // Never less through a proxy than a regular user's download
            Purpose::Search
            | Purpose::SearchTorrent { .. }
            | Purpose::Plugin
            | Purpose::Certificate { proxy: None } => download("", false),
        }
    }

    /// Whether the connection can be used again. Whoever asks for addresses
    /// that others chose rarely asks the same host twice.
    pub(crate) fn keeps_connections(&self) -> bool {
        !matches!(
            self,
            Purpose::Search
                | Purpose::SearchTorrent { .. }
                | Purpose::Plugin
                | Purpose::Certificate { .. }
        )
    }
}

/// Turns a name into its addresses. Replaced in tests.
pub type Lookup = Arc<dyn Fn(String) -> LookupFuture + Send + Sync>;
pub type LookupFuture = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;
/// Reads the addresses of this NAS. Replaced in tests.
pub type OwnAddresses = Arc<dyn Fn() -> io::Result<Vec<IpAddr>> + Send + Sync>;

/// The checks of an address, with what they need to know.
pub(crate) struct Rules {
    lookup: Lookup,
    own: OwnAddresses,
    known: Mutex<Option<(Instant, Vec<IpAddr>)>>,
}

/// How long the addresses of this NAS are believed.
const KNOWN_FOR: Duration = Duration::from_secs(60);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(15);

impl Rules {
    pub(crate) fn new(lookup: Lookup, own: OwnAddresses) -> Rules {
        Rules {
            lookup,
            own,
            known: Mutex::new(None),
        }
    }

    /// Whether this is an address of this NAS. While nobody can say, every
    /// address is one.
    fn is_own(&self, ip: IpAddr) -> bool {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if known
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= KNOWN_FOR)
            && let Ok(list) = (self.own)()
        {
            let list = list.iter().map(IpAddr::to_canonical).collect();
            *known = Some((Instant::now(), list));
        }
        known
            .as_ref()
            .is_none_or(|(_, list)| list.contains(&ip.to_canonical()))
    }

    pub(crate) fn allows(&self, reach: Reach, ip: IpAddr) -> bool {
        match reach {
            Reach::Open => true,
            Reach::Guard => !is_local(ip) && !self.is_own(ip),
            Reach::Strict => !is_local(ip) && is_public(ip) && !self.is_own(ip),
        }
    }

    /// Refuses what can be refused without a resolver, and returns the address
    /// when the host is one.
    pub(crate) fn literal(
        &self,
        reach: Reach,
        host: &str,
        port: &str,
    ) -> Result<Option<IpAddr>, ErrorKind> {
        if reach == Reach::Strict && !matches!(port, "80" | "443") {
            return Err(ErrorKind::PortNotAllowed(port.to_owned()));
        }
        let ip = host_ip(host);
        let allowed = match ip {
            Some(ip) => self.allows(reach, ip),
            None => reach == Reach::Open || !is_local_name(host),
        };
        if !allowed {
            let what = ip.map_or_else(|| host.to_owned(), |ip| ip.to_string());
            return Err(ErrorKind::AddressNotAllowed(what));
        }
        Ok(ip)
    }

    /// The addresses of a host that may be connected to, in the order of the
    /// resolver. Whoever connects takes one of these and never asks again: the
    /// next answer could be another one.
    pub(crate) async fn resolve(
        &self,
        reach: Reach,
        host: &str,
        port: &str,
    ) -> Result<Vec<IpAddr>, ErrorKind> {
        if let Some(ip) = self.literal(reach, host, port)? {
            return Ok(vec![ip]);
        }
        let found = match timeout(LOOKUP_TIMEOUT, (self.lookup)(host.to_owned())).await {
            Ok(Ok(found)) => found,
            Ok(Err(_)) => return Err(ErrorKind::NotResolved),
            Err(_) => return Err(ErrorKind::TimedOut),
        };
        if found.is_empty() {
            return Err(ErrorKind::NoAddress);
        }
        let (good, bad): (Vec<IpAddr>, Vec<IpAddr>) = found
            .iter()
            .map(IpAddr::to_canonical)
            .partition(|ip| self.allows(reach, *ip));
        // Under the strict rules a name that also stands for something inside is
        // not a name of a public server
        match bad.first() {
            Some(bad) if reach == Reach::Strict || good.is_empty() => {
                Err(ErrorKind::AddressNotAllowed(bad.to_string()))
            }
            _ => Ok(good),
        }
    }
}

/// The resolver of the system. It blocks, so it runs in a thread of its own;
/// one that is stuck goes on until the C library gives up, which is why there
/// is a limit to how many there are.
pub(crate) fn system_lookup() -> Lookup {
    static SLOTS: Semaphore = Semaphore::const_new(16);
    Arc::new(|host| {
        Box::pin(async move {
            let slot = SLOTS.acquire().await.map_err(io::Error::other)?;
            let found = tokio::task::spawn_blocking(move || {
                let _slot = slot;
                let found = (host.as_str(), 0).to_socket_addrs()?;
                Ok(found.map(|a| a.ip()).collect())
            });
            found.await.map_err(io::Error::other)?
        })
    })
}
