//! The plugin file: what can be in it, and how it is read and written.

use std::collections::BTreeMap;

use dcd_compat::json::{self, Any, AnyRef, ReadError};
use serde::{Serialize, Serializer};

use crate::error::Invalid;
use crate::messages;

/// The largest plugin file, in bytes.
pub(crate) const MAX_SIZE: usize = 64 << 10;

/// The names are the ones of the file, which may have no other.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Definition {
    pub schema: i64,
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub homepage: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// Empty when the site looks for the keyword, `local` when the source has
    /// no search: its whole catalogue is fetched and looked through here.
    #[serde(rename = "match", skip_serializing_if = "String::is_empty")]
    pub matching: String,
    /// `torrent` for a source whose torrents live from web seeds: a magnet link
    /// would never get the list of files, so none is offered when there is a
    /// `.torrent`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prefer: String,
    #[serde(skip_serializing_if = "is_false")]
    pub webseed: bool,
    /// Only of a built-in source; what an administrator adds starts disabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<Request>,
    #[serde(skip_serializing_if = "is_unset")]
    pub settings: Option<Vec<Setting>>,
    #[serde(skip_serializing_if = "is_unset")]
    pub categories: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub test_query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<Response>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Request {
    pub url: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Characters of the keyword that become spaces, for sites that take them
    /// as operators.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub strip: String,
}

/// A value the administrator fills in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Setting {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "is_false")]
    pub secret: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub required: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Response {
    /// The path of the list of results in JSON.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub items: String,
    /// Values without which an entry of the list is no result.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub require: Vec<String>,
    pub fields: Fields,
}

/// Where the parts of a result are in an entry of the list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Fields {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<Field>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<Field>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub infohash: Option<Field>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub magnet: Option<Field>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub torrent: Option<Field>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<Field>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<Field>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seeders: Option<Field>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leechers: Option<Field>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<Field>,
}

/// The name of a value, or a template. A file has just that text when nothing
/// is to be replaced in the value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Field {
    pub from: String,
    /// What to replace once, and by what.
    pub replace: Option<Vec<String>>,
}

impl Serialize for Field {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Long<'a> {
            from: &'a str,
            replace: &'a [String],
        }
        match &self.replace {
            None => out.serialize_str(&self.from),
            Some(replace) => Long {
                from: &self.from,
                replace,
            }
            .serialize(out),
        }
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

/// An empty list or map is not written, but it is there when it is read.
fn is_unset<T>(list: &Option<T>) -> bool
where
    for<'a> &'a T: IntoIterator,
{
    list.as_ref()
        .is_none_or(|list| list.into_iter().next().is_none())
}

impl Definition {
    /// The file as it is stored and handed out.
    pub(crate) fn to_file(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        // As 1.x wrote them; they cannot be anywhere but in a string
        let text = text
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        Ok(text.into_bytes())
    }

    /// Reads a file. A field nobody knows is refused, not skipped: what it was
    /// written for would silently not happen.
    pub(crate) fn read(text: &[u8]) -> Result<Definition, Invalid> {
        if text.len() > MAX_SIZE {
            return Err(Invalid::new(messages::PLUGIN_TOO_LARGE));
        }
        let (first, rest) = first_value(text);
        let mut value = Any::default();
        match json::decode(first, &mut value) {
            // About a number too large for a double, which no field takes
            Ok(()) | Err(ReadError::Type(_)) => {}
            Err(ReadError::Syntax(e)) => {
                return Err(Invalid::with(messages::NOT_JSON, &[&e.to_string()]));
            }
        }
        let mut definition = Definition::default();
        definition.take(value.value())?;
        if !rest.trim_ascii().is_empty() {
            return Err(Invalid::with(
                messages::NOT_JSON,
                &["data after the object"],
            ));
        }
        Ok(definition)
    }

    fn take(&mut self, value: AnyRef<'_>) -> Result<(), Invalid> {
        const NAMES: &[&str] = &[
            "schema",
            "id",
            "name",
            "version",
            "description",
            "homepage",
            "type",
            "match",
            "prefer",
            "webseed",
            "default_enabled",
            "request",
            "settings",
            "categories",
            "test_query",
            "response",
        ];
        members(value, "", NAMES, |name, value| match name {
            "schema" => integer(value, name, &mut self.schema),
            "id" => string(value, name, &mut self.id),
            "name" => string(value, name, &mut self.name),
            "version" => string(value, name, &mut self.version),
            "description" => string(value, name, &mut self.description),
            "homepage" => string(value, name, &mut self.homepage),
            "type" => string(value, name, &mut self.kind),
            "match" => string(value, name, &mut self.matching),
            "prefer" => string(value, name, &mut self.prefer),
            "webseed" => boolean(value, name, &mut self.webseed),
            "default_enabled" => optional(value, &mut self.default_enabled, |value, into| {
                boolean(value, name, into)
            }),
            "request" => optional(value, &mut self.request, |value, into| into.take(value)),
            "settings" => optional(value, &mut self.settings, |value, into| {
                *into = list(value, name, |value| {
                    let mut setting = Setting::default();
                    setting.take(value)?;
                    Ok(setting)
                })?;
                Ok(())
            }),
            "categories" => optional(value, &mut self.categories, |value, into| {
                texts(value, name, into)
            }),
            "test_query" => string(value, name, &mut self.test_query),
            _ => optional(value, &mut self.response, |value, into| into.take(value)),
        })
    }
}

