use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Instant;

use serde_json::{Map, Value};

use super::*;
use crate::tables::{Dictionary, Order};
use vectors::{bytes, cases, damaged};

#[path = "../../compat/tests/vectors/mod.rs"]
mod vectors;

const SOURCE: &str = env!("DICTIONARIES");

fn read(file: &str) -> Value {
    let text = fs::read(Path::new(SOURCE).join(file)).unwrap();
    serde_json::from_slice(&text).unwrap()
}

fn language(code: &str) -> Language {
    Language::from_code(code).unwrap()
}

fn string(value: &Value) -> String {
    String::from_utf8_lossy(&bytes(value)).into_owned()
}

#[test]
fn messages() {
    for case in cases("i18n-message") {
        let expected = case.output.unwrap();
        if let Some(texts) = expected.as_object() {
            let message = string(&case.input);
            assert_eq!(texts.len(), Language::all().count());
            for (code, text) in texts {
                assert_eq!(
                    &*translate(language(code), &message),
                    text.as_str().unwrap(),
                    "{code} {message:?}"
                );
            }
        } else {
            let asked = Language::of_request(case.input["lang"].as_str().unwrap());
            let message = case.input["text"].as_str().unwrap();
            assert_eq!(&*translate(asked, message), expected, "{}", case.input);
        }
    }
}

#[test]
fn messages_of_old_versions() {
    for case in cases("i18n-legacy") {
        let message = string(&case.input);
        for (code, text) in case.output.unwrap().as_object().unwrap() {
            assert_eq!(
                &*translate(language(code), &message),
                text.as_str().unwrap(),
                "{code} {message:?}"
            );
        }
    }
}

#[test]
fn texts_by_key() {
    for case in cases("i18n-key") {
        let key = case.input["key"].as_str().unwrap();
        let arguments = case.input["args"].as_array().unwrap();
        let arguments: Vec<_> = arguments.iter().map(|a| a.as_str().unwrap()).collect();
        for (code, expected) in case.output.unwrap().as_object().unwrap() {
            assert_eq!(
                text(language(code), key, &arguments),
                *expected,
                "{code} {key:?}"
            );
        }
    }
}

#[test]
fn language_codes() {
    for case in cases("i18n-code") {
        let (tag, expected) = (string(&case.input), case.output.unwrap());
        let code = Language::of_tag(&tag).map_or("", Language::code);
        assert_eq!(code, expected["code"], "{tag:?}");
        assert_eq!(
            code_of_tag(&tag).unwrap_or(""),
            expected["from_tag"],
            "{tag:?}"
        );
        assert_eq!(
            Language::of_request(&tag).code(),
            expected["norm"],
            "{tag:?}"
        );
        assert_eq!(
            Language::from_code(&tag).is_some(),
            expected["supported"],
            "{tag:?}"
        );
    }
    for (tag, code) in [("ja", "JPN"), ("zh-Hant-HK", "TCH"), ("", ""), ("dee", "")] {
        assert_eq!(code_of_tag(tag).unwrap_or(""), code);
    }
}

fn texts(texts: &tables::Texts) -> Texts<'_> {
    Texts {
        text: &texts.text,
        ends: &texts.ends,
    }
}

/// A dictionary that is not built in, and its way back.
struct Own {
    from: tables::Texts,
    to: tables::Texts,
    there: Order,
    back: Order,
}

impl Own {
    fn new(dictionary: &Map<String, Value>) -> Own {
        let texts = dictionary
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().into()));
        let texts: Dictionary = texts.collect();
        let numbered = || texts.iter().enumerate();
        Own {
            from: tables::Texts::new(texts.keys().map(|text| &**text)),
            to: tables::Texts::new(texts.values().map(|text| &**text)),
            there: Order::new(numbered().map(|(i, (from, to))| (i, &**from, &**to))),
            back: Order::new(numbered().map(|(i, (from, to))| (i, &**to, &**from))),
        }
    }

    fn lookup(&self, back: bool) -> Lookup<'_> {
        let (from, to) = (texts(&self.from), texts(&self.to));
        let (from, to, order) = match back {
            false => (from, to, &self.there),
            true => (to, from, &self.back),
        };
        Lookup {
            from,
            to,
            sorted: &order.sorted,
            templates: &order.templates,
        }
    }
}

#[test]
fn rules_of_matching() {
    for case in cases("i18n-dictionary") {
        let own = |code: &str| case.input["dictionaries"][code].as_object().map(Own::new);
        let code = case.input["lang"].as_str().unwrap();
        let (to, legacy) = (own(code), own(LEGACY_CODE));
        let to = to.as_ref().map(|own| own.lookup(false));
        let expected = case.output.unwrap();
        if let Some(key) = case.input["key"].as_str() {
            let arguments = case.input["args"].as_array().into_iter().flatten();
            let arguments: Vec<_> = arguments.map(|a| a.as_str().unwrap()).collect();
            let translation = to.and_then(|to| to.exact(key)).unwrap_or(key);
            assert_eq!(
                lookup::fill(translation, &arguments),
                expected,
                "{}",
                case.input
            );
        } else {
            let legacy = legacy.as_ref().filter(|_| code != LEGACY_CODE);
            let legacy = legacy.map(|own| own.lookup(true));
            let message = case.input["text"].as_str().unwrap();
            let found = lookup::translate(to, legacy, message);
            assert_eq!(&*found, expected, "{}", case.input);
        }
    }
}

