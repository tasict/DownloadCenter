//! Takes out of a log what must not be shown: line by line, first the names
//! that are known, then by rules whatever may be one.
//!
//! What our programs write is English, and they put names into quotes. So a
//! rule may well take out too much: a word with a dot in it that is neither a
//! version nor a file of ours, for one. The line still says what happened.

use std::borrow::Cow;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::names::{Names, is_foreign};

/// The characters that stand for what was taken out, until a line is done.
/// Nobody uses them.
const MARKS: u32 = 0xF_0000;
/// A longer line is left out.
const LONGEST: usize = 64 << 10;
/// `2026/12/23 14:05:09`
const STAMP: usize = 19;

/// The folder on each volume where tasks have their data at first.
const TEMP: &str = "@DownloadCenterTemp";
const SYSTEM: [&str; 14] = [
    "/bin/",
    "/dev/",
    "/etc/",
    "/home/httpd/",
    "/lib/",
    "/lib64/",
    "/proc/",
    "/run/",
    "/rustc/",
    "/sbin/",
    "/sys/",
    "/tmp/",
    "/usr/",
    "/var/",
];
/// Others are not even called by their first folder.
const FOLDERS: [&str; 5] = ["DownloadCenter", "home", "media", "mnt", "root"];
/// Of an address with another one nothing is shown.
const SCHEMES: [&str; 14] = [
    "file", "ftp", "ftps", "http", "https", "scp", "sftp", "socks5", "socks5h", "tcp", "udp",
    "unix", "ws", "wss",
];
/// Words with a dot that are ours.
const OWN: [&str; 32] = [
    "aria2.pid",
    "authlogin.cgi",
    "ca.pem",
    "cacert.pem",
    "dc-bt.json",
    "dc-bt.log",
    "dc-bt.pid",
    "dc-bt.sock",
    "dc-dl-ca.pem",
    "dc-dl.log",
    "dc-dl.pid",
    "dc-dl.sock",
    "dc.db",
    "dcd.log",
    "dcd.log.1",
    "dcd.log.crash",
    "dcd.pid",
    "downloadcenter.sh",
    "ds.cgi",
    "github.com",
    "qpkg.conf",
    "release.json",
    "run.sh",
    "sha256sums.sig",
    "smb.conf",
    "state.json",
    "tasict.github.io",
    "ulinux.conf",
    "update.log",
    "updates.json",
    "watchdog.log",
    "www.google-analytics.com",
];

/// How much was left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub names: usize,
    pub rules: usize,
    pub lines: usize,
}

pub(crate) struct Redactor {
    names: Names,
    /// Lines from before this are left out: the tasks they are about may not be
    /// known any more. Written like the start of a line.
    since: String,
    /// Whether the last line with a time was new enough. Those without one
    /// belong to it.
    keeps: bool,
    pub counts: Counts,
}

impl Redactor {
    pub fn new(names: Names, since: String) -> Redactor {
        Redactor {
            names,
            since,
            keeps: false,
            counts: Counts::default(),
        }
    }

    /// Begins with another file, of whose first lines nobody knows how old they
    /// are.
    pub fn next_file(&mut self) {
        self.keeps = false;
    }

    /// The line as the export has it, or `None` when it is left out.
    pub fn line(&mut self, line: &[u8]) -> Option<String> {
        let line = String::from_utf8_lossy(line);
        let (stamp, text) = match line.get(..STAMP).filter(|stamp| is_stamp(stamp)) {
            Some(stamp) => {
                self.keeps = stamp.replacen('-', "/", 2) >= self.since;
                (stamp, &line[STAMP..])
            }
            None => ("", &*line),
        };
        if !self.keeps || line.len() > LONGEST {
            self.counts.lines += 1;
            return None;
        }
        Some(format!("{stamp}{}", self.text(text)))
    }

    /// A text of any age.
    pub fn text(&mut self, text: &str) -> String {
        let mut marks = Marks::default();
        let text = self.without_names(text, &mut marks);
        let text = self.by_rules(&text);
        marks.write_out(&text)
    }

