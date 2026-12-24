//! What the add window says about sources before they are added.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use dcd_compat::url::Url;
use dcd_net::{ProxyKind, host_ip, is_public_host};
use dcd_safefs::Dir;
use dcd_torrent::{Magnet, Torrent, link};
use serde::Serialize;
use tokio::task::spawn_blocking;

use super::{Adder, Who, broken, starts_with};
use crate::coordinator::{Facts, FileWork, Snapshot};
use crate::error::Error;
use crate::files::Files;
use crate::state::Kind;

/// A source somebody asks about.
#[derive(Clone, Debug)]
pub enum Asked {
    Link(String),
    /// The name and the content of a file.
    File(String, Vec<u8>),
}

/// What is known of it, as the API gives it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Checked {
    /// As it was given.
    pub source: String,
    /// `url`, `magnet` or `torrent`.
    pub kind: &'static str,
    /// `new`, `in_list`, `downloaded`, `same_torrent` or `same_content`.
    pub status: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub task_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub task_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The torrent, or that of the task, is private.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hoster: String,
    /// It leads into the local network, or a tracker, web seed or peer of the
    /// magnet link does. Only looked up by [`Adder::mark_internal`].
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub internal: bool,
}

impl Adder {
    /// Looks each of them up in the list, and in the folder it would go to.
    /// `None` for a folder whoever asks may know nothing about.
    pub async fn check(
        &self,
        asked: Vec<Asked>,
        who: &Who,
        folder: Option<&str>,
    ) -> Result<Vec<Checked>, Error> {
        let links = asked.iter().map(|asked| match asked {
            Asked::Link(link) => link::unwrap_link(link),
            Asked::File(..) => String::new(),
        });
        let services = self.0.links.services_of(links.collect()).await?;
        let (snapshot, files) = (self.0.handle.snapshot(), self.0.files.clone());
        let (who, folder) = (who.clone(), folder.map(str::to_owned));
        let looking = spawn_blocking(move || {
            let folder = folder.and_then(|folder| destination(&files, &who, &folder, &snapshot));
            let check = |(asked, service): (Asked, Option<String>)| {
                check(asked, service, &snapshot, &who, folder.as_deref())
            };
            asked.into_iter().zip(services).map(check).collect()
        });
        looking.await.map_err(broken)
    }

    /// Marks the links that lead into the local network, for the page: it asks
    /// the user before an agent may add one of those.
    pub async fn mark_internal(&self, checked: &mut [Checked], who: &Who) {
        let settings = self.0.handle.snapshot().settings.clone();
        let (remote_trackers, remote_peers) = settings.remote_names();
        let proxies = self.0.net.proxies();
        let hosts_of = |checked: &Checked| {
            let link = link::unwrap_link(&checked.source);
            let mut hosts = BTreeSet::new();
            let mut add = |url: &str, is_remote: bool| {
                let host = Url::parse(url).map(|url| url.hostname().to_ascii_lowercase());
                // A name the proxy looks up is nobody else's business, and leads
                // into the network the proxy is in
                hosts.extend(host.ok().filter(|host| {
                    !host.is_empty()
                        && (!is_remote || host_ip(host).is_some() || !is_public_host(host))
                }));
            };
            match checked.kind {
                "url" if link::kind(&link).is_some() => {
                    let profile = proxies.choose("", link.as_bytes(), who.admin);
                    let kind = profile.ok().flatten().map(|profile| profile.kind);
                    add(&link, kind == Some(ProxyKind::Socks5RemoteDns));
                }
                "magnet" => {
                    if let Ok(magnet) = Magnet::parse(&link) {
                        magnet.trackers().for_each(|url| add(&url, remote_trackers));
                        magnet.web_seeds().for_each(|url| add(&url, remote_peers));
                        let peers = magnet.peers();
                        peers.for_each(|peer| add(&format!("peer://{peer}"), remote_peers));
                    }
                }
                _ => {}
            }
            hosts
        };
        let hosts: Vec<_> = checked.iter().map(hosts_of).collect();
        let inside = self
            .0
            .judge
            .inside(hosts.iter().flatten().cloned().collect());
        let inside = inside.await;
        for (checked, hosts) in checked.iter_mut().zip(&hosts) {
            checked.internal = !hosts.is_disjoint(&inside);
        }
    }

