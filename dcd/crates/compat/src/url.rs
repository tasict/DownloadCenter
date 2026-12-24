//! URLs as Go's `net/url` takes them apart and puts them together. The id of
//! a URL task is made from the result, so every detail counts, the odd ones
//! included.
//!
//! The parts are bytes: an escape such as `%ff` is no text.

use std::borrow::Cow;
use std::fmt;
use std::net::Ipv6Addr;

use crate::text::lossy;

/// More parameters than this, and a query has none.
const MAX_PARAMETERS: usize = 10_000;

/// Why a text is no URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlError {
    /// A control character.
    Control,
    /// It starts with a colon.
    NoScheme,
    /// Without a scheme there can be no colon before the first slash.
    ColonInFirstSegment,
    /// A `%` without two hexadecimal digits, or one that is not allowed there.
    Escape(String),
    /// A character that cannot be in the name of a host.
    HostCharacter(char),
    /// What follows the host is no port.
    Port(String),
    /// An opening bracket without the closing one.
    NoBracket,
    /// Something else than an IPv6 address in brackets.
    Address,
    /// A character that has to be escaped in a user name or password.
    User,
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UrlError::Control => f.write_str("net/url: invalid control character in URL"),
            UrlError::NoScheme => f.write_str("missing protocol scheme"),
            UrlError::ColonInFirstSegment => {
                f.write_str("first path segment in URL cannot contain colon")
            }
            UrlError::Escape(text) => write!(f, "invalid URL escape {text:?}"),
            UrlError::HostCharacter(c) => {
                write!(f, "invalid character {:?} in host name", c.to_string())
            }
            UrlError::Port(text) => write!(f, "invalid port {text:?} after host"),
            UrlError::NoBracket => f.write_str("missing ']' in host"),
            UrlError::Address => f.write_str("invalid IP-literal"),
            UrlError::User => f.write_str("net/url: invalid userinfo"),
        }
    }
}

impl std::error::Error for UrlError {}

/// The parts of a URL that have rules of their own for what is escaped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// A whole path.
    Path,
    /// What stands between two slashes of a path.
    Segment,
    /// A host with its port.
    Host,
    /// The zone of an IPv6 address.
    Zone,
    /// A user name or a password.
    User,
    /// A name or a value in a query; a space is written as `+`.
    Query,
    /// What stands behind the `#`.
    Fragment,
}

impl Part {
    /// Whether a byte is written as it is.
    fn plain(self, c: u8) -> bool {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'~') {
            return true;
        }
        match self {
            Part::Path => matches!(
                c,
                b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'@'
            ),
            Part::Segment => matches!(c, b'$' | b'&' | b'+' | b':' | b'=' | b'@'),
            Part::Host | Part::Zone => matches!(
                c,
                b'!' | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'['
                    | b']'
                    | b'<'
                    | b'>'
                    | b'"'
            ),
            Part::User => matches!(c, b'$' | b'&' | b'+' | b',' | b';' | b'='),
            Part::Query => false,
            Part::Fragment => matches!(
                c,
                b'$' | b'&'
                    | b'+'
                    | b','
                    | b'/'
                    | b':'
                    | b';'
                    | b'='
                    | b'?'
                    | b'@'
                    | b'!'
                    | b'('
                    | b')'
                    | b'*'
            ),
        }
    }
}

/// Escapes what cannot stand in that part of a URL.
pub fn escape(text: impl AsRef<[u8]>, part: Part) -> String {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let text = text.as_ref();
    let mut out = String::with_capacity(text.len());
    for c in text {
        if part.plain(*c) {
            out.push(char::from(*c));
        } else if *c == b' ' && part == Part::Query {
            out.push('+');
        } else {
            out.push('%');
            out.push(char::from(DIGITS[usize::from(c >> 4)]));
            out.push(char::from(DIGITS[usize::from(c & 15)]));
        }
    }
    out
}

/// Resolves the escapes in that part of a URL.
pub fn unescape(text: impl AsRef<[u8]>, part: Part) -> Result<Vec<u8>, UrlError> {
    let text = text.as_ref();
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while let Some(&c) = text.get(at) {
        at += 1;
        match c {
            b'%' => {
                let wrong = || {
                    let end = text.len().min(at + 2);
                    UrlError::Escape(lossy(&text[at - 1..end]).into_owned())
                };
                let digit = |at: usize| {
                    let c = char::from(*text.get(at)?);
                    c.to_digit(16).map(|digit| digit as u8)
                };
                let (Some(high), Some(low)) = (digit(at), digit(at + 1)) else {
                    return Err(wrong());
                };
                let byte = high << 4 | low;
                // In a host only what is not ASCII can be escaped, except
                // for the % in front of a zone
                let allowed = match part {
                    Part::Host => byte >= 0x80 || byte == b'%',
                    Part::Zone => byte == b'%' || byte == b' ' || part.plain(byte),
                    _ => true,
                };
                if !allowed {
                    return Err(wrong());
                }
                out.push(byte);
                at += 2;
            }
            b'+' if part == Part::Query => out.push(b' '),
            _ if matches!(part, Part::Host | Part::Zone) && c < 0x80 && !part.plain(c) => {
                return Err(UrlError::HostCharacter(char::from(c)));
            }
            _ => out.push(c),
        }
    }
    Ok(out)
}

