//! RSS 2.0, RSS 1.0, Atom and what Torznab servers answer.
//!
//! The document is read once from its start to its end and only what a result
//! can use is kept. Everything a stranger can make large has a limit, and
//! nothing is looked for more than once per element: declarations of
//! namespaces and attributes are taken as they come.

use std::borrow::Cow;
use std::collections::HashMap;

use dcd_compat::text::lossy;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::answer::{AnswerError, MAX_ITEMS};
use crate::category::Category;
use crate::entities;
use crate::mapping::Raw;

const ATOM: &str = "http://www.w3.org/2005/Atom";
const RSS1: &str = "http://purl.org/rss/1.0/";
/// The text of an element, in bytes. What is longer is of no use here.
const MAX_TEXT: usize = 64 << 10;
/// Elements in an item.
const MAX_CHILDREN: usize = 200;
/// Elements within each other.
const MAX_DEPTH: usize = 64;

type Read<T> = Result<T, AnswerError>;

/// A value of an item as plugin files name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Name {
    Title,
    Link,
    Guid,
    PubDate,
    EnclosureUrl,
    EnclosureLength,
    /// A `torznab:attr` or `newznab:attr` with this name.
    Attr(String),
    /// The first element with this name, whatever its namespace.
    Element(String),
}

impl Name {
    pub(crate) fn parse(name: &str) -> Option<Name> {
        Some(match name {
            "title" => Name::Title,
            "link" => Name::Link,
            "guid" => Name::Guid,
            "pubDate" => Name::PubDate,
            "enclosure.url" => Name::EnclosureUrl,
            "enclosure.length" => Name::EnclosureLength,
            _ => {
                let (kind, name) = name.split_once(':')?;
                let good = (1..=64).contains(&name.len())
                    && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'));
                match kind {
                    "attr" if good => Name::Attr(name.to_owned()),
                    "ns" if good => Name::Element(name.to_owned()),
                    _ => return None,
                }
            }
        })
    }
}

/// An `<item>` or `<entry>`: the elements directly in it.
#[derive(Debug, Default)]
pub(crate) struct Item(Vec<Element>);

#[derive(Debug, Default)]
struct Element {
    name: String,
    /// It is of RSS or Atom itself, not of an extension.
    plain: bool,
    attributes: Attributes,
    /// All the text in it, that of the elements in it included.
    text: String,
}

/// The attributes a result can use; the first one counts when there are two.
#[derive(Debug, Default)]
struct Attributes([Option<String>; 8]);

impl Attributes {
    const NAMES: [&str; 8] = [
        "name", "value", "url", "length", "href", "rel", "type", "code",
    ];

    fn get(&self, name: &str) -> &str {
        let at = Attributes::NAMES.iter().position(|known| *known == name);
        let value = at.and_then(|at| self.0[at].as_deref());
        value.unwrap_or_default().trim()
    }
}

