use std::cell::RefCell;
use std::collections::HashMap;

use dcd_compat::text::lossy;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Params, Row, Statement};

use crate::Error;

pub(crate) type Result<T> = std::result::Result<T, Error>;

/// A connection with its prepared statements. What can be read of the database
/// are its methods; [`Store::read`](crate::Store::read) lends one out.
pub struct Db<'c> {
    connection: &'c Connection,
    // Statements stay for good: their number is that of the texts in this crate
    statements: RefCell<HashMap<&'static str, Statement<'c>>>,
}

impl<'c> Db<'c> {
    pub(crate) fn new(connection: &'c Connection) -> Db<'c> {
        Db {
            connection,
            statements: RefCell::default(),
        }
    }

    pub(crate) fn connection(&self) -> &'c Connection {
        self.connection
    }

    fn with<T>(
        &self,
        sql: &'static str,
        run: impl FnOnce(&mut Statement<'c>) -> rusqlite::Result<T>,
    ) -> Result<T> {
        let mut statements = self.statements.borrow_mut();
        if !statements.contains_key(sql) {
            statements.insert(sql, self.connection.prepare(sql)?);
        }
        let statement = statements.get_mut(sql).ok_or(Error::Closed)?;
        Ok(run(statement)?)
    }

    /// Runs a statement that changes something; how many rows it changed.
    pub(crate) fn change(&self, sql: &'static str, params: impl Params) -> Result<usize> {
        self.with(sql, |s| s.execute(params))
    }

    pub(crate) fn rows<T>(
        &self,
        sql: &'static str,
        params: impl Params,
        read: impl Fn(&mut Columns<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        self.with(sql, |s| {
            s.query_map(params, |row| read(&mut Columns { row, next: 0 }))?
                .collect()
        })
    }

    pub(crate) fn row<T>(
        &self,
        sql: &'static str,
        params: impl Params,
        read: impl Fn(&mut Columns<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        self.with(sql, |s| {
            let mut rows = s.query(params)?;
            rows.next()?
                .map(|row| read(&mut Columns { row, next: 0 }))
                .transpose()
        })
    }
}

/// The columns of a row, one after the other.
pub(crate) struct Columns<'r> {
    row: &'r Row<'r>,
    next: usize,
}

impl Columns<'_> {
    fn next(&mut self) -> usize {
        self.next += 1;
        self.next - 1
    }

    pub(crate) fn int(&mut self) -> rusqlite::Result<i64> {
        let at = self.next();
        self.row.get(at)
    }

    pub(crate) fn flag(&mut self) -> rusqlite::Result<bool> {
        Ok(self.int()? != 0)
    }

    /// Text. 1.x wrote names of files as it found them, so there can be bytes
    /// that are not UTF-8.
    pub(crate) fn text(&mut self) -> rusqlite::Result<String> {
        let at = self.next();
        match self.row.get_ref(at)? {
            ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Ok(lossy(bytes).into_owned()),
            _ => self.row.get(at),
        }
    }
}