/// The name and password in a URL, with the escapes resolved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct User {
    /// The user name; can be empty.
    pub name: Vec<u8>,
    /// The password; an empty one is not the same as none.
    pub password: Option<Vec<u8>>,
}

/// A URL in its parts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Url {
    /// What is before the first colon, in lower case; empty for a relative
    /// URL.
    pub scheme: String,
    /// What follows the scheme when that is no slash, as in `magnet:?…` or
    /// `mailto:x`; not unescaped. Then there is no user, host or path.
    pub opaque: Vec<u8>,
    /// Name and password.
    pub user: Option<User>,
    /// The host, with its port and the brackets of an IPv6 address.
    pub host: Vec<u8>,
    /// The query, without the question mark and not unescaped.
    pub raw_query: Vec<u8>,
    path: Encoded,
    fragment: Encoded,
    /// The question mark stands although nothing follows it.
    empty_query: bool,
    /// There is a path but there are no slashes for a host in front of it.
    no_host: bool,
}

/// Something whose escapes are kept as they came where they mean the same.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Encoded {
    plain: Vec<u8>,
    given: Vec<u8>,
}

impl Encoded {
    fn new(given: &[u8], part: Part) -> Result<Encoded, UrlError> {
        Ok(Encoded {
            plain: unescape(given, part)?,
            given: given.to_vec(),
        })
    }

    fn write(&self, out: &mut Vec<u8>, part: Part) {
        let kept = self.given.iter().all(|c| {
            matches!(
                c,
                b'!' | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
                    | b'['
                    | b']'
                    | b'%'
            ) || part.plain(*c)
        });
        if kept {
            out.extend_from_slice(&self.given);
        } else {
            out.extend_from_slice(escape(&self.plain, part).as_bytes());
        }
    }
}

impl Url {
    /// Takes a URL apart. White space around it is not removed.
    pub fn parse(text: impl AsRef<[u8]>) -> Result<Url, UrlError> {
        let (text, fragment) = cut(text.as_ref(), b'#');
        if text.iter().any(|c| *c < b' ' || *c == 0x7f) {
            return Err(UrlError::Control);
        }
        let mut url = Url::default();
        url.parse_parts(text)?;
        url.fragment = Encoded::new(fragment.unwrap_or_default(), Part::Fragment)?;
        Ok(url)
    }

    fn parse_parts(&mut self, text: &[u8]) -> Result<(), UrlError> {
        if text == b"*" {
            self.path = Encoded::new(text, Part::Path)?;
            return Ok(());
        }
        let (scheme, rest) = split_scheme(text)?;
        self.scheme = lossy(scheme).to_ascii_lowercase();
        let (mut rest, query) = cut(rest, b'?');
        self.empty_query = query == Some(b"");
        self.raw_query = query.unwrap_or_default().to_vec();
        if !rest.starts_with(b"/") {
            if !self.scheme.is_empty() {
                self.opaque = rest.to_vec();
                return Ok(());
            }
            // Would be read as a scheme when it is written again
            if cut(rest, b'/').0.contains(&b':') {
                return Err(UrlError::ColonInFirstSegment);
            }
        }
        let relative = self.scheme.is_empty();
        if rest.starts_with(b"//") && !(relative && rest.starts_with(b"///")) {
            let end = rest[2..].iter().position(|c| *c == b'/');
            let (authority, path) = rest[2..].split_at(end.unwrap_or(rest.len() - 2));
            rest = path;
            self.parse_authority(authority)?;
        } else if !relative {
            self.no_host = true;
        }
        self.path = Encoded::new(rest, Part::Path)?;
        Ok(())
    }

    fn parse_authority(&mut self, authority: &[u8]) -> Result<(), UrlError> {
        let at = authority.iter().rposition(|c| *c == b'@');
        let host = &authority[at.map_or(0, |at| at + 1)..];
        self.host = parse_host(&self.scheme, host)?;
        let Some(at) = at else {
            return Ok(());
        };
        let user = &authority[..at];
        let allowed = |c: &u8| {
            matches!(
                c,
                b'-' | b'.'
                    | b'_'
                    | b':'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b'%'
                    | b'@'
            ) || c.is_ascii_alphanumeric()
        };
        if !user.iter().all(allowed) {
            return Err(UrlError::User);
        }
        let (name, password) = cut(user, b':');
        self.user = Some(User {
            name: unescape(name, Part::User)?,
            password: password.map(|p| unescape(p, Part::User)).transpose()?,
        });
        Ok(())
    }

