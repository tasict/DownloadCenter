//! The accounts of the users: file hosters, sites with a login, cookies.

use std::fmt;

use dcd_compat::json;
use dcd_compat::text::lower;
use dcd_store::{AccountRow, Batch, Db};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;
use serde_json::Value;

use crate::error::{Failure, said};
use crate::link::{is_under, site_host};
use crate::{Hosters, Info};
use dcd_compat::url::Url;

/// The kinds of accounts, in the order the API lists them.
pub const ACCOUNT_KINDS: [&str; 6] = [
    "site",
    "1fichier",
    "rapidgator",
    "realdebrid",
    "alldebrid",
    "cookies",
];
/// The kind of an account that is only a login, for the site it names.
const SITE: &str = "site";

/// What a user can have at most. What is larger already stays.
const MOST: usize = 100;
/// Bytes. A site can be given as an address.
const HOST: usize = 1024;
const USERNAME: usize = 256;
const SECRET: usize = 4096;
/// The export of a whole browser.
const COOKIES: usize = 1 << 20;

/// An account as its owner sees it: without its password, its key or its
/// cookies, which leave this crate only for the service or the site itself.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Account {
    pub id: String,
    pub owner: String,
    pub kind: String,
    pub host: String,
    pub username: String,
    pub enabled: bool,
    /// What the service said about it last.
    pub info: Info,
    pub created_at: i64,
    pub has_secret: bool,
}

/// The body of the request for a new account.
#[derive(Default)]
pub struct NewAccount {
    pub kind: String,
    pub host: String,
    pub username: String,
    pub secret: String,
    /// On, when it is not said.
    pub enabled: Option<bool>,
}
dcd_compat::json_fields!(NewAccount {
    kind,
    host,
    username,
    secret,
    enabled
});

/// The body of the request to change one. What is not there stays, and so does
/// the secret when it is empty.
#[derive(Default)]
pub struct AccountChange {
    pub host: Option<String>,
    pub username: Option<String>,
    pub secret: String,
    pub enabled: Option<bool>,
}
dcd_compat::json_fields!(AccountChange {
    host,
    username,
    secret,
    enabled
});

/// The login of a site for a task.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Login {
    pub username: String,
    pub password: String,
}

