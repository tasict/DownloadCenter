//! Which way a request goes: its proxy, whether the NAS itself is off limits,
//! and the addresses that were checked. Decided anew for every address,
//! redirects included.
//!
//! In doubt a request is not sent. What a task says is the least there is: it is
//! never guarded less, and a proxy is never left out because of a redirect.

use std::net::IpAddr;

use dcd_compat::text::lossy;
use dcd_compat::url::{Part, Url, unescape};
use dcd_engine::code;
use dcd_net::{Caller, ErrorKind, Net, Proxies, Proxy, ProxyKind, ProxyProblem, Purpose, host_ip};

use crate::failure::Failure;

/// What has to be known about a task beside [`dcd_engine::Add`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Terms {
    /// For whom it downloads: decides about the NAS's own addresses and about
    /// the proxies.
    pub caller: Caller,
    /// The choice of a proxy as the task has it: empty or `auto`, `none`, or the
    /// id of a profile. [`Add::proxy`] is the proxy for the link itself; this is
    /// for the addresses it redirects to.
    ///
    /// [`Add::proxy`]: dcd_engine::Add::proxy
    pub proxy: String,
    /// The file in the folder was written by the official package, from its
    /// beginning and without holes. Only then does its size say how much is
    /// there.
    pub imported: bool,
}

impl From<dcd_engine::Terms> for Terms {
    fn from(terms: dcd_engine::Terms) -> Terms {
        let admin = terms.admin;
        Terms {
            caller: if terms.by_program {
                Caller::Program { admin }
            } else {
                Caller::Session { admin }
            },
            proxy: terms.proxy,
            imported: terms.official,
        }
    }
}

/// The way to one address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    pub proxy: Option<Proxy>,
    pub guard: bool,
    /// What the host was found to stand for, when that has been checked.
    pub addresses: Vec<IpAddr>,
}

#[derive(Clone, Debug)]
pub(crate) struct Router(pub Net);

impl Router {
    /// The way to the link of the task.
    pub async fn first(
        &self,
        terms: &Terms,
        guard: bool,
        proxy: &str,
        url: &str,
    ) -> Result<Route, Failure> {
        let proxy = if proxy.is_empty() {
            // The core found that no proxy is needed; if the rules say something
            // else about this very address, they count
            rule(&self.0.proxies(), terms, url).map_err(|e| problem(&e))?
        } else {
            Some(read_proxy(proxy)?)
        };
        self.route(terms, guard, proxy, url).await
    }

    /// The way to the address a redirect leads to.
    pub async fn next(
        &self,
        terms: &Terms,
        guard: bool,
        former: Option<Proxy>,
        url: &str,
    ) -> Result<Route, Failure> {
        let proxy = match (former, rule(&self.0.proxies(), terms, url)) {
            // No rule covers the new address. A server must not be able to
            // redirect a download out of its proxy, and there it is not direct
            // either: that is all a proxy that users have to use asks for
            (Some(proxy), Ok(None) | Err(ErrorKind::Proxy(ProxyProblem::Required))) => Some(proxy),
            (_, found) => found.map_err(|e| problem(&e))?,
        };
        self.route(terms, guard, proxy, url).await
    }

    async fn route(
        &self,
        terms: &Terms,
        guard: bool,
        proxy: Option<Proxy>,
        url: &str,
    ) -> Result<Route, Failure> {
        let guard = guard || terms.caller != Caller::Session { admin: true };
        let addresses = match &proxy {
            _ if !guard => Vec::new(),
            Some(proxy) if proxy.kind() == ProxyKind::Socks5RemoteDns && !is_literal(url)? => {
                Vec::new()
            }
            None => self.check(url).await.map_err(|e| directly(&e))?,
            Some(_) => self.check(url).await.map_err(|e| match e.kind() {
                ErrorKind::BadUrl => Failure::new(code::UNKNOWN, "bad URL"),
                ErrorKind::AddressNotAllowed(_) => problem(e.kind()),
                _ => Failure::new(code::UNKNOWN, e.to_string()),
            })?,
        };
        Ok(Route {
            proxy,
            guard,
            addresses,
        })
    }

    /// The addresses of a host that are not the NAS's own. The proxy is chosen
    /// elsewhere, so this asks for the check only.
    async fn check(&self, url: &str) -> Result<Vec<IpAddr>, dcd_net::Error> {
        let purpose = Purpose::Download {
            proxy: "none".into(),
        };
        let caller = Caller::Program { admin: true };
        self.0
            .target(caller, &purpose, url)
            .await
            .map(|t| t.addresses)
    }
}

