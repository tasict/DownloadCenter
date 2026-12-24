use std::ops::Deref;

use dcd_qts::SessionId;

use crate::scope::{Scope, Scopes};
use crate::tokens::Token;

/// What a caller is. The first four are requests with a session of QTS; what
/// they say about themselves (`X-DC-Via`) can only make less of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Somebody at the web page.
    Person,
    /// Somebody at a widget on the QTS desktop.
    Widget,
    /// The page's tools for an AI agent in the browser: a program.
    Agent,
    /// A window of the page that a link on another website opened, with what
    /// that website put into it.
    Link,
    /// A program with an access token.
    Token,
    /// A linked chat.
    Chat,
    /// Nobody: an account somebody else does something for.
    Account,
}

impl Kind {
    pub(crate) fn of_session(via: &[u8]) -> Kind {
        match via {
            b"webmcp" => Kind::Agent,
            b"link" => Kind::Link,
            b"widget" => Kind::Widget,
            _ => Kind::Person,
        }
    }

    fn session(self) -> bool {
        matches!(self, Kind::Person | Kind::Widget | Kind::Agent | Kind::Link)
    }
}

/// Who is asking, and what that caller may do now. It can only be had from
/// [`Auth`](crate::Auth), and nothing in it can be changed.
#[derive(Clone, Debug)]
pub struct Principal {
    pub(crate) user: String,
    pub(crate) admin: bool,
    pub(crate) kind: Kind,
    pub(crate) scopes: Scopes,
    pub(crate) all_tasks: bool,
    pub(crate) session: Option<SessionId>,
    pub(crate) token: Option<Box<Token>>,
}

impl Principal {
    /// The account it acts for.
    pub fn user(&self) -> &str {
        &self.user
    }

    /// Whether the account is an administrator of QTS now.
    pub fn is_admin(&self) -> bool {
        self.admin
    }

    /// `admin` or `user`.
    pub fn role(&self) -> &'static str {
        role(self.admin)
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The way it came in, as the API calls it.
    pub fn via(&self) -> &'static str {
        match self.kind {
            Kind::Person | Kind::Widget | Kind::Agent | Kind::Link => "session",
            Kind::Token => "token",
            Kind::Chat => "chat",
            Kind::Account => "",
        }
    }

    /// What a task it adds says about where it came from.
    pub fn caller(&self) -> String {
        let name = match self.kind {
            Kind::Token => {
                let name = self.token.as_ref().map_or("", |token| &token.name);
                return format!("API: {name}");
            }
            Kind::Chat => "Chat",
            Kind::Agent => "AI agent",
            Kind::Link => "Link",
            Kind::Widget => "Deskpane",
            Kind::Person | Kind::Account => "Download Center",
        };
        name.to_owned()
    }

    pub fn can(&self, scope: Scope) -> bool {
        self.scopes().has(scope)
    }

    /// What it may do: never more than its account may do now.
    pub fn scopes(&self) -> Scopes {
        let fits = |scope: &Scope| self.admin || !scope.admin_only();
        self.scopes.iter().filter(fits).collect()
    }

    /// Whether it acts on everybody's tasks.
    pub fn sees_all(&self) -> bool {
        self.admin && self.all_tasks
    }

    /// Whether it may see the tasks of this account.
    pub fn sees_owner(&self, owner: &str) -> bool {
        self.sees_all() || owner == self.user
    }

    /// Whether it sees the same as another caller. A stream of events ends
    /// when it does not any more.
    pub fn sees_like(&self, other: &Principal) -> bool {
        self.user == other.user && self.admin == other.admin && self.sees_all() == other.sees_all()
    }

    /// The folders a token is limited to; none is no limit. Only tokens of
    /// administrators have a choice of folders at all.
    pub fn folders(&self) -> &[String] {
        match &self.token {
            Some(token) if self.admin => token.folders.as_deref().unwrap_or_default(),
            _ => &[],
        }
    }

    /// Whether it may add what comes from such a source: `url`, `magnet`,
    /// `torrent`.
    pub fn may_add_from(&self, source: &str) -> bool {
        let token = self.token.as_ref();
        let sources = token.and_then(|token| token.sources.as_deref());
        sources.is_none_or(|list| list.is_empty() || list.iter().any(|s| s == source))
    }

    /// Whether it may have the contents of downloaded files, not only their
    /// names: previews, archives and the torrent file.
    pub fn may_read_files(&self) -> bool {
        !self
            .token
            .as_ref()
            .is_some_and(|token| token.no_file_content)
    }

    pub fn token(&self) -> Option<&Token> {
        self.token.as_deref()
    }

    /// Whether it is an AI agent that uses the tools of the page.
    pub fn is_agent(&self) -> bool {
        self.kind == Kind::Agent
    }

    /// Its session, for questions to QTS in its name. A development instance
    /// has none.
    pub fn session_id(&self) -> Option<&SessionId> {
        self.session.as_ref()
    }

    /// The caller as somebody with a session, be it a program in the page.
    pub fn session(&self) -> Option<Session<'_>> {
        self.kind.session().then_some(Session(self))
    }

    /// The caller as a person.
    pub fn person(&self) -> Option<Person<'_>> {
        matches!(self.kind, Kind::Person | Kind::Widget).then_some(Person(self))
    }

    /// The caller as an administrator, be it a program of one.
    pub fn admin(&self) -> Option<Admin<'_>> {
        self.admin.then_some(Admin(self))
    }

    /// The caller as an administrator in person.
    pub fn admin_in_person(&self) -> Option<AdminInPerson<'_>> {
        (self.admin && self.person().is_some()).then_some(AdminInPerson(self))
    }
}

