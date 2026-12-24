use std::fmt;

use rusqlite::ErrorCode;

use crate::schema::SCHEMA_VERSION;

/// Why the database could not be opened, read or written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// A newer version wrote this database. Nothing in it was changed.
    NewerSchema { found: i64 },
    /// There is a row with this key already.
    Exists,
    /// The disk is full.
    Full,
    /// Anything else, in SQLite's own words.
    Database(String),
    /// A file or folder could not be made.
    File(String),
    /// The store was closed before it got to this.
    Closed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // The updater and the service script's log show it word for word
            Error::NewerSchema { found } => write!(
                f,
                "the database was written by a newer version of Download Center (schema {found}, \
                 this build reads up to {SCHEMA_VERSION}): install that version again or restore \
                 a backup from data/backups"
            ),
            Error::Exists => f.write_str("the row exists already"),
            Error::Full => f.write_str("database or disk is full"),
            Error::Database(text) | Error::File(text) => f.write_str(text),
            Error::Closed => f.write_str("the database is closed"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Error {
        match error.sqlite_error_code() {
            Some(ErrorCode::DiskFull) => Error::Full,
            Some(ErrorCode::ConstraintViolation) if is_duplicate(&error) => Error::Exists,
            _ => Error::Database(error.to_string()),
        }
    }
}

fn is_duplicate(error: &rusqlite::Error) -> bool {
    use rusqlite::ffi::{SQLITE_CONSTRAINT_PRIMARYKEY, SQLITE_CONSTRAINT_UNIQUE};
    matches!(
        error.sqlite_error().map(|e| e.extended_code.get()),
        Some(SQLITE_CONSTRAINT_PRIMARYKEY | SQLITE_CONSTRAINT_UNIQUE)
    )
}
