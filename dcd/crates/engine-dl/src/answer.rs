//! What the head of a server's answer says about the file.

use std::time::{Duration, SystemTime};

use dcd_compat::media;
use dcd_compat::url::{Part, Url, unescape};
use dcd_torrent::safe_name;

use crate::wire::Head;

/// What the first answer says about the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Info {
    pub name: String,
    /// `None` when the server does not say.
    pub size: Option<u64>,
    /// It sends parts of the file.
    pub ranges: bool,
    pub etag: String,
    pub modified: String,
}

impl Info {
    /// The value for `If-Range`: the tag when it stands for the very bytes,
    /// else the date; empty when there is neither.
    pub fn validator(&self) -> &str {
        if self.etag.is_empty() || self.etag.starts_with("W/") {
            &self.modified
        } else {
            &self.etag
        }
    }
}

/// Where the body of a partial answer starts, and the size of the whole file
/// (-1 for unknown); `None` when the answer is not partial.
pub(crate) fn content_range(head: &Head) -> Option<(i64, i64)> {
    if head.status != 206 {
        return None;
    }
    let value = head.header("Content-Range").strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/').unwrap_or((value, ""));
    let start = range.split('-').next().unwrap_or_default();
    Some((
        start.trim().parse().ok()?,
        total.trim().parse().unwrap_or(-1),
    ))
}

/// Whether this is a web page.
pub(crate) fn is_page(content_type: &str) -> bool {
    media::parse(content_type)
        .is_some_and(|(kind, _)| matches!(kind.as_str(), "text/html" | "application/xhtml+xml"))
}

/// The name the server gives the file, else the one in the address.
pub(crate) fn response_name(head: &Head, url: &str) -> String {
    media::parse(head.header("Content-Disposition"))
        .and_then(|(_, mut parameters)| parameters.remove("filename"))
        .map(|name| clean_name(name.as_bytes()))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| url_name(url))
}

pub(crate) fn url_name(url: &str) -> String {
    Url::parse(url)
        .map(|url| clean_name(last_part(url.path())))
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "index.html".to_owned())
}

/// The address with the path that libcurl asks for: `.` and `..` are resolved,
/// also those written as `%2e`. The name of a file comes from there.
pub(crate) fn as_asked(url: &str) -> String {
    let host = url.find("://").map_or(0, |i| i + 3);
    let Some(path) = url[host..].find(['/', '?', '#']).map(|i| host + i) else {
        return url.to_owned();
    };
    let end = url[path..].find(['?', '#']).map_or(url.len(), |i| path + i);
    let Some(parts) = url[path..end].strip_prefix('/') else {
        return url.to_owned();
    };
    let mut kept = Vec::new();
    let mut parts = parts.split('/').peekable();
    while let Some(part) = parts.next() {
        let plain = part.replace("%2e", ".").replace("%2E", ".");
        match &*plain {
            "." => {}
            ".." => {
                kept.pop();
            }
            _ => {
                kept.push(part);
                continue;
            }
        }
        if parts.peek().is_none() {
            kept.push("");
        }
    }
    format!("{}/{}{}", &url[..path], kept.join("/"), &url[end..])
}

/// Go's `path.Base`, with nothing for a path without a last part.
fn last_part(path: &[u8]) -> &[u8] {
    let end = path.iter().rposition(|c| *c != b'/').map_or(0, |i| i + 1);
    let path = &path[..end];
    let start = path.iter().rposition(|c| *c == b'/').map_or(0, |i| i + 1);
    match &path[start..] {
        b"." => b"",
        name => name,
    }
}

fn clean_name(name: &[u8]) -> String {
    let mut name = match unescape(name, Part::Segment) {
        Ok(plain) if name.contains(&b'%') => plain,
        _ => name.to_vec(),
    };
    for c in &mut name {
        if *c == b'\\' {
            *c = b'/';
        }
    }
    safe_name(last_part(&name))
}

const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const LONG_DAYS: [&str; 7] = [
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const DAY: u64 = 86_400;

/// A date of HTTP: `Mon, 02 Jan 2006 15:04:05 GMT`.
pub(crate) fn http_date(seconds: u64) -> String {
    let (days, rest) = (seconds / DAY, seconds % DAY);
    // Years that begin in March have the leap day at their end
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let of_era = shifted % 146_097;
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 {
        (month + 2, 0)
    } else {
        (month - 10, 1)
    };
    let year = year_of_era + era * 400 + next;
    format!(
        "{}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        MONTHS[month as usize],
        rest / 3600,
        rest / 60 % 60,
        rest % 60,
    )
}

/// Reads the three forms of dates HTTP allows. Dates before 1970 are none.
pub(crate) fn parse_http_date(text: &str) -> Option<SystemTime> {
    let words: Vec<&str> = text.split_ascii_whitespace().collect();
    let named = |list: &[&str], name: &str| list.contains(&name);
    let (year, month, day, time) = match *words {
        // Mon, 02 Jan 2006 15:04:05 GMT
        [weekday, day, month, year, time, "GMT"]
            if named(&DAYS, weekday.strip_suffix(',')?) && year.len() == 4 =>
        {
            (year.parse::<u64>().ok()?, month, day, time)
        }
        // Monday, 02-Jan-06 15:04:05 GMT
        [weekday, date, time, _] if named(&LONG_DAYS, weekday.strip_suffix(',')?) => {
            let mut parts = date.split('-');
            let (day, month, year) = (parts.next()?, parts.next()?, parts.next()?);
            let year: u64 = year.parse().ok().filter(|y| *y < 100)?;
            let century = if year >= 69 { 1900 } else { 2000 };
            (century + year, month, day, time)
        }
        // Mon Jan  2 15:04:05 2006
        [weekday, month, day, time, year] if named(&DAYS, weekday) && year.len() == 4 => {
            (year.parse().ok()?, month, day, time)
        }
        _ => return None,
    };
    let month = MONTHS.iter().position(|m| *m == month)? as u64;
    let day: u64 = day.parse().ok()?;
    let mut parts = time.split(':').map(|n| n.parse::<u64>().ok());
    let (hour, minute, second) = (parts.next()??, parts.next()??, parts.next()??);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let length = match month {
        1 if leap => 29,
        1 => 28,
        3 | 5 | 8 | 10 => 30,
        _ => 31,
    };
    let good = (1970..=9999).contains(&year)
        && (1..=length).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60
        && parts.next().is_none();
    if !good {
        return None;
    }
    let (year, month) = if month >= 2 {
        (year, month - 2)
    } else {
        (year - 1, month + 10)
    };
    let days =
        365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1 - 719_468;
    let seconds = days * DAY + hour * 3600 + minute * 60 + second;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}
