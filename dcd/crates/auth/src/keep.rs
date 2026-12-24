use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use dcd_compat::json;
use dcd_logs::log;
use dcd_qts::{Grant, Kind, Stamp};
use dcd_store::Batch;

use crate::{Auth, lock};

/// The grants last seen in QTS.
const GRANTS: &str = "app_priv_grants";
/// The first grants were decided.
const MIGRATED: &str = "app_priv_migrated";
/// Grants still to be made.
const PENDING: &str = "app_priv_pending";
/// How often that was tried.
const TRIES: &str = "app_priv_tries";

const MOST_TRIES: i64 = 10;

/// How long nothing is asked while QTS's list stays the same. Every question
/// starts a program.
const QUIET: Duration = Duration::from_secs(600);

/// When everything was in order the last time, and QTS's list before that.
#[derive(Default)]
pub(crate) struct Keep(Mutex<Option<(Duration, Vec<Option<Stamp>>)>>);

/// What the database says about the grants.
#[derive(Default)]
struct Noted {
    grants: String,
    migrated: bool,
    pending: String,
    tries: i64,
}

impl Auth {
    /// Keeps Download Center registered with QTS's application privileges, so
    /// that administrators can say there who may use it. The first time it
    /// lets those in who could use it before; if the registration disappears,
    /// those who could use it last.
    pub(crate) async fn keep_privileges(&self) {
        let qts = &self.0.qts;
        if self.in_development() || !qts.has_privileges() {
            return;
        }
        // From before the questions: a change meanwhile is looked at next time
        let (now, list) = (self.now(), qts.privileges_stamp());
        if let Some((at, seen)) = &*lock(&self.0.keep.0)
            && list.as_ref() == Some(seen)
            && now.saturating_sub(*at) < QUIET
        {
            return;
        }
        let done = self.look_after_privileges().await;
        *lock(&self.0.keep.0) = list.filter(|_| done).map(|list| (now, list));
    }

    /// Whether nothing is left to do.
    async fn look_after_privileges(&self) -> bool {
        let qts = &self.0.qts;
        // No answer is no reason to register again: that would forget what the
        // administrators chose
        let Ok(registered) = qts.registered().await else {
            return false;
        };
        let noted = self.0.store.read(|db| {
            Ok(Noted {
                grants: db.meta(GRANTS)?.unwrap_or_default(),
                migrated: db.meta(MIGRATED)?.is_some_and(|said| !said.is_empty()),
                pending: db.meta(PENDING)?.unwrap_or_default(),
                tries: db.meta(TRIES)?.and_then(|n| n.parse().ok()).unwrap_or(0),
            })
        });
        let Ok(mut noted) = noted.await else {
            return false;
        };
        if !registered {
            if let Err(why) = qts.register().await {
                log!("auth: register with QTS application privileges: {why}");
                return false;
            }
            self.forget_rights();
        }
        if noted.pending.is_empty() && (!noted.migrated || !registered) {
            let grants = if noted.migrated {
                let grants = read(&noted.grants);
                log!(
                    "auth: registered with QTS application privileges again, restoring {} grants",
                    grants.len()
                );
                grants
            } else {
                let Some(grants) = self.first_grants().await else {
                    return false;
                };
                log!(
                    "auth: registered with QTS application privileges, granting {} accounts and groups",
                    grants.len()
                );
                grants
            };
            // Decided once; making them is tried until it succeeds
            let mut batch = Batch::new();
            if !grants.is_empty() {
                noted.pending = write(&grants);
                batch.set_meta(PENDING, noted.pending.as_str());
            }
            batch.set_meta(MIGRATED, "1");
            if self.0.store.write(batch).await.is_err() {
                return false;
            }
        }
        if !noted.pending.is_empty() && !self.make_grants(&noted).await {
            return false;
        }
        self.note_grants(&noted.grants).await
    }

    /// Who may use Download Center when it is registered the first time: the
    /// administrators, the accounts of the user list that versions before 1.0
    /// had, and whoever QTS let use the official package. `None` when one of
    /// them cannot be read now: they are asked for only once.
    async fn first_grants(&self) -> Option<Vec<Grant>> {
        let grant = |name: &str, kind| Grant {
            name: name.to_owned(),
            kind,
        };
        let mut grants = vec![grant("administrators", Kind::LOCAL_GROUP)];
        let users = self.0.store.read(|db| db.users()).await.ok()?;
        grants.extend(users.iter().map(|user| grant(&user.name, Kind::LOCAL_USER)));
        for kind in [Kind::LOCAL_USER, Kind::LOCAL_GROUP] {
            grants.extend(self.0.qts.official_grants(kind).await.ok()?);
        }
        let mut seen = HashSet::new();
        grants.retain(|grant| !grant.name.is_empty() && seen.insert(grant.clone()));
        Some(grants)
    }

    /// Whether the pending grants are made, or given up.
    async fn make_grants(&self, noted: &Noted) -> bool {
        let qts = &self.0.qts;
        let mut left = Vec::new();
        for grant in read(&noted.pending) {
            // Accounts and groups that were deleted since
            if !qts.exists(&grant) {
                continue;
            }
            if let Err(why) = qts.grant(&grant).await {
                log!("auth: grant {}: {why}", grant.name);
                left.push(grant);
            }
        }
        self.forget_rights();
        let again = !left.is_empty() && noted.tries < MOST_TRIES;
        if !left.is_empty() && !again {
            log!(
                "auth: giving up granting {} accounts and groups",
                left.len()
            );
        }
        let mut batch = Batch::new();
        if again {
            batch.set_meta(PENDING, write(&left));
            batch.set_meta(TRIES, (noted.tries + 1).to_string());
        } else {
            batch.set_meta(PENDING, "");
            batch.set_meta(TRIES, "");
        }
        self.0.store.write(batch).await.is_ok() && !again
    }

    /// Remembers who may use Download Center, to restore it should the
    /// registration disappear.
    async fn note_grants(&self, before: &str) -> bool {
        let mut grants = Vec::new();
        for kind in Kind::ALL {
            match self.0.qts.grants(kind).await {
                Ok(some) => grants.extend(some),
                Err(_) => return false,
            }
        }
        let now = write(&grants);
        if now == before {
            return true;
        }
        if grants.is_empty() && !before.is_empty() && before != "[]" {
            // All gone at once looks like QTS losing its list rather than like
            // an administrator's choice
            log!("auth: QTS lists no grants for Download Center; keeping the last known ones");
            return true;
        }
        let mut batch = Batch::new();
        batch.set_meta(GRANTS, now);
        self.0.store.write(batch).await.is_ok()
    }
}

fn read(text: &str) -> Vec<Grant> {
    let mut grants = Vec::new();
    // What cannot be read is no grant
    let _ = json::decode(text.as_bytes(), &mut grants);
    grants
}

fn write(grants: &[Grant]) -> String {
    json::string(grants).unwrap_or_default()
}