/// The words of dc-dl for the same problems: without a proxy it made these
/// checks alone before 2.0.
fn directly(error: &dcd_net::Error) -> Failure {
    match error.kind() {
        ErrorKind::AddressNotAllowed(_) => Failure::new(code::UNKNOWN, "address is not allowed"),
        ErrorKind::BadUrl => Failure::new(code::UNKNOWN, "bad URL"),
        _ => Failure::passing(
            code::RESOLVE,
            format!("Could not resolve host: {}", error.host()),
        ),
    }
}

fn problem(kind: &ErrorKind) -> Failure {
    Failure::new(code::UNKNOWN, kind.to_string())
}

pub(crate) fn is_admin(caller: Caller) -> bool {
    matches!(
        caller,
        Caller::Session { admin: true } | Caller::Program { admin: true }
    )
}

/// The proxy the settings have for an address.
fn rule(proxies: &Proxies, terms: &Terms, url: &str) -> Result<Option<Proxy>, ErrorKind> {
    let profile = proxies
        .choose(&terms.proxy, url.as_bytes(), is_admin(terms.caller))
        .map_err(ErrorKind::Proxy)?;
    profile
        .map(|p| Proxy::new(p.kind, &p.host, p.port, &p.user, &p.password))
        .transpose()
}

/// Whether the check needs no resolver: a proxy that is to resolve names itself
/// is there so that nobody else learns them.
fn is_literal(url: &str) -> Result<bool, Failure> {
    let url = Url::parse(url).map_err(|_| Failure::new(code::UNKNOWN, "bad URL"))?;
    let host = url.hostname();
    let name = host.strip_suffix('.').unwrap_or(&host).to_ascii_lowercase();
    let local = name.is_empty() || name == "localhost" || name.ends_with(".localhost");
    // libcurl takes an address with a dot at the end for that address
    Ok(local || host_ip(&name).is_some())
}

/// The same address with the number of the interface in place of its name, if it
/// has one: `[fe80::1%25eth0]`. libcurl would ask the kernel over a kind of
/// socket that dc-dl must not open. A name nobody has is left to it: it connects
/// without an interface then, and that fails.
pub(crate) fn numbered(url: &str) -> Option<String> {
    let start = url.find("://")? + 3;
    let end = url[start..].find(['/', '?', '#']);
    let end = end.map_or(url.len(), |n| start + n);
    let host = start + url[start..end].rfind('@').map_or(0, |n| n + 1);
    let inner = url[host..end].strip_prefix('[')?;
    let inner = &inner[..inner.find(']')?];
    let (address, zone) = inner.split_once('%')?;
    let name = match zone.strip_prefix("25") {
        Some(rest) if !rest.is_empty() => rest,
        _ => zone,
    };
    let is_number = name.bytes().all(|c| c.is_ascii_digit());
    if is_number || matches!(name, "." | "..") || name.contains('/') {
        return None;
    }
    let index = std::fs::read_to_string(format!("/sys/class/net/{name}/ifindex")).ok()?;
    let index: u32 = index.trim().parse().ok()?;
    let rest = &url[host + 1 + inner.len()..];
    Some(format!("{}[{address}%25{index}{rest}", &url[..host]))
}

/// Reads the URL of a proxy, as [`Proxy::url`] writes it.
pub(crate) fn read_proxy(url: &str) -> Result<Proxy, Failure> {
    let read = || {
        let url = Url::parse(url).ok()?;
        let kind = match url.scheme.as_str() {
            "http" => ProxyKind::Http,
            "socks5" => ProxyKind::Socks5,
            "socks5h" => ProxyKind::Socks5RemoteDns,
            _ => return None,
        };
        let text = |bytes: &[u8]| lossy(bytes).into_owned();
        let (user, password) = url.user.as_ref().map_or_else(Default::default, |u| {
            (text(&u.name), text(u.password.as_deref().unwrap_or(b"")))
        });
        let host = unescape(url.hostname().as_bytes(), Part::Host).ok()?;
        Proxy::new(
            kind,
            &text(&host),
            url.port().parse().ok()?,
            &user,
            &password,
        )
        .ok()
    };
    // Never a direct connection instead
    read().ok_or_else(|| problem(&ErrorKind::BadProxy))
}

/// The profile a proxy comes from, when it is also what the settings have for
/// `url` with that profile chosen.
pub(crate) fn profile_of(proxies: &Proxies, proxy: &Proxy, url: &str) -> Option<String> {
    let made = |p: &dcd_net::Profile| {
        Proxy::new(p.kind, &p.host, p.port, &p.user, &p.password).is_ok_and(|p| p == *proxy)
    };
    let profile = proxies.profiles.iter().find(|p| made(p))?;
    proxies
        .choose(&profile.id, url.as_bytes(), true)
        .ok()
        .flatten()
        .map(|p| p.id.clone())
}
