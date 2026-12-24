//! Asks one source, whatever kind it is, and makes what it answers safe to hand
//! on.

use std::sync::Arc;

use dcd_compat::text::lower;
use dcd_compat::url::Url;
use dcd_net::{Caller, Net, Purpose, host_ip, is_public_host};
use dcd_phpbox::Runner;
use dcd_torrent::Torrent;
use tokio::task::spawn_blocking;

use crate::answer::{AnswerError, MAX_ITEMS};
use crate::catalogue::{Catalogues, Copy};
use crate::category::Category;
use crate::code;
use crate::failure::{Failure, Reason, has_secret};
use crate::fetch::{ANSWER, Answer, Ask, Fetcher, Got, Stamp};
use crate::hit::{Hit, read_magnet};
use crate::job::TorrentFile;
use crate::plugin::Kind;
use crate::random::random_hex;
use crate::request::Call;
use crate::source::Source;
use crate::store::Store;

/// What a test searches for when the plugin does not say.
const TEST: &str = "ubuntu";

pub(crate) struct Asker {
    pub fetcher: Fetcher,
    pub runner: Option<Arc<dyn Runner>>,
    pub store: Store,
    pub catalogues: Arc<Catalogues>,
}

/// The `.torrent` that a code in a result stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Link {
    pub url: String,
    pub source: String,
    pub title: String,
}

/// Results, and the links their codes stand for.
pub(crate) type Found = (Vec<Hit>, Vec<(String, Link)>);

impl Asker {
    /// The results of a source for a search, and the codes for their files.
    pub(crate) async fn search(
        &self,
        source: &Arc<Source>,
        keyword: &str,
        category: Option<Category>,
    ) -> Result<Found, Failure> {
        let hits = if source.plugin.program().is_some() {
            self.run(source, keyword, category).await?
        } else {
            match source.plugin.call(keyword, category, &source.values) {
                Ok(None) => Vec::new(),
                Ok(Some(call)) => self.ask(source, &call, keyword, category, true).await?,
                Err(_) => return Err(Failure::with(Reason::NotConnected, "no request")),
            }
        };
        Ok(self.guard(source, hits).await)
    }

    /// Asks a source once and counts its results. A catalogue comes from its
    /// server for this and is not kept.
    pub(crate) async fn test(&self, source: &Arc<Source>) -> Result<usize, Failure> {
        let plugin = &source.plugin;
        if !plugin.is_complete(&source.values) {
            return Err(Failure::new(Reason::NeedsSetup));
        }
        let keyword = match plugin.file().test_query.as_str() {
            "" => TEST,
            keyword => keyword,
        };
        if plugin.program().is_some() {
            return Ok(self.run(source, keyword, None).await?.len());
        }
        let Ok(Some(call)) = plugin.call(keyword, None, &source.values) else {
            return Err(Failure::with(Reason::NotConnected, "no request"));
        };
        let hits = self.ask(source, &call, keyword, None, false).await?;
        Ok(hits.len())
    }

    async fn run(
        &self,
        source: &Arc<Source>,
        keyword: &str,
        category: Option<Category>,
    ) -> Result<Vec<Hit>, Failure> {
        let runner = self.runner.as_deref();
        let found = code::search(runner, &self.store, source, keyword, category).await?;
        let (net, plugin) = (self.fetcher.net().clone(), source.plugin.clone());
        let keyword = keyword.to_owned();
        aside(move || {
            let is_public = |tracker: &str| net.is_public_tracker(tracker);
            let found = found.into_iter().take(MAX_ITEMS).map(code::raw);
            let hits = found.filter_map(|raw| plugin.hit(&raw, None, &is_public));
            plugin.select(&Vec::from_iter(hits), &keyword, category)
        })
        .await
    }

    async fn ask(
        &self,
        source: &Arc<Source>,
        call: &Call,
        keyword: &str,
        category: Option<Category>,
        keep: bool,
    ) -> Result<Vec<Hit>, Failure> {
        let hits = if source.plugin.is_local() && keep {
            self.catalogue(source, call).await?
        } else {
            let got = self.fetch(source, call, None).await?;
            self.read(source, got, keyword).await?.0
        };
        let (plugin, keyword) = (source.plugin.clone(), keyword.to_owned());
        aside(move || plugin.select(hits.iter(), &keyword, category)).await
    }

