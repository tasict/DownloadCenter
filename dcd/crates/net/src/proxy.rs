use std::fmt;
use std::net::IpAddr;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use dcd_compat::text::{lower, trim};
use dcd_compat::url::{Part, Url, escape};

use crate::address::Block;
use crate::error::ErrorKind;
use crate::policy::ProxyRule;
use crate::url::ascii_host;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProxyKind {
    Http,
    /// dcd resolves names, and the proxy gets the address.
    Socks5,
    /// The proxy resolves names (`socks5h`).
    Socks5RemoteDns,
}

/// A proxy that can be used. Every part of dcd that hands it to an engine takes
/// it from here.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Proxy {
    kind: ProxyKind,
    host: String,
    port: u16,
    user: String,
    password: String,
}

impl Proxy {
    /// Fails when there is nothing to connect to: such a setting must never
    /// become a direct connection.
    pub fn new(
        kind: ProxyKind,
        host: &str,
        port: u16,
        user: &str,
        password: &str,
    ) -> Result<Proxy, ErrorKind> {
        let host = ascii_host(host).ok_or(ErrorKind::BadProxy)?;
        if port == 0 {
            return Err(ErrorKind::BadProxy);
        }
        Ok(Proxy {
            kind,
            host,
            port,
            user: user.to_owned(),
            password: password.to_owned(),
        })
    }

    pub fn kind(&self) -> ProxyKind {
        self.kind
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The user name and the password; a password without a name is not used.
    pub fn login(&self) -> Option<(&str, &str)> {
        (!self.user.is_empty()).then_some((self.user.as_str(), self.password.as_str()))
    }

    /// As a URL with the password in it, for the engines.
    pub fn url(&self) -> String {
        let scheme = match self.kind {
            ProxyKind::Http => "http",
            ProxyKind::Socks5 => "socks5",
            ProxyKind::Socks5RemoteDns => "socks5h",
        };
        let login = self.login().map_or_else(String::new, |(user, password)| {
            format!(
                "{}:{}@",
                escape(user, Part::User),
                escape(password, Part::User)
            )
        });
        format!(
            "{scheme}://{login}{}",
            join_host_port(&self.host, self.port)
        )
    }

    /// The value of `Proxy-Authorization`.
    pub(crate) fn basic(&self) -> Option<String> {
        self.login()
            .map(|(user, password)| basic(user.as_bytes(), password.as_bytes()))
    }
}

/// Without the login.
impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} {}",
            self.kind,
            join_host_port(&self.host, self.port)
        )
    }
}

pub(crate) fn basic(user: &[u8], password: &[u8]) -> String {
    let login = [user, b":", password].concat();
    format!("Basic {}", STANDARD.encode(login))
}

/// `host:port`, with the brackets an IPv6 address needs.
pub(crate) fn join_host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// A proxy as the administrator set it up.
#[derive(Clone)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    /// The sites it is used for without being chosen.
    pub sites: String,
    /// The hosts that are asked directly although it is chosen.
    pub no_proxy: String,
    /// Whether regular users may choose it.
    pub for_users: bool,
}

/// Without the login.
impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Profile {
            id,
            name,
            kind,
            host,
            port,
            ..
        } = self;
        write!(f, "{id} {name:?} {kind:?} {host}:{port}")
    }
}

impl Profile {
    fn proxy(&self) -> Result<Proxy, ErrorKind> {
        Proxy::new(self.kind, &self.host, self.port, &self.user, &self.password)
    }
}

/// The proxies and the rules for them.
#[derive(Clone, Debug, Default)]
pub struct Proxies {
    pub profiles: Vec<Profile>,
    /// The id of the profile for downloads that no other rule covers.
    pub default: String,
    /// The id of the profile for notifications and for Download Center's own
    /// requests.
    pub notifications: String,
    /// Regular users do not connect without a proxy.
    pub required_for_users: bool,
}

/// Why a request must not be sent. Sending it without a proxy instead is never
/// the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyProblem {
    Gone,
    NotAllowed,
    Required,
}

impl fmt::Display for ProxyProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ProxyProblem::Gone => {
                "The proxy this task uses was deleted; choose another proxy in the task details"
            }
            ProxyProblem::NotAllowed => "This proxy cannot be used",
            ProxyProblem::Required => {
                "The administrator requires regular users to use a proxy, and none is available for this task"
            }
        })
    }
}

impl Proxies {
    fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| !id.is_empty() && p.id == id)
    }

    /// The profile for the download of a URL, `None` for a direct connection.
    /// The choice is empty or `auto` (the first profile whose sites match, else
    /// the default), `none`, or the id of a profile.
    pub fn choose(
        &self,
        choice: &str,
        url: &[u8],
        admin: bool,
    ) -> Result<Option<&Profile>, ProxyProblem> {
        let profile = match choice {
            "" | "auto" => {
                let for_site = self.profiles.iter().find(|p| host_in_list(url, &p.sites));
                for_site.or_else(|| self.profile(&self.default))
            }
            "none" => None,
            id => {
                let profile = self.profile(id).ok_or(ProxyProblem::Gone)?;
                if !admin && !profile.for_users {
                    return Err(ProxyProblem::NotAllowed);
                }
                Some(profile)
            }
        };
        match profile {
            Some(profile) => Ok((!host_in_list(url, &profile.no_proxy)).then_some(profile)),
            None if !admin && self.required_for_users => Err(ProxyProblem::Required),
            None => Ok(None),
        }
    }

    pub(crate) fn find(&self, rule: &ProxyRule, url: &[u8]) -> Result<Option<Proxy>, ErrorKind> {
        let profile = match rule {
            ProxyRule::Download {
                choice,
                admin,
                url: about,
            } => {
                let url = about.as_ref().map_or(url, |about| about.as_bytes());
                self.choose(choice, url, *admin).map_err(ErrorKind::Proxy)?
            }
            ProxyRule::Default => self.profile(&self.default),
            ProxyRule::Notification => self.profile(&self.notifications),
        };
        profile.map(Profile::proxy).transpose()
    }
}

/// Whether the host of a URL is in a list of names (`example.com` also covers
/// what is under it, `.example.com` only that), addresses and ranges of
/// addresses.
pub fn host_in_list(url: impl AsRef<[u8]>, list: &str) -> bool {
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    let host = url.hostname();
    let host = lower(host.strip_suffix('.').unwrap_or(&host));
    let ip = host.parse::<IpAddr>().ok();
    list.split(',').any(|item| {
        let item = lower(&String::from_utf8_lossy(trim(item.as_bytes())));
        if item.is_empty() {
            false
        } else if item.contains('/') {
            ip.zip(Block::parse(&item))
                .is_some_and(|(ip, block)| block.contains(ip))
        } else if let Some(ip) = ip {
            item.parse::<IpAddr>()
                .is_ok_and(|i| i.to_canonical() == ip.to_canonical())
        } else {
            let under = |parent: &str| host.strip_suffix(parent).is_some_and(|h| h.ends_with('.'));
            match item.strip_prefix('.') {
                Some(parent) => under(parent),
                None => host == item || under(&item),
            }
        }
    })
}
