use std::sync::Arc;

use crate::plugin::{Kind, Plugin, Values};

/// Who may search a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Audience {
    All,
    Administrators,
}

impl Audience {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Audience::All => "all",
            Audience::Administrators => "admins",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Audience> {
        [Audience::All, Audience::Administrators]
            .into_iter()
            .find(|audience| audience.name() == name)
    }

    /// Until somebody decides: results can have what identifies the account in
    /// them, and a program is a program.
    pub(crate) fn of(plugin: &Plugin) -> Audience {
        let delicate = plugin.program().is_some()
            || plugin.kind() == Kind::Torznab
            || plugin.settings().iter().any(|setting| setting.secret);
        if delicate {
            Audience::Administrators
        } else {
            Audience::All
        }
    }
}

/// A source with what the administrator decided about it. The values have keys
/// and passwords in them; none of those is ever shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    pub plugin: Arc<Plugin>,
    pub builtin: bool,
    pub enabled: bool,
    pub values: Values,
    pub audience: Audience,
}

impl Source {
    pub(crate) fn id(&self) -> &str {
        self.plugin.id()
    }

    /// Whether it takes part in searches: it is on and has all it needs.
    pub(crate) fn is_ready(&self) -> bool {
        self.enabled && self.plugin.is_complete(&self.values)
    }

    pub(crate) fn is_for(&self, admin: bool) -> bool {
        admin || self.audience == Audience::All
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self.plugin.kind() {
            _ if self.builtin => "builtin",
            kind @ (Kind::Torznab | Kind::Dlm | Kind::Addon) => kind.name(),
            Kind::Json | Kind::Rss => "custom",
        }
    }

    pub(crate) fn secrets(&self) -> Vec<String> {
        self.plugin.secrets(&self.values)
    }

    /// The host of the server the administrator has set up, which may be in the
    /// LAN.
    pub(crate) fn server(&self) -> Option<String> {
        let host = (self.plugin.kind() == Kind::Torznab).then(|| self.plugin.host(&self.values));
        host.filter(|host| !host.is_empty())
    }
}
