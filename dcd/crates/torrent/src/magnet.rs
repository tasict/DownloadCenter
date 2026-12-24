//! Magnet links.

use std::borrow::Cow;
use std::fmt;

use dcd_compat::encoding::{base32, hex};
use dcd_compat::text::{lossy, trim};
use dcd_compat::url::{Query, Url};

use crate::name::safe_name;

/// Why a text is no magnet link that can be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MagnetError {
    /// It is no magnet link.
    Link,
    /// It has no info hash, or none that is right.
    InfoHash,
}

impl fmt::Display for MagnetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MagnetError::Link => "magnet: invalid link",
            MagnetError::InfoHash => "magnet: missing info hash",
        })
    }
}

impl std::error::Error for MagnetError {}

/// Whether a text is that many hexadecimal digits in lower case.
pub fn is_hash(text: &str, digits: usize) -> bool {
    text.len() == digits && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// What a magnet link says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Magnet {
    info_hash: String,
    v1: Option<String>,
    v2: Option<String>,
    name: String,
    trackers: Vec<Vec<u8>>,
    web_seeds: Vec<Vec<u8>>,
    peers: Vec<Vec<u8>>,
    only: Vec<u8>,
}

impl Magnet {
    /// Takes a link apart. The info hash can be written in hexadecimal or in
    /// base32; what comes out is hexadecimal and nothing else, whatever the
    /// link says: it names files, folders and tasks.
    pub fn parse(link: impl AsRef<[u8]>) -> Result<Magnet, MagnetError> {
        let url = Url::parse(trim(link.as_ref())).map_err(|_| MagnetError::Link)?;
        if url.scheme != "magnet" {
            return Err(MagnetError::Link);
        }
        let query = url.query();
        let (mut v1, mut v2) = (None, None);
        for topic in query.all("xt") {
            let topic = lossy(topic);
            if let Some(hash) = topic.strip_prefix("urn:btih:") {
                let hash = match hash.len() {
                    40 => Some(hash.to_ascii_lowercase()).filter(|hash| is_hash(hash, 40)),
                    32 => base32(&hash.to_ascii_uppercase()).map(|hash| hex(&hash)),
                    _ => None,
                };
                v1 = hash.or(v1);
            } else if let Some(hash) = topic.strip_prefix("urn:btmh:1220") {
                let hash = Some(hash.to_ascii_lowercase());
                v2 = hash.filter(|hash| is_hash(hash, 64)).or(v2);
            }
        }
        let info_hash = match (&v1, &v2) {
            (Some(v1), _) => v1.clone(),
            (None, Some(v2)) => v2[..40].to_owned(),
            (None, None) => return Err(MagnetError::InfoHash),
        };
        // Base32 with padding in it is shorter than it looks
        if !is_hash(&info_hash, 40) {
            return Err(MagnetError::InfoHash);
        }
        Ok(Magnet {
            info_hash,
            v1,
            v2,
            name: safe_name(query.get("dn").unwrap_or_default()),
            trackers: values(&query, "tr"),
            web_seeds: values(&query, "ws"),
            peers: values(&query, "x.pe"),
            only: query.get("so").unwrap_or_default().to_vec(),
        })
    }

    /// The info hash: 40 hexadecimal digits in lower case. When the link has
    /// only a v2 hash it is the start of that one.
    pub fn info_hash(&self) -> &str {
        &self.info_hash
    }

    /// The v1 hash in the link.
    pub fn v1(&self) -> Option<&str> {
        self.v1.as_deref()
    }

    /// The v2 hash in the link, 64 digits.
    pub fn v2(&self) -> Option<&str> {
        self.v2.as_deref()
    }

    /// The name, usable for a file; empty when the link has none.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The trackers, as they are in the link.
    pub fn trackers(&self) -> impl ExactSizeIterator<Item = Cow<'_, str>> {
        self.trackers.iter().map(|url| lossy(url))
    }

    /// The addresses of web seeds.
    pub fn web_seeds(&self) -> impl ExactSizeIterator<Item = Cow<'_, str>> {
        self.web_seeds.iter().map(|url| lossy(url))
    }

    /// The addresses of peers.
    pub fn peers(&self) -> impl ExactSizeIterator<Item = Cow<'_, str>> {
        self.peers.iter().map(|peer| lossy(peer))
    }

    /// The files to download, such as `0,2-4`; empty for all.
    pub fn only(&self) -> Cow<'_, str> {
        lossy(&self.only)
    }

    /// The link written anew from what was read out of it. Engines get this
    /// one, never the original text: they read some links differently (a
    /// parameter name with an escape in it, `xt.1`, `XT`) and would download
    /// another torrent than the one that was checked.
    pub fn link(&self) -> String {
        let v1 = self.v1.iter().map(|hash| format!("xt=urn:btih:{hash}"));
        let v2 = self.v2.iter().map(|hash| format!("xt=urn:btmh:1220{hash}"));
        let mut query = Query::default();
        if !self.name.is_empty() {
            query.add("dn", self.name.as_str());
        }
        if !self.only.is_empty() {
            query.add("so", self.only.as_slice());
        }
        for (name, values) in [
            ("tr", &self.trackers),
            ("ws", &self.web_seeds),
            ("x.pe", &self.peers),
        ] {
            for value in values {
                query.add(name, value.as_slice());
            }
        }
        let topics: Vec<_> = v1.chain(v2).collect();
        write(&topics.join("&"), &query)
    }
}

/// The values of a parameter, then those of `name.1`, `name.2` and so on:
/// libtorrent reads both.
fn values(query: &Query, name: &str) -> Vec<Vec<u8>> {
    let mut numbered = Vec::new();
    for (key, value) in query.iter() {
        let number = key.strip_prefix(name.as_bytes());
        let Some([b'.', digits @ ..]) = number else {
            continue;
        };
        if !digits.iter().all(u8::is_ascii_digit) {
            continue;
        }
        let number = std::str::from_utf8(digits).ok();
        if let Some(number) = number.and_then(|digits| digits.parse::<i32>().ok()) {
            numbered.push((number, key, value));
        }
    }
    numbered.sort_by_key(|(number, key, _)| (*number, *key));
    let numbered = numbered.iter().map(|(_, _, value)| *value);
    let values = query.all(name).chain(numbered);
    values.map(<[u8]>::to_vec).collect()
}

/// Writes a magnet link for an info hash.
pub fn magnet_uri<T: AsRef<[u8]>>(
    info_hash: &str,
    name: impl AsRef<[u8]>,
    trackers: impl IntoIterator<Item = T>,
) -> String {
    let mut query = Query::default();
    if !name.as_ref().is_empty() {
        query.add("dn", name.as_ref());
    }
    for tracker in trackers {
        query.add("tr", tracker.as_ref());
    }
    write(&format!("xt=urn:btih:{info_hash}"), &query)
}

fn write(topics: &str, query: &Query) -> String {
    let query = query.encode();
    let and = if query.is_empty() { "" } else { "&" };
    format!("magnet:?{topics}{and}{query}")
}