    fn without_names(&mut self, text: &str, marks: &mut Marks) -> String {
        let lower = text.to_ascii_lowercase();
        let has_links = lower.contains("://") || lower.contains("magnet:?");
        let mut done = String::with_capacity(text.len());
        let mut at = 0;
        while let Some(c) = text[at..].chars().next() {
            let link = has_links
                .then(|| Link::at(&text[at..], text[..at].chars().next_back()))
                .flatten();
            let name = self.names.at(&lower, at);
            // A known link is all of an address, up to what follows it in a
            // sentence. Any other name in an address goes with it
            let name = name.filter(|(length, _)| link.as_ref().is_none_or(|l| *length >= l.least));
            if let Some((length, what)) = name {
                done.push(marks.add(self.names.mark(what)));
                self.counts.names += 1;
                at += length;
            } else if let Some(link) = link {
                let shown = link.shown();
                let whole = &text[at..at + link.length];
                self.counts.rules += usize::from(shown != whole);
                done.push(marks.add(shown));
                at += link.length;
            } else {
                // Somebody could write a mark into a log
                done.push(if is_mark(c) {
                    char::REPLACEMENT_CHARACTER
                } else {
                    c
                });
                at += c.len_utf8();
            }
        }
        done
    }

    fn by_rules(&mut self, text: &str) -> String {
        let mut done = String::with_capacity(text.len());
        let (mut at, mut escapes) = (0, true);
        while let Some(c) = text[at..].chars().next() {
            let (before, rest) = (&text[..at], &text[at..]);
            let found = match c {
                '"' => quoted(rest, &mut escapes),
                '/' if rest.starts_with("/share/") || begins(before) => Some(path(rest)),
                '@' if rest.strip_prefix(TEMP).is_some_and(|r| r.starts_with('/')) => {
                    let (length, parts) = parts(rest, false);
                    Some((length, below(parts, 1)))
                }
                ':' if !before.ends_with(|c| is_letter(c) || c == ':') => address(rest),
                _ if is_letter(c) && !before.ends_with(is_letter) => {
                    Some(address(rest).unwrap_or_else(|| word(before, rest)))
                }
                _ => None,
            };
            let Some((length, shown)) = found else {
                done.push(c);
                at += c.len_utf8();
                continue;
            };
            if shown != rest[..length] {
                self.counts.rules += 1;
            }
            done.push_str(&shown);
            at += length;
        }
        done
    }
}

fn is_stamp(text: &str) -> bool {
    text.bytes().enumerate().all(|(place, byte)| match place {
        4 | 7 => byte == b'/' || byte == b'-',
        10 => byte == b' ',
        13 | 16 => byte == b':',
        _ => byte.is_ascii_digit(),
    })
}

/// What was taken out of a line, each with a character that stands for it.
#[derive(Default)]
struct Marks(Vec<String>);

impl Marks {
    fn add(&mut self, text: String) -> char {
        // A line is too short to have more of them than there are characters
        let mark = u32::try_from(self.0.len()).ok().map(|n| MARKS + n);
        self.0.push(text);
        mark.and_then(char::from_u32).unwrap_or('…')
    }

    fn get(&self, mark: char) -> Option<&String> {
        self.0.get(u32::from(mark).checked_sub(MARKS)? as usize)
    }

    fn write_out(&self, line: &str) -> String {
        let mut done = String::with_capacity(line.len());
        for c in line.chars() {
            match self.get(c) {
                Some(text) => done.push_str(text),
                None => done.push(c),
            }
        }
        done
    }
}

pub(crate) fn is_mark(c: char) -> bool {
    u32::from(c) >= MARKS
}

/// Whether a character belongs to a word. Our messages have no letters but
/// English ones, so all others are part of a name.
fn is_letter(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || is_foreign(c)
}

/// Whether something of its own can begin behind this.
fn begins(before: &str) -> bool {
    !before.ends_with(|c| is_letter(c) || is_mark(c) || "./-~".contains(c))
}