/// Why the accounts were not changed. The texts are for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// There is no such account, or it is somebody else's.
    NotFound,
    Invalid(String),
    Store(dcd_store::Error),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::NotFound => f.write_str("Account not found"),
            Refused::Invalid(text) => f.write_str(text),
            Refused::Store(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Refused {}

impl From<dcd_store::Error> for Refused {
    fn from(error: dcd_store::Error) -> Refused {
        Refused::Store(error)
    }
}

fn invalid<T>(text: &str) -> Result<T, Refused> {
    Err(Refused::Invalid(text.to_owned()))
}

pub(crate) fn secret_key(id: &str) -> String {
    format!("account:{id}")
}

/// Refuses what is too long, unless it was so before.
fn check_length(name: &str, value: &str, former: &str, most: usize) -> Result<(), Refused> {
    if value.len() <= most || value == former {
        return Ok(());
    }
    invalid(&format!("The field {name} is too long"))
}

fn check_secret(kind: &str, secret: &str) -> Result<(), Refused> {
    let most = if kind == "cookies" { COOKIES } else { SECRET };
    check_length("secret", secret, "", most)
}

fn check_host(kind: &str, host: &str) -> Result<String, Refused> {
    let host = lower(host.trim());
    if kind == SITE && host.is_empty() {
        return invalid("Enter the site");
    }
    Ok(host)
}

/// What is stored about an account. 1.x put the address it had asked into an
/// error, and in it the password.
pub(crate) fn read_info(text: &str) -> Info {
    let mut info: Info = serde_json::from_str(text).unwrap_or_default();
    if let Some(Value::String(error)) = info.get_mut("error")
        && error.contains("://")
    {
        *error = said(error, &[]);
    }
    info
}

pub(crate) fn info_text(info: &Info) -> String {
    json::string(info).unwrap_or_else(|_| "{}".to_owned())
}

fn view(db: &Db<'_>, row: AccountRow) -> Result<Account, dcd_store::Error> {
    let secret = db.secret(&secret_key(&row.id))?;
    Ok(Account {
        info: read_info(&row.info),
        has_secret: secret.is_some_and(|secret| !secret.is_empty()),
        id: row.id,
        owner: row.owner,
        kind: row.kind,
        host: row.host,
        username: row.username,
        enabled: row.enabled,
        created_at: row.created_at,
    })
}

fn new_id() -> Result<String, Refused> {
    let mut bytes = [0; 20];
    match SystemRandom::new().fill(&mut bytes) {
        Ok(()) => Ok(dcd_compat::encoding::hex(&bytes)),
        Err(_) => invalid("no random numbers"),
    }
}

/// For the routes under `/accounts`, which only a session has. The owner is who
/// asks: nobody sees or changes the account of somebody else.
impl Hosters {
    pub async fn accounts(&self, owner: &str) -> Result<Vec<Account>, Refused> {
        let owner = owner.to_owned();
        let read = self.0.store.read(move |db| {
            let rows = db.accounts(Some(&owner))?;
            rows.into_iter().map(|row| view(db, row)).collect()
        });
        Ok(read.await?)
    }

    pub async fn account(&self, owner: &str, id: &str) -> Result<Account, Refused> {
        let id = id.to_owned();
        let read = self.0.store.read(move |db| match db.account(&id)? {
            Some(row) => view(db, row).map(Some),
            None => Ok(None),
        });
        let account = read.await?.filter(|account| account.owner == owner);
        account.ok_or(Refused::NotFound)
    }

    async fn row(&self, owner: &str, id: &str) -> Result<AccountRow, Refused> {
        let id = id.to_owned();
        let row = self.0.store.read(move |db| db.account(&id)).await?;
        row.filter(|row| row.owner == owner)
            .ok_or(Refused::NotFound)
    }

    /// Stores an account and asks the service about it. One that the service
    /// refuses is stored too, with the reason in its information.
    pub async fn add_account(&self, owner: &str, new: NewAccount) -> Result<Account, Refused> {
        if !ACCOUNT_KINDS.contains(&new.kind.as_str()) {
            return invalid("unknown account kind");
        }
        let host = check_host(&new.kind, &new.host)?;
        check_length("host", &host, "", HOST)?;
        check_length("username", &new.username, "", USERNAME)?;
        check_secret(&new.kind, &new.secret)?;
        let row = AccountRow {
            id: new_id()?,
            owner: owner.to_owned(),
            kind: new.kind,
            host,
            username: new.username,
            enabled: new.enabled.unwrap_or(true),
            info: "{}".to_owned(),
            created_at: self.0.now(),
        };
        {
            let _changes = self.0.changes.lock().await;
            let owner = owner.to_owned();
            let has = self.0.store.read(move |db| db.accounts(Some(&owner)));
            if has.await?.len() >= MOST {
                return invalid(&format!("There can be at most {MOST} site accounts"));
            }
            let mut batch = Batch::new();
            batch.put_account(row.clone());
            batch.set_secret(secret_key(&row.id), new.secret.clone());
            self.0.store.write(batch).await?;
        }
        self.check(&row, &new.secret).await?;
        self.account(owner, &row.id).await
    }

    pub async fn change_account(
        &self,
        owner: &str,
        id: &str,
        change: AccountChange,
    ) -> Result<Account, Refused> {
        {
            let _changes = self.0.changes.lock().await;
            let mut row = self.row(owner, id).await?;
            if let Some(host) = change.host {
                check_length("host", host.trim(), &row.host, HOST)?;
                row.host = host;
            }
            row.host = check_host(&row.kind, &row.host)?;
            if let Some(username) = change.username {
                check_length("username", &username, &row.username, USERNAME)?;
                row.username = username;
            }
            check_secret(&row.kind, &change.secret)?;
            row.enabled = change.enabled.unwrap_or(row.enabled);
            let mut batch = Batch::new();
            batch.put_account(row);
            if !change.secret.is_empty() {
                batch.set_secret(secret_key(id), change.secret);
            }
            self.0.store.write(batch).await?;
        }
        self.account(owner, id).await
    }

    pub async fn delete_account(&self, owner: &str, id: &str) -> Result<(), Refused> {
        let _changes = self.0.changes.lock().await;
        self.row(owner, id).await?;
        let mut batch = Batch::new();
        batch.delete_account(id);
        self.0.store.write(batch).await?;
        self.0.forget(id);
        Ok(())
    }

    /// Asks the service about an account and stores what it says. The login of a
    /// site cannot be checked: it stays as it is.
    pub async fn verify_account(&self, owner: &str, id: &str) -> Result<Account, Refused> {
        let row = self.row(owner, id).await?;
        let secret = self.0.secret(id).await?;
        self.check(&row, &secret).await?;
        self.account(owner, id).await
    }

    async fn check(&self, row: &AccountRow, secret: &str) -> Result<(), Refused> {
        let Some(info) = self.0.verify(row, secret).await else {
            return Ok(());
        };
        let info = info.unwrap_or_else(|failure| {
            let mut info = Info::new();
            info.insert("error".into(), failure.to_string().into());
            info.insert("verified_at".into(), self.0.now().into());
            info
        });
        Ok(self.0.set_info(&row.id, &info).await?)
    }

    /// The login of a site for the download of an address by its owner: that of
    /// the account with this id, whatever its site, or of the first one that is
    /// for the site. `None` when there is none, or when it is switched off or
    /// somebody else's. The password of a file hoster and the cookies of a
    /// browser are nobody's login: they would go to any server a link names.
    pub async fn site_login(
        &self,
        owner: &str,
        chosen: Option<&str>,
        address: &str,
    ) -> Result<Option<Login>, Failure> {
        let (by, id) = (owner.to_owned(), chosen.map(str::to_owned));
        let host = Url::parse(address).map(|url| lower(&url.hostname()));
        let host = host.unwrap_or_default();
        let fits = move |row: &AccountRow| {
            row.kind == SITE
                && match &id {
                    Some(id) => row.id == *id,
                    None => is_under(&host, &site_host(&row.host)),
                }
        };
        let read = self.0.store.read(move |db| {
            let rows = db.accounts(Some(&by))?;
            let Some(row) = rows.into_iter().find(|row| row.enabled && fits(row)) else {
                return Ok(None);
            };
            let password = db.secret(&secret_key(&row.id))?.unwrap_or_default();
            let username = row.username;
            Ok(Some(Login { username, password }))
        });
        Ok(read.await?)
    }
}
