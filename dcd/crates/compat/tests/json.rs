//! JSON compared with what the 1.x daemon wrote and read.

#![allow(clippy::unwrap_used)]

mod task;
mod vectors;

use std::collections::BTreeMap;
use std::time::Instant;

use dcd_compat::json::{self, Any, ReadError};
use dcd_compat::{encoding, json_fields, number, text};
use serde::Serialize;
use serde_json::{Value, json};
use task::Task;
use vectors::{Random, assemble, bytes, cases, damaged};

fn line<T: Serialize + ?Sized>(value: &T) -> String {
    let mut out = Vec::new();
    json::line(&mut out, value).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn output() {
    for case in cases("json-output") {
        let expected = case.output.unwrap();
        let expected = expected.as_str().unwrap();
        let input = case.input.as_object().unwrap();
        let (kind, value) = input.iter().next_back().unwrap();
        let written = match kind.as_str() {
            "string" => {
                let string = text::lossy(&bytes(value)).into_owned();
                assert_eq!(json::string(&string).unwrap() + "\n", expected);
                line(&string)
            }
            "float64" => {
                let bits = u64::from_str_radix(value.as_str().unwrap(), 16).unwrap();
                line(&f64::from_bits(bits))
            }
            "int64" => line(&value.as_str().unwrap().parse::<i64>().unwrap()),
            "null" => line(&None::<Vec<String>>),
            "empty" if value == "map" => line(&BTreeMap::<String, i64>::new()),
            "empty" => line(&Vec::<String>::new()),
            "bytes" => {
                let written: String = serde_json::from_str(expected).unwrap();
                assert_eq!(encoding::base64(&written).unwrap(), bytes(value));
                continue;
            }
            "map" | "int_map" | "document" => line(value),
            // How a task becomes this document is up to the core
            "user" => line(&serde_json::from_str::<Task>(expected).unwrap()),
            _ => panic!("{}: unknown kind {kind}", case.name),
        };
        assert_eq!(written, expected, "{}", case.name);
    }
}

/// The body of `POST /tasks`.
#[derive(Default)]
struct AddBody {
    source: String,
    sources: Option<Vec<String>>,
    folder: Option<String>,
    move_to: Option<String>,
    files: Any,
    auto_remove: Option<String>,
    start: Option<bool>,
    account: Option<Account>,
    content_of: String,
    headers: Option<Vec<String>>,
    name: String,
    proxy: String,
    skip_cert_check: Option<bool>,
}
json_fields!(AddBody {
    source,
    sources,
    folder,
    move_to,
    files,
    auto_remove,
    start,
    account,
    content_of,
    headers,
    name,
    proxy,
    skip_cert_check,
});

#[derive(Clone, Default)]
struct Account {
    mode: String,
    id: String,
    user: String,
    password: String,
}
json_fields!(Account { mode, id, user, password => "pass" });

impl AddBody {
    fn document(&self) -> Value {
        json!({
            "source": self.source,
            "sources": self.sources,
            "folder": self.folder,
            "move_to": self.move_to,
            "files": serde_json::from_str::<Value>(&self.files.value().to_string()).unwrap(),
            "auto_remove": self.auto_remove,
            "start": self.start,
            "account": self.account.as_ref().map(|a| json!({
                "mode": a.mode, "id": a.id, "user": a.user, "pass": a.password,
            })),
            "content_of": self.content_of,
            "headers": self.headers,
            "name": self.name,
            "proxy": self.proxy,
            "skip_cert_check": self.skip_cert_check,
        })
    }

    /// What an administrator's request asks for.
    fn options(&self) -> Value {
        let account = self.account.clone().unwrap_or_default();
        let selected = self.files.value().items().map(|items| {
            let numbers = items.filter_map(|item| item.as_f64());
            numbers.map(number::truncate).collect::<Vec<_>>()
        });
        let name = self.name.replace('/', "_");
        let name = match name.trim() {
            "." | ".." => "",
            name => name,
        };
        json!({
            "Owner": "admin", "Admin": true, "AllTasks": true, "Guard": false,
            "Caller": "Download Center", "Trackers": null,
            "TempDir": self.folder.as_deref().unwrap_or_default(),
            "MoveDir": self.move_to.as_deref().unwrap_or_default(),
            "MoveSet": self.move_to.is_some(),
            "Select": selected,
            "AutoRemove": self.auto_remove.as_deref().unwrap_or("default"),
            "Paused": self.start == Some(false),
            "AccountMode": account.mode, "AccountID": account.id,
            "ManualUser": account.user, "ManualPass": account.password,
            "ContentOf": self.content_of, "Proxy": self.proxy,
            "Headers": self.headers.as_ref().filter(|headers| !headers.is_empty()),
            "OutName": name,
            "SkipCertCheck": self.skip_cert_check.unwrap_or_default(),
        })
    }
}

/// `max_down` and `minutes` of the bodies that have them.
#[derive(Default)]
struct Numbers {
    max_down: Option<i64>,
    minutes: i64,
}
json_fields!(Numbers { max_down, minutes });

/// Compares numbers by their value: the vectors have 100 for `1e2`.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| same(a, b)))
        }
        _ => a == b,
    }
}