pub(crate) fn role(admin: bool) -> &'static str {
    if admin { "admin" } else { "user" }
}

/// Proof of a session of QTS: somebody at the page, or something in it.
#[derive(Clone, Copy, Debug)]
pub struct Session<'a>(&'a Principal);

/// Proof of a person: somebody at the page or a widget, not a program with a
/// token, a chat, an agent in the browser or what a link brought.
#[derive(Clone, Copy, Debug)]
pub struct Person<'a>(&'a Principal);

/// Proof of an administrator, in person or not.
#[derive(Clone, Copy, Debug)]
pub struct Admin<'a>(&'a Principal);

/// Proof of an administrator in person. Nobody else may send the daemon to the
/// NAS's own addresses, or look at the tokens of others.
#[derive(Clone, Copy, Debug)]
pub struct AdminInPerson<'a>(&'a Principal);

macro_rules! proof {
    ($($proof:ident)*) => { $(
        impl Deref for $proof<'_> {
            type Target = Principal;

            fn deref(&self) -> &Principal {
                self.0
            }
        }
    )* };
}

proof!(Session Person Admin AdminInPerson);

/// What proves more proves less.
macro_rules! implies {
    ($($more:ident => $less:ident)*) => { $(
        impl<'a> From<$more<'a>> for $less<'a> {
            fn from(proof: $more<'a>) -> $less<'a> {
                $less(proof.0)
            }
        }
    )* };
}

implies!(Person => Session  AdminInPerson => Session  AdminInPerson => Person  AdminInPerson => Admin);

#[cfg(any(test, feature = "testing"))]
impl Principal {
    /// A caller for a test, which nothing vouches for.
    pub fn pretend(user: &str, admin: bool, kind: Kind) -> Principal {
        Principal {
            user: user.to_owned(),
            admin,
            kind,
            scopes: Scopes::EVERY,
            all_tasks: admin,
            session: None,
            token: (kind == Kind::Token).then(|| {
                Box::new(Token {
                    id: "tok_test".into(),
                    owner: user.to_owned(),
                    name: "test".into(),
                    ..Token::default()
                })
            }),
        }
    }

    /// The same with only these scopes.
    pub fn with_scopes(mut self, scopes: impl IntoIterator<Item = Scope>) -> Principal {
        self.scopes = scopes.into_iter().collect();
        self
    }

    /// The same, seeing only its own tasks.
    pub fn with_own_tasks(mut self) -> Principal {
        self.all_tasks = false;
        self
    }

