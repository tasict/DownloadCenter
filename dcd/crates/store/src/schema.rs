use std::fs::{DirBuilder, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use dcd_compat::json::string;
use dcd_compat::url::shorten_addresses;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::Value;

use crate::Error;
use crate::database::{Db, Result};

/// The layout of the tables that 1.5.1 has. Raised with any change it could
/// not read; a build refuses a database with a higher number, and every release
/// records it, so that the updater knows when going back needs a backup. The
/// program that makes a release reads the same file.
pub const SCHEMA_VERSION: i64 = number(include_str!("../schema_version").as_bytes());

/// A number and the end of its line.
const fn number(text: &[u8]) -> i64 {
    let [digits @ .., b'\n'] = text else {
        panic!("one line");
    };
    let (mut number, mut at) = (0, 0);
    while at < digits.len() {
        assert!(digits[at].is_ascii_digit(), "digits only");
        number = number * 10 + (digits[at] - b'0') as i64;
        at += 1;
    }
    assert!(number > 0, "a layout");
    number
}

/// The tables of 1.x, as 1.5.1 makes them.
const TABLES: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS secrets (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS users (
         name TEXT PRIMARY KEY,
         role TEXT NOT NULL DEFAULT 'user',
         qts_admin INTEGER NOT NULL DEFAULT 0,
         created_at INTEGER NOT NULL,
         last_login_at INTEGER NOT NULL DEFAULT 0,
         prefs TEXT NOT NULL DEFAULT '{}'
     )",
    "CREATE TABLE IF NOT EXISTS tasks (
         hash TEXT PRIMARY KEY,
         owner TEXT NOT NULL,
         kind TEXT NOT NULL,
         source TEXT NOT NULL,
         name TEXT NOT NULL DEFAULT '',
         engine TEXT NOT NULL DEFAULT '',
         engine_ref TEXT NOT NULL DEFAULT '',
         state TEXT NOT NULL,
         user_paused INTEGER NOT NULL DEFAULT 0,
         wake_time INTEGER NOT NULL DEFAULT 0,
         position INTEGER NOT NULL DEFAULT 0,
         temp_dir TEXT NOT NULL DEFAULT '',
         move_dir TEXT NOT NULL DEFAULT '',
         work_dir TEXT NOT NULL DEFAULT '',
         data_path TEXT NOT NULL DEFAULT '',
         size INTEGER NOT NULL DEFAULT 0,
         done_bytes INTEGER NOT NULL DEFAULT 0,
         down_total INTEGER NOT NULL DEFAULT 0,
         up_total INTEGER NOT NULL DEFAULT 0,
         up_base INTEGER NOT NULL DEFAULT 0,
         down_base INTEGER NOT NULL DEFAULT 0,
         files_total INTEGER NOT NULL DEFAULT 0,
         files_chosen INTEGER NOT NULL DEFAULT 0,
         is_folder INTEGER NOT NULL DEFAULT 0,
         error_code TEXT NOT NULL DEFAULT '',
         error_msg TEXT NOT NULL DEFAULT '',
         created_at INTEGER NOT NULL,
         started_at INTEGER NOT NULL DEFAULT 0,
         finished_at INTEGER NOT NULL DEFAULT 0,
         seeded_at INTEGER NOT NULL DEFAULT 0,
         active_secs INTEGER NOT NULL DEFAULT 0,
         auto_remove TEXT NOT NULL DEFAULT '',
         account TEXT NOT NULL DEFAULT '',
         options TEXT NOT NULL DEFAULT '{}',
         comment TEXT NOT NULL DEFAULT '',
         caller TEXT NOT NULL DEFAULT '',
         imported INTEGER NOT NULL DEFAULT 0,
         removed_at INTEGER NOT NULL DEFAULT 0
     )",
    "CREATE INDEX IF NOT EXISTS tasks_owner ON tasks (owner, removed_at)",
    "CREATE INDEX IF NOT EXISTS tasks_ref ON tasks (engine, engine_ref)",
    "CREATE TABLE IF NOT EXISTS task_files (
         hash TEXT NOT NULL,
         idx INTEGER NOT NULL,
         path TEXT NOT NULL,
         size INTEGER NOT NULL DEFAULT 0,
         done INTEGER NOT NULL DEFAULT 0,
         priority INTEGER NOT NULL DEFAULT 1,
         PRIMARY KEY (hash, idx)
     )",
    "CREATE TABLE IF NOT EXISTS task_sources (
         task_hash TEXT NOT NULL,
         source_hash TEXT NOT NULL,
         kind TEXT NOT NULL,
         source TEXT NOT NULL,
         name TEXT NOT NULL DEFAULT '',
         active INTEGER NOT NULL DEFAULT 0,
         added_at INTEGER NOT NULL,
         PRIMARY KEY (task_hash, source_hash)
     )",
    "CREATE TABLE IF NOT EXISTS task_log (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         hash TEXT NOT NULL,
         time INTEGER NOT NULL,
         msg TEXT NOT NULL
     )",
    "CREATE INDEX IF NOT EXISTS task_log_hash ON task_log (hash, id)",
    "CREATE TABLE IF NOT EXISTS accounts (
         id TEXT PRIMARY KEY,
         owner TEXT NOT NULL,
         kind TEXT NOT NULL,
         host TEXT NOT NULL DEFAULT '',
         username TEXT NOT NULL DEFAULT '',
         enabled INTEGER NOT NULL DEFAULT 1,
         info TEXT NOT NULL DEFAULT '{}',
         created_at INTEGER NOT NULL
     )",
    "CREATE TABLE IF NOT EXISTS tokens (
         id TEXT PRIMARY KEY,
         owner TEXT NOT NULL,
         name TEXT NOT NULL,
         secret_hash TEXT NOT NULL,
         scopes TEXT NOT NULL,
         tasks TEXT NOT NULL DEFAULT 'own',
         folders TEXT NOT NULL DEFAULT '[]',
         sources TEXT NOT NULL DEFAULT '[]',
         ip_allow TEXT NOT NULL DEFAULT '[]',
         expires_at INTEGER NOT NULL DEFAULT 0,
         rate_limit INTEGER NOT NULL DEFAULT 120,
         created_at INTEGER NOT NULL,
         last_used_at INTEGER NOT NULL DEFAULT 0,
         last_used_ip TEXT NOT NULL DEFAULT '',
         use_count INTEGER NOT NULL DEFAULT 0
     )",
    "CREATE TABLE IF NOT EXISTS audit (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         time INTEGER NOT NULL,
         token_id TEXT NOT NULL,
         owner TEXT NOT NULL,
         ip TEXT NOT NULL,
         method TEXT NOT NULL,
         path TEXT NOT NULL,
         status INTEGER NOT NULL
     )",
    "CREATE TABLE IF NOT EXISTS events (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         type TEXT NOT NULL,
         time INTEGER NOT NULL,
         owner TEXT NOT NULL DEFAULT '',
         task_hash TEXT NOT NULL DEFAULT '',
         data TEXT NOT NULL DEFAULT '{}'
     )",
    "CREATE INDEX IF NOT EXISTS events_time ON events (time)",
    "CREATE TABLE IF NOT EXISTS channels (
         id TEXT PRIMARY KEY,
         owner TEXT NOT NULL,
         service TEXT NOT NULL,
         name TEXT NOT NULL,
         config TEXT NOT NULL DEFAULT '{}',
         events TEXT NOT NULL DEFAULT '[]',
         operate INTEGER NOT NULL DEFAULT 0,
         scope TEXT NOT NULL DEFAULT 'own',
         quiet TEXT NOT NULL DEFAULT '',
         digest INTEGER NOT NULL DEFAULT 0,
         template TEXT NOT NULL DEFAULT '',
         enabled INTEGER NOT NULL DEFAULT 1,
         fail_count INTEGER NOT NULL DEFAULT 0,
         last_event_id INTEGER NOT NULL DEFAULT 0,
         state TEXT NOT NULL DEFAULT '{}',
         created_at INTEGER NOT NULL
     )",
    "CREATE TABLE IF NOT EXISTS deliveries (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         channel_id TEXT NOT NULL,
         event_id INTEGER NOT NULL,
         delivery TEXT NOT NULL,
         attempt INTEGER NOT NULL DEFAULT 0,
         next_at INTEGER NOT NULL DEFAULT 0,
         status TEXT NOT NULL DEFAULT 'pending',
         http_status INTEGER NOT NULL DEFAULT 0,
         duration_ms INTEGER NOT NULL DEFAULT 0,
         error TEXT NOT NULL DEFAULT '',
         time INTEGER NOT NULL
     )",
    "CREATE INDEX IF NOT EXISTS deliveries_channel ON deliveries (channel_id, id)",
    "CREATE INDEX IF NOT EXISTS deliveries_pending ON deliveries (status, next_at)",
    "CREATE TABLE IF NOT EXISTS chat_links (
         channel_id TEXT NOT NULL,
         chat_user TEXT NOT NULL,
         qts_user TEXT NOT NULL,
         scopes TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         PRIMARY KEY (channel_id, chat_user)
     )",
    "CREATE TABLE IF NOT EXISTS pair_codes (
         code TEXT PRIMARY KEY,
         channel_id TEXT NOT NULL,
         qts_user TEXT NOT NULL,
         scopes TEXT NOT NULL,
         expires_at INTEGER NOT NULL
     )",
    "CREATE TABLE IF NOT EXISTS adapters (
         id TEXT PRIMARY KEY,
         title TEXT NOT NULL,
         manifest TEXT NOT NULL,
         created_at INTEGER NOT NULL
     )",
    "CREATE TABLE IF NOT EXISTS notify_digest (channel_id TEXT NOT NULL, event_id INTEGER NOT NULL, PRIMARY KEY (channel_id, event_id))",
    "CREATE TABLE IF NOT EXISTS notify_digest_sent (delivery TEXT PRIMARY KEY, event_ids TEXT NOT NULL)",
];

