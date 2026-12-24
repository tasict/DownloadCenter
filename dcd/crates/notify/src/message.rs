//! What is said about an event, in the languages of the dictionaries.

use dcd_compat::number::truncate;
use dcd_core::{EventRecord, EventTask};
use dcd_i18n::{Language, text, translate};
use serde::Serialize;
use serde_json::Value;

use crate::format::{duration, size};
use crate::template::Vars;

/// The events a channel can be told about.
pub const EVENTS: [&str; 20] = [
    "task.added",
    "task.started",
    "task.paused",
    "task.resumed",
    "task.completed",
    "task.seeding_finished",
    "task.moved",
    "task.failed",
    "task.likely_dead",
    "task.removed",
    "task.merged",
    "task.source_switched",
    "account.expiring",
    "queue.idle",
    "disk.low",
    "schedule.changed",
    "engine.down",
    "engine.up",
    "security.token_created",
    "security.token_rejected",
];

/// Those of a new channel for which none are chosen.
pub const USUAL_EVENTS: [&str; 3] = ["task.completed", "task.failed", "disk.low"];

/// A channel was switched off after too many failures.
pub const DISABLED: &str = "notify.disabled";
/// Somebody tries out a channel.
pub const TEST: &str = "test";
/// Several events in one message.
pub const DIGEST: &str = "digest";

/// So many events are listed in a digest.
const LISTED: usize = 30;

/// Something a channel sends.
#[derive(Clone, Debug)]
pub struct Message {
    pub title: String,
    pub body: String,
    pub about: About,
    pub vars: Vars,
    pub buttons: Vec<Button>,
}

#[derive(Clone, Debug)]
pub enum About {
    Event(EventRecord),
    Digest {
        id: i64,
        time: String,
        events: Vec<EventRecord>,
    },
}

/// A command somebody can send with one tap: a button of Telegram, a quick
/// reply of LINE.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Button {
    pub label: String,
    pub command: String,
}

impl Message {
    /// The kind of the event.
    pub fn kind(&self) -> &str {
        match &self.about {
            About::Event(event) => &event.kind,
            About::Digest { .. } => DIGEST,
        }
    }

    /// Everything as plain text.
    pub fn text(&self) -> String {
        join(&self.title, &self.body)
    }

    /// `ui` is the address of the web interface, empty when it is not known.
    pub fn about_event(language: Language, event: EventRecord, nas: &str, ui: &str) -> Message {
        let (title, body) = (title(language, &event), body(language, &event));
        let mut vars = Vars::of_event(language, &event);
        vars.set("event.title", &title);
        vars.set("event.body", &body);
        vars.set("event.text", join(&title, &body));
        vars.set("nas.name", nas);
        vars.set("ui_url", ui);
        Message {
            title,
            body,
            about: About::Event(event),
            vars,
            buttons: Vec::new(),
        }
    }

    /// `id` and `time` are those of the digest; `owner` has the channel.
    pub fn digest(
        language: Language,
        (id, time): (i64, String),
        events: Vec<EventRecord>,
        owner: &str,
        nas: &str,
        ui: &str,
    ) -> Message {
        let say = |key, count: usize| text(language, key, &[&count.to_string()]);
        let title = say("Download Center digest: {0} notifications", events.len());
        let titles = events.iter().take(LISTED);
        let mut lines: Vec<String> = titles
            .map(|event| format!("• {}", self::title(language, event)))
            .collect();
        if events.len() > LISTED {
            lines.push(say("…and {0} more", events.len() - LISTED));
        }
        let body = lines.join("\n");
        let mut vars = Vars::default();
        vars.set("event.type", DIGEST);
        vars.set("event.title", &title);
        vars.set("event.body", &body);
        vars.set("nas.name", nas);
        vars.set("ui_url", ui);
        vars.set("owner", owner);
        Message {
            title,
            body,
            about: About::Digest { id, time, events },
            vars,
            buttons: Vec::new(),
        }
    }

    /// Says it with somebody's own words, unless there are none.
    pub fn with_template(mut self, template: &str) -> Message {
        if !template.is_empty() {
            self.body = self.vars.fill(template);
        }
        self
    }

    /// Adds what can be done about the event with one tap.
    pub fn with_buttons(mut self, language: Language) -> Message {
        let About::Event(EventRecord {
            kind,
            task: Some(task),
            ..
        }) = &self.about
        else {
            return self;
        };
        let (label, command) = match kind.as_str() {
            "task.failed" => ("Retry", "/retry"),
            "task.added" | "task.started" | "task.resumed" => ("Pause", "/pause"),
            "task.paused" => ("Resume", "/resume"),
            _ => return self,
        };
        self.buttons = vec![button(language, label, command, &task.id)];
        self
    }
}

/// A button with a command about a task.
pub fn button(language: Language, label: &str, command: &str, task: &str) -> Button {
    Button {
        label: text(language, label, &[]),
        command: format!("{command} {}", short(task)),
    }
}

/// The part of the id of a task that is enough for commands.
pub fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn join(title: &str, body: &str) -> String {
    if body.is_empty() {
        return title.to_owned();
    }
    format!("{title}\n{body}")
}

/// A mode of the timetable by its name, in words.
pub fn mode_name(language: Language, mode: &str) -> String {
    let key = match mode {
        "full" => "full speed",
        "limited" => "limited speed",
        "off" => "paused",
        other => return other.to_owned(),
    };
    text(language, key, &[])
}

