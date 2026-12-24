//! Finding the links in a text somebody pasted, or in a web page.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use dcd_compat::text::{lossy, lower, trim};
use dcd_compat::url::{Part, Url, unescape};
use dcd_net::{Caller, ErrorKind, ProxyProblem, Purpose, Request, join};
use dcd_torrent::link::unwrap_link;
use serde::Serialize;
use tokio::task::yield_now;
use tokio::time::timeout;

use super::{Adder, Who, starts_with};
use crate::error::Error;

/// More links than that are not given.
const MOST_LINKS: usize = 2000;
/// So many are looked at in one go.
const BATCH: usize = 256;
const PAGE_SIZE: u64 = 5 << 20;
const PATIENCE: Duration = Duration::from_secs(20);
const REDIRECTS: u32 = 10;
const AGENT: &str = "Mozilla/5.0 (compatible; DownloadCenter/1.0)";

/// What is a download when a page has a link to it.
const FILES: &[&str] = &[
    "7z", "aac", "apk", "appimage", "ass", "avi", "bin", "bz2", "cbr", "cbz", "deb", "dmg", "doc",
    "docx", "epub", "exe", "flac", "flv", "gif", "gz", "img", "iso", "jpeg", "jpg", "m4a", "m4v",
    "mkv", "mobi", "mov", "mp3", "mp4", "msi", "ogg", "opus", "pdf", "pkg", "png", "ppt", "pptx",
    "qpkg", "rar", "rpm", "srt", "tar", "tar.gz", "tgz", "torrent", "ts", "wav", "webm", "webp",
    "wmv", "xls", "xlsx", "xz", "zip", "zst",
];
const PAGES: &[&str] = &["html", "htm", "php", "asp", "aspx"];

/// A link, as the API gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FoundLink {
    pub url: String,
    /// `url`, `magnet`, `torrent` or `page`.
    pub kind: &'static str,
    pub name: String,
    pub ext: String,
    /// The file hoster it belongs to.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hoster: String,
}

/// Why a page was not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageError {
    NoWebPage,
    Proxy(ProxyProblem),
    /// It answered with an error.
    Status(String),
    Unreadable(ErrorKind),
    Other(Error),
}

impl PageError {
    pub fn status(&self) -> u16 {
        match self {
            PageError::NoWebPage => 400,
            PageError::Proxy(problem) => Error::Proxy(*problem).status(),
            PageError::Status(_) | PageError::Unreadable(_) => 502,
            PageError::Other(error) => error.status(),
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            PageError::NoWebPage => "url_not_supported",
            PageError::Proxy(problem) => Error::Proxy(*problem).code(),
            PageError::Status(_) | PageError::Unreadable(_) => "fetch_failed",
            PageError::Other(error) => error.code(),
        }
    }
}

