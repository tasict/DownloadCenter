use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use dcd_compat::url::Url;
use dcd_net::{Caller, ErrorKind, Lookup, Net, OwnAddresses, Purpose, Roots, host_ip};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

/// Names that are looked up at the same time.
const LOOKUPS: usize = 8;
/// How long one name may take, and all of them.
const PATIENCE: Duration = Duration::from_secs(10);
const PATIENCE_FOR_ALL: Duration = Duration::from_secs(30);

/// Says whether a tracker leads into the local network, by the rules that
/// strangers' addresses have to pass elsewhere too: private, shared and
/// reserved ranges, those that lead into another network, and the addresses of
/// this NAS are inside, and one such address makes the whole name be inside.
///
/// It says what a name stands for now. The name can stand for something else
/// when dc-bt connects, so a torrent with trackers of strangers still needs the
/// guard.
#[derive(Clone, Debug)]
pub struct Judge(Net);

impl Judge {
    /// Names are looked up by this NAS itself, whatever the proxies are; nothing
    /// is connected to.
    pub fn new(roots: Roots) -> Judge {
        Judge(Net::new(roots))
    }

    /// One that asks `lookup` for the addresses of names.
    pub fn with(roots: Roots, lookup: Lookup, own: OwnAddresses) -> Judge {
        Judge(Net::with(roots, lookup, own))
    }

    /// For a list from the internet: leaves out what leads inside, and what is no
    /// address or has no name for a host. Names that cannot be resolved now stay.
    pub async fn outside(&self, list: Vec<String>) -> Vec<String> {
        self.keep(list, |_| false).await
    }

    /// For trackers that something other than an administrator's own hand adds
    /// to a torrent which has no guard: leaves out those on this NAS and the
    /// names that lead inside. An address in the LAN that is written out stays,
    /// as programs may reach other machines there. Names that cannot be
    /// resolved now stay too.
    pub async fn for_merging(&self, list: Vec<String>) -> Vec<String> {
        let list = list
            .into_iter()
            .filter(|tracker| self.0.check_tracker(tracker).is_ok())
            .collect();
        self.keep(list, |host| host_ip(host).is_some()).await
    }

    /// Which of these hosts are inside, for somebody who is asked before
    /// anything goes there: a name whose lookup takes too long counts as inside.
    pub async fn inside(&self, hosts: BTreeSet<String>) -> BTreeSet<String> {
        let found = self.look_up(hosts).await.into_iter();
        let inside = found.filter(|(_, inside)| inside.unwrap_or(true));
        inside.map(|(host, _)| host).collect()
    }

    /// Asks for each host that is not `known` to be fine.
    async fn keep(&self, list: Vec<String>, known: impl Fn(&str) -> bool) -> Vec<String> {
        // Of what is no address nobody can say where it leads
        let host = |tracker: &str| Some(Url::parse(tracker).ok()?.hostname().into_owned());
        let hosts = list.iter().filter_map(|tracker| host(tracker));
        let found = self.look_up(hosts.filter(|host| !known(host)).collect());
        let found = found.await;
        let is_outside = |tracker: &String| {
            host(tracker).is_some_and(|host| !matches!(found.get(&host), Some(Some(true))))
        };
        list.into_iter().filter(is_outside).collect()
    }

    /// Whether they are inside; `None` when it took too long to find out.
    async fn look_up(&self, hosts: BTreeSet<String>) -> BTreeMap<String, Option<bool>> {
        let until = Instant::now() + PATIENCE_FOR_ALL;
        let slots = Arc::new(Semaphore::new(LOOKUPS));
        let mut lookups = JoinSet::new();
        for host in &hosts {
            let (judge, slots, host) = (self.clone(), slots.clone(), host.clone());
            lookups.spawn(async move {
                let _slot = slots.acquire().await;
                let until = until.min(Instant::now() + PATIENCE);
                let found = timeout_at(until, judge.is_inside(&host)).await;
                (host, found.ok())
            });
        }
        let mut all: BTreeMap<_, _> = hosts.into_iter().map(|host| (host, None)).collect();
        while let Some(found) = lookups.join_next().await {
            all.extend(found);
        }
        all
    }

    async fn is_inside(&self, host: &str) -> bool {
        // The port of a tracker is any; the rules allow only the web's
        let url = if host.contains(':') {
            format!("http://[{host}]/")
        } else {
            format!("http://{host}/")
        };
        // The purpose with the strict rules
        let look = self.0.target(Caller::System, &Purpose::Plugin, &url).await;
        look.is_err_and(|error| {
            matches!(
                error.kind(),
                ErrorKind::AddressNotAllowed(_) | ErrorKind::BadUrl
            )
        })
    }
}