/// One line about an event.
pub fn title(language: Language, event: &EventRecord) -> String {
    let task = event.task.as_ref();
    let name = task.map_or("", |task| match task.name.as_str() {
        "" => &task.id,
        name => name,
    });
    let mode;
    let (key, argument) = match event.kind.as_str() {
        "task.added" => ("Added: {0}", name),
        "task.started" => ("Download started: {0}", name),
        "task.paused" => ("Paused: {0}", name),
        "task.resumed" => ("Resumed: {0}", name),
        "task.completed" => ("Download complete: {0}", name),
        "task.seeding_finished" => ("Seeding finished: {0}", name),
        "task.moved" => ("Moved: {0}", name),
        "task.failed" => ("Download failed: {0}", name),
        "task.likely_dead" => ("Probably no longer shared: {0}", name),
        "task.removed" => ("Deleted: {0}", name),
        "task.merged" => ("Sources merged: {0}", name),
        "task.source_switched" => ("Source switched: {0}", name),
        "account.expiring" => (
            "A site account is about to expire or has run out of traffic",
            "",
        ),
        "queue.idle" => ("All downloads have finished", ""),
        "disk.low" => ("Low on free space: {0}", words(event, "folder")),
        "schedule.changed" => {
            mode = mode_name(language, words(event, "mode"));
            ("Schedule switched to {0}", mode.as_str())
        }
        "engine.down" => (
            "Download engine not responding: {0}",
            words(event, "engine"),
        ),
        "engine.up" => ("Download engine recovered: {0}", words(event, "engine")),
        "security.token_created" => ("Access token created: {0}", words(event, "name")),
        "security.token_rejected" => ("Rejected an invalid access token ({0})", words(event, "ip")),
        DISABLED => (
            "Notification channel disabled: {0}",
            words(event, "channel"),
        ),
        TEST => ("Download Center test message", ""),
        other if name.is_empty() => return other.to_owned(),
        other => return text(language, "{0}: {1}", &[other, name]),
    };
    text(language, key, &[argument])
}

/// The lines below the title; there can be none.
fn body(language: Language, event: &EventRecord) -> String {
    let say = |key, argument: &str| text(language, key, &[argument]);
    let mut lines = Vec::new();
    if let Some(task) = &event.task {
        lines.extend(figures(language, &event.kind, task));
        let is_at_its_place = matches!(
            event.kind.as_str(),
            "task.completed" | "task.moved" | "task.seeding_finished"
        );
        if is_at_its_place && !task.folder.is_empty() {
            lines.push(say("Location: {0}", &task.folder));
        }
    }
    match event.kind.as_str() {
        "task.failed" => {
            let error = detail(event, "error").and_then(|error| error.get("message")?.as_str());
            let error = error.filter(|error| !error.is_empty());
            lines.extend(error.map(|error| translate(language, error).into_owned()));
        }
        "task.likely_dead" if event.data.is_some() => lines.extend(why_dead(language, event)),
        "disk.low" => {
            let free = number(event, "free").filter(|free| *free >= 0);
            lines.extend(free.map(|free| {
                say(
                    "{0} free; the tasks downloading here are paused",
                    &size(free),
                )
            }));
        }
        _ => {}
    }
    if event.task.is_some() && !event.owner.is_empty() {
        lines.push(say("Owner: {0}", &event.owner));
    }
    match event.kind.as_str() {
        DISABLED if !words(event, "error").is_empty() => lines.push(say(
            "Sending failed 20 times in a row. The last error: {0}",
            &translate(language, words(event, "error")),
        )),
        TEST => lines.push(say("This channel is set up correctly.", "")),
        _ => {}
    }
    lines.join("\n")
}

/// How large a task is, and how long it took when it is complete.
fn figures(language: Language, kind: &str, task: &EventTask) -> Option<String> {
    let took =
        (kind == "task.completed" && task.duration > 0).then(|| duration(language, task.duration));
    match (task.size > 0, took) {
        (true, Some(took)) => Some(text(language, "{0}, took {1}", &[&size(task.size), &took])),
        (true, None) => Some(size(task.size)),
        (false, Some(took)) => Some(text(language, "Took {0}", &[&took])),
        (false, None) => None,
    }
}

/// Why nobody seems to share a torrent any more.
fn why_dead(language: Language, event: &EventRecord) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(seconds) = number(event, "waiting_secs").filter(|seconds| *seconds > 0) {
        let connected = detail(event, "ever_connected").and_then(Value::as_bool);
        let key = if connected == Some(true) {
            "Waited {0}; it was connected to someone before"
        } else {
            "Waited {0}; it has not connected to anyone since it was added"
        };
        lines.push(text(language, key, &[&duration(language, seconds)]));
    }
    let reason = match words(event, "reason") {
        "unregistered" => Some("A tracker reports that this torrent no longer exists"),
        "no_seeders" => Some("No tracker reports a complete source"),
        "incomplete" => {
            Some("The users connected so far do not have the complete files between them")
        }
        _ => None,
    };
    let advice = "Download Center never deletes it by itself; decide whether to keep it";
    let keys = reason.into_iter().chain([advice]);
    lines.extend(keys.map(|key| text(language, key, &[])));
    lines
}

fn detail<'a>(event: &'a EventRecord, name: &str) -> Option<&'a Value> {
    event.data.as_ref()?.get(name)
}

fn words<'a>(event: &'a EventRecord, name: &str) -> &'a str {
    detail(event, name)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn number(event: &EventRecord, name: &str) -> Option<i64> {
    let value = detail(event, name)?;
    value.as_i64().or_else(|| value.as_f64().map(truncate))
}
