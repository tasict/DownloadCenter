use std::collections::BTreeSet;
use std::path::Path;

use super::names;
use crate::console::{Failure, Result, read};

/// The function that translates a text in the browser.
const CALL: &str = "DC.t(";

/// The texts that the scripts in a folder of `shared/web` translate.
pub fn texts(root: &Path, folder: &str) -> Result<BTreeSet<String>> {
    let folder = root.join("shared/web").join(folder);
    let mut texts = BTreeSet::new();
    for name in names(&folder, ".js")? {
        let path = folder.join(name + ".js");
        let script = String::from_utf8(read(&path)?);
        let script = script.map_err(|_| Failure::new(format!("{} is no text", path.display())))?;
        texts.extend(literals(&script));
    }
    Ok(texts)
}

/// The first argument of each call, when it is a plain string. A text that is
/// put together when the script runs cannot be found, and not be translated.
fn literals(script: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = script;
    while let Some(at) = rest.find(CALL) {
        rest = &rest[at + CALL.len()..];
        let argument = rest.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
        if let Some((text, behind)) = literal(argument) {
            found.push(text);
            rest = behind;
        }
    }
    found
}

/// Reads a string in single or double quotes. Gives back too what is behind it.
fn literal(script: &str) -> Option<(String, &str)> {
    let mut chars = script.chars();
    let quote = chars.next().filter(|c| matches!(c, '\'' | '"'))?;
    let mut text = String::new();
    loop {
        match chars.next()? {
            c if c == quote => return Some((text, chars.as_str())),
            '\\' => match chars.next()? {
                'n' => text.push('\n'),
                't' => text.push('\t'),
                // A string that goes on in the next line is not used
                '\n' => return None,
                c => text.push(c),
            },
            c => text.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_strings() {
        for (script, expected) in [
            ("DC.t('One')", &["One"][..]),
            (
                "DC.t(\n\t \"It's\", {a: 1}) + DC.t('Two')",
                &["It's", "Two"],
            ),
            (r"DC.t('It\'s\n\ta \\ \é')", &["It's\n\ta \\ é"]),
            ("DC.t('')", &[""]),
            ("DC.t(name) DC.t('a' + b) DC.t(`c`) DC.t()", &["a"]),
            ("DC.t('open", &[]),
            ("DC.t('a\\\nb') DC.t('c')", &["c"]),
            ("DC.t('DC.t(\"inside\")')", &["DC.t(\"inside\")"]),
            ("DC.t(DC.t('again'))", &["again"]),
            ("dc.t('x') DC.tr('x') DC .t('x')", &[]),
        ] {
            assert_eq!(literals(script), expected, "{script}");
        }
    }
}
