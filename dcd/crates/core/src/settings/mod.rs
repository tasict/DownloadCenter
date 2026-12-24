//! What an administrator can set, as it is stored and as the API shows it.

mod apply;
mod load;
mod normalize;

pub use load::{Loaded, MergeError};

use dcd_compat::json::{self, Decode, Reader};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::memory::MemoryProfile;

/// The hosts a new proxy is not used for.
pub const DEFAULT_NO_PROXY: &str =
    "localhost,127.0.0.0/8,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,169.254.0.0/16";

/// Implements reading, and which names are known, from one list of fields.
macro_rules! object {
    ($type:ident { $($field:ident $(=> $name:literal)?),* $(,)? }) => {
        dcd_compat::json_fields!($type { $($field $(=> $name)?),* });

        impl $type {
            const KNOWN: &[&str] = &[$(object!(@ $field $($name)?)),*];
        }
    };
    (@ $field:ident) => { stringify!($field) };
    (@ $field:ident $name:literal) => { $name };
}

/// The settings: one row of the database. Names a newer version wrote are kept
/// in `other`, wherever they are.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Settings {
    /// Where tasks go when nothing else is chosen. A path of the file system;
    /// the API shows it the way users know it.
    pub temp_dir: String,
    /// Where finished tasks are moved to, if anywhere.
    pub move_dir: String,
    /// `completed`, `seeded` or empty.
    pub auto_remove: String,
    pub http: KindSettings,
    pub ftp: KindSettings,
    pub bt: KindSettings,
    pub schedule: Schedule,
    pub torrent: Torrent,
    pub proxy: Proxy,
    /// Tasks pause when less is free than that, in MiB.
    pub disk_low_mb: i64,
    /// The address of the NAS from outside, for links in notifications.
    pub external_url: String,
    pub history_days: i64,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

object!(Settings {
    temp_dir,
    move_dir,
    auto_remove,
    http,
    ftp,
    bt,
    schedule,
    torrent,
    proxy,
    disk_low_mb,
    external_url,
    history_days,
});

/// The queue and the speed of the tasks of one kind, in KiB per second (0: no
/// limit).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct KindSettings {
    pub max_num: i64,
    pub max_down: i64,
    pub max_up: i64,
    /// Instead, in the limited hours of the timetable.
    pub limited_down: i64,
    pub limited_up: i64,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

