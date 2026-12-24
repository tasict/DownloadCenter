//! How many there are of what people set up, for the usage statistics.

use rusqlite::params;

use crate::database::{Db, Result};

/// Numbers, and words of the daemon's own. No names, links or addresses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Census {
    pub users: i64,
    pub admins: i64,
    /// In the list, not in the history.
    pub tasks: i64,
    pub torrents: i64,
    pub tokens: i64,
    /// Used since then.
    pub tokens_day: i64,
    pub tokens_month: i64,
    pub token_owners: i64,
    /// Of each token, as JSON.
    pub scopes: Vec<String>,
    /// Of each service that has any.
    pub channels: Vec<(String, i64)>,
    /// Those that take commands.
    pub operating: i64,
    /// Of each kind that there is.
    pub accounts: Vec<(String, i64)>,
}

const DAY: i64 = 86_400;

impl Db<'_> {
    pub fn census(&self, now: i64) -> Result<Census> {
        let count = |sql| Ok::<_, crate::Error>(self.row(sql, (), |c| c.int())?.unwrap_or(0));
        let used = |days: i64| {
            let sql = "SELECT COUNT(*) FROM tokens WHERE last_used_at >= ?1";
            let count = self.row(sql, params![now - days * DAY], |c| c.int())?;
            Ok::<_, crate::Error>(count.unwrap_or(0))
        };
        let each = |sql| self.rows(sql, (), |c| Ok((c.text()?, c.int()?)));
        Ok(Census {
            users: count("SELECT COUNT(*) FROM users")?,
            admins: count("SELECT COUNT(*) FROM users WHERE role = 'admin'")?,
            tasks: count("SELECT COUNT(*) FROM tasks WHERE removed_at = 0")?,
            torrents: count("SELECT COUNT(*) FROM tasks WHERE removed_at = 0 AND kind = 'bt'")?,
            tokens: count("SELECT COUNT(*) FROM tokens")?,
            tokens_day: used(1)?,
            tokens_month: used(30)?,
            token_owners: count("SELECT COUNT(DISTINCT owner) FROM tokens")?,
            scopes: self.rows("SELECT scopes FROM tokens", (), |c| c.text())?,
            channels: each("SELECT service, COUNT(*) FROM channels GROUP BY service")?,
            operating: count("SELECT COUNT(*) FROM channels WHERE operate = 1")?,
            accounts: each("SELECT kind, COUNT(*) FROM accounts GROUP BY kind")?,
        })
    }
}