impl Request {
    fn take(&mut self, value: AnyRef<'_>) -> Result<(), Invalid> {
        const NAMES: &[&str] = &["url", "headers", "strip"];
        members(value, "request", NAMES, |name, value| match name {
            "url" => string(value, "request.url", &mut self.url),
            "headers" if value.is_null() => {
                self.headers.clear();
                Ok(())
            }
            "headers" => texts(value, "request.headers", &mut self.headers),
            _ => string(value, "request.strip", &mut self.strip),
        })
    }
}

impl Setting {
    fn take(&mut self, value: AnyRef<'_>) -> Result<(), Invalid> {
        const NAMES: &[&str] = &["id", "label", "secret", "required"];
        members(value, "settings", NAMES, |name, value| match name {
            "id" => string(value, "settings.id", &mut self.id),
            "label" => string(value, "settings.label", &mut self.label),
            "secret" => boolean(value, "settings.secret", &mut self.secret),
            _ => boolean(value, "settings.required", &mut self.required),
        })
    }
}

impl Response {
    fn take(&mut self, value: AnyRef<'_>) -> Result<(), Invalid> {
        const NAMES: &[&str] = &["items", "require", "fields"];
        members(value, "response", NAMES, |name, value| match name {
            "items" => string(value, "response.items", &mut self.items),
            "require" if value.is_null() => {
                self.require.clear();
                Ok(())
            }
            "require" => {
                self.require = strings(value, "response.require")?;
                Ok(())
            }
            _ => self.fields.take(value),
        })
    }
}

impl Fields {
    fn take(&mut self, value: AnyRef<'_>) -> Result<(), Invalid> {
        const NAMES: &[&str] = &[
            "title", "size", "infohash", "magnet", "torrent", "page", "date", "seeders",
            "leechers", "category",
        ];
        members(value, "response.fields", NAMES, |name, value| {
            let field = match name {
                "title" => &mut self.title,
                "size" => &mut self.size,
                "infohash" => &mut self.infohash,
                "magnet" => &mut self.magnet,
                "torrent" => &mut self.torrent,
                "page" => &mut self.page,
                "date" => &mut self.date,
                "seeders" => &mut self.seeders,
                "leechers" => &mut self.leechers,
                _ => &mut self.category,
            };
            optional(value, field, |value, into| into.take(value, name))
        })
    }

    /// The fields that are there, with their names.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&'static str, &Field)> {
        [
            ("title", &self.title),
            ("size", &self.size),
            ("infohash", &self.infohash),
            ("magnet", &self.magnet),
            ("torrent", &self.torrent),
            ("page", &self.page),
            ("date", &self.date),
            ("seeders", &self.seeders),
            ("leechers", &self.leechers),
            ("category", &self.category),
        ]
        .into_iter()
        .filter_map(|(name, field)| Some((name, field.as_ref()?)))
    }
}

impl Field {
    fn take(&mut self, value: AnyRef<'_>, name: &str) -> Result<(), Invalid> {
        let at = format!("response.fields.{name}");
        *self = Field::default();
        if value.as_str().is_some() {
            return string(value, &at, &mut self.from);
        }
        members(value, &at, &["from", "replace"], |name, value| match name {
            "from" => string(value, &format!("{at}.from"), &mut self.from),
            _ => optional(value, &mut self.replace, |value, into| {
                *into = strings(value, &format!("{at}.replace"))?;
                Ok(())
            }),
        })
    }
}

