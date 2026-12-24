//! Settings that make sense, whatever was sent or stored.

use std::collections::HashSet;

use dcd_compat::text::lossy;

use super::{KindSettings, Proxy, Settings, Torrent};
use crate::task::AutoRemove;

const MOST_TASKS: i64 = 50;
const PORTS: std::ops::RangeInclusive<i64> = 1..=65535;
const LONGEST_AGENT: usize = 64;
const LONGEST_ID: usize = 32;
/// What dcd adds to the address of the NAS itself.
const OWN_PATH: &str = "/downloadcenter";

impl Settings {
    /// Puts right what cannot be. Settings that make no sense go back to the
    /// default.
    pub fn normalize(&mut self, defaults: &Settings) {
        self.external_url = nas_address(&printable(&self.external_url));
        self.proxy.normalize();
        self.torrent.normalize(&defaults.torrent);
        for (day, default) in self
            .schedule
            .days
            .0
            .iter_mut()
            .zip(&defaults.schedule.days.0)
        {
            if day.len() != 24 || !day.bytes().all(|hour| (b'0'..=b'2').contains(&hour)) {
                day.clone_from(default);
            }
        }
        let kinds = [
            (&mut self.http, 3),
            (&mut self.ftp, 2),
            (&mut self.bt, defaults.bt.max_num),
        ];
        for (KindSettings { max_num, .. }, default) in kinds {
            *max_num = if *max_num <= 0 {
                default
            } else {
                (*max_num).min(MOST_TASKS)
            };
        }
        if AutoRemove::from_name(&self.auto_remove).is_none() {
            self.auto_remove.clear();
        }
        if self.temp_dir.is_empty() {
            self.temp_dir.clone_from(&defaults.temp_dir);
        }
        if self.history_days <= 0 {
            self.history_days = 90;
        }
    }
}

impl Torrent {
    fn normalize(&mut self, defaults: &Torrent) {
        for text in [
            &mut self.peer_id,
            &mut self.peer_version,
            &mut self.peer_agent,
        ] {
            *text = printable(text);
        }
        if let Some(agent) = self.peer_agent.as_bytes().get(..LONGEST_AGENT) {
            self.peer_agent = lossy(agent).into_owned();
        }
        if self.peer_id.len() != 2 {
            self.peer_id = "DC".to_owned();
        }
        self.max_seeding = self.max_seeding.clamp(0, MOST_TASKS);
        if !PORTS.contains(&self.port_from) {
            (self.port_from, self.port_to) = (defaults.port_from, defaults.port_to);
        }
        self.port_to = self.port_to.max(self.port_from);
        if self.stall_minutes <= 0 {
            self.stall_minutes = 30;
        }
        self.no_sharing_hours = self.no_sharing_hours.clamp(1, 168);
        self.likely_dead_days = self.likely_dead_days.clamp(1, 30);
    }
}

impl Proxy {
    /// Without broken profiles, and without references to those that are gone.
    fn normalize(&mut self) {
        let mut seen = HashSet::new();
        self.profiles.retain_mut(|profile| {
            profile.id = printable(&profile.id);
            !profile.id.is_empty()
                && profile.id.len() <= LONGEST_ID
                && seen.insert(profile.id.clone())
        });
        for profile in &mut self.profiles {
            for text in [
                &mut profile.name,
                &mut profile.host,
                &mut profile.user,
                &mut profile.sites,
                &mut profile.no_proxy,
            ] {
                *text = printable(text);
            }
            let socks = profile.kind == "socks5";
            if !socks {
                profile.kind = "http".to_owned();
            }
            if !PORTS.contains(&profile.port) {
                profile.port = if socks { 1080 } else { 8080 };
            }
            if profile.name.is_empty() {
                profile.name.clone_from(&profile.host);
            }
        }
        for id in [
            &mut self.url_default,
            &mut self.bt,
            &mut self.notify_profile,
        ] {
            if !seen.contains(id) {
                id.clear();
            }
        }
    }
}

/// Without control characters: settings end up in configuration files and
/// command lines.
fn printable(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_ascii_control())
        .collect()
}

/// The address of the NAS, also when the one of the Download Center page was
/// pasted.
fn nas_address(url: &str) -> String {
    let url = url.trim_end_matches('/');
    let page = url
        .len()
        .checked_sub(OWN_PATH.len())
        .and_then(|at| url.split_at_checked(at))
        .filter(|(_, path)| path.eq_ignore_ascii_case(OWN_PATH));
    page.map_or(url, |(nas, _)| nas.trim_end_matches('/'))
        .to_owned()
}
