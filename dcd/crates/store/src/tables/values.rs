//! `meta`, `settings` and `secrets`: one value for each key.

use rusqlite::params;

use crate::database::{Db, Result};
use crate::writer::{Batch, Op};

impl Db<'_> {
    /// A note of the daemon to itself.
    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.row("SELECT value FROM meta WHERE key = ?1", [key], |c| c.text())
    }

    /// A row of the settings, as JSON.
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.row("SELECT value FROM settings WHERE key = ?1", [key], |c| {
            c.text()
        })
    }

    /// A password, key or cookie. These never leave the daemon through the API.
    pub fn secret(&self, key: &str) -> Result<Option<String>> {
        self.row("SELECT value FROM secrets WHERE key = ?1", [key], |c| {
            c.text()
        })
    }
}

impl Batch {
    pub fn set_meta(&mut self, key: impl Into<String>, value: impl Into<String>) -> Op {
        let (key, value) = (key.into(), value.into());
        self.push(move |db| {
            db.change(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
        })
    }

    pub fn set_setting(&mut self, key: impl Into<String>, json: impl Into<String>) -> Op {
        let (key, json) = (key.into(), json.into());
        self.push(move |db| {
            db.change(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, json],
            )
        })
    }

    /// Stores a secret; an empty one is taken away.
    pub fn set_secret(&mut self, key: impl Into<String>, value: impl Into<String>) -> Op {
        let (key, value) = (key.into(), value.into());
        self.push(move |db| {
            if value.is_empty() {
                return db.change("DELETE FROM secrets WHERE key = ?1", [key]);
            }
            db.change(
                "INSERT INTO secrets (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
        })
    }

    /// Takes away every secret whose key starts with `prefix`.
    pub fn delete_secrets(&mut self, prefix: impl Into<String>) -> Op {
        let prefix = prefix.into();
        self.push(move |db| {
            db.change(
                "DELETE FROM secrets WHERE substr(key, 1, length(?1)) = ?1",
                [prefix],
            )
        })
    }
}