/// What 2.x adds, in steps numbered by the meta key `schema_minor`. A step is
/// never changed once released, and 1.5.1 has to be able to ignore it: new
/// tables and indexes only, with things that can be found out again or done
/// without.
const ADDITIONS: &[(i64, &[&str])] = &[(
    1,
    &[
        // More about a task. The row with the empty key is the fingerprint of
        // the task's own row, see `forget_outdated`
        "CREATE TABLE IF NOT EXISTS task_extra (
            hash TEXT NOT NULL,
            key TEXT NOT NULL,
            value TEXT NOT NULL,
            PRIMARY KEY (hash, key)
         )",
        // What an engine still has to be told
        "CREATE TABLE IF NOT EXISTS engine_ops (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            engine TEXT NOT NULL,
            ref TEXT NOT NULL,
            op TEXT NOT NULL,
            tries INTEGER NOT NULL DEFAULT 0,
            next_at INTEGER NOT NULL DEFAULT 0
         )",
        "CREATE INDEX IF NOT EXISTS audit_time ON audit (time)",
        "CREATE INDEX IF NOT EXISTS audit_token ON audit (token_id, id)",
    ],
)];

/// Where the file is, and how to connect to it.
#[derive(Clone, Debug)]
pub(crate) struct Location(PathBuf);

