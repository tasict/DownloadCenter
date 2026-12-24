//! What Deskpane accepts. A widget that breaks a rule is left out there without
//! a word, so the rules are checked here.

use std::collections::BTreeMap;

use serde_json::Value;

use super::super::manifest::{Manifest, OUTPUT, Widget, WidgetOption};
use super::super::read_dictionaries;
use super::{read, root, text};

type Texts = BTreeMap<String, String>;

/// Whether an id has only such characters, and begins with one of the others.
fn is_id(id: &str, first: fn(&u8) -> bool, other: fn(&u8) -> bool) -> bool {
    let bytes = id.as_bytes();
    bytes.len() <= 32 && bytes.first().is_some_and(first) && bytes.iter().all(other)
}

fn check_text(place: &str, texts: &Texts, most: usize, codes: &[String]) {
    assert!(
        texts.get("en").is_some_and(|text| !text.is_empty()),
        "{place}"
    );
    for (code, text) in texts {
        assert!(code == "en" || codes.contains(code), "{place}: {code}");
        let length = text.trim().chars().count();
        assert!(
            (1..=most).contains(&length),
            "{place} {code}: {length} characters"
        );
    }
}

fn check_url(id: &str, url: &str) {
    let lower = url.to_lowercase();
    let wrong = [" ", "\\", "//", "%2"]
        .iter()
        .any(|part| lower.contains(part));
    assert!(
        !url.is_empty() && !url.starts_with('/') && !wrong,
        "{id}: {url}"
    );
    assert!(
        !url.split('/').any(|part| matches!(part, "." | "..")),
        "{id}: {url}"
    );
}

fn check_sizes(id: &str, sizes: &Value) {
    let check = |list: &Value| {
        let list = list.as_array().unwrap();
        for size in list {
            assert!(
                matches!(size.as_str(), Some("s" | "m" | "l")),
                "{id}: {size}"
            );
        }
        !list.is_empty()
    };
    match sizes {
        Value::Object(shells) => {
            for (shell, list) in shells {
                assert!(matches!(&**shell, "desktop" | "phone"), "{id}: {shell}");
                check(list);
            }
        }
        list => assert!(check(list), "{id}: no size"),
    }
}

fn check_module(widget: &Widget<Texts>) {
    let (id, element) = (&widget.id, widget.element.as_deref().unwrap());
    let name = element.strip_prefix("downloadcenter-").unwrap();
    let is_word = |part: &str| {
        let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
        !part.is_empty() && part.bytes().all(plain)
    };
    assert!(
        name.split('-').all(is_word) && element.len() <= 64,
        "{id}: {element}"
    );
    let script = read(&root().join("shared/web").join(&widget.url)).unwrap();
    let script = String::from_utf8(script).unwrap();
    assert!(
        script.contains(&format!("'{element}'")),
        "{id}: {element} is not defined"
    );
}

fn check_option(id: &str, option: &WidgetOption<Texts>, codes: &[String]) {
    let place = format!("{id}.{}", option.id);
    let first = |c: &u8| c.is_ascii_lowercase();
    let good = is_id(&option.id, first, |c| {
        c.is_ascii_alphanumeric() || *c == b'_'
    });
    // Deskpane sets the first four, and the daemon takes no credentials in an
    // address
    let taken = [
        "size",
        "shell",
        "lang",
        "theme",
        "sid",
        "token",
        "access_token",
    ];
    assert!(good && !taken.contains(&&*option.id), "{place}");
    check_text(&place, &option.label, 40, codes);
    match &*option.kind {
        "choice" => {
            let choices = option.choices.as_ref().unwrap();
            assert!((1..=32).contains(&choices.len()), "{place}");
            for choice in choices {
                assert!((1..=64).contains(&choice.value.len()), "{place}");
                check_text(&place, &choice.label, 40, codes);
            }
        }
        "switch" | "text" => {}
        kind => panic!("{place}: {kind}"),
    }
}

#[test]
fn manifest_follows_the_rules() {
    let file = text(OUTPUT);
    assert!(file.len() <= 64 << 10);
    let manifest: Manifest<Texts> = serde_json::from_str(&file).unwrap();
    assert_eq!(manifest.v, 1);
    assert!((1..=16).contains(&manifest.widgets.len()));
    let codes: Vec<String> = read_dictionaries(&root()).unwrap().into_keys().collect();
    let mut seen = Vec::new();
    for widget in &manifest.widgets {
        let id = &widget.id;
        let first = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit();
        let other = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-';
        assert!(is_id(id, first, other) && !seen.contains(&id), "{id}");
        seen.push(id);
        check_text(id, &widget.title, 40, &codes);
        if let Some(description) = &widget.description {
            check_text(id, description, 120, &codes);
        }
        check_url(id, &widget.url);
        check_sizes(id, &widget.sizes);
        match &*widget.kind {
            "module" => check_module(widget),
            "data" => assert!((15..=3600).contains(&widget.refresh.unwrap()), "{id}"),
            kind => panic!("{id}: {kind}"),
        }
        let options = widget.options.as_deref().unwrap_or_default();
        assert!(options.len() <= 8, "{id}");
        for option in options {
            check_option(id, option, &codes);
        }
    }
}

/// The ids are stored in the layouts of the users: they never change.
#[test]
fn ids_stay() {
    let mut ids = Vec::new();
    for widget in Manifest::template(&root()).unwrap().widgets {
        ids.push(widget.id.clone());
        for option in widget.options.unwrap_or_default() {
            ids.push(format!("{}.{}", widget.id, option.id));
        }
    }
    let ids = ids.join(" ");
    assert!(ids.starts_with("queue queue.show add add.start"), "{ids}");
}
