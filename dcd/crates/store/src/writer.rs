use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::Receiver;

use rusqlite::Connection;

use crate::database::{Db, Result};
use crate::pending::Promise;
use crate::{Error, Faults};

/// How many operations go into one transaction. Batches that wait beyond that
/// come into the next one, so that a transaction stays small in memory and the
/// first in the queue does not wait for all behind it.
const GROUP: usize = 1000;

type Operation = Box<dyn FnOnce(&Db<'_>) -> Result<Outcome> + Send>;

/// Changes that belong together: all of them are stored, or none.
#[derive(Default)]
pub struct Batch {
    operations: Vec<Operation>,
    is_lasting: bool,
}

/// The place of an operation in its batch, to look up its result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Op(usize);

/// What became of the operations of a batch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied(Vec<Outcome>);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Outcome {
    rows: usize,
    id: i64,
}

impl Applied {
    /// How many rows the operation changed; 0 when there was none for it.
    pub fn rows(&self, op: Op) -> usize {
        self.0.get(op.0).map_or(0, |o| o.rows)
    }

    /// The number the database gave to the row the operation added.
    pub fn id(&self, op: Op) -> i64 {
        self.0.get(op.0).map_or(0, |o| o.id)
    }
}

impl Batch {
    pub fn new() -> Batch {
        Batch::default()
    }

    /// Once it is stored, a loss of power cannot undo it any more, nor anything
    /// that was stored before. Other batches can be lost in the last seconds
    /// before one. It has the disk write at once, so it is for what has to be
    /// known after something else was changed.
    pub fn lasting(mut self) -> Batch {
        self.is_lasting = true;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }

    pub fn len(&self) -> usize {
        self.operations.len()
    }

    pub(crate) fn push<F>(&mut self, operation: F) -> Op
    where
        F: FnOnce(&Db<'_>) -> Result<usize> + Send + 'static,
    {
        self.operations.push(Box::new(move |db| {
            let rows = operation(db)?;
            Ok(Outcome {
                rows,
                id: db.connection().last_insert_rowid(),
            })
        }));
        Op(self.operations.len() - 1)
    }
}

impl fmt::Debug for Batch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Batch({})", self.operations.len())
    }
}

pub(crate) enum Message {
    Write(Job),
    Close,
}

pub(crate) struct Job {
    batch: Batch,
    promise: Promise<Applied>,
}

impl Job {
    pub(crate) fn new(batch: Batch, promise: Promise<Applied>) -> Job {
        Job { batch, promise }
    }
}

pub(crate) fn run(connection: &Connection, messages: &Receiver<Message>, faults: &Faults) {
    let db = Db::new(connection);
    let mut open = true;
    while open {
        let mut group = Vec::new();
        let mut size = 0;
        // Waits for the first, then takes what has come meanwhile
        let mut message = messages.recv().unwrap_or(Message::Close);
        loop {
            match message {
                Message::Write(job) => {
                    size += job.batch.len();
                    group.push(job);
                }
                Message::Close => {
                    open = false;
                    break;
                }
            }
            if size >= GROUP {
                break;
            }
            match messages.try_recv() {
                Ok(next) => message = next,
                Err(_) => break,
            }
        }
        // A panic ends the group, not the thread: the promises answer when they
        // are dropped
        let written = catch_unwind(AssertUnwindSafe(|| write(&db, group, faults)));
        if written.is_err() && !connection.is_autocommit() {
            let _ = db.change("ROLLBACK", ());
        }
    }
}

/// Writes a group in one transaction, each batch behind a savepoint of its own.
fn write(db: &Db<'_>, group: Vec<Job>, faults: &Faults) {
    let mut written: Vec<(Promise<Applied>, Applied)> = Vec::with_capacity(group.len());
    let is_lasting = group.iter().any(|job| job.batch.is_lasting);
    let mut group = group.into_iter();
    while let Some(Job { batch, promise }) = group.next() {
        if let Err(error) = begin(db, is_lasting) {
            // The others would only wait as long for the same
            report(&error);
            promise.keep(Err(error.clone()));
            group.for_each(|job| job.promise.keep(Err(error.clone())));
            break;
        }
        match apply(db, batch, faults) {
            Ok(applied) => written.push((promise, applied)),
            Err(error) => {
                report(&error);
                // A full disk or a read error can end the transaction, with
                // what the batches before this one had done
                if db.connection().is_autocommit() {
                    fail(&mut written, &error);
                }
                promise.keep(Err(error));
            }
        }
    }
    if db.connection().is_autocommit() {
        return;
    }
    if written.is_empty() {
        let _ = db.change("ROLLBACK", ());
        return;
    }
    let committed = match faults.commit() {
        true => Err(Error::Full),
        false => db.change("COMMIT", ()).map(drop),
    };
    match committed {
        Ok(()) => {
            for (promise, applied) in written {
                promise.keep(Ok(applied));
            }
        }
        Err(error) => {
            report(&error);
            if !db.connection().is_autocommit() {
                let _ = db.change("ROLLBACK", ());
            }
            fail(&mut written, &error);
        }
    }
}

/// Starts the transaction of the group, again if SQLite gave it up.
fn begin(db: &Db<'_>, is_lasting: bool) -> Result<()> {
    if db.connection().is_autocommit() {
        // Whether the commit waits for the disk. It cannot be changed later
        let wait = if is_lasting { "FULL" } else { "NORMAL" };
        db.connection().pragma_update(None, "synchronous", wait)?;
        db.change("BEGIN IMMEDIATE", ())?;
    }
    Ok(())
}

fn apply(db: &Db<'_>, batch: Batch, faults: &Faults) -> Result<Applied> {
    db.change("SAVEPOINT batch", ())?;
    let run = || {
        if faults.batch() {
            return Err(Error::Full);
        }
        batch
            .operations
            .into_iter()
            .map(|operation| operation(db))
            .collect::<Result<Vec<_>>>()
    };
    let done = run();
    if done.is_err() && !db.connection().is_autocommit() {
        db.change("ROLLBACK TO batch", ())?;
    }
    if !db.connection().is_autocommit() {
        db.change("RELEASE batch", ())?;
    }
    done.map(Applied)
}

fn fail(written: &mut Vec<(Promise<Applied>, Applied)>, error: &Error) {
    for (promise, _) in written.drain(..) {
        promise.keep(Err(error.clone()));
    }
}

fn report(error: &Error) {
    dcd_logs::log!("database: a write failed: {error}");
}
