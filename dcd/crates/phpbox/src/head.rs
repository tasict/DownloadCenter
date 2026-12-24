//! The first lines of what PHP sends to the relay. They only decide where to
//! connect and are written anew for the target; the rest is passed on.

/// The longest head, in bytes. Cookies make long ones.
pub(crate) const MAX_HEAD: usize = 64 << 10;
pub(crate) const HEAD_END: &[u8] = b"\r\n\r\n";

/// Headers between two neighbours, beside all that begin with `proxy-`. How the
/// body is sent stays as it is, because the body does.
const NEIGHBOURS: [&str; 6] = [
    "host",
    "connection",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
];

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// `CONNECT`: everything after the head is for the target.
    Tunnel { target: String },
    /// A request without encryption, with the head for the target.
    Plain { target: String, head: Vec<u8> },
}

impl Ask {
    /// Reads a head with its end. `None` when it is none, or asks for something
    /// a proxy does not do.
    pub fn read(head: &[u8]) -> Option<Ask> {
        // A character for each byte: a head can have any but a few of them
        let head: String = head.iter().map(|byte| char::from(*byte)).collect();
        let mut lines = head.strip_suffix("\r\n\r\n")?.split("\r\n");
        let first: Vec<_> = lines.next()?.split(' ').collect();
        let &[method, wanted, "HTTP/1.1" | "HTTP/1.0"] = first.as_slice() else {
            return None;
        };
        if method.is_empty() || !is_word(method) || wanted.contains(char::is_control) {
            return None;
        }
        if method == "CONNECT" {
            return Some(Ask::Tunnel {
                target: target(wanted)?,
            });
        }
        const SCHEME: &str = "http://";
        let (scheme, rest) = wanted.split_at_checked(SCHEME.len())?;
        if !scheme.eq_ignore_ascii_case(SCHEME) {
            return None;
        }
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (host, path) = rest.split_at(end);
        let path = path.split('#').next().unwrap_or_default();
        let slash = if path.starts_with('/') { "" } else { "/" };
        let mut head = format!("{method} {slash}{path} HTTP/1.1\r\nHost: {host}\r\n");
        for line in passed_on(lines)? {
            head += line;
            head += "\r\n";
        }
        head += "Connection: close\r\n\r\n";
        Some(Ask::Plain {
            target: target(host)?,
            head: head.chars().map(|c| c as u8).collect(),
        })
    }

    /// For `net`, which looks at the host, the port and the kind of address.
    pub fn url(&self) -> String {
        match self {
            Ask::Tunnel { target } => format!("https://{target}/"),
            Ask::Plain { target, .. } => format!("http://{target}/"),
        }
    }

    /// Without the port.
    pub fn host(&self) -> &str {
        let (Ask::Tunnel { target } | Ask::Plain { target, .. }) = self;
        target.rsplit_once(':').map_or(target, |(host, _)| host)
    }
}

fn is_word(text: &str) -> bool {
    text.chars().all(|c| c.is_ascii_graphic())
}

/// A host and maybe a port. A name or a password in front of it is never
/// needed.
fn target(text: &str) -> Option<String> {
    let bad = text.is_empty() || text.contains(['@', '/', '\\', '?', '#']);
    (!bad && is_word(text)).then(|| text.to_owned())
}

/// The headers that are meant for the target.
fn passed_on<'a>(lines: impl Iterator<Item = &'a str>) -> Option<Vec<&'a str>> {
    let lines: Vec<(&str, &str)> = lines
        .map(|line| {
            let (name, _) = line.split_once(':')?;
            let one = !line.contains(['\r', '\n', '\0']);
            (one && !name.is_empty() && is_word(name)).then_some((name, line))
        })
        .collect::<Option<_>>()?;
    // What the header `Connection` names is for this connection too
    let named = |wanted: &str| {
        lines.iter().any(|(name, line)| {
            let is_connection = name.eq_ignore_ascii_case("connection");
            let mut values = line[name.len() + 1..].split(',');
            is_connection && values.any(|value| value.trim().eq_ignore_ascii_case(wanted))
        })
    };
    let stays = |name: &str| {
        let lower = name.to_ascii_lowercase();
        let near = NEIGHBOURS.contains(&lower.as_str()) || lower.starts_with("proxy-");
        !near && !named(name)
    };
    let stays = lines.iter().filter(|(name, _)| stays(name));
    Some(stays.map(|(_, line)| *line).collect())
}
