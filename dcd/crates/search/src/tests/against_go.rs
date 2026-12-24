//! What 1.5.1 made of the inputs in `tests/vectors`.

use std::collections::BTreeMap;
use std::sync::Arc;

use dcd_compat::url::Url;
use serde_json::{Value, json};

use super::vectors::{bytes, cases};
use super::world::lonely_net;
use crate::answer::AnswerError;
use crate::builtin;
use crate::category::Category;
use crate::error::Error;
use crate::hit::{Hit, merge};
use crate::mapping::Raw;
use crate::plugin::{Plugin, Values};
use crate::value;

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

fn plugin_of(input: &Value) -> Arc<Plugin> {
    match input["builtin"].as_str() {
        Some(id) => Arc::clone(builtin::find(id).unwrap()),
        None => Arc::new(Plugin::read(text(input, "definition").as_bytes()).unwrap()),
    }
}

fn values(input: &Value) -> Values {
    serde_json::from_value(input["values"].clone()).unwrap_or_default()
}

/// A result with what it does not show.
fn whole(hit: &Hit) -> Value {
    let mut value = serde_json::to_value(hit).unwrap();
    value["Torrent"] = json!(hit.torrent);
    value["Trackers"] = json!((!hit.trackers.is_empty()).then_some(&hit.trackers));
    value
}

/// 1.x also noted which source an address came from; it is needed only while
/// the results are of one source.
fn without_source(mut value: Value) -> Value {
    if let Some(list) = value.as_array_mut() {
        for hit in list {
            *hit = without_source(hit.take());
        }
    } else if let Some(object) = value.as_object_mut() {
        object.remove("TorrentSource");
        if object.get("Trackers") == Some(&json!([])) {
            object.insert("Trackers".to_owned(), Value::Null);
        }
    }
    value
}

#[test]
fn plugin_files() {
    for case in cases("search-plugin") {
        let file = match case.input["spaces"].as_u64() {
            Some(count) => " ".repeat(count as usize),
            None => case.input.as_str().unwrap().to_owned(),
        };
        let result = Plugin::read(file.as_bytes()).map_err(Error::from);
        match (result.and_then(builtin::not_one), case.output) {
            (Ok(plugin), Ok(expected)) => {
                let or_null = |list: Vec<Value>| json!((!list.is_empty()).then_some(list));
                let settings = plugin.settings();
                let headers = plugin.header_names().into_iter().map(Value::from);
                let found = json!({
                    "file": String::from_utf8(plugin.to_file().unwrap()).unwrap(),
                    "categories": plugin.supported_categories(),
                    "enabled": plugin.enabled_by_default(),
                    "headers": or_null(headers.collect()),
                    "host": plugin.host(&Values::new()),
                    "settings": or_null(settings.iter().map(|setting| json!(setting)).collect()),
                });
                assert_eq!(found, expected, "{}", case.name);
            }
            (Err(error), Err(expected)) => {
                let internal = ["cannot unmarshal", "EOF"];
                if !internal.iter().any(|text| expected.contains(text)) {
                    assert_eq!(error.to_string(), expected, "{}", case.name);
                }
            }
            (result, expected) => panic!("{}: {result:?}, not {expected:?}", case.name),
        }
    }
}

#[test]
fn settings() {
    for case in cases("search-settings") {
        let plugin = plugin_of(&case.input);
        let values = values(&case.input);
        let expected = case.output.unwrap();
        let error = plugin.check_values(&values).err().map(|e| e.to_string());
        assert_eq!(
            error.as_deref(),
            expected["error"].as_str(),
            "{}",
            case.name
        );
        assert_eq!(
            plugin.is_complete(&values),
            expected["complete"],
            "{}",
            case.name
        );
        assert_eq!(plugin.host(&values), expected["host"], "{}", case.name);
        let secrets = plugin.secrets(&values);
        let secrets = json!((!secrets.is_empty()).then_some(secrets));
        assert_eq!(secrets, expected["secrets"], "{}", case.name);
    }
}

#[test]
fn requests() {
    for case in cases("search-request") {
        if case.input["text"].is_object() {
            // A keyword is text by the time it gets here
            continue;
        }
        let category = Category::parse(text(&case.input, "category"));
        let result =
            plugin_of(&case.input).call(text(&case.input, "text"), category, &values(&case.input));
        let result = match result {
            Ok(Some(call)) => {
                let headers = BTreeMap::from_iter(call.headers);
                let headers = (!headers.is_empty()).then_some(headers);
                Ok(json!({"url": call.url, "headers": headers}))
            }
            Ok(None) => Err("Nothing to search for".to_owned()),
            Err(error) => Err(error.to_string()),
        };
        assert_eq!(result, case.output, "{}", case.name);
    }
}

