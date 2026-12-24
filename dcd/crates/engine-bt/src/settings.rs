//! The settings as dc-bt gets them, and who it is to other peers.

use dcd_engine::{Global, Hop, HopKind};

use crate::request::rate;
use crate::wire::{Memory, Proxy, ProxyKind, Settings};

/// Where dc-bt listens when no port was chosen.
const PORTS: (i64, i64) = (16891, 16899);
/// Connections, when none were chosen.
const CONNECTIONS: i64 = 300;
const LAST_PORT: i64 = 65535;

/// How a client introduces itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// The start of the peer id, `-LT20F0-`.
    pub peer_id: String,
    /// What HTTP trackers see, `libtorrent/2.0.15.0`.
    pub agent: String,
}

impl Identity {
    /// That of a libtorrent, as it writes it itself. Empty when the version
    /// says nothing.
    pub(crate) fn of(libtorrent: &str) -> Identity {
        let mut id = *b"-LT0000-";
        for (place, part) in id[3..7].iter_mut().zip(libtorrent.splitn(4, '.')) {
            let number = part.parse::<u32>().ok();
            let Some(digit) = number.and_then(|n| char::from_digit(n, 36)) else {
                return Identity::default();
            };
            *place = digit.to_ascii_uppercase() as u8;
        }
        Identity {
            peer_id: id.iter().map(|b| char::from(*b)).collect(),
            agent: format!("libtorrent/{libtorrent}"),
        }
    }

    /// The one these settings ask for: that which was chosen, or that of
    /// libtorrent itself.
    fn chosen(global: &Global, libtorrent: &str) -> Identity {
        if global.peer_id.is_empty() {
            return Identity::of(libtorrent);
        }
        Identity {
            peer_id: short(&global.peer_id, 20),
            agent: short(&global.peer_agent, 256),
        }
    }
}

/// The first ports, and whether it needs a right to listen there.
pub(crate) fn ports(global: &Global) -> (i64, i64) {
    match (global.port_from, global.port_to) {
        (from @ 1..=LAST_PORT, to) => (from, to.clamp(from, LAST_PORT)),
        _ => PORTS,
    }
}

pub(crate) fn is_low(port: i64) -> bool {
    port < 1024
}

impl Settings {
    pub fn new(global: &Global, libtorrent: &str) -> Settings {
        let (listen_from, listen_to) = ports(global);
        let identity = Identity::chosen(global, libtorrent);
        Settings {
            listen_from,
            listen_to,
            dht: global.dht,
            lsd: global.lsd,
            pex: global.pex,
            upnp: global.upnp,
            encrypt: global.encrypt,
            connections: match global.max_conn {
                ..=0 => CONNECTIONS,
                most => most.min(LAST_PORT),
            },
            down: rate(global.max_down),
            up: rate(global.max_up),
            peer_id: identity.peer_id,
            user_agent: identity.agent,
            memory: if global.memory_profile == "low" {
                Memory::Low
            } else {
                Memory::Normal
            },
            proxy: proxy(global),
            dht_nodes: None,
        }
    }

    /// Whether dc-bt has to be started again for these. Some of them only count
    /// from its start. And torrents keep the peer id they were added with, so
    /// that with another user agent their trackers would hear of two clients.
    pub fn need_a_start(&self, before: &Settings) -> bool {
        self.pex != before.pex
            || (&self.peer_id, &self.user_agent) != (&before.peer_id, &before.user_agent)
            || is_low(self.listen_from) != is_low(before.listen_from)
    }
}

fn proxy(global: &Global) -> Option<Proxy> {
    // "Proxy only" without a proxy is said all the same: dc-bt then makes no
    // connection at all, instead of direct ones
    let hop = global.proxy.as_ref();
    let hop = hop.filter(|hop| !hop.host.is_empty() || global.force)?;
    let is_usable = |hop: &Hop| {
        (1..=LAST_PORT).contains(&hop.port)
            && hop.host.len() <= 255
            && hop.user.len().max(hop.password.len()) <= 1024
            && ![&hop.host, &hop.user, &hop.password]
                .iter()
                .any(|text| text.contains('\0'))
    };
    // One that nobody can use must not become a direct connection
    let (host, port, force) = if is_usable(hop) {
        (hop.host.clone(), hop.port, global.force)
    } else {
        (String::new(), 0, true)
    };
    Some(Proxy {
        kind: match hop.kind {
            HopKind::Http => ProxyKind::Http,
            HopKind::Socks5 => ProxyKind::Socks5,
        },
        user: short(&hop.user, 1024),
        password: short(&hop.password, 1024),
        hostnames: hop.remote_dns,
        peers: global.apply_peers && hop.kind == HopKind::Socks5,
        trackers: global.apply_trackers,
        host,
        port,
        force,
    })
}

/// The beginning of a text that dc-bt takes no more of.
fn short(text: &str, most: usize) -> String {
    let text = text.split('\0').next().unwrap_or_default();
    text[..text.floor_char_boundary(most)].to_owned()
}
