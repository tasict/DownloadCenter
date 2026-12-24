use rusqlite::types::Assign;
use rusqlite::{ToSql, params, params_from_iter};

use crate::Error;
use crate::database::{Columns, Db, Result};
use crate::writer::{Batch, Op};

/// A task, as it is stored. Unknown to 1.5.1 and therefore elsewhere: what
/// [`Batch::set_extra`] keeps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskRow {
    pub hash: String,
    pub owner: String,
    pub kind: String,
    pub source: String,
    pub name: String,
    pub engine: String,
    pub engine_ref: String,
    pub state: String,
    pub user_paused: bool,
    pub wake_time: i64,
    pub position: i64,
    pub temp_dir: String,
    pub move_dir: String,
    pub work_dir: String,
    pub data_path: String,
    pub size: i64,
    pub done_bytes: i64,
    pub down_total: i64,
    pub up_total: i64,
    pub up_base: i64,
    pub down_base: i64,
    pub files_total: i64,
    pub files_chosen: i64,
    pub is_folder: bool,
    pub error_code: String,
    pub error_msg: String,
    pub created_at: i64,
    pub started_at: i64,
    pub finished_at: i64,
    pub seeded_at: i64,
    pub active_secs: i64,
    pub auto_remove: String,
    pub account: String,
    /// JSON object.
    pub options: String,
    pub comment: String,
    pub caller: String,
    pub imported: bool,
    /// 0 while the task is in the list; then it is in the history.
    pub removed_at: i64,
}

/// A file of a task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileRow {
    pub index: i64,
    pub path: String,
    pub size: i64,
    pub done: i64,
    pub priority: i64,
}

/// A line of a task's log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRow {
    pub time: i64,
    pub msg: String,
}

/// Another torrent with the same content, merged into a task. One of them is
/// active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRow {
    pub task_hash: String,
    pub source_hash: String,
    pub kind: String,
    pub source: String,
    pub name: String,
    pub active: bool,
    pub added_at: i64,
}

/// Something an engine has to be told until it has done it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineOpRow {
    pub id: i64,
    pub op: NewEngineOp,
    pub tries: i64,
    /// Not again before this time.
    pub next_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEngineOp {
    pub engine: String,
    pub engine_ref: String,
    /// `remove`, or what else the engine's side knows. A `remove` is forgotten
    /// at the start when a task uses the torrent again.
    pub op: String,
}

/// What a column holds.
enum Value<'a> {
    Text(&'a str),
    Number(i64),
}

impl ToSql for Value<'_> {
    fn to_sql(&self, column: Assign<'_>) -> rusqlite::Result<()> {
        match self {
            Value::Text(text) => text.to_sql(column),
            Value::Number(number) => number.to_sql(column),
        }
    }
}

impl TaskRow {
    /// Every column, in the order of [`task`] and of the statements below.
    fn values(&self) -> [Value<'_>; 38] {
        use Value::{Number, Text};
        [
            Text(&self.hash),
            Text(&self.owner),
            Text(&self.kind),
            Text(&self.source),
            Text(&self.name),
            Text(&self.engine),
            Text(&self.engine_ref),
            Text(&self.state),
            Number(self.user_paused.into()),
            Number(self.wake_time),
            Number(self.position),
            Text(&self.temp_dir),
            Text(&self.move_dir),
            Text(&self.work_dir),
            Text(&self.data_path),
            Number(self.size),
            Number(self.done_bytes),
            Number(self.down_total),
            Number(self.up_total),
            Number(self.up_base),
            Number(self.down_base),
            Number(self.files_total),
            Number(self.files_chosen),
            Number(self.is_folder.into()),
            Text(&self.error_code),
            Text(&self.error_msg),
            Number(self.created_at),
            Number(self.started_at),
            Number(self.finished_at),
            Number(self.seeded_at),
            Number(self.active_secs),
            Text(&self.auto_remove),
            Text(&self.account),
            Text(&self.options),
            Text(&self.comment),
            Text(&self.caller),
            Number(self.imported.into()),
            Number(self.removed_at),
        ]
    }

