//! `cookies.txt` as browser extensions and curl write it.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use dcd_compat::text::lower;
use dcd_compat::url::Url;
use serde_json::{Map, Value, json};

use crate::error::Failure;
use crate::link::{is_under, site_host};
use crate::value::whole;

pub(crate) struct Cookie<'a> {
    pub domain: String,
    pub subdomains: bool,
    pub path: &'a str,
    /// Only over https.
    pub secure: bool,
    /// 0 when it ends with the browser.
    pub expires: i64,
    pub name: &'a str,
    pub value: String,
}

/// The cookies in the text, one after the other: nothing of it is kept.
pub(crate) fn cookies(text: &str) -> impl Iterator<Item = Cookie<'_>> {
    text.split('\n').filter_map(cookie)
}

fn cookie(line: &str) -> Option<Cookie<'_>> {
    let line = line.trim_end_matches('\r');
    let line = match line.strip_prefix("#HttpOnly_") {
        Some(line) => line,
        None if line.starts_with('#') => return None,
        None => line,
    };
    let mut fields = [""; 7];
    let mut count = 0;
    for (place, field) in fields.iter_mut().zip(line.split('\t')) {
        *place = field;
        count += 1;
    }
    let value = if count == 7 {
        fields[6].trim().to_owned()
    } else {
        // Some write several spaces instead
        let mut words = line.split_whitespace();
        for place in &mut fields[..6] {
            *place = words.next()?;
        }
        let rest: Vec<&str> = words.collect();
        (!rest.is_empty()).then(|| rest.join(" "))?
    };
    let [domain, subdomains, path, secure, expires, name, _] = fields;
    let domain = lower(domain.trim());
    let bare = domain.strip_prefix('.').unwrap_or(&domain);
    let yes = |field: &str| field.eq_ignore_ascii_case("true");
    (!bare.is_empty() && !name.is_empty()).then(|| Cookie {
        subdomains: yes(subdomains) || domain.starts_with('.'),
        domain: bare.to_owned(),
        path: if path.is_empty() { "/" } else { path },
        secure: yes(secure),
        expires: whole(expires),
        name,
        value,
    })
}

impl Cookie<'_> {
    pub fn is_live(&self, now: i64) -> bool {
        self.expires <= 0 || self.expires >= now
    }

    pub fn is_for(&self, host: &str) -> bool {
        host == self.domain
            || host.strip_prefix("www.") == Some(&self.domain)
            || self.subdomains && is_under(host, &self.domain)
    }
}

/// The `Cookie` header for an address, empty when no cookie is for it.
pub(crate) fn header(text: &str, link: &str, now: i64) -> String {
    let Ok(url) = Url::parse(link) else {
        return String::new();
    };
    let host = lower(&url.hostname());
    let path = escaped_path(&url);
    let https = url.scheme == "https";
    let mut fitting: Vec<Cookie<'_>> = cookies(text)
        .filter(|c| c.is_live(now) && c.is_for(&host) && (https || !c.secure))
        .filter(|c| path.starts_with(c.path))
        // It would be a line of its own in the request
        .filter(|c| !c.name.contains(char::is_control) && !c.value.contains(char::is_control))
        .collect();
    // Those for a longer path first, as browsers do; the first of a name counts
    fitting.sort_by_key(|c| Reverse(c.path.len()));
    let mut seen = BTreeSet::new();
    fitting.retain(|c| seen.insert(c.name));
    let parts: Vec<String> = fitting
        .iter()
        .map(|c| format!("{}={}", c.name, c.value))
        .collect();
    parts.join("; ")
}

/// The path as it is sent.
fn escaped_path(url: &Url) -> String {
    let mut bare = url.clone();
    bare.user = None;
    bare.raw_query.clear();
    bare.clear_fragment();
    let text = String::from_utf8_lossy(&bare.to_bytes()).into_owned();
    let after_host = text.split_once("://").map_or("", |(_, rest)| rest);
    let path = after_host.find('/').map_or("/", |at| &after_host[at..]);
    path.trim_end_matches('?').to_owned()
}

/// Whether an account that names this site, or none, is for a host. The site
/// can be given as an address.
pub(crate) fn site_allows(site: &str, host: &str) -> bool {
    let site = site_host(site);
    site.is_empty() || is_under(host, site.strip_prefix("www.").unwrap_or(&site))
}

/// Whether one of the cookies is for a host.
pub(crate) fn covers(text: &str, host: &str, now: i64) -> bool {
    cookies(text).any(|c| c.is_live(now) && c.is_for(host))
}

/// What there is to say about the cookies of an account.
pub(crate) fn verify(text: &str, now: i64) -> Result<Map<String, Value>, Failure> {
    if cookies(text).next().is_none() {
        return Err(Failure::BadCookies);
    }
    let live = || cookies(text).filter(|c| c.is_live(now));
    let count = live().count();
    let domains: BTreeSet<String> = live().map(|c| c.domain).collect();
    // They are of use until the last one ends
    let expires = live().map(|c| c.expires).max().unwrap_or_default().max(0);
    let mut info = crate::info("Cookie", count > 0, expires, -1);
    info.insert("cookies".into(), count.into());
    // 1.x wrote no empty list
    let domains = (!domains.is_empty()).then_some(domains);
    info.insert("domains".into(), json!(domains));
    if count == 0 {
        info.insert(
            "error".into(),
            "All cookies have expired. Export them again".into(),
        );
    }
    Ok(info)
}