impl fmt::Display for PageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PageError::NoWebPage => f.write_str("Only http/https web pages can be read"),
            PageError::Proxy(problem) => problem.fmt(f),
            PageError::Status(status) => write!(f, "The web page responded with {status}"),
            PageError::Unreadable(why) => write!(f, "Cannot read this web page: {why}"),
            PageError::Other(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for PageError {}

impl Adder {
    /// All links in a text.
    pub async fn links_in_text(&self, text: &str) -> Result<Vec<FoundLink>, Error> {
        let mut found = Links::default();
        self.collect(in_text(text), false, &mut found).await?;
        Ok(found.links)
    }

    /// The links to files in a web page, and the address it has in the end.
    pub async fn links_in_page(
        &self,
        url: &str,
        who: &Who,
    ) -> Result<(Vec<FoundLink>, String), PageError> {
        let admin = who.admin;
        let caller = if who.by_program {
            Caller::Program { admin }
        } else {
            Caller::Session { admin }
        };
        let request = Request::get(trim(url.as_bytes()), caller, Purpose::Page);
        let request = request.map_err(|_| PageError::NoWebPage)?;
        let request = request.header("User-Agent", AGENT).map_err(unreadable)?;
        let request = request.timeout(PATIENCE).limit(PAGE_SIZE);
        let _slot = self.0.pages.acquire().await;
        let reading = async {
            let (answer, page) = self.follow(request, REDIRECTS).await?;
            if answer.status.as_u16() >= 400 {
                return Ok(Err(PageError::Status(answer.status.to_string())));
            }
            Ok(Ok((page, answer.beginning().await?)))
        };
        let (page, body) = match timeout(PATIENCE, reading).await {
            Ok(read) => read.map_err(unreadable)??,
            Err(_) => return Err(PageError::Unreadable(ErrorKind::TimedOut)),
        };
        let mut found = Links::default();
        let links = in_attributes(&body).filter_map(|value| resolve(&page, value));
        self.collect(links, true, &mut found)
            .await
            .map_err(PageError::Other)?;
        let text = lossy(&body);
        self.collect(in_text(&text), true, &mut found)
            .await
            .map_err(PageError::Other)?;
        Ok((found.links, lossy(&page.to_bytes()).into_owned()))
    }

    /// Adds what is new. It never works long without letting others work.
    async fn collect(
        &self,
        links: impl Iterator<Item = String> + Send,
        only_files: bool,
        found: &mut Links,
    ) -> Result<(), Error> {
        let mut links = links
            .map(|link| clean(&link))
            .filter(|link| !link.is_empty());
        while found.links.len() < MOST_LINKS {
            let batch = Vec::from_iter(links.by_ref().take(BATCH));
            if batch.is_empty() {
                break;
            }
            let looked: Vec<_> = batch.iter().map(|link| classify(link)).collect();
            let urls = looked.iter().map(|link| link.url.clone()).collect();
            let services = self.0.links.services_of(urls).await?;
            for ((link, mut looked), service) in batch.into_iter().zip(looked).zip(services) {
                if let Some(service) = service.filter(|_| looked.kind != "magnet") {
                    looked.hoster = service;
                    looked.kind = "url";
                }
                let is_wanted = match looked.kind {
                    "page" => false,
                    "url" => !looked.hoster.is_empty() || FILES.contains(&&*looked.ext),
                    _ => true,
                };
                if (is_wanted || !only_files)
                    && found.links.len() < MOST_LINKS
                    && found.seen.insert(link)
                {
                    found.links.push(looked);
                }
            }
            yield_now().await;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Links {
    links: Vec<FoundLink>,
    /// As they were written.
    seen: HashSet<String>,
}

fn unreadable(error: dcd_net::Error) -> PageError {
    match error.kind() {
        ErrorKind::Proxy(problem) => PageError::Proxy(*problem),
        kind => PageError::Unreadable(kind.clone()),
    }
}

/// Without what belongs to the sentence around it.
fn clean(link: &str) -> String {
    let link = html(link.trim().as_bytes());
    let is_mark = |c: char| ".,;:!?)]}>'\"、。，".contains(c);
    lossy(&link).trim_end_matches(is_mark).to_owned()
}

fn classify(link: &str) -> FoundLink {
    let url = unwrap_link(link);
    let mut found = FoundLink {
        url: String::new(),
        kind: "url",
        name: String::new(),
        ext: String::new(),
        hoster: String::new(),
    };
    let parsed = Url::parse(&url);
    if starts_with(&url, "magnet:") {
        found.kind = "magnet";
        if let Ok(parsed) = parsed {
            let query = parsed.query();
            found.name = lossy(query.get("dn").unwrap_or_default()).into_owned();
        }
    } else if let Ok(parsed) = parsed {
        let path = parsed.path();
        let end = path.iter().rposition(|c| *c != b'/').map_or(0, |at| at + 1);
        let base = path[..end]
            .rsplit(|c| *c == b'/')
            .next()
            .unwrap_or_default();
        // Some sites escape twice
        let base = unescape(base, Part::Segment).unwrap_or_else(|_| base.to_vec());
        let base = lossy(&base);
        found.name = match &*base {
            "" | "." | "/" => lossy(&parsed.host).into_owned(),
            base => base.to_owned(),
        };
        let small = lower(&base);
        let last = small.rsplit('/').next().unwrap_or_default();
        found.ext = if last.ends_with(".tar.gz") {
            "tar.gz".to_owned()
        } else {
            last.rsplit_once('.').map_or("", |(_, ext)| ext).to_owned()
        };
        let is_folder = path.is_empty() || path.ends_with(b"/");
        found.kind = match &*found.ext {
            "torrent" => "torrent",
            ext if is_folder || PAGES.contains(&ext) => "page",
            _ => "url",
        };
    }
    FoundLink { url, ..found }
}

/// A link of the page, from what its attribute says.
fn resolve(page: &Url, value: &[u8]) -> Option<String> {
    let value = html(value);
    let text = lossy(&value);
    let inside = unwrap_link(&text);
    if starts_with(&inside, "magnet:") {
        return Some(inside);
    }
    // What is no UTF-8 is still a link
    let is_wrapped = inside != text.trim();
    let mut url = if is_wrapped {
        join(page, inside).ok()?
    } else {
        join(page, trim(&value)).ok()?
    };
    if !matches!(url.scheme.as_str(), "http" | "https" | "ftp") {
        return None;
    }
    url.clear_fragment();
    Some(lossy(&url.to_bytes()).into_owned())
}

/// What the attributes say that lead somewhere, still with entities in it.
fn in_attributes(page: &[u8]) -> impl Iterator<Item = &[u8]> {
    const NAMES: &[&str] = &["href", "src", "data-url", "data-href"];
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < page.len() {
            let start = at;
            at += 1;
            if !begins_word(page, start) {
                continue;
            }
            let rest = &page[start..];
            let name = NAMES.iter().find(|name| starts_with(rest, name));
            let Some(rest) = name.map(|name| skip_space(&rest[name.len()..])) else {
                continue;
            };
            let Some(rest) = rest.strip_prefix(b"=").map(skip_space) else {
                continue;
            };
            let Some((b'"' | b'\'', rest)) = rest.split_first() else {
                continue;
            };
            let Some(length) = rest.iter().position(|c| matches!(c, b'"' | b'\'')) else {
                // Nothing after it ends either
                at = page.len();
                break;
            };
            if length > 0 {
                at = page.len() - rest.len() + length + 1;
                return Some(&rest[..length]);
            }
        }
        None
    })
}

/// The addresses in a text.
fn in_text(text: &str) -> impl Iterator<Item = String> {
    const SCHEMES: &[&str] = &[
        "http://",
        "https://",
        "ftp://",
        "ftps://",
        "sftp://",
        "sftps://",
        "scp://",
        "thunder://",
        "flashget://",
        "qqdl://",
    ];
    const MAGNET: &str = "magnet:?";
    let ends = |c: char| {
        matches!(
            c,
            '\t' | '\n' | '\x0c' | '\r' | ' ' | '<' | '>' | '"' | '\''
        )
    };
    // The punctuation of Chinese and Japanese
    let ends_url = move |c: char| {
        ends(c) || matches!(c, '`' | '\u{3000}'..='\u{303f}' | '\u{ff00}'..='\u{ffef}')
    };
    let bytes = text.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < bytes.len() {
            let start = at;
            at += 1;
            let rest = &bytes[start..];
            let scheme = SCHEMES.iter().find(|scheme| starts_with(rest, scheme));
            let scheme = scheme.filter(|_| begins_word(bytes, start));
            let (head, length) = if let Some(scheme) = scheme {
                (scheme.len(), text[start + scheme.len()..].find(ends_url))
            } else if starts_with(rest, MAGNET) {
                (MAGNET.len(), text[start + MAGNET.len()..].find(ends))
            } else {
                continue;
            };
            let end = length.map_or(text.len(), |length| start + head + length);
            if end > start + head {
                at = end;
                return Some(text[start..end].to_owned());
            }
        }
        None
    })
}