    /// Tells this row from the one it was before: 64-bit FNV-1a of the columns,
    /// in hexadecimal. Whoever saves tasks compares it with that of the row
    /// written last, and [`Batch::set_extra`] stores it, so it stays the same
    /// from one version to the next.
    pub fn fingerprint(&self) -> String {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut add = |bytes: &[u8]| {
            // 0xff is in no text, so ("ab", "c") is not ("a", "bc")
            for byte in bytes.iter().chain(&[0xff]) {
                hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        for value in self.values() {
            match value {
                Value::Text(text) => add(text.as_bytes()),
                Value::Number(number) => add(&number.to_le_bytes()),
            }
        }
        format!("{hash:016x}")
    }
}

macro_rules! select_tasks {
    ($which:literal) => {
        concat!(
            "SELECT hash, owner, kind, source, name, engine, engine_ref, state, user_paused, \
             wake_time, position, temp_dir, move_dir, work_dir, data_path, size, done_bytes, \
             down_total, up_total, up_base, down_base, files_total, files_chosen, is_folder, \
             error_code, error_msg, created_at, started_at, finished_at, seeded_at, active_secs, \
             auto_remove, account, options, comment, caller, imported, removed_at FROM tasks ",
            $which
        )
    };
}

fn task(c: &mut Columns<'_>) -> rusqlite::Result<TaskRow> {
    Ok(TaskRow {
        hash: c.text()?,
        owner: c.text()?,
        kind: c.text()?,
        source: c.text()?,
        name: c.text()?,
        engine: c.text()?,
        engine_ref: c.text()?,
        state: c.text()?,
        user_paused: c.flag()?,
        wake_time: c.int()?,
        position: c.int()?,
        temp_dir: c.text()?,
        move_dir: c.text()?,
        work_dir: c.text()?,
        data_path: c.text()?,
        size: c.int()?,
        done_bytes: c.int()?,
        down_total: c.int()?,
        up_total: c.int()?,
        up_base: c.int()?,
        down_base: c.int()?,
        files_total: c.int()?,
        files_chosen: c.int()?,
        is_folder: c.flag()?,
        error_code: c.text()?,
        error_msg: c.text()?,
        created_at: c.int()?,
        started_at: c.int()?,
        finished_at: c.int()?,
        seeded_at: c.int()?,
        active_secs: c.int()?,
        auto_remove: c.text()?,
        account: c.text()?,
        options: c.text()?,
        comment: c.text()?,
        caller: c.text()?,
        imported: c.flag()?,
        removed_at: c.int()?,
    })
}

fn file(c: &mut Columns<'_>) -> rusqlite::Result<FileRow> {
    Ok(FileRow {
        index: c.int()?,
        path: c.text()?,
        size: c.int()?,
        done: c.int()?,
        priority: c.int()?,
    })
}

fn source(c: &mut Columns<'_>) -> rusqlite::Result<SourceRow> {
    Ok(SourceRow {
        task_hash: c.text()?,
        source_hash: c.text()?,
        kind: c.text()?,
        source: c.text()?,
        name: c.text()?,
        active: c.flag()?,
        added_at: c.int()?,
    })
}

impl Db<'_> {
    /// A task, also a removed one.
    pub fn task(&self, hash: &str) -> Result<Option<TaskRow>> {
        self.row(select_tasks!("WHERE hash = ?1"), [hash], task)
    }

    /// The tasks in the list, in no particular order.
    pub fn tasks(&self) -> Result<Vec<TaskRow>> {
        self.rows(select_tasks!("WHERE removed_at = 0"), (), task)
    }

    /// The history of an owner, or of everybody, newest first.
    pub fn removed_tasks(&self, owner: Option<&str>, limit: usize) -> Result<Vec<TaskRow>> {
        self.rows(
            select_tasks!(
                "WHERE removed_at > 0 AND (?1 IS NULL OR owner = ?1) \
                 ORDER BY removed_at DESC LIMIT ?2"
            ),
            params![owner, limit as i64],
            task,
        )
    }

    /// The files of a task, by index.
    pub fn files(&self, hash: &str) -> Result<Vec<FileRow>> {
        self.rows(
            "SELECT idx, path, size, done, priority FROM task_files WHERE hash = ?1 ORDER BY idx",
            [hash],
            file,
        )
    }

    /// The path of every file of every task, with the task's hash.
    pub fn all_files(&self) -> Result<Vec<(String, String)>> {
        self.rows("SELECT hash, path FROM task_files", (), |c| {
            Ok((c.text()?, c.text()?))
        })
    }

    /// The last lines of a task's log, newest first.
    pub fn task_log(&self, hash: &str, limit: usize) -> Result<Vec<LogRow>> {
        self.rows(
            "SELECT time, msg FROM task_log WHERE hash = ?1 ORDER BY id DESC LIMIT ?2",
            params![hash, limit as i64],
            |c| {
                Ok(LogRow {
                    time: c.int()?,
                    msg: c.text()?,
                })
            },
        )
    }

    /// The torrents merged into a task, its own first. None when it has only
    /// its own.
    pub fn sources(&self, task_hash: &str) -> Result<Vec<SourceRow>> {
        self.rows(
            "SELECT task_hash, source_hash, kind, source, name, active, added_at
             FROM task_sources WHERE task_hash = ?1 ORDER BY added_at",
            [task_hash],
            source,
        )
    }

    /// The torrents merged into any task.
    pub fn all_sources(&self) -> Result<Vec<SourceRow>> {
        self.rows(
            "SELECT task_hash, source_hash, kind, source, name, active, added_at
             FROM task_sources ORDER BY task_hash, added_at",
            (),
            source,
        )
    }

    /// What was noted about a task, see [`Batch::set_extra`].
    pub fn extra(&self, hash: &str, key: &str) -> Result<Option<String>> {
        self.row(
            "SELECT value FROM task_extra WHERE hash = ?1 AND key = ?2 AND key != ''",
            [hash, key],
            |c| c.text(),
        )
    }

    /// Everything noted about tasks: hash, key, value.
    pub fn all_extras(&self) -> Result<Vec<(String, String, String)>> {
        self.rows(
            "SELECT hash, key, value FROM task_extra WHERE key != ''",
            (),
            |c| Ok((c.text()?, c.text()?, c.text()?)),
        )
    }

    /// What the engines still have to be told, oldest first.
    pub fn engine_ops(&self) -> Result<Vec<EngineOpRow>> {
        self.rows(
            "SELECT id, engine, ref, op, tries, next_at FROM engine_ops ORDER BY id",
            (),
            |c| {
                Ok(EngineOpRow {
                    id: c.int()?,
                    op: NewEngineOp {
                        engine: c.text()?,
                        engine_ref: c.text()?,
                        op: c.text()?,
                    },
                    tries: c.int()?,
                    next_at: c.int()?,
                })
            },
        )
    }
}

impl Batch {
    /// Fails the batch with [`Error::Exists`] when there is a task with this
    /// id, in the list or in the history.
    pub fn expect_no_task(&mut self, hash: impl Into<String>) -> Op {
        let hash = hash.into();
        self.push(move |db| match db.task(&hash)? {
            Some(_) => Err(Error::Exists),
            None => Ok(0),
        })
    }

