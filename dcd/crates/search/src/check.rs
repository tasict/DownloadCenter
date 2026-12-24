//! The rules for a plugin file. The order of the checks decides which mistake
//! is told first.

use std::collections::BTreeSet;

use dcd_compat::url::{Part, Url, escape};
use dcd_net::host_ip;

use crate::category::Category;
use crate::definition::{Definition, Field, Request, Response, Setting};
use crate::error::Invalid;
use crate::mapping::{self, Mapping};
use crate::messages;
use crate::plugin::{Declared, Kind};
use crate::template::Template;

/// The longest address, in bytes.
pub(crate) const MAX_URL: usize = 2048;
/// The longest value of a header or a setting, in bytes.
pub(crate) const MAX_VALUE: usize = 1024;

type Checked<T = ()> = Result<T, Invalid>;

/// Checks a definition and takes it apart; without its request and answer for
/// a Torznab server, which needs neither.
pub(crate) fn check(file: &Definition) -> Checked<(Kind, Option<Declared>)> {
    if file.schema != 1 {
        return unsupported("schema", &file.schema.to_string());
    }
    if !is_id(&file.id) {
        return Err(Invalid::new(messages::BAD_ID));
    }
    text("name", &file.name, 60, true)?;
    text("version", &file.version, 20, false)?;
    text("description", &file.description, 500, false)?;
    text("test_query", &file.test_query, 200, false)?;
    if !file.homepage.is_empty() && !is_http_url(&file.homepage) {
        return Err(not_valid("homepage"));
    }
    if !matches!(file.prefer.as_str(), "" | "magnet" | "torrent") {
        return unsupported("prefer", &file.prefer);
    }
    let kind = match file.kind.as_str() {
        "torznab" => return check_torznab(file).map(|()| (Kind::Torznab, None)),
        "json" => Kind::Json,
        "rss" => Kind::Rss,
        other => return unsupported("type", other),
    };
    if !matches!(file.matching.as_str(), "" | "local") {
        return unsupported("match", &file.matching);
    }
    let settings = check_settings(file.settings.as_deref().unwrap_or_default())?;
    for (name, value) in file.categories.iter().flatten() {
        if Category::parse(name).is_none() {
            return unsupported("categories", name);
        }
        text(&format!("categories.{name}"), value, 200, false)?;
    }
    let Some(request) = &file.request else {
        return Err(Invalid::with(messages::MISSING, &["request.url"]));
    };
    let url = check_url(request, file.matching == "local", &settings)?;
    let headers = check_headers(request, &settings)?;
    text("request.strip", &request.strip, 64, false)?;
    let Some(response) = &file.response else {
        return Err(Invalid::new(messages::NO_TITLE));
    };
    let declared = Declared {
        url,
        headers,
        answer: check_response(kind, response)?,
    };
    Ok((kind, Some(declared)))
}

fn unsupported<T>(field: &str, value: &str) -> Checked<T> {
    Err(Invalid::with(messages::UNSUPPORTED, &[field, value]))
}

fn not_valid(field: &str) -> Invalid {
    Invalid::with(messages::NOT_VALID, &[field])
}

fn too_long<T>(field: &str) -> Checked<T> {
    Err(Invalid::with(messages::TOO_LONG, &[field]))
}

fn check_torznab(file: &Definition) -> Checked {
    let field = if file.request.is_some() {
        "request"
    } else if file.response.is_some() {
        "response"
    } else if file.settings.is_some() {
        "settings"
    } else if file.categories.is_some() {
        "categories"
    } else if !file.matching.is_empty() {
        "match"
    } else {
        return Ok(());
    };
    Err(Invalid::with(messages::CANNOT_HAVE, &["torznab", field]))
}

/// Checks a text that is shown; `most` counts characters.
fn text(field: &str, text: &str, most: usize, required: bool) -> Checked {
    if required && text.trim().is_empty() {
        return Err(Invalid::with(messages::MISSING, &[field]));
    }
    if text.chars().count() > most {
        return too_long(field);
    }
    if !is_printable(text) {
        return Err(not_valid(field));
    }
    Ok(())
}

