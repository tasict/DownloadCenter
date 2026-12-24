//! The request that each service gets for a message.

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use dcd_compat::encoding::hex;
use dcd_compat::json::string;
use dcd_compat::text::lossy;
use dcd_compat::url::{Part, escape};
use dcd_core::{EventRecord, EventTask};
use http::Method;
use ring::hmac;
use serde::Serialize;
use serde_json::{Value, json};

use crate::escape::{discord, header, slack};
use crate::format::truncate;
use crate::message::{About, Button, Message};

/// What a service is told besides the message.
pub struct Envelope<'a> {
    pub config: &'a Config,
    /// The address of the web interface; empty when it is not known.
    pub ui: &'a str,
    pub now: i64,
    /// The id of the delivery, the same for each attempt.
    pub delivery: &'a str,
    /// Where LINE is.
    pub line: &'a str,
}

/// What a channel was told about its service, with the secrets. So it is not to
/// be printed.
#[derive(Default)]
pub struct Config(BTreeMap<String, String>);

/// A request as it is sent. The address and the headers can hold secrets.
pub struct Outgoing {
    pub method: Method,
    pub url: String,
    /// The last one of a name counts.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Why nothing arrived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// Of the answer; 0 when there was none.
    pub status: u16,
    pub text: String,
}

impl Config {
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.0.insert(key.into(), value.into());
    }

    /// Empty when it was not told.
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map_or("", String::as_str)
    }

    /// Puts what is usual in the place of what is missing.
    pub fn fill(&mut self, key: &str, usual: &str) {
        if self.get(key).is_empty() && !usual.is_empty() {
            self.set(key, usual);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(key, value)| (&**key, &**value))
    }

    /// An address that others are put behind.
    fn server(&self) -> &str {
        self.get("server").trim_end_matches('/')
    }
}

impl Failure {
    /// Before there was an answer.
    pub fn new(text: impl Into<String>) -> Failure {
        Failure {
            status: 0,
            text: text.into(),
        }
    }

    /// `body`: what the answer said, if it is to be known.
    pub fn of_answer(status: u16, body: Option<&[u8]>) -> Failure {
        let text = match body {
            Some(body) => format!("HTTP {status} {}", truncate(&lossy(body), 200).trim()),
            None => format!("HTTP {status}"),
        };
        Failure { status, text }
    }
}