object!(KindSettings {
    max_num,
    max_down,
    max_up,
    limited_down,
    limited_up
});

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Schedule {
    pub enabled: bool,
    pub days: Days,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

object!(Schedule { enabled, days });

/// The hours of each day from Monday, see [`Timetable`](crate::Timetable).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Days(pub [String; 7]);

/// A list that always has seven entries: `null` changes nothing, a shorter one
/// empties the days it leaves out, and what is too much is ignored.
impl Decode for Days {
    fn decode(&mut self, json: &mut Reader<'_>) {
        let mut days: Option<Vec<String>> = Some(self.0.to_vec());
        days.decode(json);
        if let Some(days) = days {
            let mut days = days.into_iter();
            self.0 = std::array::from_fn(|_| days.next().unwrap_or_default());
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Torrent {
    /// The ports peers connect to. The names are from when there was another
    /// engine with a range of its own.
    #[serde(rename = "lt_port_from")]
    pub port_from: i64,
    #[serde(rename = "lt_port_to")]
    pub port_to: i64,
    pub dht: bool,
    pub lsd: bool,
    pub pex: bool,
    pub upnp: bool,
    pub encrypt: bool,
    pub seed_ratio: f64,
    /// In minutes: -1 for no seeding, 0 for no end.
    pub seed_time: i64,
    /// How many torrents seed at a time, 0 for all.
    pub max_seeding: i64,
    pub max_conn: i64,
    pub torrent_max_conn: i64,
    /// In KiB per second.
    pub torrent_max_up: i64,
    /// What the engine tells peers it is, see [`Settings::identity`].
    pub peer_mode: i64,
    pub peer_id: String,
    pub peer_version: String,
    pub peer_agent: String,
    /// Without meaning: the consent is asked for each test.
    pub port_check_allowed: bool,
    /// A task with several sources goes on with another one after that time.
    pub stall_minutes: i64,
    /// New torrents get the public tracker list.
    pub public_trackers: bool,
    pub no_sharing_hours: i64,
    pub likely_dead_days: i64,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

object!(Torrent {
    port_from => "lt_port_from",
    port_to => "lt_port_to",
    dht,
    lsd,
    pex,
    upnp,
    encrypt,
    seed_ratio,
    seed_time,
    max_seeding,
    max_conn,
    torrent_max_conn,
    torrent_max_up,
    peer_mode,
    peer_id,
    peer_version,
    peer_agent,
    port_check_allowed,
    stall_minutes,
    public_trackers,
    no_sharing_hours,
    likely_dead_days,
});

/// The proxies, and what each is used for. URL tasks choose for themselves;
/// torrents share one, because the engine has one for all.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Proxy {
    /// `null` when there are none.
    #[serde(serialize_with = "profiles")]
    pub profiles: Vec<ProxyProfile>,
    /// The id of the one for URL tasks that choose nothing; empty for none.
    pub url_default: String,
    /// Regular users never connect without one.
    pub require_for_users: bool,
    pub bt: String,
    pub apply_trackers: bool,
    pub apply_peers: bool,
    /// Torrents never connect without it.
    pub force: bool,
    pub notify_profile: String,

    /// The one proxy of versions up to 0.9.1, which becomes a profile when it
    /// is loaded.
    #[serde(rename = "type", skip_serializing_if = "is_default")]
    old_type: String,
    #[serde(rename = "host", skip_serializing_if = "is_default")]
    old_host: String,
    #[serde(rename = "port", skip_serializing_if = "is_default")]
    old_port: i64,
    #[serde(rename = "user", skip_serializing_if = "is_default")]
    old_user: String,
    #[serde(rename = "remote_dns", skip_serializing_if = "is_default")]
    old_remote_dns: bool,
    #[serde(rename = "apply_url", skip_serializing_if = "is_default")]
    old_apply_url: bool,
    #[serde(rename = "no_proxy", skip_serializing_if = "is_default")]
    old_no_proxy: String,
    #[serde(rename = "notify", skip_serializing_if = "is_default")]
    old_notify: bool,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

object!(Proxy {
    profiles,
    url_default,
    require_for_users,
    bt,
    apply_trackers,
    apply_peers,
    force,
    notify_profile,
    old_type => "type",
    old_host => "host",
    old_port => "port",
    old_user => "user",
    old_remote_dns => "remote_dns",
    old_apply_url => "apply_url",
    old_no_proxy => "no_proxy",
    old_notify => "notify",
});

/// A proxy. Its password is a secret of its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ProxyProfile {
    pub id: String,
    pub name: String,
    /// `http` or `socks5`.
    #[serde(rename = "type")]
    pub kind: String,
    pub host: String,
    pub port: i64,
    pub user: String,
    /// The proxy resolves names.
    pub remote_dns: bool,
    /// The sites it is used for without being chosen.
    pub sites: String,
    /// The hosts that are reached without it.
    pub no_proxy: String,
    /// Regular users may choose it.
    pub for_users: bool,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

object!(ProxyProfile {
    id,
    name,
    kind => "type",
    host,
    port,
    user,
    remote_dns,
    sites,
    no_proxy,
    for_users,
});

fn profiles<S: serde::Serializer>(
    profiles: &[ProxyProfile],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if profiles.is_empty() {
        serializer.serialize_none()
    } else {
        profiles.serialize(serializer)
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl Settings {
    /// The defaults of a new installation; `temp_dir` is the share for
    /// downloads.
    pub fn new(memory: MemoryProfile, temp_dir: &str) -> Settings {
        let low = memory == MemoryProfile::Low;
        let kind = |max_num| KindSettings {
            max_num,
            ..KindSettings::default()
        };
        Settings {
            temp_dir: temp_dir.to_owned(),
            http: kind(3),
            ftp: kind(2),
            bt: kind(if low { 2 } else { 5 }),
            schedule: Schedule {
                days: Days(std::array::from_fn(|_| "1".repeat(24))),
                ..Schedule::default()
            },
            torrent: Torrent {
                port_from: 16891,
                port_to: 16899,
                dht: true,
                lsd: true,
                pex: true,
                seed_ratio: 1.5,
                max_seeding: if low { 3 } else { 0 },
                max_conn: if low { 100 } else { 300 },
                peer_mode: 1,
                peer_id: "DC".to_owned(),
                peer_version: "1.0".to_owned(),
                stall_minutes: 30,
                no_sharing_hours: 6,
                likely_dead_days: 3,
                ..Torrent::default()
            },
            proxy: Proxy {
                apply_trackers: true,
                apply_peers: true,
                force: true,
                ..Proxy::default()
            },
            history_days: 90,
            ..Settings::default()
        }
    }

    /// The row of the database.
    pub fn to_json(&self) -> String {
        json::string(self).unwrap_or_default()
    }
}

impl Proxy {
    /// The profile with this id; an empty one names none.
    pub fn profile(&self, id: &str) -> Option<&ProxyProfile> {
        self.profiles
            .iter()
            .find(|profile| !id.is_empty() && profile.id == id)
    }
}
