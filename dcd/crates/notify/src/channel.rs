//! A channel, and what somebody may make of it.

use std::collections::BTreeMap;

use dcd_compat::json::{Any, decode, string};
use dcd_core::{EventRecord, Viewer, is_visible};
use dcd_i18n::Language;
use dcd_store::ChannelRow;

use crate::escape::is_web_address;
use crate::message::{DISABLED, EVENTS, USUAL_EVENTS};
use crate::services::{FieldKind, Kind};
use crate::{offset, quiet};

/// Bytes. More fits into no message.
const LONGEST_TEMPLATE: usize = 4000;
/// Minutes.
const LONGEST_DIGEST: i64 = 24 * 60;

/// Where an account wants to hear of events, but for the secrets of the
/// service. The addresses in it may hold others, so it is not to be printed.
#[derive(Clone)]
pub(crate) struct Channel {
    pub id: String,
    pub owner: String,
    pub service: String,
    pub name: String,
    pub config: BTreeMap<String, String>,
    /// Empty for that of whoever has it.
    pub language: String,
    pub events: Vec<String>,
    /// Commands are taken from it.
    pub operate: bool,
    /// `all`, or `own` for the tasks of its owner.
    pub scope: String,
    pub quiet: String,
    /// Minutes, 0 for none.
    pub digest: i64,
    pub template: String,
    pub enabled: bool,
    pub fail_count: i64,
    /// What Telegram is asked for next, see [`Channel::offset`].
    pub state: String,
    pub created_at: i64,
}

/// What a request says about a channel. What it leaves out stays as it is.
#[derive(Default)]
pub struct ChannelInput {
    pub(crate) service: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) config: Option<BTreeMap<String, Any>>,
    pub(crate) events: Option<Vec<String>>,
    operate: Option<bool>,
    scope: Option<String>,
    quiet: Option<String>,
    digest: Option<i64>,
    template: Option<String>,
    enabled: Option<bool>,
    /// Another way to give the address of a webhook.
    url: Option<String>,
    lang: Option<String>,
}

dcd_compat::json_fields!(ChannelInput {
    service,
    name,
    config,
    events,
    operate,
    scope,
    quiet,
    digest,
    template,
    enabled,
    url,
    lang
});

/// What decides whether a channel can be like that.
pub(crate) struct Rules<'a> {
    /// `None` when there is no such service.
    pub kind: Option<&'a Kind>,
    /// Its owner is an administrator.
    pub admin: bool,
    /// Whoever changes it for the owner sees the tasks of everybody.
    pub sees_all: bool,
    pub is_new: bool,
    /// The fields that have a secret already.
    pub secrets: &'a [String],
    /// The NAS has an address outside, with https.
    pub is_public: bool,
}

/// Secrets by the names of their fields.
pub(crate) type Secrets = BTreeMap<String, String>;

type Checked<T = ()> = Result<T, String>;

impl Channel {
    pub fn new(id: String, owner: &str, service: String, now: i64) -> Channel {
        Channel {
            id,
            owner: owner.to_owned(),
            service,
            name: String::new(),
            config: BTreeMap::new(),
            language: String::new(),
            events: Vec::new(),
            operate: false,
            scope: String::new(),
            quiet: String::new(),
            digest: 0,
            template: String::new(),
            enabled: true,
            fail_count: 0,
            state: "{}".to_owned(),
            created_at: now,
        }
    }

    pub fn from_row(row: ChannelRow) -> Channel {
        let mut config = BTreeMap::<String, String>::new();
        let mut events = Vec::new();
        // Only this program writes them. What cannot be read is not there
        let _ = decode(row.config.as_bytes(), &mut config);
        let _ = decode(row.events.as_bytes(), &mut events);
        Channel {
            id: row.id,
            owner: row.owner,
            service: row.service,
            name: row.name,
            language: config.remove(LANGUAGE).unwrap_or_default(),
            config,
            events,
            operate: row.operate,
            scope: row.scope,
            quiet: row.quiet,
            digest: row.digest,
            template: row.template,
            enabled: row.enabled,
            fail_count: row.fail_count,
            state: row.state,
            created_at: row.created_at,
        }
    }