pub(crate) fn is_printable(text: &str) -> bool {
    !text.chars().any(char::is_control)
}

pub(crate) fn is_http_url(text: &str) -> bool {
    text.len() <= MAX_URL
        && is_printable(text)
        && !text.contains(' ')
        && Url::parse(text).is_ok_and(|url| {
            matches!(url.scheme.as_str(), "http" | "https")
                && !url.host.is_empty()
                && url.opaque.is_empty()
        })
}

fn is_id(id: &str) -> bool {
    (2..=40).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

fn check_settings(list: &[Setting]) -> Checked<BTreeSet<&str>> {
    if list.len() > 10 {
        return too_long("settings");
    }
    let mut known = BTreeSet::new();
    for setting in list {
        let id = setting.id.as_str();
        let good = (1..=32).contains(&id.len())
            && id.starts_with(|c: char| c.is_ascii_lowercase())
            && id
                .bytes()
                .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_'));
        if !good || !known.insert(id) {
            return Err(not_valid(&format!("settings.{id}")));
        }
        text(&format!("settings.{id}.label"), &setting.label, 60, true)?;
    }
    Ok(known)
}

fn is_known_setting(variable: &str, settings: &BTreeSet<&str>) -> bool {
    let id = variable.strip_prefix("setting:");
    id.is_some_and(|id| settings.contains(id))
}

fn check_url(request: &Request, local: bool, settings: &BTreeSet<&str>) -> Checked<Template> {
    let bad = || Invalid::new(messages::BAD_ADDRESS);
    let raw = request.url.as_str();
    if raw.is_empty() {
        return Err(Invalid::with(messages::MISSING, &["request.url"]));
    }
    if raw.len() > MAX_URL || !is_printable(raw) || raw.contains([' ', '#', '\\']) {
        return Err(bad());
    }
    let template = Template::parse(raw).ok_or_else(bad)?;
    let mut has_keyword = false;
    for variable in template.variables() {
        if is_known_setting(variable, settings) {
            continue;
        }
        match variable.as_str() {
            "query" => has_keyword = true,
            "limit" | "page" | "category" => {}
            unknown => return Err(Invalid::with(messages::UNKNOWN_VARIABLE, &[unknown])),
        }
    }
    if local && has_keyword {
        return Err(Invalid::new(messages::KEYWORD_NOT_USED));
    }
    if !local && !has_keyword {
        return Err(Invalid::new(messages::KEYWORD_MISSING));
    }
    let Some(rest) = raw.strip_prefix("https://") else {
        return Err(Invalid::new(messages::NEEDS_HTTPS));
    };

    // The host is what stands there: no variable, no user name, nothing that a
    // value could change
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    let from_variable = || Invalid::new(messages::HOST_FROM_VARIABLE);
    let is_address = || Invalid::new(messages::HOST_IS_ADDRESS);
    if authority.contains(['{', '}']) {
        return Err(from_variable());
    }
    if authority.contains('@') {
        return Err(bad());
    }
    if authority.starts_with('[') {
        return Err(is_address());
    }
    let host = match authority.rsplit_once(':') {
        None => authority,
        Some((host, _)) if host.contains(':') => return Err(bad()),
        Some((host, "")) => host,
        Some((host, port)) => match port.parse::<u16>() {
            Ok(1..) => host,
            _ => return Err(bad()),
        },
    };
    if !is_host_name(host) || host_ip(host.strip_suffix('.').unwrap_or(host)).is_some() {
        return Err(is_address());
    }

    // Whatever the variables are, it must be a request to the same host
    let filled = template.fill(|_| escape("a.b-c/d?e#f", Part::Query));
    let same_host = Url::parse(&filled).is_ok_and(|url| {
        url.scheme == "https"
            && url.user.is_none()
            && url.opaque.is_empty()
            && url.hostname().eq_ignore_ascii_case(host)
    });
    if !same_host {
        return Err(from_variable());
    }
    Ok(template)
}

/// Whether this is a name in the form DNS has them, and not this machine's
/// own.
fn is_host_name(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    host != "localhost"
        && !host.ends_with(".localhost")
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

fn check_headers(request: &Request, settings: &BTreeSet<&str>) -> Checked<Vec<(String, Template)>> {
    if request.headers.len() > 10 {
        return too_long("request.headers");
    }
    let mut headers = Vec::new();
    for (name, value) in &request.headers {
        let bad = || not_valid(&format!("request.headers.{name}"));
        if !is_header_name(name) {
            return Err(bad());
        }
        if !may_set(&name.to_ascii_lowercase()) {
            return Err(Invalid::with(messages::HEADER_NOT_ALLOWED, &[name]));
        }
        if value.len() > MAX_VALUE || !is_printable(value) {
            return Err(bad());
        }
        let template = Template::parse(value).ok_or_else(bad)?;
        let unknown = template
            .variables()
            .find(|variable| !is_known_setting(variable, settings));
        if let Some(unknown) = unknown {
            return Err(Invalid::with(messages::UNKNOWN_VARIABLE, &[unknown]));
        }
        headers.push((name.clone(), template));
    }
    Ok(headers)
}

fn is_header_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&c))
}