/// Reads a document and gives every item to `take`, in its order. A document
/// that is an `<error>` is an error, one that is no feed too.
pub(crate) fn read(document: &[u8], mut take: impl FnMut(Item)) -> Read<()> {
    let document = decode(document)?;
    let mut reader = Reader::from_str(&document);
    reader.config_mut().expand_empty_elements = true;
    reader.config_mut().check_comments = true;
    let mut state = State::default();
    loop {
        let event = reader.read_event().map_err(|_| AnswerError::Unreadable)?;
        if !matches!(event, Event::Text(_) | Event::GeneralRef(_)) {
            state.in_text = false;
        }
        match event {
            Event::Start(start) => state.start(&start)?,
            Event::End(_) => {
                if let Some(item) = state.end() {
                    take(item);
                    state.items += 1;
                    if state.items == MAX_ITEMS {
                        return Ok(());
                    }
                }
            }
            Event::Text(text) => {
                // An end of CDATA without a start
                if text.contains("]]>") {
                    return Err(AnswerError::Unreadable);
                }
                let text = expand(&text).ok_or(AnswerError::Unreadable)?;
                state.text(&text);
            }
            Event::GeneralRef(name) => {
                let c = entities::resolve(&name).ok_or(AnswerError::Unreadable)?;
                state.text(c.encode_utf8(&mut [0; 4]));
            }
            Event::CData(text) => {
                let text = expand_lines(&text).ok_or(AnswerError::Unreadable)?;
                state.text(&text);
                state.in_text = false;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    // Cut off, or nothing in it
    if state.depth > 0 || !state.rooted {
        return Err(AnswerError::Unreadable);
    }
    Ok(())
}

#[derive(Default)]
struct State {
    /// The first element was seen.
    rooted: bool,
    depth: usize,
    items: usize,
    /// The open item, and how deep it is.
    item: Option<(usize, Item)>,
    /// The open element in the item.
    child: Option<Element>,
    /// Text goes on that began before a reference.
    in_text: bool,
    /// Whether text that goes on is kept: the limit is looked at where text
    /// begins.
    keep: bool,
    scopes: Scopes,
}

impl State {
    fn start(&mut self, start: &BytesStart<'_>) -> Read<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(AnswerError::Unreadable);
        }
        let name = start.name().into_inner();
        let (prefix, local) = split(name).ok_or(AnswerError::Unreadable)?;
        let wanted = !self.rooted || self.item.is_some();
        let attributes = self.scopes.open(start, wanted)?;
        if !self.rooted {
            self.rooted = true;
            match local {
                "rss" | "RDF" | "feed" => {}
                "error" => {
                    return Err(AnswerError::Torznab {
                        code: attributes.get("code").parse().unwrap_or_default(),
                        // Not kept with the attributes of items
                        text: attribute(start, "description")?.trim().to_owned(),
                    });
                }
                _ => return Err(AnswerError::Unreadable),
            }
        }
        match &self.item {
            None if matches!(local, "item" | "entry") => {
                self.item = Some((self.depth, Item::default()));
            }
            Some((depth, Item(children)))
                if self.depth == depth + 1 && children.len() < MAX_CHILDREN =>
            {
                self.child = Some(Element {
                    name: local.to_owned(),
                    plain: self.scopes.is_plain(prefix),
                    attributes,
                    text: String::new(),
                });
            }
            _ => {}
        }
        Ok(())
    }

    /// Closes the innermost element; the item, when it was one.
    fn end(&mut self) -> Option<Item> {
        // The reader has made sure that something is open
        self.depth = self.depth.saturating_sub(1);
        self.scopes.close();
        let depth = self.item.as_ref()?.0;
        if self.depth == depth
            && let Some(mut child) = self.child.take()
        {
            child.text = child.text.trim().to_owned();
            if let Some((_, Item(children))) = &mut self.item {
                children.push(child);
            }
        }
        if self.depth + 1 == depth {
            return self.item.take().map(|(_, item)| item);
        }
        None
    }

    fn text(&mut self, text: &str) {
        let Some(child) = &mut self.child else {
            return;
        };
        if !self.in_text {
            self.keep = child.text.len() < MAX_TEXT;
            self.in_text = true;
        }
        if self.keep {
            child.text.push_str(text);
        }
    }
}

/// What the prefixes of the open elements stand for: whether it is RSS or Atom
/// itself. Changed in place and put back at the end of each element, so that
/// looking one up does not depend on how many there are.
#[derive(Default)]
struct Scopes {
    plain: HashMap<String, bool>,
    /// For every open element, what it replaced.
    replaced: Vec<Vec<(String, Option<bool>)>>,
}

impl Scopes {
    fn is_plain(&self, prefix: &str) -> bool {
        // A prefix nobody declared is a namespace of its own
        self.plain.get(prefix).copied().unwrap_or(prefix.is_empty())
    }

    /// Enters an element: checks its attributes, takes over the prefixes it
    /// declares, and returns the attributes a result can use when `wanted`.
    fn open(&mut self, start: &BytesStart<'_>, wanted: bool) -> Read<Attributes> {
        let mut kept = Attributes::default();
        let mut replaced = Vec::new();
        each_attribute(start, |name, value| {
            let (prefix, local) = split(name).ok_or(AnswerError::Unreadable)?;
            let declared = match (prefix, local) {
                ("", "xmlns") => Some(""),
                ("xmlns", prefix) => Some(prefix),
                _ => None,
            };
            if let Some(prefix) = declared {
                let plain = matches!(value, "" | ATOM | RSS1);
                let before = self.plain.insert(prefix.to_owned(), plain);
                replaced.push((prefix.to_owned(), before));
            }
            let place = Attributes::NAMES.iter().position(|known| *known == local);
            if let Some(place) = place
                && wanted
            {
                kept.0[place].get_or_insert_with(|| value.to_owned());
            }
            Ok(())
        })?;
        self.replaced.push(replaced);
        Ok(kept)
    }

    fn close(&mut self) {
        // Backwards: an element can declare a prefix twice
        for (prefix, before) in self.replaced.pop().into_iter().flatten().rev() {
            match before {
                Some(plain) => self.plain.insert(prefix, plain),
                None => self.plain.remove(&prefix),
            };
        }
    }
}

/// Calls `take` with every attribute, with its value expanded.
fn each_attribute(
    start: &BytesStart<'_>,
    mut take: impl FnMut(&str, &str) -> Read<()>,
) -> Read<()> {
    // Without its own check, which compares every name with every other one
    for attribute in start.attributes().with_checks(false) {
        let attribute = attribute.map_err(|_| AnswerError::Unreadable)?;
        if attribute.value.contains('<') {
            return Err(AnswerError::Unreadable);
        }
        let value = expand(&attribute.value).ok_or(AnswerError::Unreadable)?;
        take(attribute.key.into_inner(), &value)?;
    }
    Ok(())
}

/// The first attribute with this name.
fn attribute(start: &BytesStart<'_>, wanted: &str) -> Read<String> {
    let mut found = None;
    each_attribute(start, |name, value| {
        if split(name).is_some_and(|(_, local)| local == wanted) {
            found.get_or_insert_with(|| value.to_owned());
        }
        Ok(())
    })?;
    Ok(found.unwrap_or_default())
}

/// The prefix and the rest of a name, `None` when it is no name.
fn split(name: &str) -> Option<(&str, &str)> {
    let starts = |c: char| c.is_ascii_alphabetic() || c == '_' || c == ':' || !c.is_ascii();
    let goes_on = |c: char| starts(c) || c.is_ascii_digit() || matches!(c, '-' | '.');
    if !name.starts_with(starts) || !name.chars().all(goes_on) {
        return None;
    }
    match name.split_once(':') {
        Some((_, rest)) if rest.contains(':') => None,
        Some((prefix, local)) if !prefix.is_empty() && !local.is_empty() => Some((prefix, local)),
        _ => Some(("", name)),
    }
}

/// Resolves the references in a text; `None` when one is not known or there is
/// a character that cannot be in XML.
fn expand(text: &str) -> Option<Cow<'_, str>> {
    let mut text = expand_lines(text)?;
    if text.contains('&') {
        let mut out = String::with_capacity(text.len());
        let mut parts = text.split('&');
        out.push_str(parts.next()?);
        for part in parts {
            let (name, rest) = part.split_once(';')?;
            out.push(entities::resolve(name)?);
            out.push_str(rest);
        }
        text = Cow::Owned(out);
    }
    Some(text)
}

/// The same without references: line ends are `\n`.
fn expand_lines(text: &str) -> Option<Cow<'_, str>> {
    if !text.chars().all(entities::is_xml) {
        return None;
    }
    Some(match text.contains('\r') {
        true => text.replace("\r\n", "\n").replace('\r', "\n").into(),
        false => text.into(),
    })
}