    /// The host without its port and without the brackets of an IPv6 address.
    pub fn hostname(&self) -> Cow<'_, str> {
        lossy(self.split_host().0)
    }

    /// The port as it was given, digits only; empty when there is none.
    pub fn port(&self) -> &str {
        std::str::from_utf8(self.split_host().1).unwrap_or_default()
    }

    fn split_host(&self) -> (&[u8], &[u8]) {
        let host = self.host.as_slice();
        let colon = host.iter().rposition(|c| *c == b':');
        let (name, port) = match colon {
            Some(at) if host[at + 1..].iter().all(u8::is_ascii_digit) => {
                (&host[..at], &host[at + 1..])
            }
            _ => (host, &b""[..]),
        };
        match name {
            [b'[', address @ .., b']'] => (address, port),
            _ => (name, port),
        }
    }

    /// The path with the escapes resolved.
    pub fn path(&self) -> &[u8] {
        &self.path.plain
    }

    /// What stands behind the `#`, with the escapes resolved.
    pub fn fragment(&self) -> &[u8] {
        &self.fragment.plain
    }

    /// Takes the fragment away.
    pub fn clear_fragment(&mut self) {
        self.fragment = Encoded::default();
    }

    /// The parameters in the query.
    pub fn query(&self) -> Query {
        Query::parse(&self.raw_query)
    }

    /// Puts the URL together. It is text when what was parsed was text.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.scheme.is_empty() {
            out.extend_from_slice(self.scheme.as_bytes());
            out.push(b':');
        }
        if self.opaque.is_empty() {
            self.write_hierarchy(&mut out);
        } else {
            out.extend_from_slice(&self.opaque);
        }
        if self.empty_query || !self.raw_query.is_empty() {
            out.push(b'?');
            out.extend_from_slice(&self.raw_query);
        }
        if !self.fragment.plain.is_empty() {
            out.push(b'#');
            self.fragment.write(&mut out, Part::Fragment);
        }
        out
    }

    fn write_hierarchy(&self, out: &mut Vec<u8>) {
        let anonymous = self.host.is_empty() && self.user.is_none();
        let slashes = !anonymous || !self.scheme.is_empty() && !self.no_host;
        if slashes && !(anonymous && self.path.plain.is_empty()) {
            out.extend_from_slice(b"//");
        }
        if let Some(user) = &self.user {
            out.extend_from_slice(escape(&user.name, Part::User).as_bytes());
            if let Some(password) = &user.password {
                out.push(b':');
                out.extend_from_slice(escape(password, Part::User).as_bytes());
            }
            out.push(b'@');
        }
        out.extend_from_slice(escape(&self.host, Part::Host).as_bytes());

        let mut path = Vec::new();
        if self.path.plain == b"*" {
            path.push(b'*');
        } else {
            self.path.write(&mut path, Part::Path);
        }
        let mut path = path.as_slice();
        if self.no_host && anonymous && path.starts_with(b"//") {
            // Not to be read as a host
            out.extend_from_slice(b"%2F");
            path = &path[1..];
        }
        if !path.is_empty() && !path.starts_with(b"/") && !self.host.is_empty() {
            out.push(b'/');
        }
        if out.is_empty() && cut(path, b'/').0.contains(&b':') {
            // Not to be read as a scheme
            out.extend_from_slice(b"./");
        }
        out.extend_from_slice(path);
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&lossy(&self.to_bytes()))
    }
}

/// The text before the first `byte`, and what is behind it when there is one.
fn cut(text: &[u8], byte: u8) -> (&[u8], Option<&[u8]>) {
    match text.iter().position(|c| *c == byte) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    }
}

fn split_scheme(text: &[u8]) -> Result<(&[u8], &[u8]), UrlError> {
    for (at, c) in text.iter().enumerate() {
        match c {
            b'a'..=b'z' | b'A'..=b'Z' => {}
            b'0'..=b'9' | b'+' | b'-' | b'.' if at > 0 => {}
            b':' if at == 0 => return Err(UrlError::NoScheme),
            b':' => return Ok((&text[..at], &text[at + 1..])),
            _ => break,
        }
    }
    Ok((b"", text))
}

