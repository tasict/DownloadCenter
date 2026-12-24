use rusqlite::params;

use crate::database::{Columns, Db, Result};
use crate::writer::{Batch, Op};

/// What is kept for an account that signed in. Who may use Download Center is
/// QTS's business, so `role` and `qts_admin` are what was so at that time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserRow {
    pub name: String,
    pub role: String,
    pub qts_admin: bool,
    pub created_at: i64,
    pub last_login_at: i64,
    /// JSON object.
    pub prefs: String,
}

fn user(c: &mut Columns<'_>) -> rusqlite::Result<UserRow> {
    Ok(UserRow {
        name: c.text()?,
        role: c.text()?,
        qts_admin: c.flag()?,
        created_at: c.int()?,
        last_login_at: c.int()?,
        prefs: c.text()?,
    })
}

impl Db<'_> {
    pub fn user(&self, name: &str) -> Result<Option<UserRow>> {
        self.row(
            "SELECT name, role, qts_admin, created_at, last_login_at, prefs FROM users WHERE name = ?1",
            [name],
            user,
        )
    }

    /// Everybody who ever signed in, by name.
    pub fn users(&self) -> Result<Vec<UserRow>> {
        self.rows(
            "SELECT name, role, qts_admin, created_at, last_login_at, prefs FROM users ORDER BY name",
            (),
            user,
        )
    }
}

impl Batch {
    /// Notes that an account signed in at `time`; the first time it gets its row.
    pub fn sign_in(
        &mut self,
        name: impl Into<String>,
        role: impl Into<String>,
        qts_admin: bool,
        time: i64,
    ) -> Op {
        let (name, role) = (name.into(), role.into());
        self.push(move |db| {
            db.change(
                "INSERT INTO users (name, role, qts_admin, created_at, last_login_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT(name) DO UPDATE SET role = excluded.role,
                 qts_admin = excluded.qts_admin, last_login_at = excluded.last_login_at",
                params![name, role, qts_admin, time],
            )
        })
    }

    /// Replaces the preferences of an account that has a row.
    pub fn set_prefs(&mut self, name: impl Into<String>, json: impl Into<String>) -> Op {
        let (name, json) = (name.into(), json.into());
        self.push(move |db| {
            db.change(
                "UPDATE users SET prefs = ?2 WHERE name = ?1",
                params![name, json],
            )
        })
    }
}
