//! What a route is: the method and the path it answers, and who may call it.
//!
//! Who may call a route is part of its type. A handler gets the proof its
//! route asks for and nothing else, so a handler that needs an administrator
//! cannot be put on a route that lets everybody in.

use std::marker::PhantomData;
use std::ops::Deref;

use dcd_auth::{Admin, Principal, Scope, Session};

/// Who is let in, and the proof of it the handler gets.
pub trait Level: 'static {
    type Caller<'a>: Copy + Send + Sync;

    /// Whether a page has to ask, not a program with a token.
    const SESSION: bool = false;
    const ADMIN: bool = false;
    /// Nobody is asked who they are.
    const PUBLIC: bool = false;
    /// The answer has what is in the files of a task.
    const CONTENTS: bool = false;

    /// `None` when the caller is not one of these.
    fn admit(caller: Option<&Principal>) -> Option<Self::Caller<'_>>;
}

/// The levels, by the name the table of routes has for them.
pub mod level {
    use super::{Admin, AdminSession, Level, Principal, Session};

    /// Anybody at all. The handler finds out itself who it is.
    pub enum Public {}
    /// Everybody who may use Download Center, tokens with the scope included.
    pub enum Anyone {}
    /// The same, but for tokens that may not have the contents of files.
    pub enum Reader {}
    /// The page, and what else runs in the browser with its session.
    pub enum Page {}
    /// Administrators, tokens with the scope included.
    pub enum Administrator {}
    /// Administrators with a session.
    pub enum AdministratorPage {}

    impl Level for Public {
        type Caller<'a> = ();
        const PUBLIC: bool = true;

        fn admit(_: Option<&Principal>) -> Option<()> {
            Some(())
        }
    }

    impl Level for Anyone {
        type Caller<'a> = &'a Principal;

        fn admit(caller: Option<&Principal>) -> Option<&Principal> {
            caller
        }
    }

    impl Level for Reader {
        type Caller<'a> = &'a Principal;
        const CONTENTS: bool = true;

        fn admit(caller: Option<&Principal>) -> Option<&Principal> {
            caller.filter(|caller| caller.may_read_files())
        }
    }

    impl Level for Page {
        type Caller<'a> = Session<'a>;
        const SESSION: bool = true;

        fn admit(caller: Option<&Principal>) -> Option<Session<'_>> {
            caller?.session()
        }
    }

    impl Level for Administrator {
        type Caller<'a> = Admin<'a>;
        const ADMIN: bool = true;

        fn admit(caller: Option<&Principal>) -> Option<Admin<'_>> {
            caller?.admin()
        }
    }

    impl Level for AdministratorPage {
        type Caller<'a> = AdminSession<'a>;
        const SESSION: bool = true;
        const ADMIN: bool = true;

        fn admit(caller: Option<&Principal>) -> Option<AdminSession<'_>> {
            let caller = caller?;
            Some(AdminSession {
                session: caller.session()?,
                admin: caller.admin()?,
            })
        }
    }
}

/// Proof of an administrator with a session. The session may still be used by
/// an agent in the browser: see [`dcd_auth::AdminInPerson`] for more.
#[derive(Clone, Copy)]
pub struct AdminSession<'a> {
    session: Session<'a>,
    admin: Admin<'a>,
}

impl<'a> From<AdminSession<'a>> for Session<'a> {
    fn from(caller: AdminSession<'a>) -> Session<'a> {
        caller.session
    }
}

impl<'a> From<AdminSession<'a>> for Admin<'a> {
    fn from(caller: AdminSession<'a>) -> Admin<'a> {
        caller.admin
    }
}

impl Deref for AdminSession<'_> {
    type Target = Principal;

    fn deref(&self) -> &Principal {
        &self.admin
    }
}

/// A route of the REST API. They are all in [`crate::routes`].
pub struct Route<L> {
    pub(crate) rule: Rule,
    level: PhantomData<fn() -> L>,
}

impl<L: Level> Route<L> {
    pub(crate) const fn new(
        method: &'static str,
        path: &'static str,
        scope: Option<Scope>,
    ) -> Self {
        Route {
            rule: Rule {
                method,
                path,
                scope,
                session: L::SESSION,
                admin: L::ADMIN,
                public: L::PUBLIC,
                contents: L::CONTENTS,
            },
            level: PhantomData,
        }
    }
}

/// What is known of a route without its handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rule {
    pub method: &'static str,
    /// Below `/DownloadCenter/api/v1`; `{id}` stands for a part of the path.
    pub path: &'static str,
    /// What a token needs.
    pub scope: Option<Scope>,
    pub session: bool,
    pub admin: bool,
    pub public: bool,
    pub contents: bool,
}
