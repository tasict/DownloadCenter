use dcd_compat::url::{Url, UrlError};

use crate::address::host_ip;

/// Resolves a reference, from a `Location` header or a link in a page, against
/// the address of the page it came from. The fragment of the page is not
/// carried over.
pub fn join(base: &Url, reference: impl AsRef<[u8]>) -> Result<Url, UrlError> {
    let reference = reference.as_ref();
    let to = Url::parse(reference)?;
    if !to.scheme.is_empty() {
        return Ok(to);
    }
    let base = base.to_bytes();
    let slashes = base
        .windows(3)
        .position(|w| w == b"://")
        .map_or(0, |i| i + 3);
    let until = |from: usize, stops: &[u8]| {
        base[from..]
            .iter()
            .position(|c| stops.contains(c))
            .map_or(base.len(), |i| from + i)
    };
    let path = until(slashes, b"/?#");
    let query = until(path, b"?#");
    let end = until(query, b"#");
    let front = match reference {
        [b'/', b'/', ..] => &base[..slashes.saturating_sub(2)],
        [b'/', ..] => &base[..path],
        [b'?', ..] => &base[..query],
        [] | [b'#', ..] => &base[..end],
        _ => {
            let folder = base[path..query].iter().rposition(|c| *c == b'/');
            &base[..path + folder.map_or(0, |i| i + 1)]
        }
    };
    let mut text = front.to_vec();
    // The base had no path, and the reference would be glued to the host
    if text.len() == path && !matches!(reference.first(), None | Some(b'/' | b'?' | b'#')) {
        text.push(b'/');
    }
    text.extend_from_slice(reference);
    Url::parse(without_dots(&text))
}

/// Resolves `.` and `..` in the path of an absolute URL.
fn without_dots(url: &[u8]) -> Vec<u8> {
    let find = |from: usize, stops: &[u8]| {
        url[from..]
            .iter()
            .position(|c| stops.contains(c))
            .map_or(url.len(), |i| from + i)
    };
    let host = url
        .windows(3)
        .position(|w| w == b"://")
        .map_or(0, |i| i + 3);
    let path = find(host, b"/?#");
    let end = find(path, b"?#");
    if !url[path..end].starts_with(b"/") {
        return url.to_vec();
    }
    let mut kept: Vec<&[u8]> = Vec::new();
    let mut parts = url[path + 1..end].split(|c| *c == b'/').peekable();
    while let Some(part) = parts.next() {
        let dots = matches!(part, b"." | b"..");
        if part == b".." {
            kept.pop();
        } else if !dots {
            kept.push(part);
        }
        // `a/..` is the folder `/`, not a file without a name
        if dots && parts.peek().is_none() {
            kept.push(b"");
        }
    }
    let mut out = url[..path].to_vec();
    out.push(b'/');
    out.extend_from_slice(&kept.join(&b'/'));
    out.extend_from_slice(&url[end..]);
    out
}

/// A host as it is resolved, compared and sent: an IP address, or a name of
/// letters, digits, `-`, `_` and dots, in ASCII. `None` for anything else, so
/// that no two programs can read different hosts out of it.
pub(crate) fn ascii_host(host: &str) -> Option<String> {
    if host.contains(':') {
        return host
            .parse::<std::net::Ipv6Addr>()
            .ok()
            .map(|_| host.to_owned());
    }
    let labels: Option<Vec<String>> = host.split('.').map(ascii_label).collect();
    let host = labels?.join(".");
    let named = !host.is_empty() && !host.starts_with('.') && host.len() <= 254;
    let plain = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.');
    (named && (host_ip(&host).is_some() || host.bytes().all(plain))).then_some(host)
}

fn ascii_label(label: &str) -> Option<String> {
    if label.is_ascii() {
        return Some(label.to_owned());
    }
    Some(format!("xn--{}", punycode(&label.to_lowercase())?))
}

