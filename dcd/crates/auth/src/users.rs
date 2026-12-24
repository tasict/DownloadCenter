use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Mutex;

use dcd_compat::json::{self, Any, AnyRef};
use dcd_store::{Batch, UserRow};
use serde::{Serialize, Serializer};

use crate::principal::role;
use crate::{Auth, Session, lock};

/// Most preferences an account can have, as JSON.
const PREFS: usize = 16 << 10;
/// How exact the last sign-in is, in seconds.
const EXACT: u64 = 300;

/// How deep a preference can be nested.
const DEPTH: usize = 128;

/// A preference: any value the page wants to find again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pref(Any);

impl Pref {
    pub fn value(&self) -> AnyRef<'_> {
        self.0.value()
    }
}

impl json::Decode for Pref {
    fn decode(&mut self, json: &mut json::Reader<'_>) {
        self.0.decode(json);
    }
}

impl Serialize for Pref {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        Value(self.value(), DEPTH).serialize(to)
    }
}

/// Written like 1.x does: the members of an object by name, each once, and
/// numbers as doubles.
struct Value<'a>(AnyRef<'a>, usize);

impl Serialize for Value<'_> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let Value(value, depth) = *self;
        let inner = || {
            let inner = depth.checked_sub(1);
            inner.ok_or_else(|| serde::ser::Error::custom("nested too deeply"))
        };
        if let Some(text) = value.as_str() {
            to.serialize_str(&text)
        } else if let Some(yes) = value.as_bool() {
            to.serialize_bool(yes)
        } else if let Some(items) = value.items() {
            let inner = inner()?;
            to.collect_seq(items.map(|item| Value(item, inner)))
        } else if let Some(members) = value.members() {
            let inner = inner()?;
            let members = members.map(|(name, value)| (name, Value(value, inner)));
            to.collect_map(members.collect::<BTreeMap<_, _>>())
        } else if let Some(number) = value.as_f64() {
            to.serialize_f64(number)
        } else {
            to.serialize_unit()
        }
    }
}

/// What is kept for an account that signed in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct User {
    pub name: String,
    pub role: &'static str,
    pub qts_admin: bool,
    pub created_at: i64,
    pub last_login_at: i64,
    pub prefs: BTreeMap<String, Pref>,
}

/// The accounts that were here since the start. All changes to them go
/// through here.
#[derive(Default)]
pub(crate) struct Users(Mutex<HashMap<String, User>>);

/// Why preferences were not saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrefsError {
    TooLarge,
    /// The account never signed in.
    Unknown,
    Store(dcd_store::Error),
}

impl fmt::Display for PrefsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PrefsError::TooLarge => f.write_str("prefs too large"),
            PrefsError::Unknown => f.write_str("unknown account"),
            PrefsError::Store(why) => why.fmt(f),
        }
    }
}

impl std::error::Error for PrefsError {}

impl User {
    fn read(row: UserRow) -> User {
        let mut prefs = BTreeMap::new();
        // What is no object is no preferences
        let _ = json::decode(row.prefs.as_bytes(), &mut prefs);
        User {
            role: role(row.role == "admin"),
            name: row.name,
            qts_admin: row.qts_admin,
            created_at: row.created_at,
            last_login_at: row.last_login_at,
            prefs,
        }
    }
}

impl Auth {
    /// What is kept for an account; `None` before it signs in the first time.
    pub async fn user(&self, name: &str) -> Result<Option<User>, dcd_store::Error> {
        self.load_user(name).await?;
        let users = lock(&self.0.users.0);
        Ok(users.get(name).cloned())
    }

    async fn load_user(&self, name: &str) -> Result<(), dcd_store::Error> {
        if lock(&self.0.users.0).contains_key(name) {
            return Ok(());
        }
        let wanted = name.to_owned();
        if let Some(row) = self.0.store.read(move |db| db.user(&wanted)).await? {
            // Unless a sign-in was faster
            lock(&self.0.users.0)
                .entry(name.to_owned())
                .or_insert_with(|| User::read(row));
        }
        Ok(())
    }

    /// Notes a sign-in. The first one makes the account's row.
    pub(crate) async fn signed_in(&self, name: &str, admin: bool) {
        // Without an answer from the database it is unknown whether there is a
        // row; the next request finds out
        if self.load_user(name).await.is_err() {
            return;
        }
        let now = self.unix();
        let written = {
            let mut users = lock(&self.0.users.0);
            let known = users.contains_key(name);
            let user = users.entry(name.to_owned()).or_insert_with(|| User {
                name: name.to_owned(),
                role: role(admin),
                qts_admin: admin,
                created_at: now,
                last_login_at: now,
                prefs: BTreeMap::new(),
            });
            let same = known && user.qts_admin == admin && user.role == role(admin);
            if same && now.abs_diff(user.last_login_at) <= EXACT {
                return;
            }
            (user.qts_admin, user.role, user.last_login_at) = (admin, role(admin), now);
            let mut batch = Batch::new();
            batch.sign_in(name, role(admin), admin, now);
            // Given away while the table is locked: the last one is the last
            self.0.store.write(batch)
        };
        if written.await.is_err() {
            lock(&self.0.users.0).remove(name);
        }
    }

    /// Changes the caller's preferences: those named, where `null` removes one.
    pub async fn set_prefs(
        &self,
        by: Session<'_>,
        changes: &BTreeMap<String, Any>,
    ) -> Result<(), PrefsError> {
        let name = by.user();
        self.load_user(name).await.map_err(PrefsError::Store)?;
        let (written, op) = {
            let mut users = lock(&self.0.users.0);
            let user = users.get_mut(name).ok_or(PrefsError::Unknown)?;
            let mut prefs = user.prefs.clone();
            for (key, value) in changes {
                if value.value().is_null() {
                    prefs.remove(key);
                } else {
                    prefs.insert(key.clone(), Pref(value.clone()));
                }
            }
            let text = json::string(&prefs).map_err(|_| PrefsError::TooLarge)?;
            if text.len() > PREFS {
                return Err(PrefsError::TooLarge);
            }
            user.prefs = prefs;
            let mut batch = Batch::new();
            let op = batch.set_prefs(name, text);
            (self.0.store.write(batch), op)
        };
        let result = match written.await {
            Ok(done) if done.rows(op) > 0 => return Ok(()),
            Ok(_) => PrefsError::Unknown,
            Err(why) => PrefsError::Store(why),
        };
        // What the database has is what counts
        lock(&self.0.users.0).remove(name);
        Err(result)
    }

    /// When accounts signed in last.
    pub(crate) async fn last_logins(&self) -> HashMap<String, i64> {
        let rows = self.0.store.read(|db| db.users()).await;
        let rows = rows.unwrap_or_default().into_iter();
        rows.map(|row| (row.name, row.last_login_at)).collect()
    }
}
