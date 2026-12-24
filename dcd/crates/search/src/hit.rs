//! A search result: checked, put together from several sources, and written for
//! the caller.

use std::collections::HashMap;

use dcd_compat::encoding::{base32, hex};
use dcd_compat::text::lower;
use dcd_compat::url::{Query, Url};
use dcd_net::join;
use dcd_torrent::{is_hash, magnet_uri};
use serde::Serialize;

use crate::category::Category;
use crate::check::{MAX_URL, is_printable};
use crate::mapping::Raw;
use crate::plugin::Plugin;
use crate::value;

/// The results a search takes from one source.
pub(crate) const MAX_RESULTS: usize = 100;
/// The trackers in a magnet link.
pub(crate) const MAX_TRACKERS: usize = 20;
/// The longest magnet link that is looked at.
const MAX_MAGNET: usize = 16 << 10;

/// A result. All of it was written by a site and has been checked: the title has
/// no control characters, the magnet link is put together here, addresses are
/// http or https.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Hit {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seeders: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leechers: Option<i64>,
    /// It can be downloaded without seeders.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub webseed: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub date: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<Category>,
    pub sources: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub page: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub infohash: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub magnet: String,
    /// The address of the `.torrent`, when the caller may see it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub torrent_url: String,
    /// The code to get the `.torrent` through Download Center.
    #[serde(rename = "ref", skip_serializing_if = "String::is_empty")]
    pub reference: String,

    /// The address of the `.torrent` as the source gave it. It can have a key in
    /// it and is never written.
    #[serde(skip)]
    pub torrent: String,
    #[serde(skip)]
    pub trackers: Vec<String>,
}

fn is_zero(number: &i64) -> bool {
    *number == 0
}

impl Plugin {
    /// Checks an entry of an answer. Without a title, or without anything that
    /// could be downloaded, it is no result.
    pub(crate) fn hit(
        &self,
        raw: &Raw,
        base: Option<&Url>,
        is_public: &dyn Fn(&str) -> bool,
    ) -> Option<Hit> {
        let mut hit = Hit {
            title: value::title(&raw.title),
            infohash: info_hash(&raw.infohash).unwrap_or_default(),
            webseed: self.has_web_seeds(),
            category: raw.category,
            sources: vec![self.id().to_owned()],
            ..Hit::default()
        };
        if hit.title.is_empty() {
            return None;
        }
        let mut magnet = raw.magnet.trim();
        let mut torrent = raw.torrent.trim();
        if is_magnet(torrent) {
            // Torznab servers have the magnet link there when there is no file
            if magnet.is_empty() {
                magnet = torrent;
            }
            torrent = "";
        }
        if let Some((hash, trackers)) = read_magnet(magnet, is_public) {
            if hit.infohash.is_empty() {
                hit.infohash = hash;
            }
            hit.trackers = trackers;
        }
        hit.torrent = address(torrent, base).unwrap_or_default();
        hit.page = address(&raw.page, base).unwrap_or_default();
        if hit.infohash.is_empty() && hit.torrent.is_empty() {
            return None;
        }
        if !hit.infohash.is_empty() && (hit.torrent.is_empty() || !self.prefers_torrents()) {
            hit.set_magnet();
        }
        hit.size = value::number(&raw.size).filter(|size| *size > 0);
        hit.seeders = value::number(&raw.seeders);
        hit.leechers = value::number(&raw.leechers).or_else(|| {
            let (peers, seeders) = (value::number(&raw.peers)?, hit.seeders?);
            Some((peers - seeders).max(0))
        });
        hit.date = value::date(&raw.date);
        Some(hit)
    }

    /// What a search takes from the results of an answer. Those of a source that
    /// has no search are looked through here.
    ///
    /// A source that does not say what a result is was asked because it has the
    /// category; if it has just one, that is it.
    pub(crate) fn select<'a>(
        &self,
        hits: impl IntoIterator<Item = &'a Hit>,
        keyword: &str,
        category: Option<Category>,
    ) -> Vec<Hit> {
        let words: Vec<String> = keyword.split_whitespace().map(lower).collect();
        let categories = self.categories();
        let only = categories.keys().next().filter(|_| categories.len() == 1);
        let unsaid = category
            .filter(|c| categories.contains_key(c.name()))
            .or_else(|| only.and_then(|name| Category::parse(name)))
            .unwrap_or(Category::Other);
        hits.into_iter()
            .filter(|hit| !self.is_local() || has_words(&hit.title, &words))
            .take(MAX_RESULTS)
            .map(|hit| Hit {
                category: hit.category.or(Some(unsaid)),
                ..hit.clone()
            })
            .collect()
    }
}

impl Hit {
    pub(crate) fn set_magnet(&mut self) {
        self.magnet = magnet_uri(&self.infohash, &self.title, &self.trackers);
    }

