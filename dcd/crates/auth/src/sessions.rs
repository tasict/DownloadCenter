use std::sync::{Arc, Mutex};
use std::time::Duration;

use dcd_logs::log;
use dcd_qts::{Flights, Login, SessionId};
use tokio::sync::Semaphore;

use crate::address::Origin;
use crate::recent::{Counters, Recent};
use crate::scope::Scopes;
use crate::{Address, Auth, Kind, Principal, Refusal, lock, sha256};

/// How long QTS's yes counts.
const FRESH: Duration = Duration::from_secs(30);
/// And its no.
const REFUSED: Duration = Duration::from_secs(60);
/// How long a session that was good once is told apart from one that somebody
/// made up.
const KNOWN: Duration = Duration::from_secs(24 * 60 * 60);
const SESSIONS: usize = 5000;
/// Made-up sessions one client may have checked in a minute. Every question
/// starts a program on the NAS.
const REFUSALS: i64 = 30;
/// Questions to QTS at the same time.
const QUESTIONS: usize = 8;

/// What is kept in place of a session id.
type Digest = [u8; 32];

type Answer = Result<Login, Refusal>;

pub(crate) struct Sessions {
    known: Mutex<Known>,
    asked: Flights<Digest, Answer>,
    places: Arc<Semaphore>,
}

struct Known {
    good: Recent<Digest, Good>,
    bad: Recent<Digest, ()>,
    refusals: Counters<Origin>,
    /// Counts sign-outs: an answer that was asked for before one is not kept.
    forgotten: u64,
}

#[derive(Clone)]
struct Good {
    login: Login,
    until: Duration,
}

impl Default for Sessions {
    fn default() -> Sessions {
        Sessions {
            known: Mutex::new(Known {
                good: Recent::new(KNOWN, SESSIONS),
                bad: Recent::new(REFUSED, SESSIONS),
                refusals: Counters::new(Duration::from_secs(60), 10_000),
                forgotten: 0,
            }),
            asked: Flights::default(),
            places: Arc::new(Semaphore::new(QUESTIONS)),
        }
    }
}

impl Known {
    /// What is known about a session without asking.
    fn answer(&mut self, now: Duration, key: &Digest, from: &Address) -> Option<Answer> {
        let mut stranger = true;
        if let Some(good) = self.good.get(now, key) {
            if now < good.until {
                return Some(Ok(good.login.clone()));
            }
            stranger = false;
        }
        if self.bad.get(now, key).is_some() {
            return Some(Err(Refusal::NotSignedIn));
        }
        (stranger && self.too_many(now, from)).then_some(Err(Refusal::Unavailable))
    }

    fn too_many(&mut self, now: Duration, from: &Address) -> bool {
        from.countable() && self.refusals.count(now, &from.origin()) >= REFUSALS
    }
}

impl Auth {
    /// The caller with this session of QTS. QTS's answer counts for half a
    /// minute.
    ///
    /// Who sends sessions that do not exist gets no more answers for a while,
    /// and neither does anybody behind the same address whose session was
    /// never seen; it must not look as if the session were over.
    pub async fn from_session(
        &self,
        id: &str,
        address: &Address,
        agent: &str,
        kind: Kind,
    ) -> Result<Principal, Refusal> {
        let id = SessionId::new(id).ok_or(Refusal::NotSignedIn)?;
        let key = sha256(id.as_str());
        let sessions = &self.0.sessions;
        let known = lock(&sessions.known).answer(self.now(), &key, address);
        let login = match known {
            Some(known) => known?,
            None => {
                let (this, id) = (self.clone(), id.clone());
                let (address, agent) = (address.clone(), agent.to_owned());
                let question = || async move { this.ask(&id, key, &address, &agent).await };
                let answer = sessions.asked.ask(key, question).await;
                answer.unwrap_or(Err(Refusal::Unavailable))?
            }
        };
        let mut caller = self.account(&login.user, login.admin, kind).await?;
        self.signed_in(&login.user, login.admin).await;
        caller.session = Some(id);
        Ok(caller)
    }

    async fn ask(&self, id: &SessionId, key: Digest, address: &Address, agent: &str) -> Answer {
        let sessions = &self.0.sessions;
        let place = sessions.places.acquire().await;
        let _place = place.map_err(|_| Refusal::Unavailable)?;
        let forgotten = {
            // It may have waited a while, and others from there were refused
            let mut known = lock(&sessions.known);
            if let Some(answer) = known.answer(self.now(), &key, address) {
                return answer;
            }
            known.forgotten
        };
        let answer = self.0.qts.check_session(id, address.as_str(), agent).await;
        let now = self.now();
        let mut known = lock(&sessions.known);
        match answer {
            Ok(Some(login)) => {
                let good = Good {
                    login: login.clone(),
                    until: now + FRESH,
                };
                // Unless somebody signed out meanwhile, maybe from this session
                if known.forgotten == forgotten {
                    known.good.put(now, key, good);
                }
                Ok(login)
            }
            Ok(None) => {
                known.good.remove(&key);
                known.bad.put(now, key, ());
                if address.countable() {
                    known.refusals.add(now, &address.origin());
                }
                Err(Refusal::NotSignedIn)
            }
            Err(why) => {
                log!("auth: QTS did not confirm a session: {why}");
                Err(Refusal::Unavailable)
            }
        }
    }

    /// Forgets a session, when its user signs out.
    pub fn forget_session(&self, id: &str) {
        let mut known = lock(&self.0.sessions.known);
        known.good.remove(&sha256(id));
        known.forgotten += 1;
    }

    /// The caller a development instance has.
    pub(crate) async fn developer(&self, name: &str, kind: Kind) -> Result<Principal, Refusal> {
        let admin = self.0.qts.is_admin(name);
        let caller = self.account(name, admin, kind).await?;
        self.signed_in(name, admin).await;
        Ok(caller)
    }

    /// An account somebody else does something for: an administrator changes
    /// a channel of its. It is no session, whoever asked.
    pub async fn on_behalf_of(
        &self,
        _: crate::Admin<'_>,
        user: &str,
    ) -> Result<Principal, Refusal> {
        let admin = self.0.qts.is_admin(user);
        let caller = self.account(user, admin, Kind::Account).await?;
        // As if it had signed in, like in 1.x
        self.signed_in(user, admin).await;
        Ok(caller)
    }

    /// What a chat may do that is linked to an account.
    pub async fn for_chat(
        &self,
        user: &str,
        scopes: impl IntoIterator<Item = crate::Scope>,
    ) -> Result<Principal, Refusal> {
        let admin = self.0.qts.is_admin(user);
        let mut caller = self.account(user, admin, Kind::Chat).await?;
        caller.scopes = scopes.into_iter().collect();
        Ok(caller)
    }

    /// An account with everything it may do, if QTS lets it in.
    pub(crate) async fn account(
        &self,
        user: &str,
        admin: bool,
        kind: Kind,
    ) -> Result<Principal, Refusal> {
        if !self.may_use(user, admin).await? {
            return Err(Refusal::NotOnList);
        }
        Ok(Principal {
            user: user.to_owned(),
            admin,
            kind,
            scopes: Scopes::EVERY,
            all_tasks: true,
            session: None,
            token: None,
        })
    }
}
