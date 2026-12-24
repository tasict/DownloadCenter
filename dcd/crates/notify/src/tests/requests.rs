//! What each service is sent, against what 1.5.1 sent.

use std::collections::BTreeMap;

use dcd_compat::json::string;
use dcd_compat::url::shorten_addresses;
use dcd_i18n::Language;
use serde_json::{Value, json};

use super::texts::{event, events};
use super::vectors::{Case, cases};
use crate::adapters::Adapter;
use crate::event_log;
use crate::format::truncate;
use crate::message::{Button, Message};
use crate::outgoing::{
    Config, Envelope, Failure, Outgoing, compose, is_from_line, line_message, sign, webhook_body,
};
use crate::services::built_in;
use crate::telegram;

/// The adapters of the cases.
const ADAPTERS: [&str; 4] = [
    r#"{"adapter":"x","title":"X","request":{"method":"PUT","url":"{{fields.url}}/{{task.name}}?t={{event.type}}","headers":{"X-Title":"{{event.title}}","X-Key":"{{fields.key}}"},"body":{"text":"{{event.body}}","n":1}},"fields":[{"key":"url","label":"URL","type":"url"},{"key":"key","label":"Key","type":"secret"}]}"#,
    r#"{"adapter":"get","title":"G","request":{"method":"GET","url":"https://a.example/?n={{task.name}}","body":"x"},"fields":[]}"#,
    r#"{"adapter":"text","title":"T","request":{"method":"POST","url":"https://a.example/","headers":{"Content-Type":"text/plain"},"body":"{{event.title}} <b>"},"fields":[]}"#,
    r#"{"adapter":"bad","title":"B","request":{"method":"POST","url":"{{fields.url}}"},"fields":[{"key":"url","type":"url"}]}"#,
];

fn language(input: &Value) -> Language {
    Language::from_code(input["lang"].as_str().unwrap())
        .unwrap_or(Language::from_code("TCH").unwrap())
}

/// The requests as the files have them.
fn written(outgoing: &Outgoing) -> Value {
    let headers: BTreeMap<_, _> = outgoing.headers.iter().cloned().collect();
    let headers: BTreeMap<_, _> = headers
        .into_iter()
        .map(|(name, value)| (name.replace("X-DC-", "X-Dc-"), value))
        .collect();
    json!({
        "method": outgoing.method.as_str(),
        "url": outgoing.url,
        "headers": headers,
        "body": std::str::from_utf8(&outgoing.body).unwrap(),
    })
}

fn message(input: &Value) -> Message {
    let ui = "https://nas.example/DownloadCenter/";
    let message = Message::about_event(language(input), event(&input["event"]), "NAS", ui)
        .with_template(input["template"].as_str().unwrap());
    match input["operate"].as_bool().unwrap() {
        true => message.with_buttons(language(input)),
        false => message,
    }
}

fn config(input: &Value) -> Config {
    let mut config = Config::default();
    let service = built_in(input["service"].as_str().unwrap());
    for field in service.iter().flat_map(|service| service.fields) {
        config.set(field.key, field.default);
    }
    for part in ["config", "secrets"] {
        for (key, value) in input[part].as_object().into_iter().flatten() {
            config.set(key, value.as_str().unwrap());
        }
    }
    config
}

fn request(input: &Value, message: &Message, config: &Config) -> Result<Outgoing, Failure> {
    let service = input["service"].as_str().unwrap();
    if service == "telegram" {
        let chat = match config.get("chat_id") {
            "" => return Err(Failure::new(telegram::NO_RECIPIENT)),
            chat => chat,
        };
        let body = telegram::text_message(chat, &message.text(), &message.buttons);
        return telegram::call(telegram::BASE, config, "sendMessage", &body);
    }
    if let Some(name) = service.strip_prefix("adapter:") {
        let adapters = ADAPTERS.iter().map(|text| Adapter::parse(text.as_bytes()));
        let found = adapters.map(Result::unwrap).find(|a| a.id == name);
        let adapter = found.ok_or(Failure::new(Adapter::GONE))?;
        return adapter.compose(&message.vars, config);
    }
    let envelope = Envelope {
        config,
        ui: "https://nas.example/DownloadCenter/",
        now: input["now"].as_i64().unwrap(),
        delivery: "0123456789",
        line: "https://api.line.me",
    };
    compose(service, message, &envelope)
}

/// A message to a service: what it is sent, and what is wrong before that.
fn sent(case: &Case) {
    let (input, want) = (&case.input, case.output.as_ref().unwrap());
    let name = format!("{} {}", case.name, input["service"]);
    let (message, config) = (message(input), config(input));
    assert_eq!(message.title, want["title"], "{name}");
    assert_eq!(message.body, want["body"], "{name}");
    let buttons = json!(message.buttons);
    let none = json!([]);
    let wanted = match &want["buttons"] {
        Value::Null => &none,
        buttons => buttons,
    };
    assert_eq!(buttons, *wanted, "{name}");
    if input["service"] == "qts" {
        assert_eq!(json!(event_log::arguments(&message)), want["log_tool"]);
        return;
    }
    match request(input, &message, &config) {
        Ok(outgoing) => assert_eq!(json!([written(&outgoing)]), want["requests"], "{name}"),
        Err(failure) => {
            assert_eq!(failure.text, want["error"], "{name}");
            assert_eq!((failure.status, &want["requests"]), (0, &Value::Null));
        }
    }
}

