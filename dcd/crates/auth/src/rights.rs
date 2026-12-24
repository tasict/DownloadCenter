use std::sync::Mutex;
use std::time::Duration;

use dcd_logs::log;
use dcd_qts::{Grant, Kind as Whose, Stamp};
use serde::Serialize;

use crate::recent::Recent;
use crate::{Admin, Auth, Refusal, lock};

/// How long an answer about an account counts. A token ends this long after
/// its owner lost the use of Download Center, at the latest.
const ANSWER: Duration = Duration::from_secs(30);
/// How long the registration counts while QTS's list stays the same.
const REGISTERED: Duration = Duration::from_secs(600);

pub(crate) struct Rights {
    accounts: Mutex<Recent<String, bool>>,
    registered: Mutex<Option<Registered>>,
}

#[derive(Clone)]
struct Registered {
    yes: bool,
    asked: Duration,
    list: Option<Vec<Option<Stamp>>>,
}

impl Default for Rights {
    fn default() -> Rights {
        Rights {
            accounts: Mutex::new(Recent::new(ANSWER, 1000)),
            registered: Mutex::new(None),
        }
    }
}

/// An account that may use Download Center.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Member {
    pub name: String,
    pub admin: bool,
    pub last_login_at: i64,
}

/// Who may use Download Center.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Access {
    /// This version of QTS has application privileges.
    pub available: bool,
    /// Download Center is one of the applications.
    pub registered: bool,
    pub members: Vec<Member>,
    /// The groups that were granted its use.
    pub groups: Vec<String>,
}

impl Auth {
    /// Whether an account may use Download Center: administrators of QTS
    /// always, all others when QTS's application privilege says so. QTS says
    /// yes to everybody about an application it does not know, so nobody else
    /// gets in without the registration.
    pub async fn may_use(&self, user: &str, admin: bool) -> Result<bool, Refusal> {
        if admin {
            return Ok(true);
        }
        if user.is_empty() || !self.registered().await? {
            return Ok(false);
        }
        let user = user.to_owned();
        let accounts = &self.0.rights.accounts;
        if let Some(known) = lock(accounts).get(self.now(), &user) {
            return Ok(*known);
        }
        let asked = self.now();
        let answer = self.0.qts.may_use(&user).await;
        let answer = answer.map_err(|why| self.no_answer(&why))?;
        // It counts from the question on, which may have taken a while
        lock(accounts).put(asked, user, answer);
        Ok(answer)
    }

    async fn registered(&self) -> Result<bool, Refusal> {
        let (now, list) = (self.now(), self.0.qts.privileges_stamp());
        if let Some(known) = &*lock(&self.0.rights.registered) {
            let same = list.is_some() && list == known.list;
            let limit = if same { REGISTERED } else { ANSWER };
            let changed = list.is_some() && !same;
            if !changed && now.saturating_sub(known.asked) < limit {
                return Ok(known.yes);
            }
        }
        let yes = self.0.qts.registered().await;
        let yes = yes.map_err(|why| self.no_answer(&why))?;
        *lock(&self.0.rights.registered) = Some(Registered {
            yes,
            asked: now,
            list,
        });
        Ok(yes)
    }

    fn no_answer(&self, why: &dcd_qts::RunError) -> Refusal {
        log!("auth: QTS did not say who may use Download Center: {why}");
        Refusal::Unavailable
    }

    /// Asks QTS again next time.
    pub(crate) fn forget_rights(&self) {
        *lock(&self.0.rights.accounts) = Recent::new(ANSWER, 1000);
        *lock(&self.0.rights.registered) = None;
    }

    /// The accounts of this NAS that may use Download Center now. QTS is asked
    /// about each, so it takes a while on a NAS with many.
    pub async fn members(&self, _: Admin<'_>) -> Access {
        self.forget_rights();
        let qts = &self.0.qts;
        let mut access = Access {
            available: qts.has_privileges(),
            ..Access::default()
        };
        access.registered = access.available && self.registered().await == Ok(true);
        let last = self.last_logins().await;
        for account in qts.accounts().list() {
            if self.may_use(&account.name, account.admin).await == Ok(true) {
                access.members.push(Member {
                    name: account.name.clone(),
                    admin: account.admin,
                    last_login_at: last.get(&account.name).copied().unwrap_or(0),
                });
            }
        }
        if access.registered {
            for whose in [Whose::LOCAL_GROUP, Whose::DOMAIN_GROUP] {
                let groups = qts.grants(whose).await.unwrap_or_default();
                access
                    .groups
                    .extend(groups.into_iter().map(|group| group.name));
            }
        }
        access
    }

    /// Lets an account use Download Center.
    pub async fn grant(&self, _: Admin<'_>, user: &str) -> Result<(), String> {
        if self.0.qts.accounts().find(user).is_none() {
            return Err("QTS account not found".into());
        }
        if self.in_development() {
            log!("auth: a development instance grants {user} nothing");
            return Ok(());
        }
        let to = Grant {
            name: user.to_owned(),
            kind: Whose::LOCAL_USER,
        };
        let granted = self.0.qts.grant(&to).await;
        self.forget_rights();
        granted.map_err(|why| why.to_string())
    }
}