/// The document as text. Besides UTF-8 there are feeds in Latin-1; the
/// characters Windows has in place of its control characters are not worth a
/// table.
fn decode(document: &[u8]) -> Read<Cow<'_, str>> {
    let utf8 = |document| {
        std::str::from_utf8(document)
            .map(Cow::Borrowed)
            .map_err(|_| AnswerError::Unreadable)
    };
    let mut start = document.trim_ascii_start();
    start = start.strip_prefix(b"\xef\xbb\xbf").unwrap_or(start);
    if !matches!(start.strip_prefix(b"<?xml"), Some([c, ..]) if c.is_ascii_whitespace()) {
        return utf8(document);
    }
    let end = start.windows(2).position(|c| c == b"?>");
    let (declaration, rest) = start.split_at(end.ok_or(AnswerError::Unreadable)? + 2);
    let declaration = lossy(declaration);
    if !matches!(declared(&declaration, "version"), "" | "1.0") {
        return Err(AnswerError::Unreadable);
    }
    match declared(&declaration, "encoding")
        .to_ascii_lowercase()
        .as_str()
    {
        "" | "utf-8" | "utf8" | "us-ascii" | "ascii" => utf8(rest),
        "iso-8859-1" | "iso8859-1" | "latin1" | "latin-1" | "windows-1252" | "cp1252" => {
            Ok(rest.iter().map(|c| char::from(*c)).collect())
        }
        _ => Err(AnswerError::Unreadable),
    }
}

/// A value in the declaration at the top of a document.
fn declared<'a>(declaration: &'a str, name: &str) -> &'a str {
    let value = declaration
        .split_once(&format!("{name}="))
        .and_then(|(_, rest)| {
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            rest[1..].split(quote).next()
        });
    value.unwrap_or_default()
}

