//! How things are set up, in numbers.

use std::sync::Arc;

use dcd_auth::Scope;
use dcd_core::{KindSettings, Settings};
use dcd_engine::Caps;
use dcd_store::Error;

use crate::{Analytics, Counts, unix_time};

/// What only the daemon knows.
pub struct Facts {
    pub settings: Arc<Settings>,
    /// There is an engine for torrents.
    pub torrents: bool,
    /// What the one for URLs can do, if there is one.
    pub urls: Option<Caps>,
    /// `None`: nothing is said about the search.
    pub search: Option<Sources>,
}

/// How many sources the search has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sources {
    pub enabled: i64,
    /// Added by an administrator.
    pub custom: i64,
    pub torznab: i64,
    /// Programs made for another NAS.
    pub programs: i64,
}

impl Analytics {
    pub(crate) async fn state(&self) -> Result<Counts, Error> {
        let setup = &self.0.setup;
        let now = unix_time();
        let census = setup.store.read(move |db| db.census(now)).await?;
        let facts = (setup.facts)();
        let mut state = Counts::new();
        let mut say = |name: &str, value: i64| {
            state.insert(format!("st_{name}"), value);
        };
        say("users", census.users);
        say("admins", census.admins);
        say("tasks", census.tasks);
        say("tasks_bt", census.torrents);
        say("tokens", census.tokens);
        say("tokens_1d", census.tokens_day);
        say("tokens_30d", census.tokens_month);
        say("token_owners", census.token_owners);
        let scopes = census.scopes.iter();
        let scopes = scopes.map(|scopes| serde_json::from_str(scopes).unwrap_or_default());
        let scopes = Vec::<Vec<String>>::from_iter(scopes);
        for scope in Scope::ALL {
            let has = |scopes: &&Vec<String>| scopes.iter().any(|name| name == scope.name());
            let count = scopes.iter().filter(has).count() as i64;
            say(&format!("tok_{}", scope.name().replace(':', "_")), count);
        }
        // Those that are known, also when there are none of them
        let of = |list: &[(String, i64)], name| {
            let found = list.iter().find(|(known, _)| known == name);
            found.map_or(0, |(_, count)| *count)
        };
        let channels = census.channels.iter().map(|(_, count)| count);
        say("channels", channels.sum());
        say("chat_ops", census.operating);
        for name in setup.channels {
            say(&format!("ch_{name}"), of(&census.channels, name));
        }
        for name in setup.hosters {
            say(&format!("acct_{name}"), of(&census.accounts, name));
        }

        let Settings {
            http,
            ftp,
            bt,
            torrent,
            proxy,
            ..
        } = &*facts.settings;
        let is_limited = |kind: &KindSettings| kind.max_down > 0 || kind.max_up > 0;
        let limited = [http, ftp, bt].into_iter().any(is_limited);
        say("schedule", facts.settings.schedule.enabled.into());
        say("speed_limit", limited.into());
        say("move_default", (!facts.settings.move_dir.is_empty()).into());
        let auto_remove = match facts.settings.auto_remove.as_str() {
            "completed" => 1,
            "seeded" => 2,
            _ => 0,
        };
        say("auto_remove", auto_remove);
        say("proxies", proxy.profiles.len() as i64);
        say("proxy_bt", (!proxy.bt.is_empty()).into());
        say("proxy_users", proxy.require_for_users.into());
        say("encrypt", torrent.encrypt.into());
        say("dht", torrent.dht.into());
        say("upnp", torrent.upnp.into());
        say("public_trackers", torrent.public_trackers.into());
        say("peer_mode", torrent.peer_mode);
        say("bt_engine", facts.torrents.into());
        if let Some(caps) = facts.urls {
            say("url_ftp", caps.ftp.into());
            say("url_sftp", caps.sftp.into());
            say("url_scp", caps.scp.into());
        }
        if let Some(sources) = facts.search {
            say("search_sources", sources.enabled);
            say("search_custom", sources.custom);
            say("search_torznab", sources.torznab);
            say("search_code", sources.programs);
        }
        Ok(state)
    }
}
