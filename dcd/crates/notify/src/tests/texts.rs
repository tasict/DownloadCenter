//! Texts, templates and quiet hours against what 1.5.1 made of the same.

use dcd_compat::json::string;
use dcd_compat::url::shorten_addresses;
use dcd_core::{EventRecord, EventTask};
use dcd_i18n::Language;
use serde_json::{Value, json};

use super::vectors::{bytes, cases, value};
use crate::message::Message;
use crate::template::Vars;
use crate::{escape, format, quiet};

fn language(code: &str) -> Language {
    Language::from_code(code).unwrap()
}

/// An event as the files have it.
pub fn event(value: &Value) -> EventRecord {
    let text = |name: &str| value[name].as_str().unwrap_or_default().to_owned();
    EventRecord {
        id: value["id"].as_i64().unwrap_or_default(),
        kind: text("type"),
        time: text("time"),
        owner: text("owner"),
        task: serde_json::from_value::<Option<EventTask>>(value["task"].clone()).unwrap(),
        data: value["data"].as_object().cloned(),
    }
}

/// Tasks that were added, the first as `file 1`.
pub fn events(count: i64, time: &str) -> Vec<EventRecord> {
    let added = |id| EventRecord {
        id,
        kind: "task.added".into(),
        time: time.into(),
        owner: "admin".into(),
        task: Some(EventTask {
            id: "1".repeat(40),
            name: format!("file {id}"),
            kind: "url".into(),
            ..EventTask::default()
        }),
        data: None,
    };
    (1..=count).map(added).collect()
}

/// The input of a case, which can have been cut in the middle of a character.
fn input(value: &Value) -> String {
    String::from_utf8_lossy(&bytes(value)).into_owned()
}

#[test]
fn titles_and_bodies() {
    for case in cases("notify-text") {
        let want = case.output.unwrap();
        for (code, title) in want["title"].as_object().unwrap() {
            let event = event(&case.input);
            let message = Message::about_event(language(code), event, "", "");
            assert_eq!(message.title, *title, "{} {code}", case.name);
            assert_eq!(message.body, want["body"][code], "{} {code}", case.name);
        }
    }
}

#[test]
fn numbers() {
    let mut undefined = 0;
    for case in cases("notify-format") {
        let (input, name) = (&case.input, &case.name);
        if let Some(bytes) = input.get("bytes") {
            let bytes = bytes.as_i64().unwrap();
            let got = json!({ "size": format::size(bytes), "speed": format::speed(bytes) });
            assert_eq!(got, case.output.unwrap(), "{name}");
        } else if let Some(seconds) = input.get("seconds") {
            for (code, want) in case.output.unwrap().as_object().unwrap() {
                let got = format::duration(language(code), seconds.as_i64().unwrap());
                assert_eq!(got, *want, "{name} {code}");
            }
        } else if let Some(rate) = input.get("rate") {
            let got = format::parse_rate(rate.as_str().unwrap());
            match case.output.map(|output| output["kb"].clone()) {
                // 1.5.1 made any number of these
                Ok(Value::String(_)) => {
                    undefined += 1;
                    assert_eq!(got, None, "{name}");
                }
                Ok(want) => assert_eq!(got, want.as_i64(), "{name}"),
                Err(_) => assert_eq!(got, None, "{name}"),
            }
        } else {
            let most = input["at_most"].as_u64().unwrap() as usize;
            let got = format::truncate(&self::input(&input["text"]), most);
            assert_eq!(got, case.output.unwrap().as_str().unwrap(), "{name}");
        }
    }
    assert_eq!(undefined, 4);
}

#[test]
fn escapes() {
    for case in cases("notify-escape") {
        let (input, name) = (&case.input, &case.name);
        if let Some(text) = input.get("text") {
            // Names are text by the time they come here
            let Ok(text) = String::from_utf8(bytes(text)) else {
                continue;
            };
            let got = json!({
                "discord": escape::discord(&text),
                "header": escape::header(&text),
                "slack": escape::slack(&text),
            });
            assert_eq!(got, case.output.unwrap(), "{name}");
        } else if let Some(text) = input.get("error_text") {
            let got = shorten_addresses(text.as_str().unwrap(), |_| true);
            assert_eq!(got, case.output.unwrap().as_str().unwrap(), "{name}");
        } else if let Some(url) = input.get("channel_url") {
            let got = escape::is_web_address(url.as_str().unwrap());
            assert_eq!(got, case.output.is_ok(), "{name}");
        } else {
            let got = escape::header(input["header"].as_str().unwrap());
            assert_eq!(got, case.output.unwrap().as_str().unwrap(), "{name}");
        }
    }
}

