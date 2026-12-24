//! Google Drive: files that anyone with the link may have, or that the cookies
//! of an account lead to. Only one address is ever asked: the id comes from the
//! link, the host never does.

use dcd_compat::text::{lossy, lower};
use dcd_compat::url::{Query, Url};
use dcd_net::{ErrorKind, Request, Response};
use http::StatusCode;
use http::header::{CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, HeaderName};

use super::Found;
use crate::ask::Ask;
use crate::disposition::file_name;
use crate::error::Failure;
use crate::link::{DriveLink, is_under};

/// Where Google hands out the files.
pub(crate) const DOWNLOAD: &str = "https://drive.usercontent.google.com/download";
const SIGN_IN: &str = "accounts.google.com";
/// The most of a web page that is read.
const PAGE: u64 = 256 << 10;
const REDIRECTS: u32 = 4;
/// An address in a page is not longer than this.
const ADDRESS: usize = 4096;

/// What asking for the first byte gave.
enum Probe {
    File(Found),
    /// The page that warns of a file that was not scanned for viruses, and
    /// where its button leads.
    Warning(String),
}

/// `cookie` is the value of the header for [`DOWNLOAD`], empty for none. Whether
/// it was used shows in the headers of what was found.
pub(crate) async fn resolve(
    ask: &Ask<'_>,
    link: &DriveLink,
    cookie: &str,
) -> Result<Found, Failure> {
    if link.folder {
        return Err(Failure::DriveFolder);
    }
    let mut query = Query::default();
    for (name, value) in [
        ("id", &link.id[..]),
        ("export", "download"),
        ("confirm", "t"),
    ] {
        query.add(name, value);
    }
    if !link.key.is_empty() {
        query.add("resourcekey", &link.key[..]);
    }
    let address = format!("{}?{}", ask.bases.drive, query.encode());
    let next = match probe(ask, address, cookie).await? {
        Probe::File(found) => return Ok(found),
        Probe::Warning(next) => next,
    };
    // The form is sent as it is, once
    match probe(ask, next, cookie).await? {
        Probe::File(found) => Ok(found),
        Probe::Warning(_) => Err(Failure::DrivePage),
    }
}

/// The scheme, the host and the port.
fn server(url: &Url) -> (String, String, String) {
    let port = match (url.port(), url.scheme.as_str()) {
        ("", "https") => "443",
        ("", _) => "80",
        (port, _) => port,
    };
    (url.scheme.clone(), lower(&url.hostname()), port.to_owned())
}

fn same_server(one: &Url, other: &str) -> bool {
    Url::parse(other).is_ok_and(|other| server(one) == server(&other))
}

/// Google's own hosts, over https.
fn is_google(url: &Url, base: &str) -> bool {
    url.scheme == "https" && is_under(&lower(&url.hostname()), "google.com")
        || same_server(url, base)
}

/// Whether the cookies for the address of the downloads may go to another one.
pub(crate) fn goes_with(address: &str, base: &str) -> bool {
    Url::parse(address).is_ok_and(|url| same_server(&url, base))
}

async fn probe(ask: &Ask<'_>, address: String, cookie: &str) -> Result<Probe, Failure> {
    const RANGE: &str = "bytes=0-0";
    let mut request = ask
        .get(&address)?
        .header("Range", RANGE)?
        // For telling Google's pages apart
        .header("Accept-Language", "en")?
        .limit(PAGE);
    // The form of a page can lead to another host of Google
    let with_cookie = !cookie.is_empty() && goes_with(&address, &ask.bases.drive);
    if with_cookie {
        request = request.header("Cookie", cookie)?;
    }
    let next = |next: Result<Request, dcd_net::Error>| {
        let next = next.map_err(|e| match e.kind() {
            ErrorKind::TooManyRedirects | ErrorKind::BadUrl => Failure::DrivePage,
            _ => Failure::from(e),
        })?;
        if lower(&next.url().hostname()) == SIGN_IN {
            return Err(Failure::DrivePrivate);
        }
        if !is_google(next.url(), &ask.bases.drive) {
            return Err(Failure::DrivePage);
        }
        Ok(next.header("Range", RANGE)?)
    };
    let answer = ask.send(request, REDIRECTS, next).await?;
    let mut found = match read(answer, &ask.bases.drive).await? {
        Probe::File(found) => found,
        warning => return Ok(warning),
    };
    found.url = address;
    if with_cookie {
        found.headers = vec![format!("Cookie: {cookie}")];
    }
    Ok(Probe::File(found))
}

fn header(answer: &Response, name: HeaderName) -> String {
    let value = answer.headers.get(name).map(|v| lossy(v.as_bytes()));
    value.unwrap_or_default().into_owned()
}

