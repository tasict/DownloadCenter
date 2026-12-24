use std::fmt;

use rusqlite::params;

use crate::database::{Columns, Db, Result};
use crate::writer::{Batch, Op};

/// A personal access token. The columns that say what it may do are JSON
/// arrays of strings.
#[derive(Clone, PartialEq, Eq)]
pub struct TokenRow {
    pub id: String,
    pub owner: String,
    pub name: String,
    /// Of the secret, which is not stored.
    pub secret_hash: String,
    pub scopes: String,
    /// `own` or `all`.
    pub tasks: String,
    pub folders: String,
    pub sources: String,
    pub ip_allow: String,
    /// 0: never.
    pub expires_at: i64,
    /// Requests a minute.
    pub rate_limit: i64,
    pub created_at: i64,
    pub last_used_at: i64,
    pub last_used_ip: String,
    pub use_count: i64,
}

impl fmt::Debug for TokenRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenRow")
            .field("id", &self.id)
            .field("owner", &self.owner)
            .finish()
    }
}

/// A request made with a token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditRow {
    pub time: i64,
    pub token_id: String,
    pub owner: String,
    pub ip: String,
    pub method: String,
    pub path: String,
    pub status: i64,
}

/// How often a token was used since it was last written down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenUse {
    pub token_id: String,
    pub time: i64,
    pub ip: String,
    pub count: i64,
}

fn token(c: &mut Columns<'_>) -> rusqlite::Result<TokenRow> {
    Ok(TokenRow {
        id: c.text()?,
        owner: c.text()?,
        name: c.text()?,
        secret_hash: c.text()?,
        scopes: c.text()?,
        tasks: c.text()?,
        folders: c.text()?,
        sources: c.text()?,
        ip_allow: c.text()?,
        expires_at: c.int()?,
        rate_limit: c.int()?,
        created_at: c.int()?,
        last_used_at: c.int()?,
        last_used_ip: c.text()?,
        use_count: c.int()?,
    })
}

impl Db<'_> {
    pub fn token(&self, id: &str) -> Result<Option<TokenRow>> {
        self.row(
            "SELECT id, owner, name, secret_hash, scopes, tasks, folders, sources, ip_allow,
             expires_at, rate_limit, created_at, last_used_at, last_used_ip, use_count
             FROM tokens WHERE id = ?1",
            [id],
            token,
        )
    }

    /// The tokens of an owner, or all, newest first.
    pub fn tokens(&self, owner: Option<&str>) -> Result<Vec<TokenRow>> {
        self.rows(
            "SELECT id, owner, name, secret_hash, scopes, tasks, folders, sources, ip_allow,
             expires_at, rate_limit, created_at, last_used_at, last_used_ip, use_count
             FROM tokens WHERE ?1 IS NULL OR owner = ?1 ORDER BY created_at DESC",
            [owner],
            token,
        )
    }

    /// The last requests made with the tokens of an owner, or with any, newest
    /// first.
    pub fn audit(&self, owner: Option<&str>, limit: usize) -> Result<Vec<AuditRow>> {
        self.rows(
            "SELECT time, token_id, owner, ip, method, path, status
             FROM audit WHERE ?1 IS NULL OR owner = ?1 ORDER BY id DESC LIMIT ?2",
            params![owner, limit as i64],
            |c| {
                Ok(AuditRow {
                    time: c.int()?,
                    token_id: c.text()?,
                    owner: c.text()?,
                    ip: c.text()?,
                    method: c.text()?,
                    path: c.text()?,
                    status: c.int()?,
                })
            },
        )
    }
}

impl Batch {
    /// Adds a token; it was never used.
    pub fn add_token(&mut self, row: TokenRow) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO tokens (id, owner, name, secret_hash, scopes, tasks, folders, sources,
                 ip_allow, expires_at, rate_limit, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    row.id,
                    row.owner,
                    row.name,
                    row.secret_hash,
                    row.scopes,
                    row.tasks,
                    row.folders,
                    row.sources,
                    row.ip_allow,
                    row.expires_at,
                    row.rate_limit,
                    row.created_at
                ],
            )
        })
    }

    /// Changes what a token of this owner may do, and its hash; not when it was
    /// made or used.
    pub fn update_token(&mut self, row: TokenRow) -> Op {
        self.push(move |db| {
            db.change(
                "UPDATE tokens SET name = ?3, secret_hash = ?4, scopes = ?5, tasks = ?6,
                 folders = ?7, sources = ?8, ip_allow = ?9, expires_at = ?10, rate_limit = ?11
                 WHERE id = ?1 AND owner = ?2",
                params![
                    row.id,
                    row.owner,
                    row.name,
                    row.secret_hash,
                    row.scopes,
                    row.tasks,
                    row.folders,
                    row.sources,
                    row.ip_allow,
                    row.expires_at,
                    row.rate_limit
                ],
            )
        })
    }

    pub fn delete_token(&mut self, id: impl Into<String>, owner: impl Into<String>) -> Op {
        let (id, owner) = (id.into(), owner.into());
        self.push(move |db| {
            db.change(
                "DELETE FROM tokens WHERE id = ?1 AND owner = ?2",
                params![id, owner],
            )
        })
    }

    pub fn token_used(&mut self, used: TokenUse) -> Op {
        self.push(move |db| {
            db.change(
                "UPDATE tokens SET last_used_at = ?2, last_used_ip = ?3, use_count = use_count + ?4
                 WHERE id = ?1",
                params![used.token_id, used.time, used.ip, used.count],
            )
        })
    }

    pub fn add_audit(&mut self, row: AuditRow) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO audit (time, token_id, owner, ip, method, path, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    row.time,
                    row.token_id,
                    row.owner,
                    row.ip,
                    row.method,
                    row.path,
                    row.status
                ],
            )
        })
    }

    /// Keeps the last `keep` requests of a token.
    pub fn trim_audit(&mut self, token_id: impl Into<String>, keep: usize) -> Op {
        let token_id = token_id.into();
        self.push(move |db| {
            db.change(
                "DELETE FROM audit WHERE token_id = ?1 AND id <=
                 (SELECT id FROM audit WHERE token_id = ?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
                params![token_id, keep as i64],
            )
        })
    }

    pub fn delete_audit_before(&mut self, time: i64) -> Op {
        self.push(move |db| db.change("DELETE FROM audit WHERE time < ?1", [time]))
    }
}