    pub fn into_row(self) -> serde_json::Result<ChannelRow> {
        let mut config = self.config;
        if !self.language.is_empty() {
            config.insert(LANGUAGE.to_owned(), self.language);
        }
        Ok(ChannelRow {
            id: self.id,
            owner: self.owner,
            service: self.service,
            name: self.name,
            config: string(&config)?,
            events: string(&self.events)?,
            operate: self.operate,
            scope: self.scope,
            quiet: self.quiet,
            digest: self.digest,
            template: self.template,
            enabled: self.enabled,
            fail_count: self.fail_count,
            state: self.state,
            created_at: self.created_at,
        })
    }

    /// Its own language, if it has one.
    pub fn own_language(&self) -> Option<Language> {
        Language::from_code(&self.language)
    }

    /// Whether Telegram is asked for what was written to its bot.
    pub fn is_listening(&self) -> bool {
        self.enabled && self.operate && self.service == "telegram"
    }

    /// The first update that Telegram is asked for.
    pub fn offset(&self) -> i64 {
        let mut state = State::default();
        let _ = decode(self.state.as_bytes(), &mut state);
        state.tg_offset
    }

    /// Who sees what it says. `admin`: its owner is an administrator.
    pub fn viewer(&self, admin: bool) -> Viewer<'_> {
        Viewer {
            user: &self.owner,
            admin,
            all_tasks: admin && self.scope == "all",
        }
    }

    /// Whether it is to say something about an event.
    pub fn wants(&self, event: &EventRecord, admin: bool) -> bool {
        // It is about another channel of this account, which cannot say it
        if event.kind == DISABLED {
            return event.owner == self.owner;
        }
        let is_chosen = |kind: &String| kind == "*" || *kind == event.kind;
        self.events.iter().any(is_chosen)
            && is_visible(&event.kind, &event.owner, self.viewer(admin))
    }

    /// When it may say something that happens now.
    pub fn speaks_at(&self, now: i64) -> i64 {
        quiet::until(&self.quiet, now, offset).unwrap_or(now)
    }

    /// Makes it what somebody wants it to be. The answer are the secrets to be
    /// stored; one that is not in it stays. The error is for the user.
    pub fn change(&mut self, mut input: ChannelInput, rules: &Rules<'_>) -> Checked<Secrets> {
        if let Some(name) = input.name.take() {
            self.name = name.trim().to_owned();
        }
        if let Some(language) = input.lang.take() {
            self.set_language(&language)?;
        }
        let kind = rules.kind.ok_or("This service is not supported")?;
        if kind.only_administrators && !rules.admin {
            return Err("Only administrators can use this service".into());
        }
        let given = input.config.take().unwrap_or_default();
        let mut given = BTreeMap::from_iter(given.iter().map(|(key, value)| (&**key, text(value))));
        if let Some(url) = &input.url {
            given.insert("url", url.trim().to_owned());
        }
        let secrets = self.set_config(given, kind, rules)?;
        self.set_events(input.events.take(), rules.is_new);
        self.set_times(&input)?;
        if let Some(scope) = input.scope {
            self.scope = scope;
        }
        // Also when something else is changed, which can be where it goes
        if self.scope != "all" || !rules.sees_all {
            self.scope = "own".to_owned();
        }
        if let Some(template) = input.template {
            if template.len() > LONGEST_TEMPLATE {
                return Err("Message template is too long".into());
            }
            self.template = template;
        }
        if let Some(enabled) = input.enabled {
            if enabled && !self.enabled {
                self.fail_count = 0;
            }
            self.enabled = enabled;
        }
        if let Some(operate) = input.operate {
            self.operate = operate;
        }
        self.check_operate(rules)?;
        if self.name.is_empty() {
            self.name.clone_from(&kind.name);
        }
        Ok(secrets)
    }

    fn set_language(&mut self, code: &str) -> Checked {
        let code = code.trim().to_uppercase();
        if !code.is_empty() && Language::from_code(&code).is_none() {
            return Err("This language is not supported".into());
        }
        self.language = code;
        Ok(())
    }

    fn set_config(
        &mut self,
        mut given: BTreeMap<&str, String>,
        kind: &Kind,
        rules: &Rules<'_>,
    ) -> Checked<Secrets> {
        let mut secrets = Secrets::new();
        for field in &kind.fields {
            let value = given.remove(field.key.as_str());
            let missing = || Err(format!("Enter “{}”", field.label));
            if field.kind == FieldKind::Secret {
                let is_there = !rules.is_new && rules.secrets.contains(&field.key);
                match value.filter(|value| !value.is_empty()) {
                    Some(value) => {
                        secrets.insert(field.key.clone(), value);
                    }
                    None if field.required && !is_there => return missing(),
                    None => {}
                }
                continue;
            }
            if let Some(value) = value {
                self.config.insert(field.key.clone(), value);
            }
            let value = self.config.get(&field.key).map_or("", String::as_str);
            if field.required && value.is_empty() {
                return missing();
            }
            if field.kind == FieldKind::Url && !value.is_empty() && !is_web_address(value) {
                return Err(format!("“{}” Invalid URL format", field.label));
            }
        }
        let hook = secrets.get("webhook_url");
        if hook.is_some_and(|url| !is_web_address(url)) {
            return Err("Invalid URL format".into());
        }
        Ok(secrets)
    }

    fn set_events(&mut self, events: Option<Vec<String>>, is_new: bool) {
        let exists = |event: &String| {
            let event = event.as_str();
            event == "*" || event == DISABLED || EVENTS.contains(&event)
        };
        match events {
            Some(events) => self.events = events.into_iter().filter(exists).collect(),
            None if is_new => self.events = USUAL_EVENTS.map(str::to_owned).to_vec(),
            None => {}
        }
    }

    fn set_times(&mut self, input: &ChannelInput) -> Checked {
        if let Some(hours) = &input.quiet {
            let hours = hours.trim();
            if !hours.is_empty() && quiet::parse(hours).is_none() {
                return Err("Quiet hours must be in the format 22:00-07:00".into());
            }
            self.quiet = hours.to_owned();
        }
        if let Some(minutes) = input.digest {
            self.digest = minutes.clamp(0, LONGEST_DIGEST);
        }
        Ok(())
    }

    fn check_operate(&mut self, rules: &Rules<'_>) -> Checked {
        match self.service.as_str() {
            "telegram" => {}
            "line" if self.operate && !rules.is_public => {
                return Err("To control downloads in the channel with LINE, first enter the NAS's public HTTPS URL in the settings".into());
            }
            "line" => {}
            _ => self.operate = false,
        }
        Ok(())
    }
}

/// The language of a channel stands beside what the service is told.
const LANGUAGE: &str = "lang";

/// What is remembered about the bot of a channel. Up to 1.5 there were also the
/// chats of all who had written to it.
#[derive(Default)]
struct State {
    tg_offset: i64,
}

dcd_compat::json_fields!(State { tg_offset });

pub(crate) fn state_with(offset: i64) -> String {
    format!(r#"{{"tg_offset":{offset}}}"#)
}

/// A value somebody gives for a field. Programs also send numbers and flags.
fn text(value: &Any) -> String {
    let value = value.value();
    if let Some(text) = value.as_str() {
        return text.trim().to_owned();
    }
    if let Some(number) = value.as_f64() {
        return number.to_string();
    }
    match value.as_bool() {
        Some(true) => "1".to_owned(),
        _ => String::new(),
    }
}
