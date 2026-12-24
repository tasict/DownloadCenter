//! From the database, and from requests that name only a part.

use std::collections::BTreeMap;
use std::fmt;

use dcd_compat::json::{self, Any, ReadError};

use super::{ProxyProfile, Settings};
use crate::options::unknown;

/// Names older versions wrote, which mean nothing any more.
const GONE: &[&str] = &["v4_takeover"];

/// The settings after a start.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub settings: Settings,
    /// The row was written by a version up to 0.9.1: it is to be stored anew,
    /// and its secret `proxy:password` deleted.
    pub migrated: bool,
    /// The id of the profile that gets this password first.
    pub password_to: Option<String>,
}

impl Settings {
    /// The settings a row says, over the defaults. What cannot be read is as if
    /// it was not there. `seeding_by_memory`: the installation is new enough
    /// that a NAS with little memory limits seeding by itself; others seed
    /// everything until an administrator sets a limit.
    pub fn load(row: Option<&str>, defaults: &Settings, seeding_by_memory: bool) -> Loaded {
        let mut settings = defaults.clone();
        let row = row.unwrap_or_default().as_bytes();
        // The error says what was left out; there is nobody to tell
        let _ = json::decode(row, &mut settings);
        let mut stored = Stored::default();
        let _ = json::decode(row, &mut stored);
        if !seeding_by_memory && !stored.torrent.contains_key("max_seeding") {
            settings.torrent.max_seeding = 0;
        }
        let mut all = Any::default();
        if json::decode(row, &mut all).is_ok() {
            settings.keep_unknown(&all);
        }
        let (migrated, password_to) = settings.proxy.migrate();
        settings.normalize(defaults);
        Loaded {
            settings,
            migrated,
            password_to,
        }
    }

    fn keep_unknown(&mut self, row: &Any) {
        self.other = unknown(row, Settings::KNOWN);
        self.other.retain(|name, _| !GONE.contains(&name.as_str()));
        for (kind, name) in [
            (&mut self.http, "http"),
            (&mut self.ftp, "ftp"),
            (&mut self.bt, "bt"),
        ] {
            kind.other = unknown(&member(row, name), super::KindSettings::KNOWN);
        }
        self.schedule.other = unknown(&member(row, "schedule"), super::Schedule::KNOWN);
        self.torrent.other = unknown(&member(row, "torrent"), super::Torrent::KNOWN);
        let proxy = member(row, "proxy");
        self.proxy.other = unknown(&proxy, super::Proxy::KNOWN);
        let mut profiles: Vec<Any> = Vec::new();
        let _ = json::decode(
            member(&proxy, "profiles").value().to_string().as_bytes(),
            &mut profiles,
        );
        for (profile, stored) in self.proxy.profiles.iter_mut().zip(&profiles) {
            profile.other = unknown(stored, ProxyProfile::KNOWN);
        }
    }

    /// Takes over what a request says: objects name by name, lists entry by
    /// entry, in letters of any case; what it does not say stays, and what
    /// nobody knows is ignored. The settings may also be the value of
    /// `settings`. Nothing is changed when the error is about the syntax.
    ///
    /// Afterwards they have to be [normalized](Settings::normalize). Returns
    /// the passwords for proxies, by the id of the profile.
    pub fn merge(&mut self, body: &[u8]) -> Result<BTreeMap<String, String>, MergeError> {
        let mut patch: BTreeMap<String, Any> = BTreeMap::new();
        json::decode(body, &mut patch).map_err(|_| MergeError::NoObject)?;
        if let Some(settings) = patch.get("settings") {
            // Not an object: it means nothing, but the others do
            let text = settings.value().to_string();
            let _ = json::decode(text.as_bytes(), &mut patch);
        }
        let mut passwords = BTreeMap::new();
        if let Some(given) = patch.remove("proxy_passwords") {
            let _ = json::decode(given.value().to_string().as_bytes(), &mut passwords);
        }
        for (name, value) in &patch {
            let name = json::string(name).unwrap_or_default();
            let text = format!("{{{name}:{}}}", value.value());
            json::decode(text.as_bytes(), self).map_err(MergeError::Type)?;
        }
        Ok(passwords)
    }

    /// The passwords of proxies to store, empty for one to delete: those that
    /// were given for profiles that exist, and those of profiles that were in
    /// `old` and are gone. An empty one that was given means the old one stays.
    pub fn passwords(
        &self,
        old: &Settings,
        given: BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        let exists = |id: &str| self.proxy.profile(id).is_some();
        let gone = old.proxy.profiles.iter().map(|profile| &profile.id);
        let gone = gone
            .filter(|id| !exists(id))
            .map(|id| (id.clone(), String::new()));
        let given = given
            .into_iter()
            .filter(|(id, password)| !password.is_empty() && exists(id));
        given.chain(gone).collect()
    }
}

/// Only what is needed to tell a stored value from a default.
#[derive(Default)]
struct Stored {
    torrent: BTreeMap<String, Any>,
}

dcd_compat::json_fields!(Stored { torrent });

/// The member of that name in letters of any case, nothing when there is none.
fn member(object: &Any, name: &str) -> Any {
    let mut members = object.value().members().into_iter().flatten();
    let value = members.find(|(other, _)| other.eq_ignore_ascii_case(name));
    let mut member = Any::default();
    if let Some((_, value)) = value {
        let _ = json::decode(value.to_string().as_bytes(), &mut member);
    }
    member
}

/// Why a request changes no settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeError {
    NoObject,
    /// Something has the wrong type.
    Type(ReadError),
}

impl fmt::Display for MergeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MergeError::NoObject => f.write_str("Invalid JSON format"),
            MergeError::Type(error) => write!(f, "Invalid settings format: {error}"),
        }
    }
}

impl std::error::Error for MergeError {}

impl super::Proxy {
    /// Makes a profile of the one proxy older versions had. Says whether there
    /// was one, and which profile gets its password.
    fn migrate(&mut self) -> (bool, Option<String>) {
        if self.old_type.is_empty() && self.old_host.is_empty() {
            return (false, None);
        }
        let kind = std::mem::take(&mut self.old_type);
        let host = std::mem::take(&mut self.old_host);
        let old = ProxyProfile {
            id: "px1".to_owned(),
            // The name 1.x gave it, in the only language it had then
            name: "代理伺服器".to_owned(),
            host,
            port: std::mem::take(&mut self.old_port),
            user: std::mem::take(&mut self.old_user),
            remote_dns: std::mem::take(&mut self.old_remote_dns),
            no_proxy: std::mem::take(&mut self.old_no_proxy),
            for_users: true,
            kind,
            ..ProxyProfile::default()
        };
        let for_urls = std::mem::take(&mut self.old_apply_url);
        let for_notifications = std::mem::take(&mut self.old_notify);
        let known = matches!(old.kind.as_str(), "http" | "socks5");
        if !known || old.host.is_empty() || !self.profiles.is_empty() {
            return (true, None);
        }
        let id = old.id.clone();
        self.profiles.push(old);
        if for_urls {
            self.url_default.clone_from(&id);
        }
        if self.apply_trackers || self.apply_peers {
            self.bt.clone_from(&id);
        }
        if for_notifications {
            self.notify_profile.clone_from(&id);
        }
        (true, Some(id))
    }
}