    async fn catalogue(&self, source: &Arc<Source>, call: &Call) -> Result<Arc<[Hit]>, Failure> {
        let turn = self.catalogues.turn(source.id()).await;
        let copy = turn.copy(&source.plugin, &call.url);
        if let Some(copy) = &copy
            && copy.fresh
        {
            return Ok(copy.hits.clone());
        }
        let known = copy.as_ref().map(|copy| &copy.stamp);
        let got = self.fetch(source, call, known).await?;
        if let (Some(copy), Got::Answer(answer)) = (&copy, &got)
            && answer.status == 304
        {
            turn.confirm();
            return Ok(copy.hits.clone());
        }
        let (hits, stamp) = self.read(source, got, "").await?;
        let copy = Copy {
            hits: hits.clone(),
            stamp,
            fresh: true,
        };
        turn.keep(&source.plugin, &call.url, copy);
        Ok(hits)
    }

    async fn fetch(
        &self,
        source: &Source,
        call: &Call,
        known: Option<&Stamp>,
    ) -> Result<Got, Failure> {
        let accept = match source.plugin.kind() {
            Kind::Json => "application/json",
            _ => "application/rss+xml, application/atom+xml, application/xml;q=0.9, text/xml;q=0.8",
        };
        let ask = Ask {
            url: &call.url,
            headers: &call.headers,
            accept,
            limit: ANSWER,
            known,
            purpose: Purpose::Search,
        };
        self.fetcher.get(ask).await
    }

    /// The results in an answer, and what tells this version of it from others.
    async fn read(
        &self,
        source: &Arc<Source>,
        got: Got,
        keyword: &str,
    ) -> Result<(Arc<[Hit]>, Stamp), Failure> {
        let Got::Answer(answer) = got else {
            let detail = "redirected to a magnet link";
            return Err(Failure::with(Reason::Unreadable, detail));
        };
        let stamp = answer.stamp.clone();
        let (source, net) = (source.clone(), self.fetcher.net().clone());
        let keyword = keyword.to_owned();
        let hits = aside(move || interpret(&source, &net, &answer, &keyword)).await??;
        Ok((hits.into(), stamp))
    }

    /// Takes out of the results what must not get out of here, or not to where it
    /// would go.
    ///
    /// A source gets its key back in its own results, as part of the addresses of
    /// its files. Such an address is not shown; whoever wants the file gets it
    /// through a code. And it is dropped when it leads to another server: a
    /// source could send the key anywhere like that, or into a magnet link.
    /// Addresses at the administrator's own server are not shown either.
    async fn guard(&self, source: &Source, hits: Vec<Hit>) -> Found {
        let secrets = source.secrets();
        let server = source.server().map(|host| same_form(&host));
        let own = source.plugin.program().is_none();
        let own = own.then(|| same_form(&source.plugin.host(&source.values)));
        let leaks = |address: &str| {
            has_secret(address, &secrets)
                && own
                    .as_deref()
                    .is_none_or(|own| host_of(address).as_deref() != Some(own))
        };
        let hidden = |address: &str| {
            has_secret(address, &secrets)
                || server
                    .as_ref()
                    .is_some_and(|server| host_of(address).is_none_or(|host| host == *server))
        };

        let (mut kept, mut links) = (Vec::with_capacity(hits.len()), Vec::new());
        for mut hit in hits {
            if leaks(&hit.torrent) {
                hit.torrent.clear();
            }
            let trackers = hit.trackers.len();
            hit.trackers.retain(|tracker| !leaks(tracker));
            if hit.trackers.len() < trackers && !hit.magnet.is_empty() {
                hit.set_magnet();
            }
            if hidden(&hit.page) {
                hit.page.clear();
            }
            if !hit.torrent.is_empty()
                && let Ok(code) = random_hex(16)
            {
                if !hidden(&hit.torrent) && may_be_public(self.fetcher.net(), &hit.torrent).await {
                    hit.torrent_url.clone_from(&hit.torrent);
                }
                hit.reference.clone_from(&code);
                let link = Link {
                    url: hit.torrent.clone(),
                    source: source.id().to_owned(),
                    title: hit.title.clone(),
                };
                links.push((code, link));
            }
            if !hit.infohash.is_empty() || !hit.torrent.is_empty() {
                kept.push(hit);
            }
        }
        (kept, links)
    }