#[test]
fn answers() {
    let net = lonely_net();
    for case in cases("search-answer") {
        let many = case.input["items"].as_u64();
        let body = many.map(|count| {
            let item = |n| format!(r#"{{"ok":1,"name":["{n}"],"hash":"{n:040x}"}}"#);
            format!("[{}]", Vec::from_iter((0..count).map(item)).join(","))
        });
        let body = body.map_or_else(|| bytes(&case.input["body"]), String::into_bytes);
        let result =
            plugin_of(&case.input).read_answer(&body, text(&case.input, "base"), &|tracker| {
                net.is_public_tracker(tracker)
            });
        match (result, case.output) {
            (Ok(hits), Ok(expected)) if many.is_some() => {
                let last = &hits.last().unwrap().title;
                assert_eq!(json!({"results": hits.len(), "last": last}), expected);
            }
            (Ok(hits), Ok(expected)) => {
                let hits = Value::from_iter(hits.iter().map(whole));
                assert_eq!(hits, without_source(expected), "{}", case.name);
            }
            (Err(AnswerError::Unreadable), Err(expected)) => {
                assert!(
                    expected.starts_with("Could not read the answer"),
                    "{}",
                    case.name
                );
            }
            (Err(AnswerError::Torznab { code, text }), Err(expected)) => {
                assert_eq!(
                    format!("Torznab error {code}: {text}"),
                    expected,
                    "{}",
                    case.name
                );
            }
            (result, expected) => panic!("{}: {result:?}, not {expected:?}", case.name),
        }
    }
}

#[test]
fn results() {
    let net = lonely_net();
    for case in cases("search-result") {
        if case.input["item"]["title"].is_object() {
            // A title is text by the time it gets here
            continue;
        }
        let prefer = match text(&case.input, "prefer") {
            "" => String::new(),
            prefer => format!(r#""prefer":"{prefer}","#),
        };
        let file = format!(r#"{{"schema":1,"id":"src","name":"S",{prefer}"type":"torznab"}}"#);
        let plugin = Plugin::read(file.as_bytes()).unwrap();
        let item = |name| text(&case.input["item"], name).to_owned();
        let raw = Raw {
            title: item("title"),
            size: item("size"),
            infohash: item("infohash"),
            magnet: item("magnet"),
            torrent: item("torrent"),
            page: item("page"),
            date: item("date"),
            seeders: item("seeders"),
            leechers: item("leechers"),
            peers: item("peers"),
            category: Category::parse(&item("category")),
        };
        let base = Url::parse(text(&case.input, "base")).ok();
        let hit = plugin.hit(&raw, base.as_ref(), &|tracker| {
            net.is_public_tracker(tracker)
        });
        let hit = hit.as_ref().map_or(Value::Null, whole);
        assert_eq!(hit, without_source(case.output.unwrap()), "{}", case.name);
    }
}

#[test]
fn single_values() {
    for case in cases("search-value") {
        let input = &case.input;
        let output = if let Some(number) = input["number"].as_str() {
            json!(value::number(number))
        } else if let Some(date) = input["date"].as_str() {
            json!(value::date(date))
        } else if let Some(keyword) = input["keyword"].as_str() {
            let words = Vec::from_iter(keyword.split_whitespace().map(str::to_lowercase));
            json!(crate::hit::has_words(text(input, "title"), &words))
        } else if let Some(title) = input["title"].as_str() {
            json!(value::title(title))
        } else {
            // A title is text by the time it gets here
            assert!(input["title"]["hex"].is_string(), "{}", case.name);
            continue;
        };
        assert_eq!(output, case.output.unwrap(), "{}", case.name);
    }
}

fn hit_of(value: &Value) -> Hit {
    let strings = |name: &str| -> Vec<String> {
        serde_json::from_value(value[name].clone()).unwrap_or_default()
    };
    Hit {
        title: text(value, "title").to_owned(),
        size: value["size"].as_i64(),
        seeders: value["seeders"].as_i64(),
        leechers: value["leechers"].as_i64(),
        webseed: value["webseed"] == true,
        date: value["date"].as_i64().unwrap_or_default(),
        category: Category::parse(text(value, "category")),
        sources: strings("sources"),
        page: text(value, "page").to_owned(),
        infohash: text(value, "infohash").to_owned(),
        magnet: text(value, "magnet").to_owned(),
        torrent_url: text(value, "torrent_url").to_owned(),
        reference: text(value, "ref").to_owned(),
        torrent: text(value, "Torrent").to_owned(),
        trackers: strings("Trackers"),
    }
}

#[test]
fn merging() {
    for case in cases("search-merge") {
        let lists: Vec<Vec<Hit>> = case
            .input
            .as_array()
            .into_iter()
            .flatten()
            .map(|list| list.as_array().into_iter().flatten().map(hit_of).collect())
            .collect();
        let merged = merge(lists.iter().map(Vec::as_slice));
        let merged = Value::from_iter(merged.iter().map(whole));
        assert_eq!(
            merged,
            without_source(case.output.unwrap()),
            "{}",
            case.name
        );
    }
}

#[test]
fn shapes() {
    for case in cases("search-shape") {
        let read = |name| Plugin::read(text(&case.input, name).as_bytes()).unwrap();
        let (old, new) = (read("old"), read("new"));
        let expected = case.output.unwrap();
        assert_eq!(old.same_shape(&new), expected["same"], "{}", case.name);
        assert_eq!(
            new.same_shape(&old),
            expected["same_backwards"],
            "{}",
            case.name
        );
    }
}
