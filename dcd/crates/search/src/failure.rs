//! Why a source gave nothing. These are the only texts a failure is told with,
//! to callers and in the log: nothing of a request or an answer is in them,
//! except what a Torznab server says, without anything secret and not in the
//! log.

use std::fmt;

use dcd_compat::text::lower;
use dcd_compat::url::{Part, escape};
use dcd_phpbox::Unavailable;

use crate::value;

/// The characters of a Torznab server's own words.
const MAX_REPORT: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    TimedOut,
    NotConnected,
    KeyRefused,
    Unreadable,
    NotAllowed,
    Busy,
    TooLarge,
    Status(u16),
    /// The words of a Torznab server.
    Reported(String),
    NeedsSetup,
    NoProxy,
    NotTorrent,
    PluginFailed,
    PluginTimedOut,
    CannotRun(Unavailable),
}

impl Reason {
    /// The sentence, with `{0}` for what is filled in.
    fn text(&self) -> &'static str {
        match self {
            Reason::TimedOut => "Timed out",
            Reason::NotConnected => "Could not connect",
            Reason::KeyRefused => "The server refused the API key",
            Reason::Unreadable => "Could not read the answer",
            Reason::NotAllowed => {
                "This address is not allowed: a search source cannot be on this NAS or a local address"
            }
            Reason::Busy => "The source is busy, try again later",
            Reason::TooLarge => "The answer is too large",
            Reason::Status(_) => "The source answered with HTTP {0}",
            Reason::Reported(_) => "The source reported an error: {0}",
            Reason::NeedsSetup => "Fill in the settings of this source first",
            Reason::NoProxy => "A proxy is required for this address, and none can be used",
            Reason::NotTorrent => "This source did not give a valid .torrent file",
            Reason::PluginFailed => "The plugin failed",
            Reason::PluginTimedOut => "The plugin did not finish in time",
            Reason::CannotRun(_) => "This NAS cannot run this plugin: {0}",
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (before, after) = self.text().split_once("{0}").unwrap_or((self.text(), ""));
        f.write_str(before)?;
        match self {
            Reason::Status(status) => write!(f, "{status}")?,
            Reason::Reported(words) => f.write_str(words)?,
            Reason::CannotRun(why) => write!(f, "{why}")?,
            _ => {}
        }
        f.write_str(after)
    }
}

/// A reason, and what the log can say about it in our own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub reason: Reason,
    detail: String,
}

impl Failure {
    pub(crate) fn new(reason: Reason) -> Failure {
        Failure::with(reason, "")
    }

    pub(crate) fn with(reason: Reason, detail: impl Into<String>) -> Failure {
        Failure {
            reason,
            detail: detail.into(),
        }
    }

    /// An answer that is no success. Somebody without a key cannot have a wrong
    /// one.
    pub(crate) fn of_status(status: u16, has_key: bool) -> Failure {
        match status {
            429 | 503 => Failure::with(Reason::Busy, status.to_string()),
            401 | 403 if has_key => Failure::with(Reason::KeyRefused, status.to_string()),
            _ => Failure::new(Reason::Status(status)),
        }
    }

    /// The error of a Torznab server. Its words can repeat the request, so the
    /// key and the keyword are taken out.
    pub(crate) fn of_torznab(code: i64, words: &str, secrets: &[String], keyword: &str) -> Failure {
        let detail = format!("torznab {code}");
        match code {
            100..=199 => return Failure::with(Reason::KeyRefused, detail),
            500 | 501 => return Failure::with(Reason::Busy, detail),
            _ => {}
        }
        let secrets = secrets.iter().map(String::as_str);
        let long = |word: &&str| word.chars().count() >= 3;
        let private = secrets
            .chain([keyword])
            .chain(keyword.split_whitespace().filter(long));
        let mut words = redact(&value::title(words), private);
        if let Some((end, _)) = words.char_indices().nth(MAX_REPORT) {
            words.truncate(end);
            words.push('…');
        }
        if words.is_empty() {
            words = code.to_string();
        }
        Failure::with(Reason::Reported(words), detail)
    }

    /// For the log: not even what a server said.
    pub(crate) fn for_log(&self) -> String {
        let reason = match &self.reason {
            Reason::Reported(_) => self.reason.text().to_owned(),
            reason => reason.to_string(),
        };
        match self.detail.as_str() {
            "" => reason,
            detail => format!("{reason} ({detail})"),
        }
    }
}

/// Takes addresses, the parameters of addresses and these values out of a text,
/// in whatever letter case the values are and also as they stand in an address.
fn redact<'a>(text: &str, values: impl Iterator<Item = &'a str>) -> String {
    let one_line = |text: &str| Vec::from_iter(text.split_whitespace()).join(" ");
    let words = text.split_whitespace().map(without_address);
    let mut text = Vec::from_iter(words).join(" ");
    for value in values.map(str::trim).filter(|value| value.len() >= 2) {
        let forms = [
            one_line(value),
            escape(value, Part::Query),
            escape(value, Part::Segment),
        ];
        for form in forms {
            text = without(&text, &form);
        }
    }
    one_line(&text)
}

/// A word up to an address or a query string in it.
fn without_address(word: &str) -> String {
    let query = word.find('?').filter(|at| at + 1 < word.len());
    let addresses = word.match_indices("://");
    let scheme = addresses
        .filter(|(at, _)| at + 3 < word.len())
        .find_map(|(at, _)| scheme_start(&word[..at]));
    match [query, scheme].into_iter().flatten().min() {
        Some(at) => format!("{}…", &word[..at]),
        None => word.to_owned(),
    }
}

/// Where the scheme at the end of this text begins.
fn scheme_start(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let of_scheme = |c: &u8| c.is_ascii_alphanumeric() || b"+.-".contains(c);
    let run = bytes.iter().rev().take_while(|c| of_scheme(c)).count();
    let start = bytes.len() - run;
    let in_word = |at: usize| bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_';
    (start..bytes.len())
        .find(|at| bytes[*at].is_ascii_alphabetic() && (*at == 0 || !in_word(at - 1)))
}

/// The text with `…` for every place where the value is.
fn without(text: &str, value: &str) -> String {
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let mut out = String::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let mut left = rest.chars();
        let found = value
            .chars()
            .all(|wanted| left.next().is_some_and(|c| same(c, wanted)));
        if found {
            out.push('…');
            rest = left.as_str();
        } else {
            out.push(first);
            rest = &rest[first.len_utf8()..];
        }
    }
    out
}

/// Whether one of these values is in an address, as it is or escaped.
pub(crate) fn has_secret(address: &str, secrets: &[String]) -> bool {
    let address = lower(address);
    secrets.iter().any(|secret| {
        let forms = [
            secret.to_owned(),
            escape(secret, Part::Query),
            escape(secret, Part::Segment),
        ];
        forms.iter().any(|form| address.contains(&lower(form)))
    })
}

#[cfg(test)]
#[path = "tests/failure.rs"]
mod tests;