/// The other headers belong to the connection, to a proxy, or to Download
/// Center. In lower case.
fn may_set(name: &str) -> bool {
    !name.starts_with("proxy-")
        && !name.starts_with("x-forwarded-")
        && !matches!(
            name,
            "host"
                | "cookie"
                | "cookie2"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "keep-alive"
                | "upgrade"
                | "te"
                | "trailer"
                | "expect"
                | "forwarded"
                | "user-agent"
                | "accept-encoding"
        )
}

fn check_response(kind: Kind, response: &Response) -> Checked<Mapping> {
    if kind == Kind::Rss && !response.items.is_empty() {
        let arguments = ["rss", "response.items"];
        return Err(Invalid::with(messages::CANNOT_HAVE, &arguments));
    }
    let bad_path = |path: &str| Invalid::with(messages::BAD_PATH, &[path]);
    let mut answer = Mapping::default();
    if !response.items.is_empty() {
        answer.items = mapping::path(&response.items).ok_or_else(|| bad_path(&response.items))?;
    }
    if response.require.len() > 10 {
        return too_long("response.require");
    }
    for name in &response.require {
        let source = answer.source(kind, name).ok_or_else(|| bad_path(name))?;
        answer.require.push(source);
    }
    let fields = &response.fields;
    if fields.title.is_none() {
        return Err(Invalid::new(messages::NO_TITLE));
    }
    if fields.infohash.is_none() && fields.magnet.is_none() && fields.torrent.is_none() {
        return Err(Invalid::new(messages::NO_LINK));
    }
    for (name, field) in fields.iter() {
        check_field(kind, name, field, &mut answer)?;
    }
    Ok(answer)
}

fn check_field(kind: Kind, name: &str, field: &Field, answer: &mut Mapping) -> Checked {
    let bad = || not_valid(&format!("response.fields.{name}"));
    let from = field.from.as_str();
    if from.is_empty() || from.len() > 512 || !is_printable(from) {
        return Err(bad());
    }
    let replace = match field.replace.as_deref() {
        None => None,
        Some([old, new])
            if !old.is_empty()
                && [old, new]
                    .iter()
                    .all(|text| text.len() <= 200 && is_printable(text)) =>
        {
            Some((old.clone(), new.clone()))
        }
        Some(_) => return Err(not_valid(&format!("response.fields.{name}.replace"))),
    };
    if !from.contains(['{', '}']) {
        let source = answer
            .source(kind, from)
            .ok_or_else(|| Invalid::with(messages::BAD_PATH, &[from]))?;
        answer.set(name, mapping::Value::direct(source, replace));
        return Ok(());
    }
    let template = Template::parse(from).ok_or_else(bad)?;
    if !(1..=10).contains(&template.variables().count()) {
        return Err(bad());
    }
    for variable in template.variables() {
        if answer.source(kind, variable).is_none() {
            return Err(Invalid::with(messages::UNKNOWN_VARIABLE, &[variable]));
        }
    }
    let template = template.map(|variable| answer.source(kind, &variable).unwrap_or_default());
    answer.set(name, mapping::Value::template(template, replace));
    Ok(())
}