impl Location {
    pub(crate) fn new(path: &Path) -> Location {
        Location(path.to_owned())
    }

    /// The one connection that writes.
    fn writer(&self) -> Result<Connection> {
        let connection = self.connect(OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        // The pages a transaction changes stay in memory until it ends. 1 MiB
        // holds the rows of some hundred tasks; a larger import goes through
        // the log file earlier
        connection.pragma_update(None, "cache_size", -1024)?;
        // After a large import the log file is cut back to what it usually has
        // (SQLite starts over in it after 1000 pages, 4 MiB)
        connection.pragma_update(None, "journal_size_limit", 4 << 20)?;
        Ok(connection)
    }

    /// A connection that cannot write.
    pub(crate) fn reader(&self) -> Result<Connection> {
        let connection = self.connect(OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        // The kernel keeps the file in its own cache as well, so little is
        // enough here: 128 pages are the inner nodes of every index and the
        // rows of one answer
        connection.pragma_update(None, "cache_size", -512)?;
        Ok(connection)
    }

    /// Together the three connections of a store take up to 2 MiB of pages and
    /// some 100 KiB each for themselves, on a NAS with 512 MB. (SQLite's own
    /// setting would be 2 MiB for each.)
    fn connect(&self, mode: OpenFlags) -> Result<Connection> {
        // Each connection belongs to one thread, so SQLite needs no locks
        let connection =
            Connection::open_with_flags(&self.0, mode | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        // Nobody else writes, except a tool somebody starts beside the daemon
        connection.busy_timeout(Duration::from_secs(10))?;
        // Reads through a mapping count as memory of the process, take address
        // space from 32-bit models, and end it when the disk has an error
        connection.pragma_update(None, "mmap_size", 0)?;
        Ok(connection)
    }

    /// Opens the database for writing and brings it up to date, or makes it.
    /// The second value: it was made now.
    pub(crate) fn open(&self) -> Result<(Connection, bool)> {
        if let Some(folder) = self.0.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder)
                .map_err(file_error)?;
        }
        // Made here, so that it is never readable by others, not even for a
        // moment. Its -wal and -shm get the same mode from SQLite
        let made = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.0);
        let created = match made {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(file_error(error)),
        };
        for suffix in ["", "-wal", "-shm"] {
            let mut path = self.0.clone().into_os_string();
            path.push(suffix);
            // Only the first is always there
            let _ = std::fs::set_permissions(path, Permissions::from_mode(0o600));
        }
        let connection = self.writer()?;
        {
            let db = Db::new(&connection);
            // Before anything is written: a database of a newer version stays
            // as it is
            let found = version(&db, "schema_version")?;
            if found > SCHEMA_VERSION {
                return Err(Error::NewerSchema { found });
            }
            connection.query_row("PRAGMA journal_mode = WAL", (), |_| Ok(()))?;
            db.change("BEGIN IMMEDIATE", ())?;
            update(&db)?;
            db.change("COMMIT", ())?;
        }
        Ok((connection, created))
    }

