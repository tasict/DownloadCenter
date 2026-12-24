//! A plugin of another NAS as it is known here. What its package said and who
//! agreed to run it is kept with the state of the source; its files are in a
//! folder of their own.

use dcd_compat::json_fields;
use dcd_compat::text::lower;
use dcd_compat::url::Url;
use dcd_phpbox::{Format, Package};
use serde::Serialize;

use crate::check::is_http_url;
use crate::definition::Setting;
use crate::messages;
use crate::plugin::Kind;

/// The names are the ones in the state file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Program {
    pub format: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub site: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    pub entry: String,
    pub class: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub account: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key_fingerprint: String,
    pub sha256: String,
    pub consent: Consent,
}

json_fields!(Program {
    format,
    name,
    display_name,
    version,
    description,
    site,
    hosts,
    entry,
    class,
    account,
    key_fingerprint,
    sha256,
    consent
});

/// Who has agreed to run a program somebody else wrote, and when.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Consent {
    pub user: String,
    /// In seconds since 1970.
    pub time: i64,
}

json_fields!(Consent { user, time });

impl Program {
    pub(crate) fn new(package: &Package, consent: Consent) -> Program {
        Program {
            format: package.format.name().to_owned(),
            name: package.name.clone(),
            display_name: package.display_name.clone(),
            version: package.version.clone(),
            description: package.description.clone(),
            site: package.site.clone(),
            hosts: package.hosts.clone(),
            entry: package.entry.clone(),
            class: package.class.clone(),
            account: package.account,
            key_fingerprint: package.key_fingerprint.clone(),
            sha256: package.sha256.clone(),
            consent,
        }
    }

    pub(crate) fn format(&self) -> Format {
        Format::parse(&self.format).unwrap_or(Format::Dlm)
    }

    pub(crate) fn kind(&self) -> Kind {
        match self.format() {
            Format::Dlm => Kind::Dlm,
            Format::Addon => Kind::Addon,
        }
    }

    /// The name to show.
    pub(crate) fn title(&self) -> &str {
        match self.display_name.as_str() {
            "" => &self.name,
            title => title,
        }
    }

    pub(crate) fn homepage(&self) -> Option<&str> {
        is_http_url(&self.site).then_some(&self.site)
    }

    /// What it takes when it has an account.
    pub(crate) fn account_settings() -> Vec<Setting> {
        let setting = |id: &str, label: &str, secret| Setting {
            id: id.to_owned(),
            label: label.to_owned(),
            secret,
            required: false,
        };
        vec![
            setting("username", messages::USER_NAME, false),
            setting("password", messages::PASSWORD, true),
        ]
    }

    /// The sites it says it uses: the hosts of an add-on, or its website or the
    /// site of a module.
    pub(crate) fn sites(&self) -> Vec<&str> {
        if self.format() == Format::Addon && !self.hosts.is_empty() {
            return self.hosts.iter().map(String::as_str).collect();
        }
        let site = Some(self.site.as_str()).filter(|site| !site.is_empty());
        site.into_iter().collect()
    }

    /// The hosts of those.
    pub(crate) fn hosts(&self) -> Vec<String> {
        let host = |site: &str| {
            let url = Url::parse(site).ok();
            let host = url.map(|url| url.hostname().into_owned());
            host.filter(|host| !host.is_empty())
                .unwrap_or_else(|| site.to_owned())
        };
        self.sites().into_iter().map(host).collect()
    }
}

/// The id of a package comes from its format and its name, so that a new version
/// takes the place of the old one.
pub(crate) fn id_of(package: &Package) -> String {
    let prefix = match package.format {
        Format::Dlm => "dlm",
        Format::Addon => "addon",
    };
    let name = slug(&package.name, 30);
    let name = if name.is_empty() { "plugin" } else { &name };
    format!("{prefix}-{name}")
}

/// The letters and digits of a name with single hyphens between them. No more
/// is added once it has `enough` characters.
pub(crate) fn slug(name: &str, enough: usize) -> String {
    let mut slug = String::new();
    let mut gap = false;
    for c in lower(name).chars() {
        if slug.len() >= enough {
            break;
        }
        if c.is_ascii_alphanumeric() {
            if gap && !slug.is_empty() {
                slug.push('-');
            }
            gap = false;
            slug.push(c);
        } else {
            gap = true;
        }
    }
    slug
}
