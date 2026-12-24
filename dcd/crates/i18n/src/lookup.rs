use std::borrow::Cow;

use crate::placeholder;

/// Texts by number.
#[derive(Clone, Copy)]
pub struct Texts<'a> {
    pub text: &'a str,
    pub ends: &'a [u32],
}

impl<'a> Texts<'a> {
    pub fn get(&self, number: u16) -> &'a str {
        let number = usize::from(number);
        let start = number.checked_sub(1).map_or(0, |last| self.ends[last]);
        &self.text[start as usize..self.ends[number] as usize]
    }
}

/// Finds texts and what they are in another language.
#[derive(Clone, Copy)]
pub struct Lookup<'a> {
    pub from: Texts<'a>,
    pub to: Texts<'a>,
    /// See `tables::Order`.
    pub sorted: &'a [u16],
    pub templates: &'a [(u16, u16)],
}

/// More than any message has. What the parts of a message make longer than
/// this, and than four times the message, was written to do so.
const ROOM: usize = 64 << 10;

impl<'a> Lookup<'a> {
    /// The translation of a text that is in the dictionary as it is.
    pub fn exact(&self, text: &str) -> Option<&'a str> {
        let found = self
            .sorted
            .binary_search_by(|i| self.from.get(*i).cmp(text));
        Some(self.to.get(self.sorted[found.ok()?]))
    }

    /// The translation of a message that is in the dictionary or matches a
    /// template of it.
    pub fn message(&self, message: &str) -> Option<Cow<'a, str>> {
        self.part(message, 0)
    }

    fn part(&self, message: &str, depth: u8) -> Option<Cow<'a, str>> {
        if let Some(text) = self.exact(message) {
            return Some(Cow::Borrowed(text));
        }
        if depth > 2 || message.contains('\n') {
            return None;
        }
        let first = message.as_bytes().first();
        let mut templates = self.templates.iter();
        templates.find_map(|(number, fixed)| {
            let template = self.from.get(*number);
            // Nearly all of them end here
            if *fixed > 0 && template.as_bytes().first() != first {
                return None;
            }
            let parts = parts(template, message)?;
            let mut out = self.to.get(*number).to_owned();
            let mut known = false;
            for (name, part) in parts {
                let translation = self.part(part, depth + 1);
                known |= translation.is_some();
                let part = translation.unwrap_or(Cow::Borrowed(part));
                // One after another: a part can have a later placeholder
                let count = out.matches(name).count();
                if count > 1 && out.len() + count * part.len() > ROOM + 4 * message.len() {
                    continue;
                }
                out = out.replace(name, &part);
            }
            // Punctuation alone is no reason to change that of an error
            // written by something else, such as "dial tcp: lookup x"
            (known || !is_bare(template)).then_some(Cow::Owned(out))
        })
    }
}

/// The parts of a message that stand where a template has its placeholders.
/// Each one has at least one character, and no more than it must have.
fn parts<'t, 'm>(template: &'t str, message: &'m str) -> Option<Vec<(&'t str, &'m str)>> {
    let (start, end) = placeholder::next(template)?;
    let mut rest = message.strip_prefix(&template[..start])?;
    let mut name = &template[start..end];
    let mut template = &template[end..];
    let mut parts = Vec::new();
    loop {
        let least = rest.chars().next()?.len_utf8();
        let Some((start, end)) = placeholder::next(template) else {
            let part = rest.strip_suffix(template)?;
            if part.is_empty() {
                return None;
            }
            parts.push((name, part));
            return Some(parts);
        };
        let fixed = &template[..start];
        let at = least + rest[least..].find(fixed)?;
        parts.push((name, &rest[..at]));
        rest = &rest[at + fixed.len()..];
        name = &template[start..end];
        template = &template[end..];
    }
}

/// Whether a template has no letter outside its placeholders.
fn is_bare(template: &str) -> bool {
    let mut bare = true;
    let fixed = |text: &str| bare &= !text.contains(char::is_alphabetic);
    placeholder::split(template, fixed, |_| {});
    bare
}

/// Puts arguments in the places of `{0}`, `{1}` and so on. Placeholders
/// without one stay, and those in the arguments are only text.
pub fn fill(text: &str, arguments: &[&str]) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some((start, end)) = placeholder::next(rest) {
        out += &rest[..start];
        let number = rest[start + 1..end - 1].parse::<usize>().ok();
        out += match number.and_then(|number| arguments.get(number)) {
            Some(argument) => argument,
            None => &rest[start..end],
        };
        rest = &rest[end..];
    }
    out + rest
}

/// Whether a text has Chinese or Japanese characters, or their punctuation:
/// messages written by 1.0.x do.
pub fn has_han(text: &str) -> bool {
    text.contains(|c| matches!(c, '\u{3000}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}'))
}

/// Translates a message from English or, when it is one of 1.0.x, from
/// Traditional Chinese, which it is already in when there is no way back.
/// Without a language it becomes English.
pub fn translate<'a>(
    language: Option<Lookup<'a>>,
    legacy: Option<Lookup<'a>>,
    message: &'a str,
) -> Cow<'a, str> {
    if let Some(text) = language.and_then(|lookup| lookup.message(message)) {
        return text;
    }
    let legacy = legacy.filter(|_| has_han(message));
    let Some(english) = legacy.and_then(|lookup| lookup.message(message)) else {
        return Cow::Borrowed(message);
    };
    match language.and_then(|lookup| lookup.message(&english)) {
        Some(text) => text,
        None => english,
    }
}