/// RFC 3492, for names with letters outside ASCII.
fn punycode(label: &str) -> Option<String> {
    const BASE: u32 = 36;
    let mut out: String = label.chars().filter(char::is_ascii).collect();
    let basic = u32::try_from(out.len()).ok()?;
    if basic > 0 {
        out.push('-');
    }
    let total = u32::try_from(label.chars().count())
        .ok()
        .filter(|n| *n <= 63)?;
    let (mut n, mut delta, mut bias, mut done) = (128, 0_u32, 72, basic);
    while done < total {
        let next = label.chars().map(u32::from).filter(|c| *c >= n).min()?;
        delta = delta.checked_add((next - n).checked_mul(done + 1)?)?;
        n = next;
        for c in label.chars().map(u32::from) {
            if c < n {
                delta = delta.checked_add(1)?;
            } else if c == n {
                let mut q = delta;
                for k in (BASE..).step_by(BASE as usize) {
                    let t = k.saturating_sub(bias).clamp(1, 26);
                    if q < t {
                        break;
                    }
                    out.push(alphabet(t + (q - t) % (BASE - t))?);
                    q = (q - t) / (BASE - t);
                }
                out.push(alphabet(q)?);
                // How the next one is weighed
                delta = if done == basic {
                    delta / 700
                } else {
                    delta / 2
                };
                delta += delta / (done + 1);
                let mut k = 0;
                while delta > 455 {
                    delta /= 35;
                    k += BASE;
                }
                bias = k + 36 * delta / (delta + 38);
                delta = 0;
                done += 1;
            }
        }
        delta += 1;
        n += 1;
    }
    Some(out)
}

/// The digits of punycode: a to z, then 0 to 9.
fn alphabet(digit: u32) -> Option<char> {
    char::from_u32(if digit < 26 {
        digit + u32::from(b'a')
    } else {
        digit - 26 + u32::from(b'0')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references() {
        let base = Url::parse("http://u:p@h.example:81/a/b/c?q=1#f").unwrap();
        for (reference, want) in [
            ("http://o.example/x?y", "http://o.example/x?y"),
            ("HTTPS://o.example", "https://o.example"),
            ("magnet:?xt=urn:btih:x", "magnet:?xt=urn:btih:x"),
            ("//o.example/x", "http://o.example/x"),
            ("/x", "http://u:p@h.example:81/x"),
            ("/../x/./y/../z", "http://u:p@h.example:81/x/z"),
            ("x", "http://u:p@h.example:81/a/b/x"),
            ("../x", "http://u:p@h.example:81/a/x"),
            ("../../../x", "http://u:p@h.example:81/x"),
            ("..", "http://u:p@h.example:81/a/"),
            (".", "http://u:p@h.example:81/a/b/"),
            ("x?a=../b", "http://u:p@h.example:81/a/b/x?a=../b"),
            ("?z", "http://u:p@h.example:81/a/b/c?z"),
            ("", "http://u:p@h.example:81/a/b/c?q=1"),
            ("#g", "http://u:p@h.example:81/a/b/c?q=1#g"),
            ("/x y", "http://u:p@h.example:81/x%20y"),
        ] {
            assert_eq!(
                join(&base, reference).unwrap().to_string(),
                want,
                "{reference:?}"
            );
        }
        for (base, reference, want) in [
            ("http://h.example", "x", "http://h.example/x"),
            ("http://h.example?q", "x", "http://h.example/x"),
            ("http://h.example", "?x", "http://h.example?x"),
            ("http://h.example", "/x", "http://h.example/x"),
            ("http://h.example/a//b", "c", "http://h.example/a//c"),
        ] {
            let base = Url::parse(base).unwrap();
            assert_eq!(
                join(&base, reference).unwrap().to_string(),
                want,
                "{reference:?}"
            );
        }
        assert!(join(&base, "a:b\n").is_err() && join(&base, "http://[::1").is_err());
    }

    #[test]
    fn hosts() {
        for (host, want) in [
            ("a.example", Some("a.example")),
            ("A_b-c.example.", Some("A_b-c.example.")),
            ("127.1", Some("127.1")),
            ("::1", Some("::1")),
            ("::ffff:1.2.3.4", Some("::ffff:1.2.3.4")),
            ("b\u{fc}cher.example", Some("xn--bcher-kva.example")),
            ("B\u{dc}CHER.example", Some("xn--bcher-kva.example")),
            ("\u{53f0}\u{7063}.tw", Some("xn--kpry57d.tw")),
            (
                "\u{4f8b}\u{5b50}.\u{6d4b}\u{8bd5}",
                Some("xn--fsqu00a.xn--0zwm56d"),
            ),
            ("\u{440}\u{444}", Some("xn--p1ai")),
            ("", None),
            (".", None),
            (".a", None),
            ("fe80::1%lo", None),
            ("a b", None),
            ("a/b", None),
            ("a@b", None),
            ("a%b", None),
            ("a\nb", None),
            ("[::1]", None),
            ("a:80", None),
        ] {
            assert_eq!(ascii_host(host).as_deref(), want, "{host:?}");
        }
        assert!(ascii_host(&"a".repeat(300)).is_none());
        assert!(ascii_host(&"\u{fc}".repeat(300)).is_none());
    }
}
