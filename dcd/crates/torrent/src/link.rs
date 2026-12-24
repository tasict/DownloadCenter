//! What the daemon makes of the address of a URL task: its id, its kind, how
//! it is shown, and the link inside a download manager's own kind of link.

use dcd_compat::encoding::{base64, hex};
use dcd_compat::text::{lossy, lower, trim};
use dcd_compat::url::{Part, Url, unescape};
use ring::digest;

use crate::name::safe_name;

/// The id of a URL task: the SHA-1 of its [normalised](normalize) address.
pub fn url_id(url: impl AsRef<[u8]>) -> String {
    let url = normalize_bytes(url.as_ref());
    hex(digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, &url).as_ref())
}

/// The form of an address that its task id is made from: scheme and host in
/// lower case, no default port, no fragment. What cannot be parsed stays as
/// it is, without white space around it.
///
/// The brackets of an IPv6 address are lost. The result is no address to
/// connect to, and changing it would change the ids of tasks.
pub fn normalize(url: &str) -> String {
    text(normalize_bytes(url.as_bytes()))
}

fn normalize_bytes(url: &[u8]) -> Vec<u8> {
    let trimmed = trim(url);
    let Ok(mut url) = Url::parse(trimmed) else {
        return trimmed.to_vec();
    };
    let mut host = lower(&url.hostname());
    let port = url.port();
    let default = matches!(
        (url.scheme.as_str(), port),
        ("http", "80") | ("https", "443") | ("ftp", "21")
    );
    if !port.is_empty() && !default {
        host.push(':');
        host.push_str(port);
    }
    url.host = host.into_bytes();
    url.clear_fragment();
    url.to_bytes()
}

/// `http` or `ftp` for an address the URL engine could download. `ftp` stands
/// for FTP, FTPS, SFTP and SCP: they share a queue and limits.
pub fn kind(url: impl AsRef<[u8]>) -> Option<&'static str> {
    let url = Url::parse(trim(url.as_ref())).ok()?;
    if url.host.is_empty() {
        return None;
    }
    match url.scheme.as_str() {
        "http" | "https" => Some("http"),
        "ftp" | "ftps" | "sftp" | "scp" => Some("ftp"),
        _ => None,
    }
}

/// The address as answers show it: a password in it is replaced.
pub fn display(url: &str) -> String {
    text(display_bytes(url.as_bytes()))
}

fn display_bytes(url: &[u8]) -> Vec<u8> {
    let Ok(mut parsed) = Url::parse(url) else {
        return url.to_vec();
    };
    match &mut parsed.user {
        Some(user) if user.password.is_some() => user.password = Some(b"***".to_vec()),
        _ => return url.to_vec(),
    }
    parsed.to_bytes()
}

/// A name for the task of that address: the last part of the path, usable for
/// a file, or the host when there is no path. The host is as it was given,
/// which can be `..`. Empty when it is no address.
pub fn task_name(url: impl AsRef<[u8]>) -> String {
    let Ok(url) = Url::parse(url) else {
        return String::new();
    };
    let path = url.path();
    let end = path.iter().rposition(|c| *c != b'/').map_or(0, |at| at + 1);
    let name = path[..end].rsplit(|c| *c == b'/').next();
    let name = name.unwrap_or_default();
    if matches!(name, b"" | b".") {
        return url.hostname().into_owned();
    }
    // Some sites escape twice
    match unescape(name, Part::Segment) {
        Ok(name) => safe_name(name),
        Err(_) => safe_name(name),
    }
}

/// The link in a `thunder://`, `flashget://` or `qqdl://` link: base64 of the
/// real one, with `AA…ZZ` or `[FLASHGET]…[FLASHGET]` around it for the first
/// two. Anything else, and what does not decode, comes back unchanged, only
/// without white space around it.
pub fn unwrap_link(link: &str) -> String {
    let mut link = link.trim().to_owned();
    // They have been seen inside each other
    for _ in 0..3 {
        match unwrap_once(&link) {
            Some(inside) => link = inside,
            None => break,
        }
    }
    link
}

fn unwrap_once(link: &str) -> Option<String> {
    let (scheme, rest) = link.split_once("://")?;
    let (head, tail, code) = match scheme.to_ascii_lowercase().as_str() {
        "thunder" => ("AA", "ZZ", rest),
        "flashget" => {
            // A number of the site that made the link can follow
            let code = rest.split('&').next()?;
            ("[FLASHGET]", "[FLASHGET]", code)
        }
        "qqdl" => ("", "", rest),
        _ => return None,
    };
    let code = code.trim_end_matches('/').as_bytes();
    let code = unescape(code, Part::Segment).unwrap_or_else(|_| code.to_vec());
    let inside = base64(&lossy(&code))?;
    let inside = inside.strip_prefix(head.as_bytes())?;
    let inside = trim(inside.strip_suffix(tail.as_bytes())?);
    if inside.is_empty() {
        return None;
    }
    Some(match std::str::from_utf8(inside) {
        Ok(link) => link.to_owned(),
        // File names in old encodings: the server gets the same bytes
        Err(_) => {
            let mut link = String::with_capacity(inside.len() * 2);
            for c in inside {
                match c {
                    b' '..=0x7f => link.push(char::from(*c)),
                    _ => link.push_str(&format!("%{c:02X}")),
                }
            }
            link
        }
    })
}

/// Text in, text out: what stands in a URL is ASCII or was there before.
fn text(url: Vec<u8>) -> String {
    lossy(&url).into_owned()
}

#[cfg(test)]
#[path = "../../compat/tests/vectors/mod.rs"]
mod vectors;

#[cfg(test)]
mod tests {
    use super::vectors::{bytes, cases, damaged, value};
    use super::*;

    #[test]
    fn urls() {
        for case in cases("url") {
            let url = bytes(&case.input);
            let expected = case.output.unwrap();
            assert_eq!(
                value(&normalize_bytes(&url)),
                expected["normalized"],
                "{}",
                case.name
            );
            assert_eq!(url_id(&url), expected["id"], "{}", case.name);
            assert_eq!(
                kind(&url).unwrap_or_default(),
                expected["kind"],
                "{}",
                case.name
            );
            assert_eq!(
                value(&display_bytes(&url)),
                expected["display"],
                "{}",
                case.name
            );
            assert_eq!(task_name(&url), expected["name"], "{}", case.name);
        }
    }

    #[test]
    fn wrapped_links() {
        for case in cases("unwrap-link") {
            let link = String::from_utf8(bytes(&case.input)).unwrap();
            assert_eq!(unwrap_link(&link), case.output.unwrap(), "{}", case.name);
        }
    }

    #[test]
    fn damaged_links() {
        let mut texts = Vec::new();
        for topic in ["url", "unwrap-link", "magnet-parse"] {
            texts.extend(cases(topic).iter().map(|case| bytes(&case.input)));
        }
        damaged(&texts, 60_000, |link| {
            let normal = normalize_bytes(link);
            let _ = (kind(link), display_bytes(link));
            assert!(!task_name(link).contains('/'));
            let link = lossy(link);
            assert!(std::str::from_utf8(&normalize_bytes(link.as_bytes())).is_ok());
            assert!(std::str::from_utf8(&display_bytes(link.as_bytes())).is_ok());
            let _ = (normal, unwrap_link(&link));
        });
    }
}
