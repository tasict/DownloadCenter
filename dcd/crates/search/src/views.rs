//! What the routes of the administrator answer. The texts are English until they
//! are translated.

use std::time::Duration;

use dcd_phpbox::Unavailable;
use serde::Serialize;

use crate::category::Category;
use crate::failure::Failure;
use crate::plugin::{Kind, Plugin, Values};
use crate::program::{Consent, Program};
use crate::source::Source;

/// All sources, as the administrator sees them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Plugins {
    pub(crate) limit: usize,
    pub(crate) runtime: RuntimeView,
    pub(crate) sources: Vec<PluginView>,
}

/// A source as the administrator sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PluginView {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    homepage: String,
    #[serde(rename = "type")]
    format: &'static str,
    kind: &'static str,
    builtin: bool,
    enabled: bool,
    needs_setup: bool,
    host: String,
    headers: Vec<String>,
    settings: Settings,
    categories: Vec<&'static str>,
    #[serde(rename = "match", skip_serializing_if = "String::is_empty")]
    matching: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    webseed: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    test_query: String,
    audience: &'static str,
    /// A key is set, so there can be something in the results that tells whose
    /// it is.
    secret_bearing: bool,
    runs_code: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    consent: Option<Consent>,
    /// Only when it cannot run.
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime: Option<RuntimeView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    site: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    key_fingerprint: String,
}

/// The settings of a source with their values, but for the secret ones.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
struct Settings {
    list: Vec<SettingView>,
    /// The labels are ours and not those of a plugin file.
    #[serde(skip)]
    ours: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct SettingView {
    id: String,
    label: String,
    secret: bool,
    required: bool,
    set: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    value: String,
}

/// Whether plugins of another NAS can run here, and why not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RuntimeView {
    ok: bool,
    code: &'static str,
    reason: String,
}

/// What a plugin is that somebody wants to install.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Inspection {
    File(FileInspection),
    Program(ProgramInspection),
}

// The names of both come in the order of the alphabet

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FileInspection {
    categories: Vec<&'static str>,
    description: String,
    exists: bool,
    headers: Vec<String>,
    homepage: String,
    hosts: [String; 1],
    id: String,
    keeps_settings: bool,
    #[serde(rename = "match")]
    matching: String,
    name: String,
    settings: Settings,
    sha256: String,
    #[serde(rename = "type")]
    format: &'static str,
    version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProgramInspection {
    account: bool,
    description: String,
    exists: bool,
    id: String,
    /// Another key has signed it than the installed one.
    key_changed: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    key_fingerprint: String,
    kind: &'static str,
    name: String,
    runs_code: bool,
    runtime: RuntimeView,
    sha256: String,
    site: Vec<String>,
    version: String,
}

/// What came of asking a source once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Tested {
    count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    ms: u128,
    ok: bool,
}

/// Whether a site takes an account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Verified {
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    ok: bool,
}

impl Plugins {
    /// Puts our own texts into another language, as in the others below.
    pub fn translate(&mut self, say: impl Fn(&str) -> String) {
        self.runtime.translate(&say);
        for source in &mut self.sources {
            source.translate(&say);
        }
    }
}

impl PluginView {
    pub(crate) fn new(source: &Source, runtime: Option<RuntimeView>) -> PluginView {
        let plugin = &source.plugin;
        let file = plugin.file();
        let program = plugin.program();
        PluginView {
            id: file.id.clone(),
            name: file.name.clone(),
            version: file.version.clone(),
            description: file.description.clone(),
            homepage: file.homepage.clone(),
            format: plugin.kind().name(),
            kind: source.kind(),
            builtin: source.builtin,
            enabled: source.enabled,
            needs_setup: !plugin.is_complete(&source.values),
            host: plugin.host(&source.values),
            headers: headers(plugin),
            settings: Settings::new(plugin, &source.values),
            categories: categories(plugin),
            matching: file.matching.clone(),
            webseed: file.webseed,
            test_query: file.test_query.clone(),
            audience: source.audience.name(),
            secret_bearing: !source.secrets().is_empty(),
            runs_code: program.is_some(),
            consent: program.map(|program| program.consent.clone()),
            runtime,
            site: program.map(sites).unwrap_or_default(),
            key_fingerprint: program
                .map(|p| p.key_fingerprint.clone())
                .unwrap_or_default(),
        }
    }

