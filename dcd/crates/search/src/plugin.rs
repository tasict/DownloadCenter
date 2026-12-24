//! A search source as its file, or its package, describes it.

use std::collections::BTreeMap;
use std::sync::Arc;

use dcd_compat::text::lower;
use dcd_compat::url::Url;

use crate::category::Category;
use crate::check::{self, MAX_VALUE, is_printable};
use crate::definition::{Definition, Field, Setting};
use crate::error::Invalid;
use crate::mapping::Mapping;
use crate::messages;
use crate::program::Program;
use crate::request::torznab_server;
use crate::template::Template;

/// The values of the settings of a source by their ids. Keys and passwords are
/// among them.
pub(crate) type Values = BTreeMap<String, String>;

/// What kind of source it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Json,
    /// RSS and Atom.
    Rss,
    Torznab,
    /// A search module of another NAS.
    Dlm,
    /// An add-on of another NAS.
    Addon,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::Json => "json",
            Kind::Rss => "rss",
            Kind::Torznab => "torznab",
            Kind::Dlm => "dlm",
            Kind::Addon => "qnap-addon",
        }
    }
}

/// What a plugin file says about its request and its answer, taken apart when
/// it was checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Declared {
    pub url: Template,
    pub headers: Vec<(String, Template)>,
    pub answer: Mapping,
}

/// A plugin that has passed all checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plugin {
    file: Definition,
    kind: Kind,
    declared: Option<Declared>,
    program: Option<Arc<Program>>,
}

impl Plugin {
    /// Reads and checks a plugin file.
    pub(crate) fn read(text: &[u8]) -> Result<Plugin, Invalid> {
        Plugin::new(Definition::read(text)?)
    }

    /// A Torznab server, which has no file.
    pub(crate) fn torznab(id: &str, name: &str) -> Result<Plugin, Invalid> {
        Plugin::new(Definition {
            schema: 1,
            id: id.to_owned(),
            name: name.to_owned(),
            kind: "torznab".to_owned(),
            ..Definition::default()
        })
    }

    fn new(file: Definition) -> Result<Plugin, Invalid> {
        let (kind, declared) = check::check(&file)?;
        Ok(Plugin {
            file,
            kind,
            declared,
            program: None,
        })
    }

    pub(crate) fn of_program(id: &str, program: Arc<Program>) -> Plugin {
        let file = Definition {
            schema: 1,
            id: id.to_owned(),
            name: program.title().to_owned(),
            version: program.version.clone(),
            description: program.description.clone(),
            homepage: program.homepage().unwrap_or_default().to_owned(),
            settings: program.account.then(Program::account_settings),
            ..Definition::default()
        };
        Plugin {
            file,
            kind: program.kind(),
            declared: None,
            program: Some(program),
        }
    }

    /// Another name for a Torznab server.
    pub(crate) fn renamed(&self, name: &str) -> Result<Plugin, Invalid> {
        let mut file = self.file.clone();
        file.name = name.to_owned();
        Plugin::new(file)
    }

    pub(crate) fn to_file(&self) -> Result<Vec<u8>, serde_json::Error> {
        self.file.to_file()
    }

    /// What was written in the file.
    pub(crate) fn file(&self) -> &Definition {
        &self.file
    }

    pub(crate) fn id(&self) -> &str {
        &self.file.id
    }

    pub(crate) fn name(&self) -> &str {
        &self.file.name
    }

    pub(crate) fn kind(&self) -> Kind {
        self.kind
    }

    /// `None` when the source is only a description.
    pub(crate) fn program(&self) -> Option<&Program> {
        self.program.as_deref()
    }

    pub(crate) fn declared(&self) -> Option<&Declared> {
        self.declared.as_ref()
    }

    pub(crate) fn mapping(&self) -> Option<&Mapping> {
        self.declared.as_ref().map(|declared| &declared.answer)
    }

    pub(crate) fn has_web_seeds(&self) -> bool {
        self.file.webseed
    }

    pub(crate) fn prefers_torrents(&self) -> bool {
        self.file.prefer == "torrent"
    }

    /// Whether its whole catalogue is fetched and looked through here.
    pub(crate) fn is_local(&self) -> bool {
        self.file.matching == "local"
    }

    pub(crate) fn enabled_by_default(&self) -> bool {
        self.file.default_enabled.unwrap_or(true)
    }

    /// What the source calls our categories.
    pub(crate) fn categories(&self) -> &BTreeMap<String, String> {
        static NONE: BTreeMap<String, String> = BTreeMap::new();
        self.file.categories.as_ref().unwrap_or(&NONE)
    }

    /// The categories it has results in: those it names, or all.
    pub(crate) fn supported_categories(&self) -> Vec<Category> {
        let named = self.categories();
        let all = named.is_empty();
        Category::ALL
            .into_iter()
            .filter(|category| all || named.contains_key(category.name()))
            .collect()
    }

