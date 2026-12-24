use rusqlite::params;

use crate::database::{Columns, Db, Result};
use crate::writer::{Batch, Op};

/// Something that happened, for the event stream and the notifications. Both
/// read the table from where they are, so nobody misses one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRow {
    /// Rises with every event.
    pub id: i64,
    /// `task.completed` and the like.
    pub kind: String,
    pub time: i64,
    pub owner: String,
    /// JSON object with `task` and `data`.
    pub data: String,
}

/// An event before it has its number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewEvent {
    pub kind: String,
    pub time: i64,
    pub owner: String,
    /// The task it is about; empty when it is about none.
    pub task: String,
    /// JSON object with `task` and `data`.
    pub data: String,
}

fn event(c: &mut Columns<'_>) -> rusqlite::Result<EventRow> {
    Ok(EventRow {
        id: c.int()?,
        kind: c.text()?,
        time: c.int()?,
        owner: c.text()?,
        data: c.text()?,
    })
}

impl Db<'_> {
    pub fn event(&self, id: i64) -> Result<Option<EventRow>> {
        self.row(
            "SELECT id, type, time, owner, data FROM events WHERE id = ?1",
            [id],
            event,
        )
    }

    /// The events after the one with the number `id`, oldest first.
    pub fn events_after(&self, id: i64, limit: usize) -> Result<Vec<EventRow>> {
        self.rows(
            "SELECT id, type, time, owner, data FROM events WHERE id > ?1 ORDER BY id LIMIT ?2",
            params![id, limit as i64],
            event,
        )
    }

    /// The number of the newest event; 0 when there is none.
    pub fn last_event_id(&self) -> Result<i64> {
        Ok(self
            .row("SELECT COALESCE(MAX(id), 0) FROM events", (), |c| c.int())?
            .unwrap_or(0))
    }
}

impl Batch {
    /// Its number is the [`id`](crate::Applied::id) of the operation.
    pub fn add_event(&mut self, event: NewEvent) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO events (type, time, owner, task_hash, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![event.kind, event.time, event.owner, event.task, event.data],
            )
        })
    }

    /// Takes the number of an event for something that is none. It is the
    /// [`id`](crate::Applied::id) of the operation, and no event will have it.
    pub fn take_event_id(&mut self) -> Op {
        self.push(|db| {
            db.change("INSERT INTO events (type, time) VALUES ('', 0)", ())?;
            db.change("DELETE FROM events WHERE id = last_insert_rowid()", ())
        })
    }

    pub fn delete_events_before(&mut self, time: i64) -> Op {
        self.push(move |db| db.change("DELETE FROM events WHERE time < ?1", [time]))
    }
}