impl Outgoing {
    pub fn new(method: Method, url: impl Into<String>) -> Outgoing {
        Outgoing {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// Says who is asking.
    pub fn named(self) -> Outgoing {
        self.header("User-Agent", "DownloadCenter/1.0")
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Outgoing {
        self.headers.push((name.to_owned(), value.into()));
        self
    }

    pub fn body(self, body: impl Into<Vec<u8>>) -> Outgoing {
        Outgoing {
            body: body.into(),
            ..self
        }
    }

    pub fn json(url: impl Into<String>, body: &Value) -> Outgoing {
        Outgoing::new(Method::POST, url)
            .header("Content-Type", "application/json")
            .body(string(body).unwrap_or_default())
    }
}

/// The request for a message through one of the built-in services that take one
/// request with one address in it.
pub fn compose(service: &str, message: &Message, with: &Envelope<'_>) -> Result<Outgoing, Failure> {
    let config = with.config;
    let outgoing = match service {
        "discord" => Outgoing::json(webhook_url(config)?, &discord_body(message, with.ui)),
        "slack" => {
            let text = format!("*{}*\n{}", slack(&message.title), slack(&message.body));
            Outgoing::json(webhook_url(config)?, &json!({ "text": text }))
        }
        "line" => {
            let body = json!({
                "to": config.get("to"),
                "messages": [line_message(&message.text(), &message.buttons)],
            });
            line_request(with.line, "push", config, &body)
        }
        "ntfy" => ntfy(message, with),
        "gotify" => {
            let token = escape(config.get("token"), Part::Query);
            let url = format!("{}/message?token={token}", config.server());
            let body = json!({ "title": message.title, "message": message.body, "priority": 5 });
            Outgoing::json(url, &body)
        }
        "bark" => bark(message, with),
        "webhook" => webhook(message, with),
        other => return Err(Failure::new(format!("unknown service {other}"))),
    };
    Ok(outgoing.named())
}

fn webhook_url(config: &Config) -> Result<&str, Failure> {
    let url = config.get("webhook_url");
    if url.is_empty() {
        return Err(Failure::new("No URL set"));
    }
    Ok(url)
}

fn discord_body(message: &Message, ui: &str) -> Value {
    let color = match message.kind() {
        "task.completed" | "task.seeding_finished" | "task.moved" => 0x34_C7_59,
        "task.failed" | "task.likely_dead" | "disk.low" | "engine.down" | "notify.disabled" => {
            0xFF_3B_30
        }
        _ => 0x0A_84_FF,
    };
    let mut embed = json!({
        "title": truncate(&discord(&message.title), 250),
        "description": truncate(&discord(&message.body), 4000),
        "color": color,
    });
    if !ui.is_empty() {
        embed["url"] = ui.into();
    }
    // The names of tasks never mention anyone
    json!({
        "username": "Download Center",
        "embeds": [embed],
        "allowed_mentions": { "parse": [] },
    })
}

fn ntfy(message: &Message, with: &Envelope<'_>) -> Outgoing {
    let config = with.config;
    let topic = escape(config.get("topic"), Part::Segment);
    let url = format!("{}/{topic}", config.server());
    let mut outgoing = Outgoing::new(Method::POST, url)
        .header("Title", header(&message.title))
        .header("Tags", "arrow_down")
        .body(message.body.as_str());
    let token = config.get("token");
    if !token.is_empty() {
        outgoing = outgoing.header("Authorization", format!("Bearer {token}"));
    }
    if !with.ui.is_empty() {
        outgoing = outgoing.header("Click", with.ui);
    }
    outgoing
}

fn bark(message: &Message, with: &Envelope<'_>) -> Outgoing {
    let text = match message.body.as_str() {
        "" => &message.title,
        body => body,
    };
    let mut body = json!({
        "device_key": with.config.get("device_key"),
        "title": message.title,
        "body": text,
        "group": "Download Center",
    });
    if !with.ui.is_empty() {
        body["url"] = with.ui.into();
    }
    Outgoing::json(format!("{}/push", with.config.server()), &body)
}

/// A value in the body for a webhook. An event keeps the order of its members.
#[derive(Serialize)]
#[serde(untagged)]
enum Member<'a> {
    Number(i64),
    Text(&'a str),
    Task(&'a EventTask),
    Detail(&'a Value),
    Events(&'a [EventRecord]),
}

fn webhook(message: &Message, with: &Envelope<'_>) -> Outgoing {
    let body = webhook_body(message);
    let signature = sign(with.config.get("secret"), with.now, body.as_bytes());
    Outgoing::new(Method::POST, with.config.get("url"))
        .header("Content-Type", "application/json")
        .header("X-DC-Event", message.kind())
        .header("X-DC-Delivery", with.delivery)
        .header("X-DC-Signature", signature)
        .body(body)
}

pub fn webhook_body(message: &Message) -> String {
    let mut body = BTreeMap::from([
        ("type", Member::Text(message.kind())),
        ("title", Member::Text(&message.title)),
    ]);
    match &message.about {
        About::Event(event) => {
            body.insert("id", Member::Number(event.id));
            body.insert("time", Member::Text(&event.time));
            if !event.owner.is_empty() {
                body.insert("owner", Member::Text(&event.owner));
            }
            if let Some(task) = &event.task {
                body.insert("task", Member::Task(task));
            }
            // The details stand beside the rest, but never in the place of it
            for (name, value) in event.data.iter().flatten() {
                body.entry(name).or_insert(Member::Detail(value));
            }
        }
        About::Digest { id, time, events } => {
            body.insert("id", Member::Number(*id));
            body.insert("time", Member::Text(time));
            body.insert("events", Member::Events(events));
        }
    }
    string(&body).unwrap_or_default()
}

/// The header with which the receiver of a webhook knows that it is from here.
pub fn sign(secret: &str, time: i64, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let mut context = hmac::Context::with_key(&key);
    context.update(format!("{time}.").as_bytes());
    context.update(body);
    format!("t={time},v1={}", hex(context.sign().as_ref()))
}

/// Whether LINE signed a body with the secret of the channel.
pub fn is_from_line(secret: &str, body: &[u8], signature: &str) -> bool {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let signature = STANDARD.decode(signature);
    signature.is_ok_and(|signature| hmac::verify(&key, body, &signature).is_ok())
}

pub fn line_message(text: &str, buttons: &[Button]) -> Value {
    let mut message = json!({ "type": "text", "text": truncate(text, 4900) });
    if !buttons.is_empty() {
        // It takes no more than these
        let items = buttons.iter().take(13).map(|button| {
            json!({
                "type": "action",
                "action": {
                    "type": "message",
                    "label": truncate(&button.label, 20),
                    "text": button.command,
                },
            })
        });
        message["quickReply"] = json!({ "items": items.collect::<Vec<_>>() });
    }
    message
}

/// `method`: `push`, or `reply` to something that was written.
pub fn line_request(base: &str, method: &str, config: &Config, body: &Value) -> Outgoing {
    let token = format!("Bearer {}", config.get("access_token"));
    let url = format!("{base}/v2/bot/message/{method}");
    Outgoing::json(url, body).header("Authorization", token)
}