    /// Adds a task, or replaces every column of it.
    pub fn put_task(&mut self, row: TaskRow) -> Op {
        self.push(move |db| {
            let rows = db.change(
                "INSERT INTO tasks (hash, owner, kind, source, name, engine, engine_ref, state,
                 user_paused, wake_time, position, temp_dir, move_dir, work_dir, data_path, size,
                 done_bytes, down_total, up_total, up_base, down_base, files_total, files_chosen,
                 is_folder, error_code, error_msg, created_at, started_at, finished_at, seeded_at,
                 active_secs, auto_remove, account, options, comment, caller, imported, removed_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                 ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(hash) DO UPDATE SET owner = excluded.owner, kind = excluded.kind,
                 source = excluded.source, name = excluded.name, engine = excluded.engine,
                 engine_ref = excluded.engine_ref, state = excluded.state,
                 user_paused = excluded.user_paused, wake_time = excluded.wake_time,
                 position = excluded.position, temp_dir = excluded.temp_dir,
                 move_dir = excluded.move_dir, work_dir = excluded.work_dir,
                 data_path = excluded.data_path, size = excluded.size,
                 done_bytes = excluded.done_bytes, down_total = excluded.down_total,
                 up_total = excluded.up_total, up_base = excluded.up_base,
                 down_base = excluded.down_base, files_total = excluded.files_total,
                 files_chosen = excluded.files_chosen, is_folder = excluded.is_folder,
                 error_code = excluded.error_code, error_msg = excluded.error_msg,
                 created_at = excluded.created_at, started_at = excluded.started_at,
                 finished_at = excluded.finished_at, seeded_at = excluded.seeded_at,
                 active_secs = excluded.active_secs, auto_remove = excluded.auto_remove,
                 account = excluded.account, options = excluded.options,
                 comment = excluded.comment, caller = excluded.caller,
                 imported = excluded.imported, removed_at = excluded.removed_at",
                params_from_iter(row.values()),
            )?;
            db.change(
                "UPDATE task_extra SET value = ?2 WHERE hash = ?1 AND key = ''",
                params![row.hash, row.fingerprint()],
            )?;
            Ok(rows)
        })
    }

