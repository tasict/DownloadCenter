//! Turns the dictionaries into tables that need no work and no memory of
//! their own when the daemon runs.

use std::error::Error;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::{env, fs};

#[path = "src/placeholder.rs"]
mod placeholder;
#[path = "src/tables.rs"]
mod tables;

use tables::{Dictionary, Order, Texts};

/// Where the dictionaries are.
const SOURCE: &str = "../../../i18n";

/// The language in which versions up to 1.0.x wrote their messages.
const LEGACY: &str = "TCH";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn read<T: From<Dictionary>>(path: &Path) -> Result<T> {
    let text = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let texts: serde_json::Value = serde_json::from_slice(&text)?;
    let mut all = Dictionary::new();
    let text = |value: &serde_json::Value| value.as_str().map(String::from);
    match &texts {
        serde_json::Value::Object(texts) => {
            for (key, value) in texts {
                all.insert(
                    key.clone(),
                    text(value).ok_or("a translation that is no text")?,
                );
            }
        }
        serde_json::Value::Array(keys) => {
            for key in keys {
                all.insert(text(key).ok_or("a key that is no text")?, String::new());
            }
        }
        _ => return Err(format!("{}: neither texts nor keys", path.display()).into()),
    }
    Ok(all.into())
}

fn write_texts(out: &mut String, name: &str, texts: &Texts) -> Result<()> {
    let file = PathBuf::from(env::var("OUT_DIR")?).join(format!("{name}.txt"));
    fs::write(file, &texts.text)?;
    writeln!(
        out,
        "static {name}: Texts<'_> = Texts {{ text: include_str!(\"{name}.txt\"), ends: &{:?} }};",
        texts.ends
    )?;
    Ok(())
}

fn write_order(out: &mut String, name: &str, order: &Order) -> std::fmt::Result {
    writeln!(out, "static {name}: &[u16] = &{:?};", order.sorted)?;
    let templates = &order.templates;
    writeln!(
        out,
        "static {name}_TEMPLATES: &[(u16, u16)] = &{templates:?};"
    )
}

fn main() -> Result<()> {
    let source = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?).join(SOURCE);
    println!("cargo::rerun-if-changed={}", source.display());
    // For the tests
    println!("cargo::rustc-env=DICTIONARIES={}", source.display());

    // Only messages are looked for in what comes from elsewhere. The texts of
    // widgets, notifications and chat replies are given by their key, and
    // their short templates could match other messages. The rest of the
    // dictionaries is for the browser.
    let messages: Dictionary = read(&source.join("backend-keys.json"))?;
    let mut keys = messages.clone();
    keys.extend(read::<Dictionary>(&source.join("widget-keys.json"))?);
    keys.extend(read::<Dictionary>(&source.join("notify-keys.json"))?);
    let numbered = || keys.keys().enumerate();
    let is_message = |(_, key): &(usize, &String)| messages.contains_key(*key);

    let mut out = String::new();
    write_texts(
        &mut out,
        "ENGLISH",
        &Texts::new(keys.keys().map(|key| &**key)),
    )?;
    // A key without a translation is one that is not found
    let all = Order::new(numbered().map(|(i, key)| (i, &**key, "-")));
    writeln!(out, "static KEYS: &[u16] = &{:?};", all.sorted)?;
    let order = Order::new(
        numbered()
            .filter(is_message)
            .map(|(i, key)| (i, &**key, "-")),
    );
    write_order(&mut out, "MESSAGES", &order)?;

    let mut languages = Vec::new();
    for entry in fs::read_dir(source.join("lang"))? {
        let path = entry?.path();
        let code = path.file_stem().and_then(|name| name.to_str());
        let json = path
            .extension()
            .is_some_and(|extension| extension == "json");
        match code {
            Some(code) if json && !code.starts_with('.') => languages.push(code.to_owned()),
            _ => {}
        }
    }
    languages.sort();
    for code in &languages {
        let dictionary: Dictionary = read(&source.join(format!("lang/{code}.json")))?;
        let mut texts = Vec::new();
        for key in keys.keys() {
            match dictionary.get(key).filter(|text| !text.is_empty()) {
                Some(text) => texts.push(&**text),
                None => return Err(format!("{code} does not translate {key:?}").into()),
            }
        }
        write_texts(&mut out, code, &Texts::new(texts.iter().copied()))?;
        if code == LEGACY {
            let found = numbered().filter(is_message);
            let order = Order::new(found.map(|(i, key)| (i, texts[i], &**key)));
            let unique = order.sorted.windows(2).all(|two| {
                let [a, b] = [two[0], two[1]].map(|i| texts[usize::from(i)]);
                a != b
            });
            if !unique {
                return Err(format!("two messages are the same in {code}").into());
            }
            write_order(&mut out, "LEGACY", &order)?;
        }
    }
    writeln!(
        out,
        "static LANGUAGES: &[(&str, &Texts<'_>)] = &[(\"ENG\", &ENGLISH),"
    )?;
    for code in &languages {
        writeln!(out, "    (\"{code}\", &{code}),")?;
    }
    writeln!(out, "];")?;
    fs::write(PathBuf::from(env::var("OUT_DIR")?).join("texts.rs"), out)?;
    Ok(())
}
