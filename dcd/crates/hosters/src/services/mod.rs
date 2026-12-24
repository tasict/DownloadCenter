//! What each service is asked, and what its answers mean.

pub(crate) mod all_debrid;
pub(crate) mod drive;
pub(crate) mod one_fichier;
pub(crate) mod rapidgator;
pub(crate) mod real_debrid;

use std::fmt;

use dcd_compat::text::lower;

use crate::error::Failure;
use crate::value::Value;

/// Where a link leads.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub url: String,
    /// The name the service gives, for a file name still to be made of it;
    /// empty when there is none.
    pub name: String,
    /// 0 when it is not known.
    pub size: i64,
    /// `Name: value`. They can hold cookies, and are for this address only.
    pub headers: Vec<String>,
    /// Seconds since 1970; 0 when the address does not end.
    pub expires_at: i64,
    /// The id of the account that was used; empty when none was.
    pub account: String,
    /// A web page instead of a file is an error.
    pub no_pages: bool,
}

impl Found {
    /// Whether the link itself is the download, as if no service knew it.
    pub fn is_plain(&self, link: &str) -> bool {
        self.url == link && self.headers.is_empty()
    }
}

/// Without the address and the headers.
impl fmt::Debug for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Found")
            .field("name", &self.name)
            .field("size", &self.size)
            .field("headers", &self.headers.len())
            .field("expires_at", &self.expires_at)
            .field("account", &self.account)
            .field("no_pages", &self.no_pages)
            .finish_non_exhaustive()
    }
}

/// Whether a message has one of these in it, whatever the letter case.
fn says(message: &str, words: &[&str]) -> bool {
    let message = lower(message);
    words.iter().any(|word| message.contains(word))
}

/// The words of a service, or something to say when it has none.
fn other(service: &'static str, message: &str, instead: impl FnOnce() -> String) -> Failure {
    let text = match message {
        "" => instead(),
        message => message.to_owned(),
    };
    Failure::Said { service, text }
}

/// How the plan is called when the service gives it no name.
fn plan(premium: bool) -> &'static str {
    if premium { "Premium" } else { "Free" }
}

/// The most sites of a service that are kept in memory.
const SITES: usize = 10_000;

/// The names of sites in the lists.
fn sites<'a>(lists: impl IntoIterator<Item = Value<'a>>) -> Vec<String> {
    let names = lists.into_iter().flat_map(Value::items).map(|name| {
        let name = lower(name.text().trim());
        name.strip_prefix("www.").unwrap_or(&name).to_owned()
    });
    names
        .filter(|name| (1..=253).contains(&name.len()))
        .take(SITES)
        .collect()
}