    /// Writes a consistent copy of the database to `to`, in place of what is
    /// there. Writing goes on meanwhile.
    pub(crate) fn copy(db: &Db<'_>, to: &Path) -> Result<()> {
        let Some(target) = to.to_str() else {
            return Err(Error::File("the path of the backup is not UTF-8".into()));
        };
        match std::fs::remove_file(to) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(file_error(error)),
            _ => {}
        }
        // SQLite fills an empty file
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(to)
            .map_err(file_error)?;
        let done = db.connection().execute("VACUUM INTO ?1", [target]);
        if let Err(error) = done {
            // Half a backup is none
            let _ = std::fs::remove_file(to);
            return Err(error.into());
        }
        Ok(())
    }
}

fn file_error(error: io::Error) -> Error {
    Error::File(error.to_string())
}

/// A version number in the table `meta`; 0 when there is none, or no table.
fn version(db: &Db<'_>, key: &str) -> Result<i64> {
    let tables = "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'meta'";
    if db.row(tables, (), |c| c.int())?.unwrap_or(0) == 0 {
        return Ok(0);
    }
    Ok(db.meta(key)?.and_then(|v| v.parse().ok()).unwrap_or(0))
}

/// Everything here only writes what is missing, so opening a database that is
/// up to date changes nothing.
fn update(db: &Db<'_>) -> Result<()> {
    let schema = |e: Error| match e {
        Error::Database(text) => Error::Database(format!("schema: {text}")),
        other => other,
    };
    for sql in TABLES {
        db.connection()
            .execute_batch(sql)
            .map_err(Error::from)
            .map_err(schema)?;
    }
    if version(db, "schema_version")? != SCHEMA_VERSION {
        set_version(db, "schema_version", SCHEMA_VERSION)?;
    }
    let done = version(db, "schema_minor")?;
    for (number, statements) in ADDITIONS.iter().filter(|(number, _)| *number > done) {
        for sql in *statements {
            db.connection()
                .execute_batch(sql)
                .map_err(Error::from)
                .map_err(schema)?;
        }
        set_version(db, "schema_minor", *number)?;
    }
    forget_outdated(db)?;
    forget_logins(db)
}

fn set_version(db: &Db<'_>, key: &str, number: i64) -> Result<()> {
    db.change(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, number.to_string()],
    )?;
    Ok(())
}