fn begins_word(text: &[u8], at: usize) -> bool {
    let is_word = |c: &u8| c.is_ascii_alphanumeric() || *c == b'_';
    is_word(&text[at])
        && !at
            .checked_sub(1)
            .is_some_and(|before| is_word(&text[before]))
}

fn skip_space(text: &[u8]) -> &[u8] {
    let is_space = |c: &u8| matches!(c, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ');
    let start = text.iter().position(|c| !is_space(c));
    &text[start.unwrap_or(text.len())..]
}

/// The letters of Latin-1 and the signs before them, from U+00A0 on.
const LATIN: &str = "nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not shy reg \
    macr deg plusmn sup2 sup3 acute micro para middot cedil sup1 ordm raquo frac14 frac12 frac34 \
    iquest Agrave Aacute Acirc Atilde Auml Aring AElig Ccedil Egrave Eacute Ecirc Euml Igrave \
    Iacute Icirc Iuml ETH Ntilde Ograve Oacute Ocirc Otilde Ouml times Oslash Ugrave Uacute Ucirc \
    Uuml Yacute THORN szlig agrave aacute acirc atilde auml aring aelig ccedil egrave eacute ecirc \
    euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde ouml divide oslash ugrave \
    uacute ucirc uuml yacute thorn yuml";

/// Resolves the entities of HTML: numbers, those of its own syntax and the
/// letters of Latin-1. A name counts only with its semicolon: `&copy=1` is a
/// parameter.
fn html(text: &[u8]) -> Cow<'_, [u8]> {
    if !text.contains(&b'&') {
        return Cow::Borrowed(text);
    }
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.iter().position(|c| *c == b'&') {
        out.extend_from_slice(&rest[..at]);
        rest = &rest[at..];
        let (sign, length) = entity(rest).unwrap_or(('&', 1));
        out.extend_from_slice(sign.encode_utf8(&mut [0; 4]).as_bytes());
        rest = &rest[length..];
    }
    out.extend_from_slice(rest);
    Cow::Owned(out)
}

/// The sign an entity at the start of this text stands for, and its length.
fn entity(text: &[u8]) -> Option<(char, usize)> {
    let name = &text[1..];
    if let Some(number) = name.strip_prefix(b"#") {
        let hex = number.strip_prefix(b"x").or(number.strip_prefix(b"X"));
        let (digits, radix) = hex.map_or((number, 10), |digits| (digits, 16));
        let is_digit = |c: &&u8| char::from(**c).is_digit(radix);
        let length = digits.iter().take_while(is_digit).count();
        if length == 0 {
            return None;
        }
        let code = std::str::from_utf8(&digits[..length]).ok();
        let code = code.and_then(|code| u32::from_str_radix(code, radix).ok());
        let sign = code.filter(|code| *code != 0).and_then(char::from_u32);
        let end = text.len() - digits.len() + length;
        let has_end = text.get(end) == Some(&b';');
        return Some((sign.unwrap_or('\u{fffd}'), end + usize::from(has_end)));
    }
    let length = name.iter().take(8).position(|c| *c == b';')?;
    let sign = match &name[..length] {
        b"amp" | b"AMP" => '&',
        b"lt" | b"LT" => '<',
        b"gt" | b"GT" => '>',
        b"quot" | b"QUOT" => '"',
        b"apos" => '\'',
        name => {
            let at = LATIN
                .split_whitespace()
                .position(|n| n.as_bytes() == name)?;
            char::from(0xa0 + at as u8)
        }
    };
    Some((sign, length + 2))
}
