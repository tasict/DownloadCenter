use std::fmt;

/// What a caller may be allowed to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    TasksRead,
    TasksAdd,
    TasksControl,
    TasksRemove,
    FilesDelete,
    EventsRead,
    NotifyManage,
    StatsRead,
    SearchUse,
    SettingsRead,
    SettingsWrite,
}

impl Scope {
    /// All of them, in the order the API lists them.
    pub const ALL: [Scope; 11] = [
        Scope::TasksRead,
        Scope::TasksAdd,
        Scope::TasksControl,
        Scope::TasksRemove,
        Scope::FilesDelete,
        Scope::EventsRead,
        Scope::NotifyManage,
        Scope::StatsRead,
        Scope::SearchUse,
        Scope::SettingsRead,
        Scope::SettingsWrite,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Scope::TasksRead => "tasks:read",
            Scope::TasksAdd => "tasks:add",
            Scope::TasksControl => "tasks:control",
            Scope::TasksRemove => "tasks:remove",
            Scope::FilesDelete => "files:delete",
            Scope::EventsRead => "events:read",
            Scope::NotifyManage => "notify:manage",
            Scope::StatsRead => "stats:read",
            Scope::SearchUse => "search:use",
            Scope::SettingsRead => "settings:read",
            Scope::SettingsWrite => "settings:write",
        }
    }

    pub fn parse(name: &str) -> Option<Scope> {
        Scope::ALL.into_iter().find(|scope| scope.name() == name)
    }

    /// Whether only an administrator can have it.
    pub fn admin_only(self) -> bool {
        matches!(self, Scope::SettingsRead | Scope::SettingsWrite)
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A set of scopes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scopes(u16);

impl Scopes {
    pub const EVERY: Scopes = Scopes((1 << Scope::ALL.len()) - 1);

    pub fn has(self, scope: Scope) -> bool {
        self.0 & (1 << scope as u16) != 0
    }

    pub fn with(self, scope: Scope) -> Scopes {
        Scopes(self.0 | 1 << scope as u16)
    }

    /// In the order of [`Scope::ALL`].
    pub fn iter(self) -> impl Iterator<Item = Scope> {
        Scope::ALL.into_iter().filter(move |scope| self.has(*scope))
    }
}

impl FromIterator<Scope> for Scopes {
    fn from_iter<I: IntoIterator<Item = Scope>>(scopes: I) -> Scopes {
        scopes.into_iter().fold(Scopes::default(), Scopes::with)
    }
}