    /// Notes something about a task that 1.5.1 has no column for. It has to be
    /// something that can be found out again: it is gone when 1.5.1, or a
    /// backup, changes the task's row, and with the row itself. Without a row
    /// nothing is noted.
    pub fn set_extra(
        &mut self,
        hash: impl Into<String>,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Op {
        let (hash, key, value) = (hash.into(), key.into(), value.into());
        debug_assert!(!key.is_empty(), "the empty key is the fingerprint's");
        self.push(move |db| {
            let Some(task) = db.task(&hash)? else {
                return Ok(0);
            };
            let set = "INSERT INTO task_extra (hash, key, value) VALUES (?1, ?2, ?3)
                 ON CONFLICT(hash, key) DO UPDATE SET value = excluded.value";
            db.change(set, params![hash, "", task.fingerprint()])?;
            db.change(set, params![hash, key, value])
        })
    }

    pub fn delete_extra(&mut self, hash: impl Into<String>, key: impl Into<String>) -> Op {
        let (hash, key) = (hash.into(), key.into());
        self.push(move |db| {
            db.change(
                "DELETE FROM task_extra WHERE hash = ?1 AND key = ?2",
                params![hash, key],
            )
        })
    }

    /// Takes a removed task out of the history, because it is added again. A
    /// task in the list stays.
    pub fn delete_removed_task(&mut self, hash: impl Into<String>) -> Op {
        let hash = hash.into();
        self.push(move |db| {
            db.change(
                "DELETE FROM task_extra WHERE hash = ?1
                 AND hash IN (SELECT hash FROM tasks WHERE removed_at > 0)",
                [&hash],
            )?;
            db.change(
                "DELETE FROM tasks WHERE hash = ?1 AND removed_at > 0",
                [&hash],
            )
        })
    }

    /// Takes out of the history what was removed before `time`, with its files
    /// and log.
    pub fn delete_tasks_removed_before(&mut self, time: i64) -> Op {
        self.push(move |db| {
            db.change(
                "DELETE FROM task_files WHERE hash IN
                 (SELECT hash FROM tasks WHERE removed_at > 0 AND removed_at < ?1)",
                [time],
            )?;
            db.change(
                "DELETE FROM task_log WHERE hash IN
                 (SELECT hash FROM tasks WHERE removed_at > 0 AND removed_at < ?1)",
                [time],
            )?;
            db.change(
                "DELETE FROM task_extra WHERE hash IN
                 (SELECT hash FROM tasks WHERE removed_at > 0 AND removed_at < ?1)",
                [time],
            )?;
            db.change(
                "DELETE FROM tasks WHERE removed_at > 0 AND removed_at < ?1",
                [time],
            )
        })
    }

    /// Replaces the list of files of a task.
    pub fn put_files(&mut self, hash: impl Into<String>, files: Vec<FileRow>) -> Op {
        let hash = hash.into();
        self.push(move |db| {
            db.change("DELETE FROM task_files WHERE hash = ?1", [&hash])?;
            for file in &files {
                db.change(
                    "INSERT INTO task_files (hash, idx, path, size, done, priority)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        hash,
                        file.index,
                        file.path,
                        file.size,
                        file.done,
                        file.priority
                    ],
                )?;
            }
            Ok(files.len())
        })
    }

