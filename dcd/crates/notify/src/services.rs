//! The services a channel can use, and what each of them has to be told.

use serde::{Deserialize, Serialize};

use crate::adapters::Adapter;

/// What the name of a service begins with that an administrator described.
pub const ADAPTER: &str = "adapter:";

/// A service that is built in. The texts are keys of the dictionaries.
#[derive(Debug)]
pub struct Service {
    pub id: &'static str,
    pub title: &'static str,
    pub help: &'static str,
    /// Whether downloads can be controlled with it: `yes`, `no`, `https` when
    /// the NAS must have such an address, `commands` for a program that uses
    /// the API.
    pub ops: &'static str,
    pub only_administrators: bool,
    pub fields: &'static [Field<&'static str>],
}

/// Something a channel of a service is told, such as an address or a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound(serialize = "T: Serialize + AsRef<str>"))]
pub struct Field<T> {
    pub key: T,
    pub label: T,
    #[serde(rename = "type")]
    pub kind: FieldKind,
    pub required: bool,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub help: T,
    /// Used while it is empty.
    #[serde(default, skip_serializing_if = "is_empty")]
    pub default: T,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Text,
    Url,
    Number,
    /// Kept apart from the others, and never shown again.
    Secret,
}

fn is_empty<T: AsRef<str>>(text: &T) -> bool {
    text.as_ref().is_empty()
}

impl Field<&'static str> {
    const fn new(key: &'static str, label: &'static str, kind: FieldKind) -> Self {
        Field {
            key,
            label,
            kind,
            required: true,
            help: "",
            default: "",
        }
    }

    const fn optional(self) -> Self {
        Field {
            required: false,
            ..self
        }
    }

    const fn help(self, help: &'static str) -> Self {
        Field { help, ..self }
    }

    const fn usually(self, default: &'static str) -> Self {
        Field { default, ..self }
    }
}

/// What a channel of a service is told, be the service built in or an adapter.
pub struct Kind {
    /// A channel is called that when nobody gave it a name.
    pub name: String,
    pub only_administrators: bool,
    pub fields: Vec<Field<String>>,
}

impl Kind {
    /// `None` when there is no such service. An adapter without fields cannot be
    /// used either.
    pub fn find(service: &str, adapters: &[Adapter]) -> Option<Kind> {
        if let Some(service) = built_in(service) {
            return Some(Kind {
                name: service.title.to_owned(),
                only_administrators: service.only_administrators,
                fields: service
                    .fields
                    .iter()
                    .map(|field| field.with(str::to_owned))
                    .collect(),
            });
        }
        let id = service.strip_prefix(ADAPTER)?;
        let adapter = adapters.iter().find(|adapter| adapter.id == id)?;
        Some(Kind {
            name: service.to_owned(),
            only_administrators: false,
            fields: adapter.fields.clone()?,
        })
    }
}

impl<T: AsRef<str>> Field<T> {
    /// The same, with its label and its help put like this.
    pub fn with(&self, say: impl Fn(&str) -> String) -> Field<String> {
        Field {
            key: self.key.as_ref().to_owned(),
            label: say(self.label.as_ref()),
            kind: self.kind,
            required: self.required,
            help: say(self.help.as_ref()),
            default: self.default.as_ref().to_owned(),
        }
    }
}

use FieldKind::{Secret, Text, Url};

/// In the order in which they are offered.
pub static SERVICES: [Service; 9] = [
    Service {
        id: "telegram",
        title: "Telegram",
        help: "Control downloads in the channel; you can also send .torrent files to add them. The NAS does not need to be exposed to the internet.",
        ops: "yes",
        only_administrators: false,
        fields: &[
            Field::new("bot_token", "Bot token", Secret)
                .help("Get it after creating a bot with @BotFather"),
            Field::new("chat_id", "Send notifications to (chat id)", Text)
                .optional()
                .help("If empty, sent to linked chat accounts"),
        ],
    },
    Service {
        id: "discord",
        title: "Discord",
        help: "",
        ops: "no",
        only_administrators: false,
        fields: &[Field::new("webhook_url", "Webhook URL", Secret)
            .help("Channel settings › Integrations › Webhooks")],
    },
    Service {
        id: "line",
        title: "LINE",
        help: "LINE Notify has been discontinued; the Messaging API is used here. To control downloads in the channel, the NAS must be reachable from outside over HTTPS.",
        ops: "https",
        only_administrators: false,
        fields: &[
            Field::new("access_token", "Channel access token", Secret),
            Field::new("to", "Send to (user / group id)", Text),
            Field::new("channel_secret", "Channel secret", Secret)
                .optional()
                .help("Required to control downloads in the channel; used to verify messages sent by LINE"),
        ],
    },
    Service {
        id: "slack",
        title: "Slack",
        help: "",
        ops: "no",
        only_administrators: false,
        fields: &[Field::new("webhook_url", "Incoming webhook URL", Secret)],
    },
    Service {
        id: "ntfy",
        title: "ntfy",
        help: "",
        ops: "no",
        only_administrators: false,
        fields: &[
            Field::new("server", "Server", Url)
                .optional()
                .usually("https://ntfy.sh"),
            Field::new("topic", "Topic", Text),
            Field::new("token", "Access tokens", Secret).optional(),
        ],
    },
    Service {
        id: "gotify",
        title: "Gotify",
        help: "",
        ops: "no",
        only_administrators: false,
        fields: &[
            Field::new("server", "Server", Url),
            Field::new("token", "App token", Secret),
        ],
    },
    Service {
        id: "bark",
        title: "Bark",
        help: "",
        ops: "no",
        only_administrators: false,
        fields: &[
            Field::new("server", "Server", Url)
                .optional()
                .usually("https://api.day.app"),
            Field::new("device_key", "Device key", Secret),
        ],
    },
    Service {
        id: "qts",
        title: "QTS Notification Center",
        help: "Written to the QTS system event log; Notification Center sends email, SMS or push notifications according to its rules.",
        ops: "no",
        only_administrators: true,
        fields: &[],
    },
    Service {
        id: "webhook",
        title: "Webhook",
        help: "Events are sent signed with HMAC-SHA256; to control downloads from your service, call /api/v1/commands.",
        ops: "commands",
        only_administrators: false,
        fields: &[
            Field::new("url", "URL", Url),
            // Made up when it is not given, so nobody has to be asked for it
            Field::new("secret", "Signing secret", Secret)
                .optional()
                .help("Generated automatically if left empty; shown only once"),
        ],
    },
];

/// The names of the built-in services, in the order of the table.
pub const NAMES: [&str; 9] = {
    let mut names = [""; 9];
    let mut at = 0;
    while at < names.len() {
        names[at] = SERVICES[at].id;
        at += 1;
    }
    names
};

pub fn built_in(id: &str) -> Option<&'static Service> {
    SERVICES.iter().find(|service| service.id == id)
}
