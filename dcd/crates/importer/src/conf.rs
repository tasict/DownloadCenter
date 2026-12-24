//! `ds.conf`, and what of it becomes our settings.

use std::collections::HashMap;

use dcd_compat::encoding::base64;
use dcd_compat::number::truncate;
use dcd_compat::text::{lossy, lower};
use dcd_core::{DEFAULT_NO_PROXY, Proxy, ProxyProfile, Settings};

/// Nobody writes a longer line. What follows one is not read.
const LONGEST_LINE: usize = 65_535;

/// The proxy of the official package, among ours.
const PROXY_ID: &str = "px-ds";
const PROXY_NAME: &str = "Download Station SOCKS5";
const SOCKS5: &str = "socks5";

const PORTS_KEPT: &str = "Incoming ports keep the Download Center settings (the official version is still enabled; avoiding port conflicts)";
const NO_SOCKS5: &str =
    "SOCKS5 settings not imported (the current torrent engine does not support SOCKS5)";

/// The file: section, key, value.
#[derive(Debug, Default)]
pub(crate) struct Conf(HashMap<String, HashMap<String, String>>);

/// What of the settings can be taken over.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Possible {
    /// The torrent engine can use a SOCKS5 proxy.
    pub socks5: bool,
    /// The official package will not listen on its ports again.
    pub ports: bool,
}

/// What is left to do once the settings were changed.
#[derive(Debug, Default)]
pub(crate) struct Applied {
    /// Folders, as the official package names them.
    pub temp: String,
    pub move_to: String,
    /// The profile the proxy went to, and its password.
    pub proxy: Option<(String, String)>,
    pub warnings: Vec<String>,
}

impl Conf {
    pub fn parse(file: &[u8]) -> Conf {
        let mut conf = Conf::default();
        let mut section = None;
        for line in file.split(|byte| *byte == b'\n') {
            if line.len() > LONGEST_LINE {
                break;
            }
            let line = lossy(line);
            let line = line.trim();
            if line.starts_with(['#', ';']) {
                continue;
            }
            let name = line.strip_prefix('[').and_then(|l| l.strip_suffix(']'));
            if let Some(name) = name {
                section = Some(conf.0.entry(lower(name.trim())).or_default());
            } else if let (Some(section), Some((key, value))) = (&mut section, line.split_once('='))
            {
                section.insert(key.trim().to_owned(), value.trim().to_owned());
            }
        }
        conf
    }

    fn text(&self, section: &str, key: &str) -> Option<&str> {
        self.0.get(section)?.get(key).map(String::as_str)
    }

    /// Changes a number when the file has one.
    fn number(&self, section: &str, key: &str, value: &mut i64) {
        if let Some(number) = self.text(section, key).and_then(whole) {
            *value = number;
        }
    }

    fn flag(&self, section: &str, key: &str, value: &mut bool) {
        if let Some(text) = self.text(section, key) {
            *value = ["true", "1", "yes"]
                .iter()
                .any(|yes| text.eq_ignore_ascii_case(yes));
        }
    }

    /// Changes the settings as the file says. Their numbers can be anything
    /// after that ([`Settings::normalize`]).
    pub fn apply(&self, settings: &mut Settings, possible: Possible) -> Applied {
        let folder = |key| self.text("global", key).unwrap_or_default().to_owned();
        let mut applied = Applied {
            temp: folder("down_folder"),
            move_to: folder("move_folder"),
            ..Applied::default()
        };
        self.apply_schedule(settings);
        for (section, kind) in [
            ("http", &mut settings.http),
            ("ftp", &mut settings.ftp),
            ("bt", &mut settings.bt),
        ] {
            self.number(section, "max_num", &mut kind.max_num);
            self.number(section, "max_down_rate", &mut kind.max_down);
        }
        self.number("bt", "max_up_rate", &mut settings.bt.max_up);
        self.apply_torrent(settings);
        if possible.ports {
            self.apply_ports(settings);
        } else {
            applied.warnings.push(PORTS_KEPT.to_owned());
        }
        let mut proxy_type = 0;
        self.number("bt", "proxy_type", &mut proxy_type);
        if proxy_type == 2 && possible.socks5 {
            applied.proxy = Some(self.apply_proxy(&mut settings.proxy));
        } else if proxy_type == 2 {
            applied.warnings.push(NO_SOCKS5.to_owned());
        }
        applied
    }

    fn apply_schedule(&self, settings: &mut Settings) {
        let schedule = &mut settings.schedule;
        self.flag("global", "schedule_enable", &mut schedule.enabled);
        for day in 0..7 {
            let hours = self.text("global", &format!("schedule{day}"));
            let is_day = |hours: &&str| {
                hours.len() == 24 && hours.bytes().all(|hour| (b'0'..=b'2').contains(&hour))
            };
            if let Some(hours) = hours.filter(is_day) {
                // Theirs begin on Sunday, ours on Monday
                schedule.days.0[(day + 6) % 7] = hours.to_owned();
            }
        }
    }