impl Item {
    /// The value a plugin file names.
    pub(crate) fn get(&self, name: &Name) -> &str {
        match name {
            Name::Title => self.text(|e| e.plain && e.name == "title"),
            Name::Guid => self.text(|e| e.plain && matches!(e.name.as_str(), "guid" | "id")),
            Name::Link => match self.text(|e| e.plain && e.name == "link") {
                "" => self.atom_page(),
                link => link,
            },
            Name::PubDate => ["pubDate", "published", "issued", "updated", "date"]
                .into_iter()
                .map(|name| self.text(|e| e.name == name))
                .find(|text| !text.is_empty())
                .unwrap_or_default(),
            Name::EnclosureUrl => self.enclosure("url", "href"),
            Name::EnclosureLength => self.enclosure("length", "length"),
            Name::Attr(name) => self.attr(name),
            Name::Element(name) => self.text(|e| e.name == *name),
        }
    }

    /// The text of the first of these elements that has some.
    fn text(&self, wanted: impl Fn(&Element) -> bool) -> &str {
        let found = self.0.iter().find(|e| !e.text.is_empty() && wanted(e));
        found.map_or("", |e| e.text.as_str())
    }

    fn atom_links(&self) -> impl Iterator<Item = &Attributes> {
        self.0
            .iter()
            .filter(|e| e.plain && e.name == "link")
            .map(|e| &e.attributes)
            .filter(|attributes| !attributes.get("href").is_empty())
    }

    /// The page of an Atom entry, a web page before anything else.
    fn atom_page(&self) -> &str {
        let pages = || {
            self.atom_links()
                .filter(|link| matches!(link.get("rel"), "" | "alternate"))
        };
        let web = pages().find(|link| link.get("type").starts_with("text/html"));
        web.or_else(|| pages().next())
            .map_or("", |link| link.get("href"))
    }

    /// An attribute of the file that comes with the item: of `<enclosure>` in
    /// RSS, of a link in Atom.
    fn enclosure(&self, rss: &str, atom: &str) -> &str {
        let rss_has = self.0.iter().find(|e| e.plain && e.name == "enclosure");
        if let Some(enclosure) = rss_has {
            return enclosure.attributes.get(rss);
        }
        let mut links = self.atom_links();
        let link = links.find(|link| {
            let rel = link.get("rel");
            rel.contains("acquisition") || rel.contains("enclosure")
        });
        link.map_or("", |link| link.get(atom))
    }

    fn attrs(&self) -> impl Iterator<Item = &Attributes> {
        let attrs = self.0.iter().filter(|e| e.name == "attr");
        attrs.map(|e| &e.attributes)
    }

    fn attr(&self, name: &str) -> &str {
        let found = self.attrs().find(|attr| attr.get("name") == name);
        found.map_or("", |attr| attr.get("value"))
    }

    /// Reads the item of a Torznab server, which always has the same names.
    pub(crate) fn torznab(&self) -> Raw {
        let first = |texts: [&str; 3]| {
            let found = texts.into_iter().find(|text| !text.is_empty());
            found.unwrap_or_default().to_owned()
        };
        let categories = self
            .attrs()
            .filter(|attr| attr.get("name") == "category")
            .map(|attr| attr.get("value"))
            .chain(
                self.0
                    .iter()
                    .filter(|e| e.plain && e.name == "category")
                    .map(|e| e.text.as_str()),
            );
        let category = categories
            .filter_map(|number| number.trim().parse().ok())
            .find_map(Category::of_torznab);
        let enclosure = self.get(&Name::EnclosureUrl);
        Raw {
            title: self.get(&Name::Title).to_owned(),
            size: first([
                self.text(|e| e.name == "size"),
                self.get(&Name::EnclosureLength),
                self.attr("size"),
            ]),
            infohash: self.attr("infohash").to_owned(),
            magnet: self.attr("magneturl").to_owned(),
            torrent: first([enclosure, self.get(&Name::Link), ""]),
            // Not the guid: servers hand on the one of the tracker, which can be
            // a download address with a passkey in it
            page: self.text(|e| e.name == "comments").to_owned(),
            date: self.get(&Name::PubDate).to_owned(),
            seeders: self.attr("seeders").to_owned(),
            leechers: self.attr("leechers").to_owned(),
            peers: self.attr("peers").to_owned(),
            category: Some(category.unwrap_or(Category::Other)),
        }
    }
}