    pub fn set_file_priority(&mut self, hash: impl Into<String>, index: i64, priority: i64) -> Op {
        let hash = hash.into();
        self.push(move |db| {
            db.change(
                "UPDATE task_files SET priority = ?3 WHERE hash = ?1 AND idx = ?2",
                params![hash, index, priority],
            )
        })
    }

    /// Adds a line to a task's log. When it is the same as the last one and
    /// that is less than 10 minutes old, nothing: a task that keeps retrying
    /// would fill its log.
    pub fn add_log(&mut self, hash: impl Into<String>, time: i64, msg: impl Into<String>) -> Op {
        let (hash, msg) = (hash.into(), msg.into());
        self.push(move |db| {
            db.change(
                "INSERT INTO task_log (hash, time, msg) SELECT ?1, ?2, ?3 WHERE NOT EXISTS
                 (SELECT 1 FROM task_log WHERE id = (SELECT MAX(id) FROM task_log WHERE hash = ?1)
                 AND msg = ?3 AND ?2 - time < 600)",
                params![hash, time, msg],
            )
        })
    }

    /// Keeps the last `keep` lines of every task's log.
    pub fn trim_logs(&mut self, keep: usize) -> Op {
        self.push(move |db| {
            db.change(
                "DELETE FROM task_log WHERE id IN (SELECT id FROM (SELECT id, ROW_NUMBER() OVER
                 (PARTITION BY hash ORDER BY id DESC) AS n FROM task_log) WHERE n > ?1)",
                [keep as i64],
            )
        })
    }

    /// Adds a torrent to those of a task; one that is there stays as it is.
    pub fn add_source(&mut self, row: SourceRow) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT OR IGNORE INTO task_sources
                 (task_hash, source_hash, kind, source, name, active, added_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    row.task_hash,
                    row.source_hash,
                    row.kind,
                    row.source,
                    row.name,
                    row.active,
                    row.added_at
                ],
            )
        })
    }

    /// Makes one of a task's torrents the active one.
    pub fn activate_source(
        &mut self,
        task_hash: impl Into<String>,
        source_hash: impl Into<String>,
    ) -> Op {
        let (task, source) = (task_hash.into(), source_hash.into());
        self.push(move |db| {
            db.change(
                "UPDATE task_sources SET active = (source_hash = ?2) WHERE task_hash = ?1",
                params![task, source],
            )
        })
    }

    pub fn delete_sources(&mut self, task_hash: impl Into<String>) -> Op {
        let task = task_hash.into();
        self.push(move |db| db.change("DELETE FROM task_sources WHERE task_hash = ?1", [task]))
    }

    /// Notes something an engine has to be told. Its number is the
    /// [`id`](crate::Applied::id) of the operation.
    pub fn add_engine_op(&mut self, op: NewEngineOp) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO engine_ops (engine, ref, op) VALUES (?1, ?2, ?3)",
                params![op.engine, op.engine_ref, op.op],
            )
        })
    }

    /// It failed: once more at `next_at`.
    pub fn retry_engine_op(&mut self, id: i64, next_at: i64) -> Op {
        self.push(move |db| {
            db.change(
                "UPDATE engine_ops SET tries = tries + 1, next_at = ?2 WHERE id = ?1",
                params![id, next_at],
            )
        })
    }

    pub fn delete_engine_op(&mut self, id: i64) -> Op {
        self.push(move |db| db.change("DELETE FROM engine_ops WHERE id = ?1", [id]))
    }

    /// Forgets everything an engine was to be told about a torrent, because it
    /// is added again.
    pub fn delete_engine_ops(
        &mut self,
        engine: impl Into<String>,
        engine_ref: impl Into<String>,
    ) -> Op {
        let (engine, engine_ref) = (engine.into(), engine_ref.into());
        self.push(move |db| {
            db.change(
                "DELETE FROM engine_ops WHERE engine = ?1 AND ref = ?2",
                params![engine, engine_ref],
            )
        })
    }
}