    fn apply_torrent(&self, settings: &mut Settings) {
        let torrent = &mut settings.torrent;
        self.flag("bt", "dht", &mut torrent.dht);
        self.flag("bt", "lsd", &mut torrent.lsd);
        self.flag("bt", "encrypt", &mut torrent.encrypt);
        self.flag("bt", "upnp_forward", &mut torrent.upnp);
        let mut nat = false;
        self.flag("bt", "nat", &mut nat);
        torrent.upnp |= nat;
        let ratio = self.text("bt", "share_ratio").and_then(float);
        if let Some(ratio) = ratio.filter(|ratio| *ratio >= 0.0) {
            torrent.seed_ratio = ratio;
        }
        self.number("bt", "share_time", &mut torrent.seed_time);
        if torrent.seed_time == 0 {
            // The official package seeds for ever then, whatever the ratio
            torrent.seed_ratio = 0.0;
        }
        self.number("bt", "max_conn", &mut torrent.max_conn);
        self.number("bt", "torrent_max_conn", &mut torrent.torrent_max_conn);
        self.number("bt", "torrent_max_up", &mut torrent.torrent_max_up);
        self.number("bt", "peer_mode", &mut torrent.peer_mode);
        if let Some(id) = self.text("bt", "peer_id").filter(|id| id.len() == 2) {
            torrent.peer_id = id.to_owned();
        }
        for (key, value) in [
            ("peer_version", &mut torrent.peer_version),
            ("peer_agent", &mut torrent.peer_agent),
        ] {
            if let Some(text) = self.text("bt", key).filter(|text| !text.is_empty()) {
                *value = text.to_owned();
            }
        }
    }

    fn apply_ports(&self, settings: &mut Settings) {
        let (mut from, mut to) = (0, 0);
        self.number("bt", "port_from", &mut from);
        self.number("bt", "port_to", &mut to);
        if 0 < from && from <= to && to <= 65_535 {
            settings.torrent.port_from = from;
            settings.torrent.port_to = to;
        }
    }

    /// Makes the proxy a profile, and torrents use it.
    fn apply_proxy(&self, proxy: &mut Proxy) -> (String, String) {
        let text = |key| self.text("bt", key).unwrap_or_default();
        let mut profile = socks5_profile(proxy);
        profile.host = text("proxy_hostname").to_owned();
        profile.port = 1080;
        self.number("bt", "proxy_port", &mut profile.port);
        profile.user = String::new();
        let mut password = String::new();
        let mut signs_in = false;
        self.flag("bt", "proxy_auth", &mut signs_in);
        if signs_in {
            profile.user = text("proxy_username").to_owned();
            password = decoded(text("proxy_password"));
        }
        proxy.force = false;
        self.flag("bt", "proxy_force", &mut proxy.force);
        proxy.apply_peers = true;
        proxy.apply_trackers = true;
        proxy.bt = profile.id.clone();
        let id = profile.id.clone();
        match proxy.profiles.iter_mut().find(|p| p.id == id) {
            Some(place) => *place = profile,
            None => proxy.profiles.push(profile),
        }
        (id, password)
    }
}

/// The profile torrents use already when it is SOCKS5, else one of our own.
fn socks5_profile(proxy: &Proxy) -> ProxyProfile {
    let current = proxy.profile(&proxy.bt);
    if let Some(profile) = current.filter(|profile| profile.kind == SOCKS5) {
        return profile.clone();
    }
    let mut profile = proxy
        .profile(PROXY_ID)
        .cloned()
        .unwrap_or_else(|| ProxyProfile {
            id: PROXY_ID.to_owned(),
            name: PROXY_NAME.to_owned(),
            remote_dns: true,
            no_proxy: DEFAULT_NO_PROXY.to_owned(),
            ..ProxyProfile::default()
        });
    profile.kind = SOCKS5.to_owned();
    profile
}

/// Passwords are in base64, but not in every version. What is not exactly
/// base64 is one that was stored as it is.
fn decoded(password: &str) -> String {
    let is_exact = password.len().is_multiple_of(4) && !password.contains(['-', '_']);
    let bytes = base64(password).filter(|bytes| is_exact && !bytes.is_empty());
    bytes
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_else(|| password.to_owned())
}

/// A whole number, or the whole part of another one.
pub(crate) fn whole(text: &str) -> Option<i64> {
    text.parse().ok().or_else(|| float(text).map(truncate))
}

fn float(text: &str) -> Option<f64> {
    text.parse().ok().filter(|number: &f64| number.is_finite())
}