/// An address in a line, as it is written.
struct Link<'a> {
    /// `None` for a magnet link.
    scheme: Option<&'a str>,
    host: &'a str,
    rest: &'a str,
    length: usize,
    /// Without the signs at its end, which may be those of the sentence.
    least: usize,
}

impl<'a> Link<'a> {
    fn at(text: &'a str, before: Option<char>) -> Option<Link<'a>> {
        if before.is_some_and(is_letter) || !text.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        let is_scheme = |c: char| c.is_ascii_alphanumeric() || "+.-".contains(c);
        let (scheme, behind) = text.split_at(text.find(|c| !is_scheme(c))?);
        let is_magnet = scheme.eq_ignore_ascii_case("magnet") && behind.starts_with(":?");
        if !is_magnet && !behind.starts_with("://") {
            return None;
        }
        let length = text
            .find(|c: char| c.is_whitespace() || "\"'<>".contains(c))
            .unwrap_or(text.len());
        let whole = &text[..length];
        let behind = whole.get(scheme.len() + 3..).unwrap_or_default();
        let host = behind.split('/').next().unwrap_or_default();
        Some(Link {
            scheme: (!is_magnet).then_some(scheme),
            host,
            rest: &behind[host.len()..],
            length,
            least: whole.trim_end_matches([':', ',', '.', ';', ')', ']']).len(),
        })
    }

    fn shown(&self) -> String {
        let Some(scheme) = self.scheme else {
            return "<magnet>".to_owned();
        };
        if !SCHEMES
            .iter()
            .any(|known| known.eq_ignore_ascii_case(scheme))
        {
            return "<link>".to_owned();
        }
        let host = if self.is_here() { self.host } else { "<host>" };
        let rest = if self.is_here() && self.rest.is_empty() {
            ""
        } else {
            "/…"
        };
        format!("{scheme}://{host}{rest}")
    }

    /// Whether it leads to this machine. One with a password never does.
    fn is_here(&self) -> bool {
        let host = match self.host.strip_prefix('[') {
            Some(host) => host.split(']').next().unwrap_or_default(),
            None => self.host.split(':').next().unwrap_or_default(),
        };
        !self.host.contains('@') && is_here(host)
    }
}

fn is_here(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse().is_ok_and(|ip: Ipv4Addr| ip.is_loopback())
        || host == "::1"
}

/// Everything in quotes is a name, a path or what somebody else said. A quote
/// in a name is written as \" if `escapes`, which is over once a text has no end
/// that way: nobody has to look for it again.
fn quoted(text: &str, escapes: &mut bool) -> Option<(usize, String)> {
    let inside = &text[1..];
    let mut escaped = false;
    let end = inside.find(|c| {
        let ends = c == '"' && !escaped;
        escaped = *escapes && c == '\\' && !escaped;
        ends
    });
    *escapes &= end.is_some();
    let end = end.or_else(|| inside.find('"'))?;
    let inside = &inside[..end];
    let mut chars = inside.chars();
    let stays = match (chars.next(), chars.next()) {
        (None, _) => true,
        (Some(only), None) => is_mark(only),
        _ => false,
    };
    let shown = if stays { inside } else { "…" };
    Some((end + 2, format!("\"{shown}\"")))
}

/// The parts of the path a text begins with, and its length.
fn parts(text: &str, ends_early: bool) -> (usize, std::str::Split<'_, char>) {
    let ends =
        |c: char| c.is_whitespace() || "\"'<>".contains(c) || ends_early && ",;)".contains(c);
    let length = text.find(ends).unwrap_or(text.len());
    (length, text[..length].split('/'))
}

/// The first parts of a path, and below them only what is known to be harmless.
fn below<'a>(parts: impl Iterator<Item = &'a str>, keep: usize) -> String {
    let mut shown = String::new();
    for (place, part) in parts.enumerate() {
        if place > 0 {
            shown.push('/');
        }
        let is_known = |part: &str| {
            let mut chars = part.chars();
            chars.next().is_some_and(is_mark) && ["", ".seed"].contains(&chars.as_str())
        };
        if place < keep || part.is_empty() || part == TEMP || is_known(part) {
            shown.push_str(part);
        } else {
            shown.push('…');
            break;
        }
    }
    shown
}

