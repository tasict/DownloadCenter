//! Translations of the texts the daemon sends: the dictionaries (built into
//! the executable), lookup by English source text, templates with
//! placeholders, and the way back from the Traditional Chinese texts that old
//! versions stored in the database.
//!
//! Texts are written in English in the code. A dictionary maps each of them,
//! or a template with `{0}`, `{1}` for the parts that vary, to a translation.
//! Languages have the codes of QTS (`TCH`, `JPN`). What has no translation
//! comes out as it was written.
//!
//! The tables are made when the daemon is built. Nothing is read or allocated
//! for a language: its texts are pages of the executable that come into
//! memory when they are used and can leave it again.

#![forbid(unsafe_code)]

mod lookup;
mod placeholder;
#[cfg(test)]
mod tables;
#[cfg(test)]
mod tests;

use std::borrow::Cow;

use lookup::{Lookup, Texts};

include!(concat!(env!("OUT_DIR"), "/texts.rs"));

/// The language in which versions up to 1.0.x wrote their messages.
const LEGACY_CODE: &str = "TCH";

/// A language texts can be translated into, or English.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Language(u8);

impl Language {
    /// The language the texts are written in.
    pub const ENGLISH: Language = Language(0);

    /// All of them, English first.
    pub fn all() -> impl Iterator<Item = Language> {
        (0..LANGUAGES.len() as u8).map(Language)
    }

    /// Its code, such as `ENG` or `TCH`.
    pub fn code(self) -> &'static str {
        LANGUAGES[usize::from(self.0)].0
    }

    /// The language with exactly this code.
    pub fn from_code(code: &str) -> Option<Language> {
        Language::all().find(|language| language.code() == code)
    }

    /// The language a request names by its code, in any case; English when
    /// there is no such language.
    pub fn of_request(code: &str) -> Language {
        let code = code.trim().to_uppercase();
        Language::from_code(alias(&code).unwrap_or(&code)).unwrap_or_default()
    }

    /// The language of a BCP 47 tag (`zh-TW`, `ja`) or a code (`TCH`): English
    /// for one without a dictionary, nothing for what is no language.
    pub fn of_tag(tag: &str) -> Option<Language> {
        let code = tag.trim().to_uppercase();
        let named = Language::from_code(alias(&code).unwrap_or(&code));
        named
            .or_else(|| code_of_tag(tag).map(Language::of_request))
            .or_else(|| {
                let english = code == "EN" || code.starts_with("EN-");
                english.then_some(Language::ENGLISH)
            })
    }

    fn lookup(self) -> Option<Lookup<'static>> {
        (self != Language::ENGLISH).then(|| Lookup {
            from: ENGLISH,
            to: *LANGUAGES[usize::from(self.0)].1,
            sorted: MESSAGES,
            templates: MESSAGES_TEMPLATES,
        })
    }
}

/// The code for a language of QTS without its own dictionary.
fn alias(code: &str) -> Option<&'static str> {
    (code == "ESM").then_some("SPA")
}

/// What QTS makes of the language of a browser.
static TAGS: &[(&str, &str)] = &[
    ("zh-tw", "TCH"),
    ("zh-hk", "TCH"),
    ("zh-mo", "TCH"),
    ("zh-hant", "TCH"),
    ("zh", "SCH"),
    ("cs", "CZE"),
    ("da", "DAN"),
    ("de", "GER"),
    ("es-mx", "ESM"),
    ("es", "SPA"),
    ("fr", "FRE"),
    ("it", "ITA"),
    ("ja", "JPN"),
    ("ko", "KOR"),
    ("nb", "NOR"),
    ("no", "NOR"),
    ("nn", "NOR"),
    ("pl", "POL"),
    ("ru", "RUS"),
    ("fi", "FIN"),
    ("sv", "SWE"),
    ("nl", "DUT"),
    ("tr", "TUR"),
    ("th", "THA"),
    ("hu", "HUN"),
    ("pt", "POR"),
    ("el", "GRK"),
    ("ro", "ROM"),
];

/// The code QTS's sign-in page has for a BCP 47 tag, as browsers send it. It
/// can be that of a language without a dictionary.
pub fn code_of_tag(tag: &str) -> Option<&'static str> {
    let tag = tag.trim().to_lowercase();
    let mut tags = TAGS.iter();
    let found = tags.find(|(prefix, _)| {
        let rest = tag.strip_prefix(prefix);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    });
    found.map(|(_, code)| *code)
}

/// Translates a message of the daemon, such as an error: also one that is
/// made from a template, whose parts are translated when they are messages
/// themselves, and one that a version up to 1.0.x has stored in Traditional
/// Chinese. Anything else comes back as it is.
///
/// The parts of a very long message can stay as placeholders when they were
/// chosen to multiply each other.
pub fn translate(language: Language, message: &str) -> Cow<'_, str> {
    let is_legacy = language.code() == LEGACY_CODE;
    let legacy = (!is_legacy).then_some(Lookup {
        from: TCH,
        to: ENGLISH,
        sorted: LEGACY,
        templates: LEGACY_TEMPLATES,
    });
    lookup::translate(language.lookup(), legacy, message)
}

/// The text with that key, which is the English text, in another language,
/// with the arguments in the places of `{0}`, `{1}` and so on. Without a
/// translation the key itself is filled in.
///
/// It knows the messages and the texts of widgets, notifications and chat
/// replies, not those that only the browser shows.
pub fn text(language: Language, key: &str, arguments: &[&str]) -> String {
    let translation = language.lookup().and_then(|lookup| {
        let all = Lookup {
            sorted: KEYS,
            ..lookup
        };
        all.exact(key)
    });
    lookup::fill(translation.unwrap_or(key), arguments)
}
