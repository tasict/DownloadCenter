use std::fmt;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use rusqlite::Connection;

use crate::database::{Db, Result};
use crate::pending::{Pending, Promise, pending};
use crate::schema::Location;
use crate::writer::{self, Applied, Batch, Job};
use crate::{Error, Faults};

/// One long answer (the diagnostic export, a backup) leaves the other thread
/// for the pages somebody is looking at.
const READERS: usize = 2;

type Query = Box<dyn FnOnce(std::result::Result<&Db<'_>, Error>) + Send>;

/// The open database. Copies are the same one. It is closed, with everything
/// written that was given to it, when the last copy goes or by
/// [`close`](Store::close).
#[derive(Clone)]
pub struct Store(Arc<Inner>);

struct Inner {
    created: bool,
    writes: Sender<writer::Message>,
    reads: Sender<Option<Query>>,
    threads: Mutex<Threads>,
}

#[derive(Default)]
struct Threads {
    writer: Option<JoinHandle<()>>,
    readers: Vec<JoinHandle<()>>,
}

impl Store {
    /// Opens the database at `path`, makes it when there is none, and adds what
    /// this version needs.
    pub fn open(path: &Path) -> Result<Store> {
        Store::open_with(path, Faults::default())
    }

    /// The same, with a way to make writes fail.
    pub fn open_with(path: &Path, faults: Faults) -> Result<Store> {
        let location = Location::new(path);
        let (connection, created) = location.open()?;
        let mut threads = Threads::default();
        let (writes, jobs) = channel();
        threads.writer = Some(spawn("db-write", move || {
            writer::run(&connection, &jobs, &faults)
        })?);
        let (reads, queries) = channel();
        let queries = Arc::new(Mutex::new(queries));
        for _ in 0..READERS {
            let (location, queries) = (location.clone(), queries.clone());
            threads
                .readers
                .push(spawn("db-read", move || read_loop(&location, &queries))?);
        }
        Ok(Store(Arc::new(Inner {
            created,
            writes,
            reads,
            threads: Mutex::new(threads),
        })))
    }

    /// Whether the database was made just now: a new installation, not an
    /// upgrade or a restart.
    pub fn is_new(&self) -> bool {
        self.0.created
    }

    /// Hands a batch over to be written. It is written also when nobody waits
    /// for the answer.
    pub fn write(&self, batch: Batch) -> Pending<Applied> {
        let (promise, answer) = pending();
        // When the store is closed the promise comes back and is dropped, which
        // answers it
        let _ = self
            .0
            .writes
            .send(writer::Message::Write(Job::new(batch, promise)));
        answer
    }

    /// Runs `query` on a connection that can only read.
    pub fn read<T, F>(&self, query: F) -> Pending<T>
    where
        T: Send + 'static,
        F: FnOnce(&Db<'_>) -> Result<T> + Send + 'static,
    {
        let (promise, answer) = pending();
        let query = move |db: Result<&Db<'_>>| run_query(db, query, promise);
        let _ = self.0.reads.send(Some(Box::new(query)));
        answer
    }

    /// Writes a consistent copy of the database to `to`, readable by root only.
    /// Reading and writing go on meanwhile.
    pub fn backup(&self, to: &Path) -> Pending<()> {
        let to = to.to_owned();
        self.read(move |db| Location::copy(db, &to))
    }

    /// Writes what was given to the store before, and closes the file. What
    /// comes later is answered with [`Error::Closed`]. Blocks.
    pub fn close(&self) {
        self.0.close();
    }
}

fn run_query<T>(
    db: Result<&Db<'_>>,
    query: impl FnOnce(&Db<'_>) -> Result<T>,
    promise: Promise<T>,
) {
    if !promise.is_unwanted() {
        promise.keep(db.and_then(query));
    }
}

impl Inner {
    fn close(&self) {
        let threads =
            std::mem::take(&mut *self.threads.lock().unwrap_or_else(PoisonError::into_inner));
        // The readers first: the last connection to close folds the log file
        // into the database, and theirs cannot write
        for _ in &threads.readers {
            let _ = self.reads.send(None);
        }
        threads.readers.into_iter().for_each(join);
        let _ = self.writes.send(writer::Message::Close);
        threads.writer.into_iter().for_each(join);
    }
}

fn join(thread: JoinHandle<()>) {
    // A query may hold the last copy of the store
    if thread.thread().id() != thread::current().id() {
        let _ = thread.join();
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.close();
    }
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Store")
    }
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>> {
    thread::Builder::new()
        .name(name.into())
        .spawn(run)
        .map_err(|e| Error::Database(format!("cannot start a thread: {e}")))
}

fn read_loop(location: &Location, queries: &Mutex<Receiver<Option<Query>>>) {
    let next = || {
        queries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv()
            .ok()
            .flatten()
    };
    // Connected at the first question. A connection that cannot be made is
    // tried again at the next one
    while let Some(first) = next() {
        match location.reader() {
            Ok(connection) => return answer(&connection, first, next),
            Err(error) => first(Err(error)),
        }
    }
}

fn answer(connection: &Connection, first: Query, next: impl Fn() -> Option<Query>) {
    let mut db = Db::new(connection);
    let mut query = Some(first);
    while let Some(run) = query {
        // A panic in a query ends the query: its promise answers when dropped.
        // The statements could be left in the middle of something
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(Ok(&db))));
        if ended.is_err() {
            db = Db::new(connection);
        }
        query = next();
    }
}