#[test]
fn input() {
    for case in cases("json-input") {
        let input = case.input.as_object().unwrap();
        let (kind, value) = input.iter().next().unwrap();
        let body = match kind.as_str() {
            "body_parts" => assemble(value),
            _ => bytes(value),
        };
        let (result, read) = if kind == "numbers" {
            let mut numbers = Numbers::default();
            let result = json::decode_body(&body, &mut numbers);
            let read = json!({"max_down": numbers.max_down, "minutes": numbers.minutes});
            (result, read)
        } else {
            let mut body_ = AddBody::default();
            let result = json::decode_body(&body, &mut body_);
            let read = match kind.as_str() {
                "body" => json!({"body": body_.document(), "options": body_.options()}),
                _ => json!({"source_length": body_.source.len()}),
            };
            (result, read)
        };
        match (result, case.output) {
            (Ok(()), Ok(expected)) => {
                assert!(same(&read, &expected), "{}:\n{read}\n{expected}", case.name);
            }
            (Err(error), Err(expected)) => match &error.0 {
                ReadError::Syntax(_) => assert_eq!(error.to_string(), expected, "{}", case.name),
                // The end of these texts names Go types; they are not part
                // of what integrators can rely on
                ReadError::Type(_) => {
                    let start = |text: &str| text.split(" into ").next().unwrap().to_owned();
                    assert_eq!(start(&error.to_string()), start(&expected), "{}", case.name);
                }
            },
            (result, expected) => panic!("{}: {result:?}, not {expected:?}", case.name),
        }
    }
}