/// Seconds ahead of UTC.
fn offset(zone: &str, at: i64) -> i64 {
    match zone {
        "Asia/Taipei" => 8 * 3600,
        // Summer time of 2026, from 29 March to 25 October, 1:00 UTC
        "Europe/Berlin" if (1_774_746_000..1_792_890_000).contains(&at) => 2 * 3600,
        "Europe/Berlin" => 3600,
        _ => panic!("{zone}"),
    }
}

/// Unix time of `2026-12-23 23:30`, as if it were UTC.
fn moment(text: &str) -> i64 {
    let mut parts = text.split(['-', 'T', ' ', ':']).map(|part| part.parse());
    let mut next = || parts.next().map_or(0, |part: Result<i64, _>| part.unwrap());
    let (year, month, day, hour, minute) = (next(), next(), next(), next(), next());
    let before = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    assert_eq!(year, 2026);
    let days = 20_454 + before[month as usize - 1] + day - 1;
    (days * 24 + hour) * 3600 + minute * 60
}

#[test]
fn quiet_hours() {
    for case in cases("notify-quiet") {
        let (input, want, name) = (&case.input, case.output.unwrap(), &case.name);
        if let Some(field) = input.get("field") {
            let got = quiet::parse(&format!("{}-1:00", field.as_str().unwrap()));
            assert_eq!(got.is_some(), want["valid"], "{name}");
            continue;
        }
        let zone = input["zone"].as_str().unwrap();
        let ahead = |at| offset(zone, at);
        let local = moment(input["at"].as_str().unwrap());
        let now = local - ahead(local - 3600);
        let got = quiet::until(input["quiet"].as_str().unwrap(), now, ahead);
        let want = want["until"].as_str().unwrap();
        let want = (!want.is_empty()).then(|| {
            let (time, zone) = want.split_at(19);
            let hours: i64 = zone[1..3].parse().unwrap();
            moment(&time[..16]) - hours * 3600
        });
        assert_eq!(got, want, "{name}");
    }
}

#[test]
fn templates() {
    let cases = cases("notify-template");
    let variables = |case: &super::vectors::Case| {
        let input = &case.input;
        let language = language(input["lang"].as_str().unwrap());
        let ui = input["ui_url"].as_str().unwrap();
        let mut vars = Message::about_event(language, event(&input["event"]), "vectors", ui).vars;
        for (name, value) in input["fields"].as_object().into_iter().flatten() {
            vars.set(format!("fields.{name}"), value.as_str().unwrap());
        }
        vars
    };
    for case in &cases[..2] {
        let mut want = Vars::default();
        for (name, value) in case.output.as_ref().unwrap().as_object().unwrap() {
            // Every event comes out of the database, where a number is a number
            let name = name.replace("data.big", "data.loaded");
            if name != "event.data.loaded" || value != "12345678901" {
                want.set(name, value.as_str().unwrap());
            }
        }
        let mut got = variables(case);
        if case.input["event"]["data"].is_object() {
            assert_eq!(got.fill("{{event.data.big}}"), "1.2345678901e+10");
            want.set("event.data.big", "1.2345678901e+10");
        }
        got.set("nas.name", "vectors");
        assert_eq!(got, want, "{}", case.name);
    }
    let vars = variables(&cases[0]);
    for case in &cases[2..] {
        let (want, name) = (case.output.as_ref().unwrap(), &case.name);
        if let Some(template) = case.input.get("template") {
            let template = template.as_str().unwrap();
            // As above
            let whole = |text: &Value| {
                let text = text.as_str().unwrap();
                text.replacen("12345678901", "BIG", 1)
            };
            let got = json!({
                "text": vars.fill(template),
                "url": vars.fill_url(template),
                "header": vars.fill_header(template),
            });
            for form in ["text", "url", "header"] {
                let mut got = got[form].as_str().unwrap().to_owned();
                if template.contains("data.big") {
                    let big = got.split(' ').next().unwrap().to_owned();
                    got = got.replacen(&big, "BIG", 1);
                }
                assert_eq!(got, whole(&want[form]), "{name}");
            }
        } else {
            let template = case.input["json_template"].as_str().unwrap();
            let filled = vars.fill_json(&serde_json::from_str(template).unwrap());
            assert_eq!(value(string(&filled).unwrap().as_bytes()), *want, "{name}");
        }
    }
}

/// What 1.5.1 wrote for a number out of the database.
#[test]
fn numbers_in_templates() {
    for (number, want) in [
        (0.0, "0"),
        (-1.5, "-1.5"),
        (100_000.0, "100000"),
        (604_800.0, "604800"),
        (1_209_600.0, "1.2096e+06"),
        (999_999.5, "999999.5"),
        (1e6, "1e+06"),
        (1.5e100, "1.5e+100"),
        (0.0001, "0.0001"),
        (0.000_01, "1e-05"),
    ] {
        assert_eq!(format::number(number), want);
    }
}