/// Everything the browser and the daemon show is translated into every
/// language, with the same placeholders.
#[test]
fn dictionaries_are_complete() {
    let placeholders = |text: &str| {
        let mut names = Vec::new();
        placeholder::split(text, |_| {}, |name| names.push(name.to_owned()));
        names.sort();
        names
    };
    let source = read("source.json");
    let mut keys = BTreeSet::new();
    for (part, least) in [
        ("ui", 1000),
        ("backend", 300),
        ("widget", 30),
        ("notify", 100),
    ] {
        let part = source[part].as_array().unwrap();
        assert!(part.len() >= least);
        keys.extend(part.iter().map(|key| key.as_str().unwrap()));
    }
    assert!(Language::all().count() >= 13);
    for language in Language::all().skip(1) {
        let dictionary = read(&format!("lang/{}.json", language.code()));
        for key in &keys {
            let text = dictionary[key].as_str().unwrap_or("");
            assert!(!text.is_empty(), "{language:?} {key:?}");
            assert_eq!(
                placeholders(text),
                placeholders(key),
                "{language:?} {key:?}"
            );
        }
    }
    // The lists the tables are made from are those
    for (part, file) in [
        ("backend", "backend"),
        ("widget", "widget"),
        ("notify", "notify"),
    ] {
        assert_eq!(source[part], read(&format!("{file}-keys.json")));
    }
}

/// Messages from the 1.x tests that the vectors do not have.
#[test]
fn shipped_dictionaries() {
    for (code, message, expected) in [
        ("ESM", "Task not found", "No se encontró la tarea"),
        ("CZE", "Task not found", "Task not found"),
        ("JPN", "找不到這個任務", "このタスクが見つかりません"),
        (
            "GER",
            "The certificate of dl.example.net cannot be verified (certificate revoked)",
            "Das Zertifikat von dl.example.net kann nicht überprüft werden (certificate revoked)",
        ),
    ] {
        assert_eq!(translate(Language::of_request(code), message), expected);
    }
}

#[test]
fn nothing_is_copied_without_need() {
    let known = translate(language("TCH"), "Task not found");
    assert!(matches!(known, Cow::Borrowed(_)));
    let unknown = translate(language("TCH"), "dial tcp: lookup x: no such host");
    assert!(matches!(unknown, Cow::Borrowed(_)));
}

#[test]
fn damaged_messages() {
    let mut texts = Vec::new();
    for topic in ["i18n-message", "i18n-legacy"] {
        let cases = cases(topic);
        let texts_of_cases = cases.iter().filter(|case| case.input.get("lang").is_none());
        texts.extend(texts_of_cases.map(|case| bytes(&case.input)));
    }
    let languages: Vec<_> = Language::all().collect();
    let mut round = 0;
    damaged(&texts, 60_000, |message| {
        let message = String::from_utf8_lossy(message);
        round += 1;
        let language = languages[round % languages.len()];
        let out = translate(language, &message);
        assert!(out.len() <= 4096 + 64 * message.len());
        let _ = (
            text(language, &message, &["a", "b"]),
            Language::of_tag(&message),
        );
    });
}

/// Messages made from what someone sent can be as long as that.
#[test]
fn large_messages_take_linear_time() {
    let started = Instant::now();
    let size = (16 << 20) / if cfg!(debug_assertions) { 16 } else { 1 };
    let mut messages = Vec::new();
    for unit in [
        "a",
        ": ",
        ":",
        "{1}",
        "{0}: ",
        "Error: ",
        "錯誤：",
        "：",
        "(",
        " ",
        "é",
        "{",
        "{a",
    ] {
        messages.push(unit.repeat(size / unit.len()));
        messages.push(format!("Error: {}", unit.repeat(size / unit.len())));
    }
    let half = size / 2;
    let two = "Merged another source of the same torrent ({0} trackers added)";
    messages.push(two.replace("{0}", &"{0}".repeat(size / 3)));
    messages.push(format!(
        "{}: {}",
        "{1}".repeat(half / 3),
        "Task not found: ".repeat(half / 16)
    ));
    messages.push(format!("{}: {}", "{1}".repeat(half / 3), "x".repeat(half)));
    for (_, template) in cases("i18n-message")
        .iter()
        .enumerate()
        .filter_map(|(i, case)| {
            let input = case.input.as_str()?;
            (input.contains("Task not found") && input.contains("影片"))
                .then_some((i, input.to_owned()))
        })
    {
        // Two parts that multiply each other
        let long = template.replace("影片 A.mkv", &"{1}".repeat(20_000));
        messages.push(long.replace("Task not found", &"x".repeat(60_000)));
    }
    for message in &messages {
        for code in ["ENG", "TCH", "GER"] {
            let out = translate(language(code), message);
            assert!(out.len() <= (1 << 20) + 64 * message.len());
        }
    }
    let arguments = "{0}".repeat(size / 3);
    assert_eq!(
        text(Language::ENGLISH, "{0}", &[&arguments]).len(),
        arguments.len()
    );
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}