    /// The free bytes where a task with these folders is written.
    pub async fn free_space(
        &self,
        who: &Who,
        folder: &str,
        move_to: Option<&str>,
    ) -> Result<Option<i64>, Error> {
        let (snapshot, files) = (self.0.handle.snapshot(), self.0.files.clone());
        let (who, folder) = (who.clone(), folder.to_owned());
        let move_to = move_to.map(str::to_owned);
        let looking = spawn_blocking(move || {
            let usual = destination(&files, &who, "", &snapshot)?;
            let find = |shown: &str| destination(&files, &who, shown, &snapshot);
            let first = find(&folder).unwrap_or(usual);
            let last = match move_to.as_deref() {
                _ if !who.admin => None,
                Some("") => None,
                Some(shown) => find(shown),
                None => Some(PathBuf::from(&snapshot.settings.move_dir))
                    .filter(|folder| !folder.as_os_str().is_empty()),
            };
            files.free_space(&last.unwrap_or(first).to_string_lossy())
        });
        looking.await.map_err(broken)
    }
}

/// The folder that is meant, if it can be found.
fn destination(files: &Files, who: &Who, shown: &str, snapshot: &Snapshot) -> Option<PathBuf> {
    if !who.admin {
        Some(files.download_folder(&who.owner))
    } else if shown.is_empty() {
        Some(PathBuf::from(&snapshot.settings.temp_dir))
    } else {
        files.find_folder(&who.owner, shown)
    }
}

fn check(
    asked: Asked,
    service: Option<String>,
    snapshot: &Snapshot,
    who: &Who,
    folder: Option<&Path>,
) -> Checked {
    let mut checked = Checked {
        status: "new",
        ..Checked::default()
    };
    let (mut hash, mut torrent) = (None, None);
    match asked {
        Asked::File(name, data) if !data.is_empty() => {
            checked.source = name;
            checked.kind = "torrent";
            torrent = Torrent::parse(data).ok();
            if let Some(torrent) = &torrent {
                hash = Some(torrent.info_hash().to_owned());
                torrent.name().clone_into(&mut checked.name);
                checked.private = torrent.is_private();
            }
        }
        Asked::Link(source) | Asked::File(source, _) => {
            let link = link::unwrap_link(&source);
            checked.source = source;
            if starts_with(&link, "magnet:") {
                checked.kind = "magnet";
                if let Ok(magnet) = Magnet::parse(&link) {
                    hash = Some(magnet.info_hash().to_owned());
                    magnet.name().clone_into(&mut checked.name);
                }
            } else {
                checked.kind = "url";
                if link::kind(&link).is_some() {
                    hash = Some(link::url_id(&link));
                    checked.name = link::task_name(&link);
                    checked.hoster = service.unwrap_or_default();
                }
            }
        }
    }
    let may_see = |owner: &str| who.all_tasks || owner == who.owner;
    if let Some(task) = hash.as_deref().and_then(|hash| snapshot.task(hash)) {
        checked.status = "in_list";
        // Whose it is stays hidden
        if may_see(&task.owner) {
            checked.private |= is_private(snapshot, &task.hash);
            task.hash.clone_into(&mut checked.task_id);
            task.name.clone_into(&mut checked.task_name);
            if checked.kind != "url" {
                checked.status = "same_torrent";
            }
        }
        return checked;
    }
    if let Some(torrent) = &torrent {
        let facts = Facts::new(torrent);
        let is_same = |facts_of: &Facts| facts_of.has_content_of(&facts);
        let same = snapshot.tasks().find(|task| {
            task.kind == Kind::Bt
                && may_see(&task.owner)
                && snapshot.facts(&task.hash).is_some_and(is_same)
        });
        if let Some(task) = same {
            checked.status = "same_content";
            task.hash.clone_into(&mut checked.task_id);
            checked.private |= is_private(snapshot, &task.hash);
            return checked;
        }
    }
    if !checked.name.is_empty()
        && let Some(folder) = folder
        && let Ok(there) = Dir::open_real(folder).and_then(|dir| dir.lstat(&checked.name))
    {
        let is_size = |torrent: &Torrent| i64::try_from(there.size) == Ok(torrent.size());
        if there.kind == dcd_safefs::Kind::Dir || torrent.as_ref().is_none_or(is_size) {
            checked.status = "downloaded";
        }
    }
    checked
}

fn is_private(snapshot: &Snapshot, hash: &str) -> bool {
    snapshot.facts(hash).is_some_and(|facts| facts.private)
}
