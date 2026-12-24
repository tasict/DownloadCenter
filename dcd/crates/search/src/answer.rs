//! Reads what a source has answered.

use std::collections::BTreeSet;
use std::fmt;

use dcd_compat::json::{self, Any, AnyRef, ReadError};
use dcd_compat::url::Url;

use crate::definition::first_value;
use crate::feed;
use crate::hit::Hit;
use crate::mapping::{Mapping, Raw, Source};
use crate::plugin::{Kind, Plugin};

/// Entries looked at in one answer, the ones that are no results included.
pub(crate) const MAX_ITEMS: usize = 5000;

/// Why an answer gives no results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AnswerError {
    /// It is not what the plugin says.
    Unreadable,
    /// The `<error>` of a Torznab server.
    Torznab { code: i64, text: String },
}

impl fmt::Display for AnswerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AnswerError::Unreadable => f.write_str("the answer cannot be read"),
            AnswerError::Torznab { code, .. } => write!(f, "torznab error {code}"),
        }
    }
}

impl std::error::Error for AnswerError {}

impl Plugin {
    /// Reads every usable result of an answer, in the source's order. `base` is
    /// where the answer came from, for the relative addresses in it.
    ///
    /// They do not depend on the keyword or on the category, so those of a
    /// catalogue can be kept for the next search; [`Plugin::select`] picks
    /// what a search wants.
    ///
    /// Only the results are kept while it is read, not the document as a tree:
    /// that could be fifty times as large.
    pub(crate) fn read_answer(
        &self,
        body: &[u8],
        base: &str,
        is_public: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Hit>, AnswerError> {
        let base = Url::parse(base).ok();
        let mut hits = Vec::new();
        let mut add = |raw: Raw| hits.extend(self.hit(&raw, base.as_ref(), is_public));
        match (self.kind(), self.mapping()) {
            (Kind::Torznab, _) => feed::read(body, |item| add(item.torznab()))?,
            (Kind::Json, Some(mapping)) => self.read_json(body, mapping, add)?,
            (Kind::Rss, Some(mapping)) => feed::read(body, |item| {
                let get = |slot: usize| match mapping.sources.get(slot) {
                    Some(Source::Feed(name)) => item.get(name).to_owned(),
                    _ => String::new(),
                };
                if let Some(raw) = mapping.read(&get, self.categories()) {
                    add(raw);
                }
            })?,
            _ => return Err(AnswerError::Unreadable),
        }
        Ok(hits)
    }

    fn read_json(
        &self,
        body: &[u8],
        mapping: &Mapping,
        mut add: impl FnMut(Raw),
    ) -> Result<(), AnswerError> {
        // Servers write notices behind the JSON; what is behind the first value
        // was never looked at
        let (first, _) = first_value(body);
        let mut document = Any::default();
        match json::decode(first, &mut document) {
            // A number too large for a double is only text here
            Ok(()) | Err(ReadError::Type(_)) => {}
            Err(ReadError::Syntax(_)) => return Err(AnswerError::Unreadable),
        }
        let mut found = [None];
        find(document.value(), &[(0, &mapping.items)], &mut found);
        let list = found[0].and_then(AnyRef::items);
        let list = list.ok_or(AnswerError::Unreadable)?;

        let paths: Vec<(usize, &[String])> = mapping
            .sources
            .iter()
            .enumerate()
            .filter_map(|(slot, source)| match source {
                Source::Path(path) => Some((slot, path.as_slice())),
                Source::Feed(_) => None,
            })
            .collect();
        let mut values = Vec::new();
        for entry in list.take(MAX_ITEMS) {
            values.clear();
            values.resize(mapping.sources.len(), None);
            find(entry, &paths, &mut values);
            let get = |slot: usize| {
                let value = values.get(slot).copied().flatten();
                value.map(scalar).unwrap_or_default()
            };
            if let Some(raw) = mapping.read(&get, self.categories()) {
                add(raw);
            }
        }
        Ok(())
    }
}

/// Finds the values at the ends of several paths, going through the value once
/// for all of them. As deep as the longest path.
fn find<'a>(value: AnyRef<'a>, paths: &[(usize, &[String])], found: &mut [Option<AnyRef<'a>>]) {
    let mut deeper = false;
    for (slot, path) in paths {
        // A name that is there twice means its last value
        found[*slot] = path.is_empty().then_some(value);
        deeper |= !path.is_empty();
    }
    if !deeper {
        return;
    }
    let mut enter = |matches: &dyn Fn(&str) -> bool, value: AnyRef<'a>| {
        let below: Vec<(usize, &[String])> = paths
            .iter()
            .filter_map(|(slot, path)| match path.split_first() {
                Some((name, rest)) if matches(name) => Some((*slot, rest)),
                _ => None,
            })
            .collect();
        if !below.is_empty() {
            find(value, &below, found);
        }
    };
    if let Some(members) = value.members() {
        for (name, value) in members {
            enter(&|wanted| wanted == name, value);
        }
    } else if let Some(items) = value.items() {
        let places = paths
            .iter()
            .filter_map(|(_, path)| path.first()?.parse().ok());
        let places: BTreeSet<usize> = places.collect();
        let end = places.last().map_or(0, |last| last.saturating_add(1));
        for (place, value) in items.take(end).enumerate() {
            if places.contains(&place) {
                enter(&|wanted| wanted.parse() == Ok(place), value);
            }
        }
    }
}

/// A value as text: a number as it is written, and of a list the first value
/// that is no list or object itself.
fn scalar(value: AnyRef<'_>) -> String {
    let simple = |value: AnyRef<'_>| match value.as_str() {
        Some(text) => Some(text.into_owned()),
        None if value.as_bool().is_some() || value.as_f64().is_some() => Some(value.to_string()),
        None => None,
    };
    let of_list = || value.items()?.find_map(simple);
    simple(value).or_else(of_list).unwrap_or_default()
}
