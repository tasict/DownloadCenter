//! `Content-Type` and `Content-Disposition` as Go's `mime.ParseMediaType` reads
//! them. The names of files that are downloaded or sent come from here, so the
//! odd cases count.

use std::collections::BTreeMap;

use crate::text::{lossy, lower};

/// The media type in lower case and the parameters, `None` when either is not
/// well-formed.
pub fn parse(value: &str) -> Option<(String, BTreeMap<String, String>)> {
    let end = value.find(';').unwrap_or(value.len());
    let kind = lower(&value[..end]).trim().to_owned();
    if !is_media_type(&kind) {
        return None;
    }
    let mut plain = BTreeMap::new();
    // By the name in front of the star: values in pieces (`name*0`), values
    // with a character set (`name*`), and both (`name*0*`)
    let mut starred: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut rest = &value[end..];
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let Some((name, text, after)) = parameter(rest) else {
            if rest.trim() == ";" {
                break;
            }
            return None;
        };
        let group = match name.split_once('*') {
            Some((base, _)) => starred.entry(base.to_owned()).or_default(),
            None => &mut plain,
        };
        if group.get(&name).is_some_and(|former| *former != text) {
            return None;
        }
        group.insert(name, text);
        rest = after;
    }
    for (name, pieces) in starred {
        if let Some(whole) = pieces.get(&format!("{name}*")) {
            if let Some(text) = with_character_set(whole) {
                plain.insert(name, text);
            }
            continue;
        }
        let mut joined = String::new();
        let mut count = 0;
        loop {
            if let Some(piece) = pieces.get(&format!("{name}*{count}")) {
                joined.push_str(piece);
            } else if let Some(piece) = pieces.get(&format!("{name}*{count}*")) {
                let text = if count == 0 {
                    with_character_set(piece)
                } else {
                    unescape(piece)
                };
                joined.push_str(&text.unwrap_or_default());
            } else {
                break;
            }
            count += 1;
        }
        if count > 0 {
            plain.insert(name, joined);
        }
    }
    Some((kind, plain))
}

fn is_media_type(text: &str) -> bool {
    let (kind, rest) = token(text);
    if kind.is_empty() {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    let Some(rest) = rest.strip_prefix('/') else {
        return false;
    };
    let (subtype, rest) = token(rest);
    !subtype.is_empty() && rest.is_empty()
}

fn is_special(c: u8) -> bool {
    b"()<>@,;:\\\"/[]?=".contains(&c)
}

fn token(text: &str) -> (&str, &str) {
    let end = text
        .bytes()
        .position(|c| !c.is_ascii_graphic() || is_special(c))
        .unwrap_or(text.len());
    text.split_at(end)
}

/// `; name=value`: the name in lower case, the value, and what follows.
fn parameter(text: &str) -> Option<(String, String, &str)> {
    let (name, rest) = token(text.trim_start().strip_prefix(';')?.trim_start());
    if name.is_empty() {
        return None;
    }
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let (value, rest) = if rest.starts_with('"') {
        quoted(rest)?
    } else {
        let (value, after) = token(rest);
        if value.is_empty() {
            return None;
        }
        (value.to_owned(), after)
    };
    Some((lower(name), value, rest))
}

fn quoted(text: &str) -> Option<(String, &str)> {
    let bytes = text.as_bytes();
    let mut value = Vec::new();
    let mut i = 1;
    while let Some(&c) = bytes.get(i) {
        match c {
            b'"' => return Some((lossy(&value).into_owned(), &text[i + 1..])),
            // Internet Explorer sent whole paths and did not escape the
            // backslashes: only one in front of a special character escapes
            b'\\' if bytes.get(i + 1).is_some_and(|c| is_special(*c)) => {
                value.push(bytes[i + 1]);
                i += 1;
            }
            b'\r' | b'\n' => return None,
            c => value.push(c),
        }
        i += 1;
    }
    None
}

/// `utf-8'en'text`; the language is not used.
fn with_character_set(value: &str) -> Option<String> {
    let (set, rest) = value.split_once('\'')?;
    let (_, text) = rest.split_once('\'')?;
    matches!(lower(set).as_str(), "us-ascii" | "utf-8")
        .then(|| unescape(text))
        .flatten()
}

fn unescape(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let digit = |i: usize| char::from(*bytes.get(i)?).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&c) = bytes.get(i) {
        if c == b'%' {
            out.push(u8::try_from(digit(i + 1)? * 16 + digit(i + 2)?).ok()?);
            i += 3;
        } else {
            out.push(c);
            i += 1;
        }
    }
    Some(lossy(&out).into_owned())
}
