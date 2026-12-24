//! Reads the JSON in which a package describes itself. The packers were
//! careless with types, so a number is taken for a text and a text for a
//! switch.

use dcd_compat::json::{self, Any, AnyRef, ReadError};
use dcd_compat::text::lower;

use crate::error::PackageError;

/// Texts in a list.
const MAX_LIST: usize = 50;

type Read<T> = Result<T, PackageError>;

/// A JSON object.
pub(crate) struct Metadata(Any);

impl Metadata {
    /// `file` is the name of the file, for the error.
    pub(crate) fn read(text: &[u8], file: &'static str) -> Read<Metadata> {
        let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
        let mut object = Any::default();
        match json::decode(text, &mut object) {
            // Numbers too large for a double do no harm here
            Ok(()) | Err(ReadError::Type(_)) => {}
            Err(ReadError::Syntax(_)) => return Err(PackageError::Field(file)),
        }
        if object.value().members().is_none() {
            return Err(PackageError::Field(file));
        }
        Ok(Metadata(object))
    }

    /// The last one with this name counts.
    fn get(&self, name: &str) -> Option<AnyRef<'_>> {
        let members = self.0.value().members()?;
        members
            .filter(|(found, _)| *found == name)
            .last()
            .map(|(_, value)| value)
    }

    /// A text with at most this many characters, without control characters.
    /// Empty when it is not there.
    pub(crate) fn text(&self, name: &'static str, most: usize) -> Read<String> {
        let Some(value) = self.get(name).filter(|value| !value.is_null()) else {
            return Ok(String::new());
        };
        let text = text_or_number(value).ok_or(PackageError::Field(name))?;
        let text = text.trim();
        if text.chars().count() > most || !is_plain(text) {
            return Err(PackageError::Field(name));
        }
        Ok(text.to_owned())
    }

    pub(crate) fn required(&self, name: &'static str, most: usize) -> Read<String> {
        if self.get(name).is_none_or(AnyRef::is_null) {
            return Err(PackageError::Missing(name.to_owned()));
        }
        let text = self.text(name, most)?;
        if text.is_empty() {
            return Err(PackageError::Field(name));
        }
        Ok(text)
    }

    pub(crate) fn switch(&self, name: &str) -> bool {
        let Some(value) = self.get(name) else {
            return false;
        };
        if let Some(text) = value.as_str() {
            return matches!(lower(text.trim()).as_str(), "true" | "yes" | "1");
        }
        let number = value.as_f64().is_some_and(|number| number != 0.0);
        value.as_bool().unwrap_or(number)
    }

    /// A list of short texts, or a text with commas between them.
    pub(crate) fn list(&self, name: &'static str) -> Read<Vec<String>> {
        let bad = || PackageError::Field(name);
        let Some(value) = self.get(name).filter(|value| !value.is_null()) else {
            return Ok(Vec::new());
        };
        let mut list = Vec::new();
        let mut add = |text: &str| {
            let text = text.trim();
            if text.is_empty() {
                return Ok(());
            }
            if text.len() > 255 || !is_plain(text) || list.len() == MAX_LIST {
                return Err(bad());
            }
            list.push(text.to_owned());
            Ok(())
        };
        if let Some(items) = value.items() {
            for item in items.filter(|item| !item.is_null()) {
                add(&item.as_str().ok_or_else(bad)?)?;
            }
        } else {
            let text = value.as_str().ok_or_else(bad)?;
            text.split(',').try_for_each(add)?;
        }
        Ok(list)
    }

    /// The English text of a field that has one for each language.
    pub(crate) fn english(&self, name: &'static str) -> Read<String> {
        let bad = || PackageError::Field(name);
        let value = self.get(name);
        let value = value.ok_or_else(|| PackageError::Missing(name.to_owned()))?;
        let mut english = String::new();
        for (language, text) in value.members().ok_or_else(bad)? {
            let text = match text.is_null() {
                true => String::new(),
                false => text.as_str().ok_or_else(bad)?.into(),
            };
            if language.len() > 8 || text.chars().count() > 1000 {
                return Err(bad());
            }
            if language == "ENG" {
                // Several lines are fine, but nothing that a terminal or a log
                // would do something with
                let is_kept = |c: &char| c.is_whitespace() || !c.is_control();
                english = text.chars().filter(is_kept).collect();
            }
        }
        if english.is_empty() {
            return Err(bad());
        }
        Ok(english)
    }
}

fn text_or_number(value: AnyRef<'_>) -> Option<String> {
    let raw = value.to_string();
    let number = raw.starts_with(|c: char| c == '-' || c.is_ascii_digit());
    match value.as_str() {
        Some(text) => Some(text.into()),
        None => number.then_some(raw),
    }
}

fn is_plain(text: &str) -> bool {
    !text.contains(|c: char| c.is_ascii_control())
}