    pub fn translate(&mut self, say: impl Fn(&str) -> String) {
        self.settings.translate(&say);
        if let Some(runtime) = &mut self.runtime {
            runtime.translate(&say);
        }
    }
}

impl Settings {
    fn new(plugin: &Plugin, values: &Values) -> Settings {
        let settings = plugin.settings().into_iter().map(|setting| {
            let value = values.get(&setting.id).cloned().unwrap_or_default();
            SettingView {
                id: setting.id,
                label: setting.label,
                secret: setting.secret,
                required: setting.required,
                set: !value.is_empty(),
                value: if setting.secret { String::new() } else { value },
            }
        });
        Settings {
            list: settings.collect(),
            ours: plugin.kind() == Kind::Torznab || plugin.program().is_some(),
        }
    }

    fn translate(&mut self, say: impl Fn(&str) -> String) {
        if self.ours {
            for setting in &mut self.list {
                setting.label = say(&setting.label);
            }
        }
    }
}

impl RuntimeView {
    pub(crate) fn of(state: Result<(), Unavailable>) -> RuntimeView {
        let why = state.err();
        RuntimeView {
            ok: why.is_none(),
            code: why.map_or("", Unavailable::code),
            reason: why.map_or("", Unavailable::reason).to_owned(),
        }
    }

    fn translate(&mut self, say: impl Fn(&str) -> String) {
        if !self.ok {
            self.reason = say(&self.reason);
        }
    }
}

impl Inspection {
    pub fn translate(&mut self, say: impl Fn(&str) -> String) {
        match self {
            Inspection::File(file) => file.settings.translate(say),
            Inspection::Program(program) => program.runtime.translate(say),
        }
    }
}

impl FileInspection {
    pub(crate) fn new(
        plugin: &Plugin,
        exists: bool,
        keeps: bool,
        sha256: String,
    ) -> FileInspection {
        let file = plugin.file();
        FileInspection {
            categories: categories(plugin),
            description: file.description.clone(),
            exists,
            headers: headers(plugin),
            homepage: file.homepage.clone(),
            hosts: [plugin.host(&Values::new())],
            id: file.id.clone(),
            keeps_settings: keeps,
            matching: file.matching.clone(),
            name: file.name.clone(),
            settings: Settings::new(plugin, &Values::new()),
            sha256,
            format: plugin.kind().name(),
            version: file.version.clone(),
        }
    }
}

impl ProgramInspection {
    pub(crate) fn new(
        id: String,
        program: &Program,
        exists: bool,
        key_changed: bool,
        runtime: RuntimeView,
    ) -> ProgramInspection {
        ProgramInspection {
            account: program.account,
            description: program.description.clone(),
            exists,
            id,
            key_changed,
            key_fingerprint: program.key_fingerprint.clone(),
            kind: program.kind().name(),
            name: program.title().to_owned(),
            runs_code: true,
            runtime,
            sha256: program.sha256.clone(),
            site: sites(program),
            version: program.version.clone(),
        }
    }
}

impl Tested {
    pub(crate) fn new(count: Result<usize, Failure>, took: Duration) -> Tested {
        Tested {
            ok: count.is_ok(),
            ms: took.as_millis(),
            error: count
                .as_ref()
                .err()
                .map(|failure| failure.reason.to_string()),
            count: count.unwrap_or(0),
        }
    }

    pub fn translate(&mut self, say: impl Fn(&str) -> String) {
        self.error = self.error.take().map(|error| say(&error));
    }
}

impl Verified {
    pub(crate) fn new(good: Result<bool, Failure>) -> Verified {
        Verified {
            ok: matches!(good, Ok(true)),
            error: good.err().map(|failure| failure.reason.to_string()),
        }
    }

    pub fn translate(&mut self, say: impl Fn(&str) -> String) {
        self.error = self.error.take().map(|error| say(&error));
    }
}

fn headers(plugin: &Plugin) -> Vec<String> {
    plugin
        .header_names()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

pub(crate) fn categories(plugin: &Plugin) -> Vec<&'static str> {
    let categories = plugin.supported_categories().into_iter();
    categories.map(Category::name).collect()
}

fn sites(program: &Program) -> Vec<String> {
    program.sites().into_iter().map(str::to_owned).collect()
}
