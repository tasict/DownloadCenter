//! Which values of an answer make a result, as the plugin file says it.

use std::collections::BTreeMap;

use dcd_compat::text::lower;
use dcd_compat::url::{Part, escape};

use crate::category::Category;
use crate::feed::Name;
use crate::plugin::Kind;
use crate::template::Template;

/// No field can use more of a value than this, in bytes, but a plugin file can
/// put the same one into every field many times.
const MAX_VALUE: usize = 64 << 10;

/// A value of an entry, by its place in [`Mapping::sources`].
type Slot = usize;

/// The mapping of a plugin file. Every value it names is there once, so that an
/// entry is looked through once for all of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mapping {
    /// Where the list is in JSON.
    pub items: Vec<String>,
    pub sources: Vec<Source>,
    /// Without these an entry is no result.
    pub require: Vec<Slot>,
    title: Option<Value>,
    size: Option<Value>,
    infohash: Option<Value>,
    magnet: Option<Value>,
    torrent: Option<Value>,
    page: Option<Value>,
    date: Option<Value>,
    seeders: Option<Value>,
    leechers: Option<Value>,
    category: Option<Value>,
}

/// Where a value is in an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// The names on the way to it in JSON.
    Path(Vec<String>),
    Feed(Name),
}

/// How the text of a field is made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Value {
    from: From,
    replace: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum From {
    Source(Slot),
    Template(Template<Slot>),
}

/// The texts of an entry, before anything of it is checked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Raw {
    pub title: String,
    pub size: String,
    pub infohash: String,
    pub magnet: String,
    pub torrent: String,
    pub page: String,
    pub date: String,
    pub seeders: String,
    pub leechers: String,
    /// Seeders and leechers together, from Torznab servers.
    pub peers: String,
    /// `None` when the source does not say.
    pub category: Option<Category>,
}

/// The names in a path, `None` when it is none. A number is the place in a
/// list.
pub(crate) fn path(text: &str) -> Option<Vec<String>> {
    let good = |name: &str| {
        (1..=100).contains(&name.chars().count())
            && !name
                .chars()
                .any(|c| matches!(c, '{' | '}' | ' ' | '\0'..='\x1f' | '\x7f'))
    };
    let names: Vec<&str> = text.split('.').collect();
    (names.len() <= 10 && names.iter().all(|name| good(name)))
        .then(|| names.into_iter().map(str::to_owned).collect())
}

impl Value {
    pub(crate) fn direct(source: Slot, replace: Option<(String, String)>) -> Value {
        Value {
            from: From::Source(source),
            replace,
        }
    }

    pub(crate) fn template(template: Template<Slot>, replace: Option<(String, String)>) -> Value {
        Value {
            from: From::Template(template),
            replace,
        }
    }

    /// In an address every value is escaped, and one that is missing leaves no
    /// address at all.
    fn text(&self, get: &dyn Fn(Slot) -> String, address: bool) -> String {
        let text = match &self.from {
            From::Source(source) => get(*source),
            From::Template(template) => {
                let (mut missing, mut found) = (false, false);
                let text = template.fill(|source| {
                    let value = get(*source);
                    let value = value.trim();
                    missing |= value.is_empty();
                    found |= !value.is_empty();
                    match address {
                        true => escape(value, Part::Segment),
                        false => value.to_owned(),
                    }
                });
                if !found || address && missing {
                    return String::new();
                }
                text
            }
        };
        match &self.replace {
            Some((old, new)) => text.replacen(old, new, 1),
            None => text,
        }
    }
}

impl Mapping {
    /// The slot of a value, a new one when it is not named yet; `None` when
    /// answers of this kind cannot have it.
    pub(crate) fn source(&mut self, kind: Kind, name: &str) -> Option<Slot> {
        let source = match kind {
            Kind::Rss => Source::Feed(Name::parse(name)?),
            _ => Source::Path(path(name)?),
        };
        let known = self.sources.iter().position(|known| *known == source);
        Some(known.unwrap_or_else(|| {
            self.sources.push(source);
            self.sources.len() - 1
        }))
    }

    /// Sets the field of this name.
    pub(crate) fn set(&mut self, name: &str, value: Value) {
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
        *field = Some(value);
    }

    /// Reads the fields of an entry whose values `get` knows; `None` when one
    /// that is required is missing. `categories` has the plugin's names for
    /// ours.
    pub(crate) fn read(
        &self,
        get: &dyn Fn(Slot) -> String,
        categories: &BTreeMap<String, String>,
    ) -> Option<Raw> {
        if !self.require.iter().all(|slot| is_set(&get(*slot))) {
            return None;
        }
        let get = |slot| {
            let mut value = get(slot);
            value.truncate(value.floor_char_boundary(MAX_VALUE));
            value
        };
        let text = |value: &Option<Value>| value.as_ref().map(|v| v.text(&get, false));
        let address = |value: &Option<Value>| value.as_ref().map(|v| v.text(&get, true));
        Some(Raw {
            title: text(&self.title).unwrap_or_default(),
            size: text(&self.size).unwrap_or_default(),
            infohash: text(&self.infohash).unwrap_or_default(),
            magnet: address(&self.magnet).unwrap_or_default(),
            torrent: address(&self.torrent).unwrap_or_default(),
            page: address(&self.page).unwrap_or_default(),
            date: text(&self.date).unwrap_or_default(),
            seeders: text(&self.seeders).unwrap_or_default(),
            leechers: text(&self.leechers).unwrap_or_default(),
            peers: String::new(),
            category: text(&self.category).map(|value| {
                let value = lower(value.trim());
                let same = |c: &Category| {
                    let name = categories.get(c.name());
                    name.is_some_and(|name| !value.is_empty() && lower(name) == value)
                };
                Category::ALL
                    .into_iter()
                    .find(same)
                    .unwrap_or(Category::Other)
            }),
        })
    }
}

/// Whether a required value is there: not `false`, not a zero, not empty.
fn is_set(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty() && text != "false" && crate::value::float(text) != Some(0.0)
}