fn path(text: &str) -> (usize, String) {
    let is_shared = text.starts_with("/share/");
    let (length, mut parts) = parts(text, !is_shared);
    let whole = &text[..length];
    if is_shared {
        return (length, shared(whole));
    }
    let is_source = [".rs:", ".go:"].iter().any(|end| {
        let line = whole.split_once(end).map(|(_, line)| line);
        line.is_some_and(|line| line.starts_with(|c: char| c.is_ascii_digit()))
    });
    if is_source || SYSTEM.iter().any(|folder| whole.starts_with(folder)) {
        return (length, without_codes(whole));
    }
    let first = parts.nth(1).unwrap_or_default();
    let shown = if FOLDERS.contains(&first) {
        below(whole.split('/'), 2)
    } else {
        below(whole.split('/'), 1)
    };
    (length, shown)
}

/// A path is shown down to its shared folder, without the account for the home
/// folders. The packages' own folders are shown.
fn shared(path: &str) -> String {
    let parts: Vec<_> = path.split('/').collect();
    let is_volume = parts[2].to_ascii_uppercase().ends_with("_DATA");
    let keep = if is_volume { 4 } else { 3 };
    if is_volume && parts.get(3).is_some_and(|part| part.starts_with('.')) {
        return without_codes(path);
    }
    let share = parts.get(keep - 1).copied().unwrap_or_default();
    if share.eq_ignore_ascii_case("homes") && parts.len() > keep {
        return format!("{}/…", parts[..keep].join("/"));
    }
    below(parts.into_iter(), keep)
}

/// A path with everything in it but the ids of torrents.
fn without_codes(path: &str) -> String {
    let parts = path.split('/').map(|part| code(part).unwrap_or(part));
    parts.collect::<Vec<_>>().join("/")
}

/// An IPv6 address, or another number of at least four parts with colons. The
/// other rules know those of version 4.
fn address(text: &str) -> Option<(usize, String)> {
    const LONGEST: usize = 48;
    let is_part = |b: &u8| b.is_ascii_hexdigit() || b":.".contains(b);
    let bytes = text.bytes().take(LONGEST + 1);
    let mut end = bytes.take_while(is_part).count();
    if end > LONGEST || text[..end].matches(':').count() < 2 {
        return None;
    }
    if text[end..].starts_with(is_letter) {
        end = text[..end].rfind([':', '.'])?;
    }
    let is_group = |group: &str| {
        (1..=4).contains(&group.len()) && group.bytes().all(|b| b.is_ascii_hexdigit())
    };
    let (end, ip) = loop {
        let candidate = &text[..end];
        if let Ok(ip) = candidate.parse::<Ipv6Addr>() {
            break (end, Some(ip));
        }
        let groups = candidate.split(':');
        if (4..=8).contains(&groups.clone().count()) && groups.clone().all(is_group) {
            break (end, None);
        }
        end = candidate.rfind([':', '.'])?;
    };
    let is_here = |ip: Ipv6Addr| match ip.to_ipv4_mapped() {
        Some(ip) => ip.is_loopback() || ip.is_unspecified(),
        None => ip.is_loopback() || ip.is_unspecified(),
    };
    if ip.is_some_and(is_here) {
        return Some((end, text[..end].to_owned()));
    }
    let zone = text[end..].strip_prefix('%').map_or(0, |zone| {
        let is_part = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
        1 + zone.find(|c| !is_part(c)).unwrap_or(zone.len())
    });
    Some((end + zone, "<IP>".to_owned()))
}

/// The word a text begins with, or what is shown instead. A path behind a host
/// goes with it.
fn word(before: &str, text: &str) -> (usize, String) {
    let is_part = |c: char| is_letter(c) || "-.+@%".contains(c);
    let length = text.find(|c| !is_part(c)).unwrap_or(text.len());
    let word = text[..length].trim_end_matches(['-', '.', '+', '@', '%']);
    let behind = &text[word.len()..];
    let Some(shown) = judge(before, word, behind) else {
        return (word.len(), word.to_owned());
    };
    let (port, path) = behind.split_at(port(behind).unwrap_or(0));
    let (path, _) = match path.starts_with('/') {
        true => parts(path, true),
        false => parts("", true),
    };
    if path < 2 {
        return (word.len(), shown.into_owned());
    }
    (word.len() + port.len() + path, format!("{shown}{port}/…"))
}

