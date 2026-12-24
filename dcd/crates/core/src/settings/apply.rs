//! What the settings mean to the scheduler, the engines and the network.

use dcd_compat::text::lossy;
use dcd_engine::{Global, Hop, HopKind};
use dcd_net::{Profile, Proxies, ProxyKind};

use super::{KindSettings, ProxyProfile, Settings};
use crate::health::Limits;
use crate::memory::MemoryProfile;
use crate::plan::{KindRules, Rules};
use crate::task::AutoRemove;
use crate::timetable::Timetable;

impl From<&KindSettings> for KindRules {
    fn from(kind: &KindSettings) -> KindRules {
        KindRules {
            downloads: kind.max_num,
            down: kind.max_down,
            up: kind.max_up,
            limited_down: kind.limited_down,
            limited_up: kind.limited_up,
        }
    }
}

impl Settings {
    pub fn rules(&self) -> Rules {
        Rules {
            http: (&self.http).into(),
            ftp: (&self.ftp).into(),
            bt: (&self.bt).into(),
            seeding: self.torrent.max_seeding,
            torrent_up: self.torrent.torrent_max_up,
        }
    }

    pub fn timetable(&self) -> Timetable {
        Timetable::new(self.schedule.enabled, &self.schedule.days.0)
    }

    pub fn health_limits(&self) -> Limits {
        Limits::new(self.torrent.no_sharing_hours, self.torrent.likely_dead_days)
    }

    /// When seeding ends: the ratio, and the time in minutes.
    pub fn seeding(&self) -> (f64, i64) {
        (self.torrent.seed_ratio, self.torrent.seed_time)
    }

    pub fn auto_remove(&self) -> AutoRemove {
        AutoRemove::from_name(&self.auto_remove).unwrap_or_default()
    }

    /// The proxies with their passwords, which `password` knows by the id.
    pub fn proxies(&self, password: impl Fn(&str) -> String) -> Proxies {
        let profile = |profile: &ProxyProfile| Profile {
            id: profile.id.clone(),
            name: profile.name.clone(),
            kind: match profile.kind.as_str() {
                "socks5" if profile.remote_dns => ProxyKind::Socks5RemoteDns,
                "socks5" => ProxyKind::Socks5,
                _ => ProxyKind::Http,
            },
            host: profile.host.clone(),
            port: u16::try_from(profile.port).unwrap_or_default(),
            user: profile.user.clone(),
            password: password(&profile.id),
            sites: profile.sites.clone(),
            no_proxy: profile.no_proxy.clone(),
            for_users: profile.for_users,
        };
        Proxies {
            profiles: self.proxy.profiles.iter().map(profile).collect(),
            default: self.proxy.url_default.clone(),
            notifications: self.proxy.notify_profile.clone(),
            required_for_users: self.proxy.require_for_users,
        }
    }

    /// The settings of an engine.
    pub fn engine(&self, memory: MemoryProfile, password: impl Fn(&str) -> String) -> Global {
        let (torrent, proxy) = (&self.torrent, &self.proxy);
        let (peer_id, peer_agent) = self.identity();
        let global = Global {
            port_from: torrent.port_from,
            port_to: torrent.port_to,
            dht: torrent.dht,
            lsd: torrent.lsd,
            pex: torrent.pex,
            upnp: torrent.upnp,
            encrypt: torrent.encrypt,
            max_conn: torrent.max_conn,
            torrent_max_conn: torrent.torrent_max_conn,
            torrent_max_up: torrent.torrent_max_up.saturating_mul(1024),
            seed_ratio: torrent.seed_ratio,
            seed_time: torrent.seed_time,
            peer_id,
            peer_agent,
            memory_profile: memory.name().to_owned(),
            ..Global::default()
        };
        let Some(profile) = proxy
            .profile(&proxy.bt)
            .filter(|profile| !profile.host.is_empty())
        else {
            return global;
        };
        Global {
            proxy: Some(Hop {
                kind: if profile.kind == "socks5" {
                    HopKind::Socks5
                } else {
                    HopKind::Http
                },
                host: profile.host.clone(),
                port: profile.port,
                user: profile.user.clone(),
                password: password(&profile.id),
                remote_dns: profile.remote_dns,
            }),
            no_proxy: profile.no_proxy.clone(),
            apply_trackers: proxy.apply_trackers,
            apply_peers: proxy.apply_peers,
            force: proxy.force,
            // A port opened at the router leads around the proxy
            upnp: global.upnp && !proxy.force,
            ..global
        }
    }

    /// Whether the proxy of torrents looks up the names of trackers, and those of
    /// web seeds and peers. Nobody else is to be asked for them then.
    pub fn remote_names(&self) -> (bool, bool) {
        let proxy = &self.proxy;
        let profile = proxy.profile(&proxy.bt);
        let is_remote =
            profile.is_some_and(|profile| profile.remote_dns && !profile.host.is_empty());
        (
            is_remote && proxy.apply_trackers,
            is_remote && proxy.apply_peers,
        )
    }

    /// What the torrent engine tells peers and trackers it is: the beginning of
    /// the peer id, and the user agent. Both are empty for the engine's own.
    pub fn identity(&self) -> (String, String) {
        let torrent = &self.torrent;
        let (id, agent) = match torrent.peer_mode {
            0 => {
                let id = if torrent.peer_id.len() == 2 {
                    &torrent.peer_id
                } else {
                    "DC"
                };
                let mut version = torrent.peer_version.replace('.', "").into_bytes();
                version.resize(4, b'0');
                return (
                    format!("-{id}{}-", lossy(&version)),
                    torrent.peer_agent.clone(),
                );
            }
            2 => ("-DE13C0-", "Deluge/1.3.12 (http://deluge-torrent.org)"),
            3 => ("-TR2940-", "Transmission/2.94"),
            4 => ("-UM1870-", "uTorrentMac/1870(41339)"),
            _ => ("", ""),
        };
        (id.to_owned(), agent.to_owned())
    }
}