/// Cuts a text behind its first JSON value. Whether that is JSON is still to
/// be checked: brackets are only counted here.
pub(crate) fn first_value(text: &[u8]) -> (&[u8], &[u8]) {
    let blank = |c: &u8| matches!(c, b' ' | b'\t' | b'\r' | b'\n');
    let start = text.iter().position(|c| !blank(c)).unwrap_or(text.len());
    let mut depth = 0usize;
    let mut at = start;
    while let Some(c) = text.get(at) {
        at += 1;
        match c {
            b'"' => {
                while let Some(c) = text.get(at) {
                    at += 1;
                    match c {
                        b'"' => break,
                        b'\\' => at += 1,
                        _ => {}
                    }
                }
            }
            b'{' | b'[' => {
                depth += 1;
                continue;
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ if depth > 0 => continue,
            _ => {
                while text.get(at).is_some_and(|c| !blank(c)) {
                    at += 1;
                }
            }
        }
        if depth == 0 {
            break;
        }
    }
    text.split_at(at.min(text.len()))
}

/// Reads an object, member by member; `null` is an object without any.
fn members(
    value: AnyRef<'_>,
    at: &str,
    names: &[&'static str],
    mut take: impl FnMut(&'static str, AnyRef<'_>) -> Result<(), Invalid>,
) -> Result<(), Invalid> {
    if value.is_null() {
        return Ok(());
    }
    let Some(list) = value.members() else {
        return Err(mismatch(value, at, "object"));
    };
    for (name, value) in list {
        let known = names.iter().find(|known| **known == name);
        let known = known.or_else(|| names.iter().find(|known| same_letters(known, &name)));
        let Some(known) = known else {
            let name = format!("{name:?}");
            return Err(Invalid::with(messages::UNKNOWN_FIELD, &[&name]));
        };
        take(known, value)?;
    }
    Ok(())
}

/// Letter case does not count in a name, and two characters beyond ASCII are
/// letters in another case too.
fn same_letters(known: &str, name: &str) -> bool {
    let fold = |c: char| match c {
        '\u{17f}' => 's',
        '\u{212a}' => 'k',
        _ => c.to_ascii_lowercase(),
    };
    known.chars().eq(name.chars().map(fold))
}

fn mismatch(value: AnyRef<'_>, at: &str, wanted: &str) -> Invalid {
    let found = if value.as_str().is_some() {
        "string"
    } else if value.items().is_some() {
        "array"
    } else if value.members().is_some() {
        "object"
    } else if value.as_bool().is_some() {
        "bool"
    } else {
        "number"
    };
    let place = if at.is_empty() {
        "a value".to_owned()
    } else {
        format!("field {at}")
    };
    let text = format!("cannot unmarshal {found} into {place} of type {wanted}");
    Invalid::with(messages::NOT_JSON, &[&text])
}

fn string(value: AnyRef<'_>, at: &str, into: &mut String) -> Result<(), Invalid> {
    if value.is_null() {
        return Ok(());
    }
    let text = value
        .as_str()
        .ok_or_else(|| mismatch(value, at, "string"))?;
    *into = text.into_owned();
    Ok(())
}

fn boolean(value: AnyRef<'_>, at: &str, into: &mut bool) -> Result<(), Invalid> {
    if value.is_null() {
        return Ok(());
    }
    *into = value.as_bool().ok_or_else(|| mismatch(value, at, "bool"))?;
    Ok(())
}

fn integer(value: AnyRef<'_>, at: &str, into: &mut i64) -> Result<(), Invalid> {
    if value.is_null() {
        return Ok(());
    }
    let number = value.as_f64().and_then(|_| value.to_string().parse().ok());
    *into = number.ok_or_else(|| mismatch(value, at, "int"))?;
    Ok(())
}

/// `null` takes the value away.
fn optional<T: Default>(
    value: AnyRef<'_>,
    into: &mut Option<T>,
    take: impl FnOnce(AnyRef<'_>, &mut T) -> Result<(), Invalid>,
) -> Result<(), Invalid> {
    if value.is_null() {
        *into = None;
        return Ok(());
    }
    take(value, into.get_or_insert_default())
}

fn list<T>(
    value: AnyRef<'_>,
    at: &str,
    take: impl FnMut(AnyRef<'_>) -> Result<T, Invalid>,
) -> Result<Vec<T>, Invalid> {
    let items = value.items().ok_or_else(|| mismatch(value, at, "list"))?;
    items.map(take).collect()
}

fn strings(value: AnyRef<'_>, at: &str) -> Result<Vec<String>, Invalid> {
    list(value, at, |value| {
        let mut text = String::new();
        string(value, at, &mut text)?;
        Ok(text)
    })
}

fn texts(value: AnyRef<'_>, at: &str, into: &mut BTreeMap<String, String>) -> Result<(), Invalid> {
    let Some(list) = value.members() else {
        return Err(mismatch(value, at, "object"));
    };
    for (name, value) in list {
        let mut text = String::new();
        string(value, at, &mut text)?;
        into.insert(name.into_owned(), text);
    }
    Ok(())
}
