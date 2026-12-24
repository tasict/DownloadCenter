//! What is in a database of the official package.
//!
//! Users had a hand in every value of it, and it may be damaged. So values can
//! be missing, of another type or endless, and reading ends some time, whatever
//! SQLite makes of the file.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use dcd_compat::number::truncate;
use dcd_compat::text::{lossy, lower};
use dcd_torrent::is_hash;
use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, ErrorCode, OpenFlags, Params, Row};

use crate::conf::whole;
use crate::official::Failure;

/// Rows that are read of one table.
const MOST_ROWS: i64 = 20_000;
/// The bytes of all texts in a row. One with more is left out.
const LONGEST_ROW: i64 = 64 << 10;
/// The bytes of a value that SQLite has to look at: so much memory it can take.
const LONGEST_VALUE: i32 = 16 << 20;
const LONGEST_READING: Duration = Duration::from_secs(60);
/// More than any volume holds.
const LARGEST_TASK: i64 = 16 << 40;

/// The state of a task that is complete.
const COMPLETE: i64 = 5;
/// The state of a torrent whose data is at its destination already.
const SEEDING: i64 = 100;

#[derive(Debug, Default)]
pub(crate) struct Database {
    pub tasks: Vec<OfficialTask>,
    pub logins: Vec<Login>,
}

/// A task with its owner.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OfficialTask {
    /// 40 digits in lower case, or empty: it names files and folders.
    pub hash: String,
    /// 0 for a torrent, 1 FTP, 2 HTTP, 3 to 5 for the links of other programs.
    pub kind: i64,
    pub source: String,
    pub size: i64,
    pub state: i64,
    pub started_at: i64,
    pub finished_at: i64,
    pub owner: String,
    pub created_at: i64,
    /// Folders, as the official package shows them.
    pub temp: String,
    pub move_to: String,
    pub caller: String,
    /// The files of a torrent that are wanted, when some are not.
    pub select: Option<Vec<i64>>,
}

/// The login for a site. Nobody can read its password.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Login {
    pub owner: String,
    pub host: String,
    pub username: String,
    pub has_password: bool,
    pub enabled: bool,
}

impl OfficialTask {
    pub fn is_complete(&self) -> bool {
        self.state == COMPLETE
    }

    pub fn is_seeding(&self) -> bool {
        self.state == SEEDING
    }
}

const TASKS: &str = "
    SELECT T.hash, T.type, T.source, T.size, T.state, T.start_time, T.finish_time,
        I.username, U.create_time, U.temp, U.move, U.caller
    FROM Task T LEFT JOIN UserTask U ON U.task_hash = T.hash LEFT JOIN UserInfo I ON I.uid = U.uid
    WHERE octet_length(T.hash) + COALESCE(octet_length(T.source), 0)
        + COALESCE(octet_length(I.username), 0) + COALESCE(octet_length(U.temp), 0)
        + COALESCE(octet_length(U.move), 0) + COALESCE(octet_length(U.caller), 0) <= ?1
    LIMIT ?2";

const FILES: &str = "SELECT hash, no, priority FROM TaskFile";

const LOGINS: &str = "
    SELECT I.username, A.host, A.huser, COALESCE(octet_length(A.hpass), 0), A.enable
    FROM UserAccount A LEFT JOIN UserInfo I ON I.uid = A.uid
    WHERE COALESCE(octet_length(I.username), 0) + COALESCE(octet_length(A.host), 0)
        + COALESCE(octet_length(A.huser), 0) <= ?1
    LIMIT ?2";

/// Reads a copy of the database that nobody else has open. `now` is the latest
/// time that can be in it.
pub(crate) fn read(file: &Path, now: i64) -> Result<Database, Failure> {
    let connection = open(file)?;
    let limits = (LONGEST_ROW, MOST_ROWS);
    let mut tasks = Vec::new();
    rows(&connection, TASKS, limits, |row| {
        tasks.extend(task(row, now)?);
        Ok(())
    })?;
    // 1.5.1 did without these when they cannot be read
    let mut choices = Choices::of(&tasks);
    until_time_is_up(rows(&connection, FILES, (), |row| choices.see(row)))?;
    for task in &mut tasks {
        task.select = choices.of_task(task);
    }
    let mut logins = Vec::new();
    until_time_is_up(rows(&connection, LOGINS, limits, |row| {
        logins.push(login(row)?);
        Ok(())
    }))?;
    Ok(Database { tasks, logins })
}

fn open(file: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut connection = Connection::open_with_flags(file, flags)?;
    // The official package has only tables. Anything else would be there to
    // make reading them do something else
    connection.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)?;
    connection.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    connection.set_limit(Limit::SQLITE_LIMIT_LENGTH, LONGEST_VALUE)?;
    let end = Instant::now() + LONGEST_READING;
    // A damaged tree can lead back to itself
    connection.progress_handler(10_000, Some(move || Instant::now() > end))?;
    Ok(connection)
}

