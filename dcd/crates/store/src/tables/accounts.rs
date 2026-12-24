use rusqlite::params;

use crate::database::{Columns, Db, Result};
use crate::writer::{Batch, Op};

/// The login for a site, or an account at a file hoster. The password is the
/// secret `account:<id>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountRow {
    pub id: String,
    pub owner: String,
    pub kind: String,
    pub host: String,
    pub username: String,
    pub enabled: bool,
    /// JSON object: what the hoster said about the account.
    pub info: String,
    pub created_at: i64,
}

fn account(c: &mut Columns<'_>) -> rusqlite::Result<AccountRow> {
    Ok(AccountRow {
        id: c.text()?,
        owner: c.text()?,
        kind: c.text()?,
        host: c.text()?,
        username: c.text()?,
        enabled: c.flag()?,
        info: c.text()?,
        created_at: c.int()?,
    })
}

impl Db<'_> {
    pub fn account(&self, id: &str) -> Result<Option<AccountRow>> {
        self.row(
            "SELECT id, owner, kind, host, username, enabled, info, created_at
             FROM accounts WHERE id = ?1",
            [id],
            account,
        )
    }

    /// The accounts of an owner, or all.
    pub fn accounts(&self, owner: Option<&str>) -> Result<Vec<AccountRow>> {
        self.rows(
            "SELECT id, owner, kind, host, username, enabled, info, created_at
             FROM accounts WHERE ?1 IS NULL OR owner = ?1 ORDER BY kind, host, username",
            [owner],
            account,
        )
    }
}

impl Batch {
    /// Adds an account, or changes all of it but its owner and age.
    pub fn put_account(&mut self, row: AccountRow) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO accounts (id, owner, kind, host, username, enabled, info, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, host = excluded.host,
                 username = excluded.username, enabled = excluded.enabled, info = excluded.info",
                params![
                    row.id,
                    row.owner,
                    row.kind,
                    row.host,
                    row.username,
                    row.enabled,
                    row.info,
                    row.created_at
                ],
            )
        })
    }

    pub fn set_account_info(&mut self, id: impl Into<String>, json: impl Into<String>) -> Op {
        let (id, json) = (id.into(), json.into());
        self.push(move |db| {
            db.change(
                "UPDATE accounts SET info = ?2 WHERE id = ?1",
                params![id, json],
            )
        })
    }

    /// Takes away an account and its secret.
    pub fn delete_account(&mut self, id: impl Into<String>) -> Op {
        let id = id.into();
        self.push(move |db| {
            db.change("DELETE FROM secrets WHERE key = 'account:' || ?1", [&id])?;
            db.change("DELETE FROM accounts WHERE id = ?1", [&id])
        })
    }
}