#[test]
fn text_of_a_type_error() {
    let mut body = AddBody::default();
    let error = |text: &str, body: &mut AddBody| {
        let result = json::decode_body(text.as_bytes(), body);
        result.unwrap_err().to_string()
    };
    for (text, expected) in [
        ("[]", "array into a value of type object"),
        (r#"{"source":5}"#, "number into field source of type string"),
        (
            r#"{"Sources":["a",{}]}"#,
            "object into field sources.1 of type string",
        ),
        (
            r#"{"account":{"ID":true}}"#,
            "bool into field account.id of type string",
        ),
        (
            r#"{"files":[1,1e999]}"#,
            "number 1e999 into field files of type number",
        ),
    ] {
        let expected = format!("Invalid JSON format: json: cannot unmarshal {expected}");
        assert_eq!(error(text, &mut body), expected);
    }
}

#[test]
fn what_fits_is_read_in_spite_of_an_error() {
    let mut body = AddBody::default();
    let text = br#"{"name":5,"source":"a","sources":["b",5,"c"],"account":{"id":[],"mode":"m"}}"#;
    assert!(json::decode(text, &mut body).is_err());
    assert_eq!(body.source, "a");
    assert_eq!(
        body.sources.as_deref(),
        Some(&["b".into(), String::new(), "c".into()][..])
    );
    assert_eq!(body.account.unwrap().mode, "m");

    let mut body = AddBody::default();
    assert!(json::decode(br#"{"source":"a","name":"b"},"#, &mut body).is_err());
    assert_eq!(body.source, "", "a text that is no JSON changes nothing");
}

#[test]
fn reads_into_what_is_there() {
    #[derive(Debug, Default, PartialEq)]
    struct Profile {
        id: String,
        port: i64,
    }
    json_fields!(Profile { id, port });
    #[derive(Default)]
    struct Settings {
        profiles: Vec<Profile>,
        ratio: f64,
        names: BTreeMap<String, Profile>,
    }
    json_fields!(Settings {
        profiles,
        ratio,
        names
    });

    let profile = |id: &str, port| Profile {
        id: id.into(),
        port,
    };
    let start = || Settings {
        profiles: vec![profile("a", 1), profile("b", 2)],
        ratio: 1.5,
        names: BTreeMap::from([("x".into(), profile("c", 3))]),
    };
    let read = |text: &str| {
        let mut settings = start();
        json::decode(text.as_bytes(), &mut settings).unwrap();
        settings
    };
    assert_eq!(read("{}").profiles, start().profiles);
    assert_eq!(
        read(r#"{"profiles":[{"port":9}]}"#).profiles,
        [profile("a", 9)]
    );
    assert_eq!(
        read(r#"{"profiles":[null,{"id":"z"},{}]}"#).profiles,
        [profile("a", 1), profile("z", 2), profile("", 0)]
    );
    assert!(read(r#"{"profiles":null}"#).profiles.is_empty());
    assert!(read(r#"{"profiles":[]}"#).profiles.is_empty());
    assert_eq!(read(r#"{"ratio":null}"#).ratio, 1.5);
    assert_eq!(read(r#"{"RATIO":2}"#).ratio, 2.0);
    // An entry of a map starts anew, and its name is taken as it is
    let names = read(r#"{"names":{"x":{"id":"d"},"X":{"port":5}}}"#).names;
    assert_eq!(names["x"], profile("d", 0));
    assert_eq!(names["X"], profile("", 5));
    assert!(read(r#"{"names":null}"#).names.is_empty());
}

#[test]
fn values_of_any_type() {
    let read = |text: &str| {
        let mut any = Any::default();
        json::decode(text.as_bytes(), &mut any).unwrap();
        any
    };
    assert!(Any::default().value().is_null() && read("null").value().is_null());
    assert_eq!(
        read(r#" "al\u006c" "#).value().as_str().as_deref(),
        Some("all")
    );
    assert_eq!(read("-1.5e1").value().as_f64(), Some(-15.0));
    assert_eq!(read("true").value().as_bool(), Some(true));
    assert!(read("[]").value().items().unwrap().next().is_none());
    let any = read(r#"{"before": "a", "n": [1, {"x": [2]}, "3"], "before":{}, "e": null}"#);
    let members: Vec<_> = any.value().members().unwrap().collect();
    let names: Vec<_> = members.iter().map(|(name, _)| name.as_ref()).collect();
    assert_eq!(names, ["before", "n", "before", "e"]);
    let items: Vec<_> = members[1]
        .1
        .items()
        .unwrap()
        .map(|i| i.to_string())
        .collect();
    assert_eq!(items, ["1", r#"{"x": [2]}"#, r#""3""#]);
    assert!(members[2].1.members().unwrap().next().is_none());
    assert!(members[3].1.is_null());
    for (value, others) in [("5", 0), (r#""5""#, 1), ("[5]", 2), ("{}", 3), ("true", 4)] {
        let any = read(value);
        let any = any.value();
        let is = [
            any.as_f64().is_some(),
            any.as_str().is_some(),
            any.items().is_some(),
            any.members().is_some(),
            any.as_bool().is_some(),
        ];
        assert!(
            is.iter().enumerate().all(|(i, is)| *is == (i == others)),
            "{value}"
        );
    }
}

#[test]
fn depth() {
    let nested = |n: usize| [b"[".repeat(n), b"]".repeat(n)].concat();
    let mut any = Any::default();
    assert!(json::decode(&nested(10_000), &mut any).is_ok());
    let error = json::decode(&nested(10_001), &mut any).unwrap_err();
    assert_eq!(error.to_string(), "exceeded max depth");
}

/// Decodes into everything there is; the type errors do not matter.
fn read_all(text: &[u8]) {
    let mut body = AddBody::default();
    if let Err(json::BodyError(error)) = json::decode_body(text, &mut body) {
        let _ = error.to_string();
    }
    let _ = json::decode(text, &mut BTreeMap::<String, Vec<Option<f64>>>::new());
    let mut any = Any::default();
    if json::decode(text, &mut any).is_ok() {
        let any = any.value();
        let _ = (any.as_str(), any.as_f64(), any.as_bool());
        any.items()
            .into_iter()
            .flatten()
            .for_each(|item| drop(item.to_string()));
        any.members()
            .into_iter()
            .flatten()
            .for_each(|member| drop(member.1.as_str()));
    }
}

/// Damaged bodies: no panic, and the same opinion of what JSON is as
/// serde_json.
#[test]
fn damaged_input() {
    let mut texts = Vec::new();
    for case in cases("json-input") {
        if let Some(body) = case.input.get("body").or(case.input.get("numbers")) {
            let body = bytes(body);
            if body.len() < 1000 {
                texts.push(body);
            }
        }
    }
    let (mut good, mut bad) = (0, 0);
    damaged(&texts, 60_000, |text| {
        read_all(text);
        let mine = json::decode(text, &mut Any::default());
        let refused = matches!(mine, Err(ReadError::Syntax(_)));
        *if refused { &mut bad } else { &mut good } += 1;
        // serde_json also refuses bytes that are not UTF-8 and halves of
        // surrogate pairs
        let text = text::lossy(text);
        if !text.contains("\\u") {
            let other = serde_json::from_str::<serde::de::IgnoredAny>(&text);
            assert_eq!(refused, other.is_err(), "{text}");
        }
    });
    assert!(good > 5000 && bad > 5000, "{good} {bad}");
}

#[test]
fn large_input_takes_linear_time() {
    // No body is longer; a build without optimisation is many times slower
    const SIZE: usize = json::BODY_LIMIT / if cfg!(debug_assertions) { 8 } else { 1 };
    let started = Instant::now();
    let mut random = Random::new(7);
    let mut noise: Vec<u8> = (0..SIZE).map(|_| random.below(256) as u8).collect();
    noise[0] = b'"';
    let fill = |start: &str, unit: &str, end: &str| {
        let unit = unit.as_bytes();
        [
            start.as_bytes(),
            &unit.repeat(SIZE / unit.len()),
            end.as_bytes(),
        ]
        .concat()
    };
    for text in [
        fill("", "[", ""),
        fill("", "{\"a\":", ""),
        fill("[", "[],", "0]"),
        fill("[", "1,", "1]"),
        fill("[", "1e9,", "1]"),
        fill("[", "\"\",", "9]"),
        fill("", "9", ""),
        fill("{\"source\":\"", "\\u0000", "\"}"),
        fill("{\"source\":\"", "\\\\", "\"}"),
        fill("{\"source\":\"", "\\ud800", ""),
        fill("{", "\"source\":\"\",", "\"a\":0}"),
        fill("{", "\"files\":[],", "\"a\":0}"),
        fill("{", "\"\":5,", "\"a\":0}"),
        fill("", " ", "{}"),
        noise,
    ] {
        read_all(&text);
        let text = text::lossy(&text);
        let mut out = Vec::new();
        json::append(&mut out, text.as_ref()).unwrap();
    }
    // Far more than it takes, far less than quadratic time would
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}