    /// Fetches the file of a result. It can only be on a public server, or on the
    /// one the administrator has set up for the source.
    pub(crate) async fn torrent(
        &self,
        source: &Source,
        link: &Link,
    ) -> Result<TorrentFile, Failure> {
        let not_torrent = |detail: String| Failure::with(Reason::NotTorrent, detail);
        let got = self.fetcher.get(Ask {
            url: &link.url,
            headers: &[],
            accept: "application/x-bittorrent, */*;q=0.5",
            limit: dcd_torrent::MAX_GIVEN as u64,
            known: None,
            purpose: Purpose::SearchTorrent {
                trusted_host: source.server(),
            },
        });
        let answer = match got.await? {
            Got::Answer(answer) => answer,
            Got::Magnet(magnet) => {
                let net = self.fetcher.net();
                let read = read_magnet(&magnet, &|tracker| net.is_public_tracker(tracker));
                let read = read
                    .map(|(hash, trackers)| dcd_torrent::magnet_uri(&hash, &link.title, &trackers));
                return read
                    .map(TorrentFile::Magnet)
                    .ok_or_else(|| not_torrent("magnet without infohash".to_owned()));
            }
        };
        if !(200..300).contains(&answer.status) {
            return Err(not_torrent(format!("status {}", answer.status)));
        }
        let read = aside(move || {
            let torrent = Torrent::parse(answer.body).ok()?;
            let info_hash = torrent.info_hash().to_owned();
            Some(TorrentFile::File {
                data: torrent.into_data().into(),
                info_hash,
            })
        });
        read.await?
            .ok_or_else(|| not_torrent("not a torrent".to_owned()))
    }
}

fn interpret(
    source: &Source,
    net: &Net,
    answer: &Answer,
    keyword: &str,
) -> Result<Vec<Hit>, Failure> {
    let plugin = &source.plugin;
    let secrets = source.secrets();
    let refused = || Failure::of_status(answer.status, !secrets.is_empty());
    let good = (200..300).contains(&answer.status);
    // A Torznab server can say more about an error, whatever the status, but
    // not about this one
    if !good && (plugin.kind() == Kind::Json || answer.status == 429) {
        return Err(refused());
    }
    let is_public = |tracker: &str| net.is_public_tracker(tracker);
    match plugin.read_answer(&answer.body, &answer.url, &is_public) {
        Err(AnswerError::Torznab { code, text }) => {
            Err(Failure::of_torznab(code, &text, &secrets, keyword))
        }
        _ if !good => Err(refused()),
        Err(AnswerError::Unreadable) => {
            Err(Failure::with(Reason::Unreadable, plugin.kind().name()))
        }
        Ok(hits) => Ok(hits),
    }
}

/// Does what takes a while where it holds nobody up.
async fn aside<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, Failure> {
    let done = spawn_blocking(work).await;
    done.map_err(|_| Failure::with(Reason::Unreadable, "stopped"))
}

fn host_of(address: &str) -> Option<String> {
    Url::parse(address)
        .ok()
        .map(|url| same_form(&url.hostname()))
}

fn same_form(host: &str) -> String {
    lower(host.strip_suffix('.').unwrap_or(host))
}

/// Whether the file at this address could be fetched, as far as that can be said
/// without asking a resolver.
async fn may_be_public(net: &Net, address: &str) -> bool {
    let Ok(url) = Url::parse(address) else {
        return false;
    };
    let host = url.hostname();
    if host_ip(&host).is_some() {
        let purpose = Purpose::SearchTorrent { trusted_host: None };
        return net.target(Caller::System, &purpose, address).await.is_ok();
    }
    matches!(url.port(), "" | "80" | "443")
        && is_public_host(&host)
        && net.check_tracker(address).is_ok()
}