/// 1.5.1 does not know the tables of 2.x. When somebody went back to it and
/// returned, or put a backup in place, they can say things about tasks that are
/// no longer so: what belongs to a task row other than the one it was written
/// for goes, and so does the removal of a torrent that a task uses again.
fn forget_outdated(db: &Db<'_>) -> Result<()> {
    let noted = db.rows(
        "SELECT hash, value FROM task_extra WHERE key = ''",
        (),
        |c| Ok((c.text()?, c.text()?)),
    )?;
    let mut outdated = 0;
    for (hash, fingerprint) in noted {
        if db
            .task(&hash)?
            .is_none_or(|task| task.fingerprint() != fingerprint)
        {
            db.change("DELETE FROM task_extra WHERE hash = ?1", [&hash])?;
            outdated += 1;
        }
    }
    outdated += db.change(
        "DELETE FROM engine_ops WHERE op = 'remove' AND EXISTS (SELECT 1 FROM tasks
         WHERE tasks.engine = engine_ops.engine AND tasks.engine_ref = engine_ops.ref
         AND tasks.removed_at = 0)",
        (),
    )?;
    if outdated > 0 {
        dcd_logs::log!("database: dropped {outdated} notes about tasks that changed since");
    }
    Ok(())
}

/// A column with texts for the user.
struct Texts {
    /// The rows after a number that have an address of one of the two in them.
    read: &'static str,
    write: &'static str,
    is_json: bool,
    /// In a table that grows it is noted up to which row this was done.
    noted: Option<(&'static str, &'static str)>,
}

macro_rules! texts {
    ($table:literal, $column:literal, $is_json:literal, $noted:expr) => {
        Texts {
            read: concat!(
                "SELECT rowid, ",
                $column,
                " FROM ",
                $table,
                " WHERE rowid > ?1 AND (",
                $column,
                " LIKE '%://rapidgator.net/api/%' OR ",
                $column,
                " LIKE '%://api.alldebrid.com/%')"
            ),
            write: concat!(
                "UPDATE ",
                $table,
                " SET ",
                $column,
                " = ?2 WHERE rowid = ?1"
            ),
            is_json: $is_json,
            noted: $noted,
        }
    };
}

const TEXTS: [Texts; 4] = [
    texts!("tasks", "error_msg", false, None),
    texts!("accounts", "info", true, None),
    texts!(
        "events",
        "data",
        true,
        Some(("events_cleaned", "SELECT COALESCE(MAX(id), 0) FROM events"))
    ),
    texts!(
        "task_log",
        "msg",
        false,
        Some((
            "task_log_cleaned",
            "SELECT COALESCE(MAX(id), 0) FROM task_log"
        ))
    ),
];

/// Up to 1.5, when a file hoster could not be reached, the whole address was
/// kept with the error, and in those of two of them was a password or a key.
/// Only the host stays. Somebody can go back to 1.5 and return, so this looks at
/// what came since, too.
fn forget_logins(db: &Db<'_>) -> Result<()> {
    let mut changed = 0;
    for texts in TEXTS {
        let from = match texts.noted {
            Some((key, _)) => version(db, key)?,
            None => 0,
        };
        for (row, text) in db.rows(texts.read, [from], |c| Ok((c.int()?, c.text()?)))? {
            let clean = if texts.is_json {
                without_logins_in_json(&text)
            } else {
                without_logins(&text)
            };
            if clean != text {
                changed += db.change(texts.write, params![row, clean])?;
            }
        }
        if let Some((key, last)) = texts.noted {
            let last = db.row(last, (), |c| c.int())?.unwrap_or(0);
            if last > from {
                set_version(db, key, last)?;
            }
        }
    }
    if changed > 0 {
        dcd_logs::log!("database: took logins out of the addresses in {changed} old messages");
    }
    Ok(())
}

fn without_logins(text: &str) -> String {
    let has_login = |address: &str| {
        let places = ["://rapidgator.net/api/", "://api.alldebrid.com/"];
        places.iter().any(|place| address.contains(place)) && address.contains('?')
    };
    shorten_addresses(text, has_login)
}

/// The same for the texts in a JSON value. What is none stays as it is: nobody
/// can read it.
fn without_logins_in_json(json: &str) -> String {
    let Ok(mut value) = serde_json::from_str(json) else {
        return json.to_owned();
    };
    clean_texts(&mut value);
    string(&value).unwrap_or_else(|_| json.to_owned())
}

fn clean_texts(value: &mut Value) {
    match value {
        Value::String(text) => *text = without_logins(text),
        Value::Array(items) => items.iter_mut().for_each(clean_texts),
        Value::Object(members) => members.values_mut().for_each(clean_texts),
        _ => {}
    }
}