    /// The memory it takes, about.
    pub(crate) fn bytes(&self) -> usize {
        let texts = [
            &self.title,
            &self.page,
            &self.infohash,
            &self.magnet,
            &self.torrent_url,
            &self.reference,
            &self.torrent,
        ];
        let lists = self.sources.iter().chain(&self.trackers);
        let lists = lists.map(|text| text.capacity() + size_of::<String>());
        let texts = texts.into_iter().map(String::capacity);
        size_of::<Hit>() + texts.chain(lists).sum::<usize>()
    }

    /// Fills the gaps with another result for the same torrent.
    fn join(&mut self, other: &Hit) {
        for source in &other.sources {
            if !self.sources.contains(source) {
                self.sources.push(source.clone());
            }
        }
        self.seeders = self.seeders.max(other.seeders);
        self.leechers = self.leechers.max(other.leechers);
        self.webseed |= other.webseed;
        self.size = self.size.or(other.size);
        if self.date == 0 {
            self.date = other.date;
        }
        if self.page.is_empty() {
            self.page.clone_from(&other.page);
        }
        if matches!(self.category, None | Some(Category::Other)) && other.category.is_some() {
            self.category = other.category;
        }
        if self.torrent.is_empty() {
            self.torrent.clone_from(&other.torrent);
            self.reference.clone_from(&other.reference);
            self.torrent_url.clone_from(&other.torrent_url);
        }
        add_trackers(&mut self.trackers, &other.trackers);
        // One that prefers files can share the result with one that does not
        if self.magnet.is_empty() {
            self.magnet.clone_from(&other.magnet);
        }
    }
}

/// Puts the results of several sources together, in the order they come in.
/// Results for the same torrent become one, with the best counts, the trackers
/// of all, and otherwise what the first of them says.
pub(crate) fn merge<'a>(lists: impl IntoIterator<Item = &'a [Hit]>) -> Vec<Hit> {
    let mut merged: Vec<Hit> = Vec::new();
    let mut joined = Vec::new();
    let mut known: HashMap<&str, usize> = HashMap::new();
    for hit in lists.into_iter().flatten() {
        if let Some(at) = known.get(hit.infohash.as_str()) {
            merged[*at].join(hit);
            joined.push(*at);
            continue;
        }
        if !hit.infohash.is_empty() {
            known.insert(&hit.infohash, merged.len());
        }
        merged.push(hit.clone());
    }
    // Once for each, however many were joined
    joined.sort_unstable();
    joined.dedup();
    for at in joined {
        if !merged[at].magnet.is_empty() {
            merged[at].set_magnet();
        }
    }
    merged
}

pub(crate) fn has_words(title: &str, words: &[String]) -> bool {
    let title = lower(title);
    !words.is_empty() && words.iter().all(|word| title.contains(word))
}

/// An info hash in hexadecimal digits, from those or from base32.
fn info_hash(text: &str) -> Option<String> {
    let text = text.trim();
    let digits = text.to_ascii_lowercase();
    if is_hash(&digits, 40) {
        return Some(digits);
    }
    if text.len() != 32 {
        return None;
    }
    let bytes = base32(&text.to_ascii_uppercase())?;
    (bytes.len() == 20).then(|| hex(&bytes))
}

pub(crate) fn is_magnet(text: &str) -> bool {
    let scheme = text.as_bytes().get(..7);
    scheme.is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"magnet:"))
}

/// The info hash and the trackers of a magnet link; the rest of it is dropped.
pub(crate) fn read_magnet(
    link: &str,
    is_public: &dyn Fn(&str) -> bool,
) -> Option<(String, Vec<String>)> {
    if !is_magnet(link) || link.len() > MAX_MAGNET {
        return None;
    }
    let (_, query) = link.split_once('?')?;
    let query = Query::parse(query.split('#').next()?);
    let text = |value| std::str::from_utf8(value).ok();
    let hash = query
        .all("xt")
        .filter_map(text)
        .filter_map(|topic| topic.strip_prefix("urn:btih:"))
        .find_map(info_hash)?;
    let mut trackers = Vec::new();
    for tracker in query.all("tr").filter_map(text).map(str::trim) {
        if trackers.len() == MAX_TRACKERS {
            break;
        }
        if !trackers.iter().any(|known| known == tracker) && is_public(tracker) {
            trackers.push(tracker.to_owned());
        }
    }
    Some((hash, trackers))
}

/// Adds the trackers that are not there yet, as long as there is room.
fn add_trackers(list: &mut Vec<String>, more: &[String]) {
    for tracker in more {
        if list.len() >= MAX_TRACKERS {
            break;
        }
        if !list.contains(tracker) {
            list.push(tracker.clone());
        }
    }
}

/// An http or https address, a relative one resolved against `base`.
fn address(text: &str, base: Option<&Url>) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_URL || !is_printable(text) || text.contains([' ', '\\'])
    {
        return None;
    }
    let mut url = Url::parse(text).ok()?;
    if url.scheme.is_empty() {
        url = join(base?, text).ok()?;
    }
    let good = matches!(url.scheme.as_str(), "http" | "https")
        && !url.hostname().is_empty()
        && url.opaque.is_empty()
        && url.user.is_none();
    good.then(|| url.to_string())
}