#[test]
fn what_services_are_sent() {
    for case in cases("notify-send") {
        let (input, want) = (&case.input, &case.output);
        let want = want.as_ref().unwrap();
        if input.get("service").is_some() {
            sent(&case);
        } else if let Some(count) = input.get("digest_of") {
            let count = count.as_i64().unwrap();
            let time = "2026-12-23T10:20:00+08:00";
            let digest = Message::digest(
                language(input),
                (99, time.to_owned()),
                events(count, time),
                "admin",
                "NAS",
                "",
            );
            assert_eq!(digest.title, want["title"]);
            assert_eq!(digest.body, want["body"]);
            // With a number of its own, which it did not have
            let body = webhook_body(&digest).replace(r#""id":99,"#, "");
            assert_eq!(
                body.replace(time, "<time>"),
                want["webhook"].as_str().unwrap()
            );
        } else if let Some(body) = input.get("sign") {
            let (body, secret) = (body.as_str().unwrap(), input["secret"].as_str().unwrap());
            let time = input["t"].as_i64().unwrap();
            assert_eq!(sign(secret, time, body.as_bytes()), want["webhook"]);
            let signature = want["line"].as_str().unwrap();
            assert!(is_from_line(secret, body.as_bytes(), signature));
            assert!(!is_from_line("another", body.as_bytes(), signature));
        } else {
            let buttons: Vec<Button> = match &input["buttons"] {
                Value::Null => Vec::new(),
                list => list.as_array().unwrap().iter().map(button).collect(),
            };
            let got = json!({
                "line": line_message("text", &buttons),
                "telegram": telegram::keyboard(&buttons),
            });
            assert_eq!(string(&got).unwrap(), want.as_str().unwrap());
        }
    }
}

fn button(value: &Value) -> Button {
    Button {
        label: value["label"].as_str().unwrap().into(),
        command: value["command"].as_str().unwrap().into(),
    }
}

/// What is said about an answer that is not a good one, and what is kept of it.
#[test]
fn what_answers_mean() {
    let mut count = 0;
    for case in cases("notify-send") {
        let (input, want) = (&case.input, case.output.unwrap());
        let (Some(body), Some(error)) = (input["answer"]["body"].as_str(), want["error"].as_str())
        else {
            continue;
        };
        if want["requests"].is_null() {
            continue;
        }
        let status = input["answer"]["status"].as_u64().unwrap() as u16;
        let failure = match input["service"].as_str().unwrap() {
            "telegram" => telegram::result(status, body.as_bytes()).unwrap_err(),
            _ => Failure::of_answer(status, Some(body.as_bytes())),
        };
        assert_eq!(failure.text, error);
        assert_eq!(i64::from(failure.status), want["status"].as_i64().unwrap());
        assert_eq!(
            truncate(&shorten_addresses(&failure.text, |_| true), 300),
            want["stored_error"]
        );
        count += 1;
    }
    assert_eq!(count, 5);
}

#[test]
fn manifests() {
    for case in cases("notify-adapter") {
        let manifest = case.input["manifest"].as_str().unwrap();
        let got = Adapter::parse(manifest.as_bytes());
        match case.output {
            Err(error) => assert_eq!(got.unwrap_err(), error, "{manifest}"),
            Ok(want) => {
                let adapter = got.unwrap();
                let row = adapter.row(5).unwrap();
                // What is read from the database again is the same
                let adapter = Adapter::from_row(&row).unwrap();
                let got = json!({
                    "id": adapter.id,
                    "title": adapter.title,
                    "fields": adapter.fields(),
                    "request": adapter.request,
                });
                assert_eq!(got, want, "{manifest}");
                assert_eq!((row.id, row.title), (adapter.id, adapter.title));
            }
        }
    }
    let deep = |depth| {
        let (open, close) = ("[".repeat(depth), "]".repeat(depth));
        format!(
            r#"{{"adapter":"a","title":"t","request":{{"url":"https://a","body":{open}{close}}}}}"#
        )
    };
    let adapter = Adapter::parse(deep(100).as_bytes()).unwrap();
    assert!(Adapter::from_row(&adapter.row(0).unwrap()).is_some());
    assert!(Adapter::parse(deep(102).as_bytes()).is_err());
}

/// What 1.5.1 stored can be read, with nothing where there was nothing.
#[test]
fn stored_adapters() {
    let stored = r#"{"adapter":"a","title":"T","request":{"method":"GET","url":"https://a","headers":null,"body":null},"fields":null}"#;
    let row = dcd_store::AdapterRow {
        id: "a".into(),
        title: "T".into(),
        manifest: stored.into(),
        created_at: 1,
    };
    let adapter = Adapter::from_row(&row).unwrap();
    assert_eq!(adapter.row(1).unwrap(), row);
}