/// How long the port is that a text begins with, with its colon.
fn port(text: &str) -> Option<usize> {
    let port = text.strip_prefix(':')?;
    let digits = port
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(port.len());
    let is_port = (2..=5).contains(&digits) && !port[digits..].starts_with(is_letter);
    is_port.then_some(digits + 1)
}

/// What is shown instead of a word, `None` when it may stay.
fn judge(before: &str, word: &str, behind: &str) -> Option<Cow<'static, str>> {
    if word.contains('@') {
        return Some("<mail address>".into());
    }
    if let Some(code) = code(word) {
        return Some(code.into());
    }
    let lower = word.to_ascii_lowercase();
    if word.contains(is_foreign) || is_escaped(word) {
        return Some("<name>".into());
    }
    if !word.contains('.') {
        let is_host = port(behind).is_some()
            && !word.contains('_')
            && !word.starts_with(|c: char| c.is_ascii_digit());
        let is_host = is_host || before.ends_with("lookup ");
        return (is_host && !is_here(word)).then(|| "<host>".into());
    }
    // In a panic: src/main.rs:12:5
    let is_source =
        [".rs", ".go"].iter().any(|end| lower.ends_with(end)) && behind.starts_with(':');
    if is_source || OWN.contains(&&*lower) {
        return None;
    }
    let (sign, digits) = match word.strip_prefix(['v', 'V']) {
        Some(digits) => word.split_at(word.len() - digits.len()),
        None => ("", word),
    };
    let parts: Vec<_> = digits.split('.').collect();
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if parts.iter().all(|part| is_number(part)) {
        // A number of four parts is an address, except behind the words that
        // our programs put in front of a version
        let is_address = parts.len() == 4 && parts.iter().all(|part| part.len() <= 3);
        let before = before.to_ascii_lowercase();
        let is_version = ["libtorrent ", "libtorrent/", "version "]
            .iter()
            .any(|word| before.ends_with(word));
        let stays = !is_address || is_version || digits == "0.0.0.0" || is_here(digits);
        return (!stays).then(|| format!("{sign}<IP>").into());
    }
    // 1.5.0-rc1, 5.10.60-qnap
    let is_version = parts.len() <= 3
        && parts[..parts.len() - 1].iter().all(|part| is_number(part))
        && parts
            .last()
            .is_some_and(|last| last.starts_with(|c: char| c.is_ascii_digit()));
    (!is_version).then(|| "<name>".into())
}

/// Whether there is the id of a torrent in it, a token, or anything else nobody
/// would remember.
fn code(word: &str) -> Option<&'static str> {
    let mut pieces = word.split(|c: char| !(c.is_ascii_alphanumeric() || "-_".contains(c)));
    pieces.find_map(|piece| {
        let is_hex = piece.bytes().all(|b| b.is_ascii_hexdigit());
        if is_hex && matches!(piece.len(), 40 | 64) {
            return Some("<hash>");
        }
        let signs = piece.bytes().filter(|b| b"-_".contains(b)).count();
        let is_mixed = piece.contains(|c: char| c.is_ascii_digit())
            && piece.contains(|c: char| c.is_ascii_alphabetic());
        let is_long = is_mixed && piece.len() - signs >= 24;
        (is_long || piece.starts_with("dct_")).then_some("<code>")
    })
}

/// Whether it has something like %20 in it.
fn is_escaped(word: &str) -> bool {
    let is_hex = |c: Option<char>| c.is_some_and(|c| c.is_ascii_hexdigit());
    word.split('%').skip(1).any(|behind| {
        let mut chars = behind.chars();
        is_hex(chars.next()) && is_hex(chars.next())
    })
}
