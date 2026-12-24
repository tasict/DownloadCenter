//! Messages somebody wrote with `{{task.name}}` and the like in them.

use std::borrow::Cow;
use std::collections::BTreeMap;

use dcd_compat::url::{Part, escape};
use dcd_core::EventRecord;
use dcd_i18n::Language;
use serde_json::Value;

use crate::format::{duration, number, size};

/// What stands for each name in a template.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vars(BTreeMap<String, String>);

impl Vars {
    pub fn set(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.0.insert(name.into(), value.into());
    }

    /// The facts of an event, but not the texts about it.
    pub fn of_event(language: Language, event: &EventRecord) -> Vars {
        let mut vars = Vars::default();
        vars.set("event.id", event.id.to_string());
        vars.set("event.type", &event.kind);
        vars.set("event.time", &event.time);
        vars.set("owner", &event.owner);
        if let Some(task) = &event.task {
            vars.set("task.id", &task.id);
            vars.set("task.name", &task.name);
            vars.set("task.kind", &task.kind);
            vars.set("task.size", task.size.to_string());
            vars.set("task.size_h", size(task.size));
            vars.set("task.folder", &task.folder);
            vars.set("task.duration", task.duration.to_string());
            vars.set("task.duration_s", task.duration.to_string());
            vars.set("task.duration_h", duration(language, task.duration));
        }
        for (name, value) in event.data.iter().flatten() {
            let value = match value {
                Value::String(text) => text.clone(),
                Value::Bool(yes) => yes.to_string(),
                Value::Number(value) => number(value.as_f64().unwrap_or_default()),
                Value::Null | Value::Array(_) | Value::Object(_) => continue,
            };
            vars.set(format!("event.data.{name}"), value);
        }
        vars
    }

    /// Fills in a text. A name that means nothing becomes nothing.
    pub fn fill(&self, template: &str) -> String {
        self.fill_with(template, |_, value| Cow::Borrowed(value))
    }

    /// Fills in an address. What an administrator wrote as a field of the
    /// channel is part of the address, everything else is only a value in it.
    pub fn fill_url(&self, template: &str) -> String {
        self.fill_with(template, |name, value| {
            if name.starts_with("fields.") {
                Cow::Borrowed(value)
            } else {
                Cow::Owned(escape(value, Part::Query))
            }
        })
    }

    /// Fills in the value of a header, which is one line.
    pub fn fill_header(&self, template: &str) -> String {
        self.fill(template).replace(['\r', '\n'], " ")
    }

    /// Fills in every text in a value, but not the names of its members.
    pub fn fill_json(&self, template: &Value) -> Value {
        match template {
            Value::String(text) => Value::String(self.fill(text)),
            Value::Array(items) => items.iter().map(|item| self.fill_json(item)).collect(),
            Value::Object(members) => members
                .iter()
                .map(|(name, value)| (name.clone(), self.fill_json(value)))
                .collect(),
            other => other.clone(),
        }
    }

    fn fill_with<'a>(
        &'a self,
        template: &str,
        write: impl Fn(&str, &'a str) -> Cow<'a, str>,
    ) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(at) = rest.find("{{") {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            if let Some((name, length)) = placeholder(rest) {
                let value = self.0.get(name).map_or("", String::as_str);
                out.push_str(&write(name, value));
                rest = &rest[length..];
            } else {
                // The second brace can begin one: `{{{task.name}}}`
                out.push('{');
                rest = &rest[1..];
            }
        }
        out + rest
    }
}

/// The name in the placeholder at the beginning of a text, and its length.
fn placeholder(text: &str) -> Option<(&str, usize)> {
    const BLANK: [char; 5] = ['\t', '\n', '\x0c', '\r', ' '];
    let inside = text.strip_prefix("{{")?.trim_start_matches(BLANK);
    let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.');
    let length = inside.find(|c| !part(c))?;
    let (name, end) = inside.split_at(length);
    let after = end.trim_start_matches(BLANK).strip_prefix("}}")?;
    (length > 0).then(|| (name, text.len() - after.len()))
}