fn parse_host(scheme: &str, host: &[u8]) -> Result<Vec<u8>, UrlError> {
    let port = |text: &[u8]| match text {
        [] => Ok(()),
        [b':', digits @ ..] if digits.iter().all(u8::is_ascii_digit) => Ok(()),
        _ => Err(UrlError::Port(lossy(text).into_owned())),
    };
    match host.iter().rposition(|c| *c == b'[') {
        Some(0) => {}
        Some(_) => return Err(UrlError::Address),
        None => {
            // A second colon is not let through where the host decides who
            // is asked
            let strict = matches!(scheme, "http" | "https");
            let colon = if strict {
                host.iter().position(|c| *c == b':')
            } else {
                host.iter().rposition(|c| *c == b':')
            };
            port(&host[colon.unwrap_or(host.len())..])?;
            return unescape(host, Part::Host);
        }
    }
    let end = host.iter().rposition(|c| *c == b']');
    let end = end.ok_or(UrlError::NoBracket)?;
    port(&host[end + 1..])?;
    let inside = &host[1..end];
    let zone = inside.windows(3).position(|text| text == b"%25");
    let (address, zone) = inside.split_at(zone.unwrap_or(inside.len()));
    let mut address = unescape(address, Part::Host)?;
    address.extend(unescape(zone, Part::Zone)?);
    let (number, zone) = cut(&address, b'%');
    if lossy(number).parse::<Ipv6Addr>().is_err() || zone == Some(b"") {
        return Err(UrlError::Address);
    }
    address.insert(0, b'[');
    address.push(b']');
    address.extend_from_slice(&host[end + 1..]);
    Ok(address)
}

/// The parameters of a query in the order they came, with the escapes
/// resolved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query(Vec<(Vec<u8>, Vec<u8>)>);

impl Query {
    /// Takes a query apart. Only `&` separates; a parameter with a `;` in it
    /// or with a wrong escape is left out, and so are all of them when there
    /// are more than 10,000.
    pub fn parse(text: impl AsRef<[u8]>) -> Query {
        let text = text.as_ref();
        if text.iter().filter(|c| **c == b'&').count() >= MAX_PARAMETERS {
            return Query::default();
        }
        let pairs = text
            .split(|c| *c == b'&')
            .filter(|pair| !pair.is_empty() && !pair.contains(&b';'));
        Query(
            pairs
                .filter_map(|pair| {
                    let (name, value) = cut(pair, b'=');
                    let value = value.unwrap_or_default();
                    Some((
                        unescape(name, Part::Query).ok()?,
                        unescape(value, Part::Query).ok()?,
                    ))
                })
                .collect(),
        )
    }

    /// The first value of a parameter.
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.all(name).next()
    }

    /// The values of a parameter.
    pub fn all(&self, name: &str) -> impl Iterator<Item = &[u8]> {
        self.iter()
            .filter(move |(known, _)| *known == name.as_bytes())
            .map(|(_, value)| value)
    }

    /// Every parameter with its value.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.0.iter().map(|(name, value)| (&name[..], &value[..]))
    }

    /// Adds a parameter; one of the same name stays.
    pub fn add(&mut self, name: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) {
        self.0.push((name.into(), value.into()));
    }

    /// Writes the parameters sorted by name; those of the same name keep
    /// their order.
    pub fn encode(&self) -> String {
        let mut pairs: Vec<_> = self.iter().collect();
        pairs.sort_by_key(|(name, _)| *name);
        let mut out = String::new();
        for (name, value) in pairs {
            if !out.is_empty() {
                out.push('&');
            }
            out.push_str(&escape(name, Part::Query));
            out.push('=');
            out.push_str(&escape(value, Part::Query));
        }
        out
    }
}

/// Shortens the addresses in a message to their scheme and host, if `which` is
/// true for them: the path and the query can hold a key.
pub fn shorten_addresses(message: &str, which: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some((start, end)) = find_address(rest) {
        let address = &rest[start..end];
        out.push_str(&rest[..start]);
        if which(address) {
            out.push_str(&short_address(address));
        } else {
            out.push_str(address);
        }
        rest = &rest[end..];
    }
    out + rest
}

/// Where the first address begins and ends: a scheme, `://`, and at least one
/// character that can be part of it.
fn find_address(text: &str) -> Option<(usize, usize)> {
    let in_scheme = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-');
    let ends = |c: char| {
        matches!(
            c,
            '\t' | '\n' | '\x0c' | '\r' | ' ' | '"' | '\'' | '<' | '>'
        )
    };
    text.match_indices("://").find_map(|(at, mark)| {
        let head = &text[..at];
        let scheme = head.len() - head.trim_end_matches(in_scheme).len();
        let letter = head[at - scheme..].find(|c: char| c.is_ascii_alphabetic())?;
        let from = at + mark.len();
        let length = text[from..].find(ends).unwrap_or(text.len() - from);
        (length > 0).then_some((at - scheme + letter, from + length))
    })
}

fn short_address(address: &str) -> String {
    match Url::parse(address) {
        Ok(url) if !url.host.is_empty() => {
            format!("{}://{}/…", url.scheme, url.hostname())
        }
        _ => "<address>".to_owned(),
    }
}
