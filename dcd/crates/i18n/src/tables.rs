// Shared with the build script.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use crate::placeholder;

/// A dictionary: English texts and their translations.
pub type Dictionary = BTreeMap<String, String>;

/// Texts one after another, and where each of them ends.
#[derive(Default)]
pub struct Texts {
    pub text: String,
    pub ends: Vec<u32>,
}

impl Texts {
    pub fn new<'a>(texts: impl Iterator<Item = &'a str>) -> Texts {
        let mut all = Texts::default();
        for text in texts {
            all.text += text;
            all.ends.push(all.text.len() as u32);
        }
        all
    }
}

/// The numbers of texts, in the order in which they are searched.
pub struct Order {
    /// By text.
    pub sorted: Vec<u16>,
    /// The templates, best match first, and how many bytes the text in front
    /// of the first placeholder has.
    pub templates: Vec<(u16, u16)>,
}

impl Order {
    /// Orders the texts that can be found and have something to be found.
    pub fn new<'a>(texts: impl Iterator<Item = (usize, &'a str, &'a str)>) -> Order {
        let mut texts: Vec<_> = texts
            .filter(|(_, from, to)| !from.is_empty() && !to.is_empty())
            .collect();
        texts.sort_by_key(|(_, from, _)| *from);
        let sorted = texts.iter().map(|(i, _, _)| *i as u16).collect();
        let mut templates = Vec::new();
        for (i, from, _) in &texts {
            if let Some((start, _)) = placeholder::next(from) {
                // A part of a message never has a line break in it
                assert!(!from.contains('\n'), "a line break in {from:?}");
                let mut length = 0;
                placeholder::split(from, |fixed| length += fixed.len(), |_| {});
                templates.push((Reverse(length), *from, (*i as u16, start as u16)));
            }
        }
        // The one with the most fixed text wins ("Error: {0}" before "{0}: {1}")
        templates.sort();
        let templates = templates.iter().map(|(_, _, found)| *found).collect();
        Order { sorted, templates }
    }
}