async fn read(answer: Response, base: &str) -> Result<Probe, Failure> {
    let status = answer.status;
    let kind = header(&answer, CONTENT_TYPE);
    let kind = lower(kind.split(';').next().unwrap_or_default().trim());
    let is_page = matches!(kind.as_str(), "text/html" | "application/xhtml+xml");
    let mut found = Found {
        name: file_name(&header(&answer, CONTENT_DISPOSITION)),
        size: match status {
            StatusCode::PARTIAL_CONTENT => {
                let range = header(&answer, CONTENT_RANGE);
                let total = range.split_once('/').map(|(_, total)| total.trim().parse());
                total.and_then(Result::ok).unwrap_or_default()
            }
            _ => answer.length.and_then(|n| n.try_into().ok()).unwrap_or(0),
        },
        no_pages: true,
        ..Found::default()
    };
    found.size = found.size.max(0);
    let page = match is_page {
        true => lossy(&answer.beginning().await?).into_owned(),
        false => String::new(),
    };
    let text = lower(&page);
    if [
        "quota exceeded",
        "too many users have viewed or downloaded this file",
    ]
    .iter()
    .any(|words| text.contains(words))
    {
        return Err(Failure::DriveBusy);
    }
    match status.as_u16() {
        401 | 403 => Err(Failure::DrivePrivate),
        404 | 410 => Err(Failure::Missing),
        429 => Err(Failure::DriveBusy),
        500.. => Err(Failure::TryLater),
        200 | 206 if is_page => form(&page, base)
            .map(Probe::Warning)
            .ok_or(Failure::DrivePage),
        200 | 206 => Ok(Probe::File(found)),
        _ => Err(Failure::DrivePage),
    }
}

/// Where the download form of a page leads, when that is at Google. Reads the
/// page once from its beginning to its end.
pub(crate) fn form(page: &str, base: &str) -> Option<String> {
    let mut tags = tags(page);
    let is_it = |tag: &Tag<'_>| {
        let id = tag.get("id").unwrap_or_default();
        tag.name == "form" && id.eq_ignore_ascii_case("download-form")
    };
    let action = tags.find(is_it)?.get("action")?;
    let mut query = Vec::new();
    let mut closed = false;
    for tag in tags {
        match tag.name.as_str() {
            "/form" => {
                closed = true;
                break;
            }
            "input"
                if tag
                    .get("type")
                    .is_some_and(|t| t.eq_ignore_ascii_case("hidden")) =>
            {
                let name = tag.get("name").unwrap_or_default();
                if !name.is_empty() {
                    // The last of a name counts
                    query.retain(|(known, _)| *known != name);
                    query.push((name, tag.get("value").unwrap_or_default()));
                }
            }
            _ => {}
        }
        // No form has so many
        if query.len() > 50 {
            return None;
        }
    }
    let mut url = Url::parse(&action).ok()?;
    let has_id = query
        .iter()
        .any(|(name, value)| name == "id" && !value.is_empty());
    if !closed || !has_id || !is_google(&url, base) || lower(&url.hostname()) == SIGN_IN {
        return None;
    }
    let mut all = Query::default();
    for (name, value) in query {
        all.add(name, value);
    }
    url.raw_query = all.encode().into_bytes();
    url.user = None;
    url.clear_fragment();
    let url = String::from_utf8(url.to_bytes()).ok()?;
    (url.len() <= ADDRESS).then_some(url)
}

/// A tag of a page: the name in lower case, with the slash of a closing one,
/// and what stands behind it.
struct Tag<'a> {
    name: String,
    rest: &'a str,
}

fn tags(page: &str) -> impl Iterator<Item = Tag<'_>> {
    page.split('<').skip(1).filter_map(|part| {
        let part = &part[..part.find('>')?];
        let end = part.find(|c: char| c.is_whitespace());
        let (name, rest) = part.split_at(end.unwrap_or(part.len()));
        Some(Tag {
            name: name.to_ascii_lowercase(),
            rest,
        })
    })
}

impl Tag<'_> {
    /// The value of an attribute; the first of a name counts.
    fn get(&self, wanted: &str) -> Option<String> {
        let mut rest = self.rest;
        loop {
            rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
            if rest.is_empty() {
                return None;
            }
            let end = rest.find(|c: char| c.is_whitespace() || c == '=');
            let (name, after) = rest.split_at(end.unwrap_or(rest.len()));
            let Some(value) = after.trim_start().strip_prefix('=') else {
                rest = after;
                continue;
            };
            let value = value.trim_start();
            let (value, after) = match value.chars().next() {
                Some(quote @ ('"' | '\'')) => {
                    value[1..].split_once(quote).unwrap_or((&value[1..], ""))
                }
                _ => {
                    let end = value.find(char::is_whitespace);
                    value.split_at(end.unwrap_or(value.len()))
                }
            };
            if name.eq_ignore_ascii_case(wanted) {
                return Some(plain(value));
            }
            rest = after;
        }
    }
}

/// Resolves the few entities an address or a number can have.
fn plain(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut parts = value.split('&');
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        let resolved = part.split_once(';').and_then(|(name, rest)| {
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let number = match number.strip_prefix(['x', 'X']) {
                        Some(digits) => u32::from_str_radix(digits, 16),
                        None => number.parse(),
                    };
                    char::from_u32(number.ok()?)?
                }
            };
            Some((c, rest))
        });
        match resolved {
            Some((c, rest)) => {
                out.push(c);
                out.push_str(rest);
            }
            None => {
                out.push('&');
                out.push_str(part);
            }
        }
    }
    out
}