    /// The same with a token changed like this.
    pub fn with_token(mut self, change: impl FnOnce(&mut Token)) -> Principal {
        change(self.token.get_or_insert_default());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [Kind; 7] = [
        Kind::Person,
        Kind::Widget,
        Kind::Agent,
        Kind::Link,
        Kind::Token,
        Kind::Chat,
        Kind::Account,
    ];

    /// Only an administrator's own session may do what reaches the NAS itself:
    /// not a token of his, not the agent in his browser, not a link.
    #[test]
    fn who_is_there_in_person() {
        for (admin, kind) in KINDS.map(|k| [(true, k), (false, k)]).concat() {
            let caller = Principal::pretend("alice", admin, kind);
            let person = matches!(kind, Kind::Person | Kind::Widget);
            assert_eq!(caller.person().is_some(), person, "{kind:?}");
            assert_eq!(caller.admin_in_person().is_some(), person && admin);
            assert_eq!(caller.admin().is_some(), admin);
            let session = person || matches!(kind, Kind::Agent | Kind::Link);
            assert_eq!(caller.session().is_some(), session, "{kind:?}");
            assert_eq!(caller.via() == "session", session);
        }
    }

    #[test]
    fn what_a_task_says_about_its_origin() {
        let callers = KINDS.map(|kind| Principal::pretend("alice", false, kind).caller());
        assert_eq!(
            callers,
            [
                "Download Center",
                "Deskpane",
                "AI agent",
                "Link",
                "API: test",
                "Chat",
                "Download Center"
            ]
        );
    }

    #[test]
    fn what_a_session_says_makes_less_of_it() {
        let kind = |via: &str| Kind::of_session(via.as_bytes());
        assert_eq!(kind("webmcp"), Kind::Agent);
        assert_eq!(kind("link"), Kind::Link);
        assert_eq!(kind("widget"), Kind::Widget);
        for via in ["", "WebMCP", "link ", "token", "x"] {
            assert_eq!(kind(via), Kind::Person);
        }
    }

    #[test]
    fn scopes_of_an_administrator() {
        let caller = |admin| Principal::pretend("alice", admin, Kind::Token);
        assert_eq!(caller(true).scopes(), Scopes::EVERY);
        assert_eq!(caller(false).scopes().iter().count(), 9);
        assert!(!caller(false).can(Scope::SettingsRead));
        let one = caller(true).with_scopes([Scope::SearchUse]);
        assert!(one.can(Scope::SearchUse) && !one.can(Scope::TasksRead));
    }

    #[test]
    fn whose_tasks_a_caller_sees() {
        let admin = Principal::pretend("admin", true, Kind::Person);
        assert!(admin.sees_all() && admin.sees_owner("alice"));
        let own = admin.clone().with_own_tasks();
        assert!(!own.sees_all() && own.sees_owner("admin") && !own.sees_owner("alice"));
        assert!(!own.sees_like(&admin) && own.sees_like(&own.clone()));
        // Whatever the token says
        let mut alice = Principal::pretend("alice", false, Kind::Token);
        alice.all_tasks = true;
        assert!(!alice.sees_all() && !alice.sees_owner("admin"));
    }

    #[test]
    fn limits_of_a_token() {
        let token = |token: &mut Token| {
            token.folders = Some(vec!["Download".into()]);
            token.sources = Some(vec!["magnet".into()]);
            token.no_file_content = true;
        };
        let limited = Principal::pretend("admin", true, Kind::Token).with_token(token);
        assert_eq!(limited.folders(), ["Download"]);
        assert!(limited.may_add_from("magnet") && !limited.may_add_from("url"));
        assert!(!limited.may_read_files());
        let alice = Principal::pretend("alice", false, Kind::Token).with_token(token);
        assert_eq!(alice.folders(), [""; 0]);
        let free = Principal::pretend("admin", true, Kind::Token);
        assert!(free.may_add_from("url") && free.folders().is_empty() && free.may_read_files());
        let person = Principal::pretend("admin", true, Kind::Person);
        assert!(person.may_add_from("url") && person.may_read_files());
    }
}