/// Reads rows to the end, or to where the file is damaged. An error at the very
/// beginning is one.
fn rows(
    connection: &Connection,
    sql: &str,
    params: impl Params,
    mut read: impl FnMut(&Row<'_>) -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    let mut statement = connection.prepare(sql)?;
    let mut rows = statement.query(params)?;
    let mut is_first = true;
    loop {
        match rows.next() {
            Ok(Some(row)) => read(row)?,
            Ok(None) => return Ok(()),
            Err(error) if is_first || is_time_up(&error) => return Err(error),
            Err(_) => return Ok(()),
        }
        is_first = false;
    }
}

fn is_time_up(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(ErrorCode::OperationInterrupted)
}

/// Forgives every error but that one.
fn until_time_is_up(result: rusqlite::Result<()>) -> rusqlite::Result<()> {
    result.or_else(|error| {
        if is_time_up(&error) {
            Err(error)
        } else {
            Ok(())
        }
    })
}

/// `None` when a number in it is none.
fn task(row: &Row<'_>, now: i64) -> rusqlite::Result<Option<OfficialTask>> {
    let at = |column| row.get_ref(column);
    let number = |column, missing| at(column).map(|value| number(value, missing));
    let hash = lower(&text(at(0)?));
    let (Some(kind), Some(size), Some(state), Some(started), Some(finished), Some(created)) = (
        number(1, 6)?,
        number(3, 0)?,
        number(4, 0)?,
        number(5, 0)?,
        number(6, 0)?,
        number(8, 0)?,
    ) else {
        return Ok(None);
    };
    // No time is in the future, or before there was one
    let time = |time: i64| if (0..=now).contains(&time) { time } else { 0 };
    Ok(Some(OfficialTask {
        hash: if is_hash(&hash, 40) {
            hash
        } else {
            String::new()
        },
        kind,
        source: text(at(2)?),
        size: if (0..=LARGEST_TASK).contains(&size) {
            size
        } else {
            0
        },
        state,
        started_at: time(started),
        finished_at: time(finished),
        owner: text(at(7)?),
        created_at: time(created),
        temp: text(at(9)?),
        move_to: text(at(10)?),
        caller: text(at(11)?),
        select: None,
    }))
}

fn login(row: &Row<'_>) -> rusqlite::Result<Login> {
    Ok(Login {
        owner: text(row.get_ref(0)?),
        host: text(row.get_ref(1)?),
        username: text(row.get_ref(2)?),
        has_password: row.get::<_, i64>(3)? > 0,
        enabled: number(row.get_ref(4)?, 1) != Some(0),
    })
}

/// The files that are wanted of the torrents that are there.
struct Choices(HashMap<String, Choice>);

#[derive(Default)]
struct Choice {
    files: usize,
    wanted: Vec<i64>,
}

impl Choices {
    fn of(tasks: &[OfficialTask]) -> Choices {
        let torrents = tasks.iter().filter(|task| task.kind == 0);
        let empty = |task: &OfficialTask| (task.hash.clone(), Choice::default());
        Choices(torrents.map(empty).collect())
    }

    fn see(&mut self, row: &Row<'_>) -> rusqlite::Result<()> {
        let hash = text(row.get_ref(0)?);
        if let Some(choice) = self.0.get_mut(&hash) {
            choice.files += 1;
            if number(row.get_ref(2)?, 0).unwrap_or(0) > 0 {
                let file = number(row.get_ref(1)?, 0).unwrap_or(0);
                choice.wanted.push(file);
            }
        }
        Ok(())
    }

    fn of_task(&self, task: &OfficialTask) -> Option<Vec<i64>> {
        let choice = self.0.get(&task.hash)?;
        if choice.wanted.len() == choice.files {
            return None;
        }
        let mut wanted = choice.wanted.clone();
        wanted.sort_unstable();
        wanted.dedup();
        Some(wanted)
    }
}

fn text(value: ValueRef<'_>) -> String {
    match value {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => lossy(bytes).into_owned(),
        ValueRef::Integer(number) => number.to_string(),
        ValueRef::Real(_) | ValueRef::Null => String::new(),
    }
}

fn number(value: ValueRef<'_>, missing: i64) -> Option<i64> {
    match value {
        ValueRef::Null => Some(missing),
        ValueRef::Integer(number) => Some(number),
        ValueRef::Real(number) => Some(truncate(number)),
        ValueRef::Text(text) => std::str::from_utf8(text).ok().and_then(whole),
        ValueRef::Blob(_) => None,
    }
}
