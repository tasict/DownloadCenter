use std::path::PathBuf;

use super::*;

#[path = "../../../i18n/src/placeholder.rs"]
#[allow(dead_code)]
mod placeholder;

mod rules;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn text(name: &str) -> String {
    String::from_utf8(read(&root().join(name)).unwrap()).unwrap()
}

/// Whoever changes a text in the code has to run `dctool lang keys`.
#[test]
fn list_of_texts_is_current() {
    let source = Source::collect(&root()).unwrap();
    assert!(source.ui.len() > 1000 && source.backend.len() > 100);
    let file = text(&format!("{DICTIONARIES}/source.json"));
    assert!(file == source.file().unwrap(), "run dctool lang keys");
}

/// And after a change of a dictionary `dctool lang js`.
#[test]
fn files_for_browsers_are_current() {
    let (files, report) = outputs(&root()).unwrap();
    assert_eq!(files.len(), 2 * (report.len() - 1) + 1);
    for file in files {
        assert!(
            text(&file.name) == file.content,
            "{}: run dctool lang js",
            file.name
        );
    }
}

/// Every text is translated in every language, with the same placeholders.
#[test]
fn dictionaries_are_complete() {
    let source = Source::collect(&root()).unwrap();
    assert!(source.notify.len() >= 100);
    let dictionaries = read_dictionaries(&root()).unwrap();
    assert!(dictionaries.len() >= 12);
    let names = |text: &str| {
        let mut names = Vec::new();
        placeholder::split(text, |_| {}, |name| names.push(name.to_owned()));
        names.sort();
        names
    };
    let mut problems = Vec::new();
    for (code, dictionary) in &dictionaries {
        let keys = source.ui.iter().chain(&source.backend);
        for key in keys.chain(&source.widget).chain(&source.notify) {
            match dictionary.get(key).filter(|text| !text.is_empty()) {
                None => problems.push(format!("{code}: not translated: {key:?}")),
                Some(text) if names(text) != names(key) => {
                    problems.push(format!("{code}: other placeholders: {key:?}"));
                }
                Some(_) => {}
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn broken_files_end_the_command() {
    let folder = std::env::temp_dir().join(format!("dctool-lang-{}", std::process::id()));
    let lang = folder.join(DICTIONARIES).join("lang");
    fs::create_dir_all(&lang).unwrap();
    fs::write(lang.join("GER.json"), r#"{"One": "Eins"}"#).unwrap();
    // What macOS leaves on a shared folder
    fs::write(lang.join("._GER.json"), "\0").unwrap();
    let dictionaries = read_dictionaries(&folder).unwrap();
    assert_eq!(dictionaries["GER"]["One"], "Eins");
    assert_eq!(dictionaries.len(), 1);
    fs::write(lang.join("FRE.json"), "{").unwrap();
    let error = read_dictionaries(&folder).unwrap_err().to_string();
    assert!(error.contains("FRE.json: "), "{error}");
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn only_what_the_page_uses() {
    let dictionary = [("a", "A"), ("b", ""), ("c", "<C>")];
    let dictionary: Dictionary = dictionary.map(|(k, v)| (k.to_owned(), v.to_owned())).into();
    let texts = ["a", "b", "d"].map(String::from).into();
    let part = part(&dictionary, &texts);
    assert_eq!(part.into_iter().collect::<Vec<_>>(), [("a", "A")]);
}