    /// Whether a search in this category goes to the source.
    pub(crate) fn asks(&self, category: Option<Category>) -> bool {
        category.is_none_or(|category| self.supported_categories().contains(&category))
    }

    /// What the administrator can fill in.
    pub(crate) fn settings(&self) -> Vec<Setting> {
        if self.kind != Kind::Torznab {
            return self.file.settings.clone().unwrap_or_default();
        }
        let setting = |id: &str, label: &str, secret| Setting {
            id: id.to_owned(),
            label: label.to_owned(),
            secret,
            required: !secret,
        };
        vec![
            setting("url", messages::SERVER_ADDRESS, false),
            setting("apikey", messages::API_KEY, true),
        ]
    }

    /// Checks values for the settings. One that is missing is no mistake here,
    /// see [`Plugin::is_complete`].
    pub(crate) fn check_values(&self, values: &Values) -> Result<(), Invalid> {
        let settings = self.settings();
        for (id, value) in values {
            if !settings.iter().any(|setting| setting.id == *id) {
                return Err(Invalid::with(messages::UNKNOWN_SETTING, &[id]));
            }
            if value.len() > MAX_VALUE || !is_printable(value) {
                let field = format!("settings.{id}");
                return Err(Invalid::with(messages::NOT_VALID, &[&field]));
            }
        }
        match values.get("url").filter(|url| !url.is_empty()) {
            Some(url) if self.kind == Kind::Torznab => torznab_server(url).map(drop),
            _ => Ok(()),
        }
    }

    /// Whether every setting that is required has a value.
    pub(crate) fn is_complete(&self, values: &Values) -> bool {
        self.settings()
            .iter()
            .filter(|setting| setting.required)
            .all(|setting| {
                values
                    .get(&setting.id)
                    .is_some_and(|value| !value.is_empty())
            })
    }

    /// The keys and passwords that are set. They must not get into a log, a
    /// message or an answer.
    pub(crate) fn secrets(&self, values: &Values) -> Vec<String> {
        self.settings()
            .iter()
            .filter(|setting| setting.secret)
            .filter_map(|setting| values.get(&setting.id))
            .filter(|value| !value.is_empty())
            .cloned()
            .collect()
    }

    /// The host the source connects to, for the administrator; empty when it is
    /// not known yet.
    pub(crate) fn host(&self, values: &Values) -> String {
        if let Some(program) = &self.program {
            return program.hosts().join(", ");
        }
        let address = match &self.file.request {
            Some(request) => {
                let rest = request.url.strip_prefix("https://").unwrap_or(&request.url);
                let host = rest.split(['/', '?']).next().unwrap_or_default();
                format!("https://{host}")
            }
            None => values.get("url").cloned().unwrap_or_default(),
        };
        Url::parse(&address).map_or_else(|_| String::new(), |url| url.hostname().into_owned())
    }

    /// The names of the headers it sends, in the order of the alphabet.
    pub(crate) fn header_names(&self) -> Vec<&str> {
        let request = self.file.request.iter();
        request
            .flat_map(|request| request.headers.keys().map(String::as_str))
            .collect()
    }

    /// Whether `next` can take over what is stored for this source: whether it
    /// is enabled, who may use it, and the values of its settings. That is a key
    /// for one site, so the other file has to send it to the same place in the
    /// same way, and must not call a secret by another name. What was given to
    /// a program never goes to other code.
    pub(crate) fn same_shape(&self, next: &Plugin) -> bool {
        let settings = |plugin: &Plugin| -> BTreeMap<String, bool> {
            let settings = plugin.settings().into_iter();
            settings.map(|s| (s.id, s.secret)).collect()
        };
        self.program.is_none()
            && next.program.is_none()
            && self.kind == next.kind
            && self.request_shape() == next.request_shape()
            && self.link_fields() == next.link_fields()
            && settings(self) == settings(next)
    }

    /// The address of the request without its variables. Another script on the
    /// same host is another source.
    fn request_shape(&self) -> Option<String> {
        let url = &self.file.request.as_ref()?.url;
        let (scheme, rest) = url.split_once("://").unwrap_or((url, ""));
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (host, path) = rest.split_at(end);
        let mut shape = lower(&format!("{scheme}://{host}"));
        let mut parts = path.split('{');
        shape.push_str(parts.next().unwrap_or_default());
        for part in parts {
            shape.push_str("{}");
            shape.push_str(part.split_once('}').map_or(part, |(_, text)| text));
        }
        Some(shape)
    }

    /// How the addresses of the results are made.
    fn link_fields(&self) -> Option<[&Option<Field>; 4]> {
        let fields = &self.file.response.as_ref()?.fields;
        Some([
            &fields.magnet,
            &fields.torrent,
            &fields.page,
            &fields.infohash,
        ])
    }
}
