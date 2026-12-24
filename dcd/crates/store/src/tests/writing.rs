use std::future::Future;
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::Duration;

use rusqlite::Connection;

use super::{Folder, meta, raw, set_meta, some_task};
use crate::{Batch, Error, Faults, Pending, Store};

/// Waits for a future as async code does.
fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut Context::from_waker(&waker)) {
            Poll::Ready(output) => return output,
            Poll::Pending => thread::park(),
        }
    }
}

/// How many transactions are in the log file: the frames that end one have the
/// size of the database in their header.
fn transactions(path: &Path) -> usize {
    let log = std::fs::read(path.with_extension("db-wal")).unwrap();
    let word = |at: usize| u32::from_be_bytes(log[at..at + 4].try_into().unwrap());
    let (page, salt) = (word(8) as usize, (word(16), word(20)));
    let mut count = 0;
    let mut at = 32;
    while at + 24 + page <= log.len() && (word(at + 8), word(at + 12)) == salt {
        count += usize::from(word(at + 4) != 0);
        at += 24 + page;
    }
    count
}

/// Keeps the writer waiting while a test fills its queue.
fn hold(path: &Path) -> Connection {
    let other = raw(path);
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    other
}

fn meta_batch(key: &str) -> Batch {
    let mut batch = Batch::new();
    batch.set_meta(key, "1");
    batch
}

#[test]
fn writes_that_wait_share_a_transaction() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    let store = Store::open(&path).unwrap();
    let before = transactions(&path);
    let other = hold(&path);
    let answers: Vec<Pending<_>> = (0..100)
        .map(|i| store.write(meta_batch(&format!("k{i}"))))
        .collect();
    other.execute_batch("ROLLBACK").unwrap();
    for answer in answers {
        block_on(answer).unwrap();
    }
    let used = transactions(&path) - before;
    // The first can have been on its way before the others came
    assert!(used <= 2, "{used} transactions for 100 writes");
    assert_eq!(meta(&store, "k99").as_deref(), Some("1"));
}

#[test]
fn a_batch_that_fails_does_not_harm_the_others() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    let store = Store::open(&path).unwrap();
    raw(&path)
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON meta WHEN new.key = 'bad'
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )
        .unwrap();
    let other = hold(&path);
    let first = store.write(meta_batch("first"));
    let mut mixed = meta_batch("half");
    mixed.set_meta("bad", "1");
    let mixed = store.write(mixed);
    let last = store.write(meta_batch("last"));
    other.execute_batch("ROLLBACK").unwrap();
    first.wait().unwrap();
    assert_eq!(mixed.wait(), Err(Error::Database("refused".into())));
    last.wait().unwrap();
    assert_eq!(meta(&store, "first").as_deref(), Some("1"));
    assert_eq!(meta(&store, "last").as_deref(), Some("1"));
    assert_eq!(meta(&store, "half"), None, "half a batch was stored");
}

/// Some errors make SQLite give up the whole transaction. Then nobody in it may
/// be told that his write is stored.
#[test]
fn everybody_learns_of_a_transaction_that_was_given_up() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    let store = Store::open(&path).unwrap();
    raw(&path)
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON meta WHEN new.key = 'bad'
             BEGIN SELECT RAISE(ROLLBACK, 'given up'); END",
        )
        .unwrap();
    let other = hold(&path);
    // Taken by the writer alone, so that the others are in one group
    let ahead = store.write(meta_batch("ahead"));
    thread::sleep(Duration::from_millis(50));
    let answers = ["first", "bad", "last"].map(|key| store.write(meta_batch(key)));
    other.execute_batch("ROLLBACK").unwrap();
    ahead.wait().unwrap();
    let [first, bad, last] = answers.map(Pending::wait);
    assert_eq!(bad, Err(Error::Database("given up".into())));
    assert_eq!(first, bad);
    last.unwrap();
    assert_eq!(meta(&store, "first"), None);
    assert_eq!(meta(&store, "last").as_deref(), Some("1"));
}

/// The commit itself fails, for a reason of SQLite's own: a reference that is
/// only checked then.
#[test]
fn a_commit_that_fails_fails_for_all() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    let store = Store::open(&path).unwrap();
    raw(&path)
        .execute_batch(
            "CREATE TABLE there (id INTEGER PRIMARY KEY);
             CREATE TABLE points (id INTEGER REFERENCES there (id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER refer AFTER INSERT ON meta WHEN new.key = 'bad'
             BEGIN INSERT INTO points VALUES (1); END",
        )
        .unwrap();
    let other = hold(&path);
    let ahead = store.write(meta_batch("ahead"));
    thread::sleep(Duration::from_millis(50));
    let answers = ["first", "bad", "last"].map(|key| store.write(meta_batch(key)));
    other.execute_batch("ROLLBACK").unwrap();
    ahead.wait().unwrap();
    for answer in answers {
        assert_eq!(
            answer.wait(),
            Err(Error::Database("FOREIGN KEY constraint failed".into()))
        );
    }
    assert_eq!(meta(&store, "first"), None);
    // The next one is not in its way
    set_meta(&store, "next", "1").unwrap();
    assert_eq!(meta(&store, "next").as_deref(), Some("1"));
}

/// The two kinds of failure other crates can ask for in their tests.
#[test]
fn faults_on_demand() {
    let folder = Folder::new();
    let faults = Faults::default();
    let store = Store::open_with(&folder.file("dc.db"), faults.clone()).unwrap();
    faults.fail_batches(1);
    assert_eq!(set_meta(&store, "a", "1"), Err(Error::Full));
    assert_eq!(meta(&store, "a"), None);
    set_meta(&store, "a", "1").unwrap();
    faults.fail_commits(2);
    assert_eq!(set_meta(&store, "a", "2"), Err(Error::Full));
    assert_eq!(set_meta(&store, "a", "3"), Err(Error::Full));
    assert_eq!(meta(&store, "a").as_deref(), Some("1"));
    set_meta(&store, "a", "4").unwrap();
    assert_eq!(meta(&store, "a").as_deref(), Some("4"));
}

/// Needs a small disk: DC_SMALL_DISK names a folder on one with about 1 MiB.
#[test]
fn a_full_disk_is_reported_and_passes() {
    let Some(folder) = std::env::var_os("DC_SMALL_DISK") else {
        eprintln!("left out: DC_SMALL_DISK is not set");
        return;
    };
    let path = Path::new(&folder).join("dc.db");
    let store = Store::open(&path).unwrap();
    set_meta(&store, "a", "1").unwrap();
    let filler = Path::new(&folder).join("filler");
    let error = std::fs::write(&filler, vec![1; 64 << 20]).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
    let mut failed = None;
    for _ in 0..1000 {
        if let Err(error) = set_meta(&store, "a", "2") {
            failed = Some(error);
            break;
        }
    }
    let failed = failed.expect("the disk is not full");
    assert!(
        failed == Error::Full || failed.to_string().contains("I/O"),
        "{failed}"
    );
    std::fs::remove_file(&filler).unwrap();
    set_meta(&store, "a", "3").unwrap();
    store.close();
    assert_eq!(
        meta(&Store::open(&path).unwrap(), "a").as_deref(),
        Some("3")
    );
}

#[test]
fn closing_writes_what_waits_and_answers_the_rest() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    let store = Store::open(&path).unwrap();
    let other = hold(&path);
    let answers: Vec<_> = (0..10)
        .map(|i| store.write(meta_batch(&format!("k{i}"))))
        .collect();
    let closing = thread::spawn({
        let store = store.clone();
        move || store.close()
    });
    other.execute_batch("ROLLBACK").unwrap();
    closing.join().unwrap();
    answers
        .into_iter()
        .for_each(|answer| drop(answer.wait().unwrap()));
    assert_eq!(set_meta(&store, "late", "1"), Err(Error::Closed));
    assert_eq!(store.read(|db| db.meta("k0")).wait(), Err(Error::Closed));
    let store = Store::open(&path).unwrap();
    assert_eq!(meta(&store, "k9").as_deref(), Some("1"));
    assert_eq!(meta(&store, "late"), None);

    // The same when the last copy goes
    drop(store.write(meta_batch("unwatched")));
    drop(store);
    assert_eq!(
        meta(&Store::open(&path).unwrap(), "unwatched").as_deref(),
        Some("1")
    );
}

#[test]
fn a_read_nobody_waits_for_is_left_out() {
    let folder = Folder::new();
    let store = Store::open(&folder.file("dc.db")).unwrap();
    // Both threads are busy
    let (go, busy) = (Arc::new(AtomicBool::new(false)), channel());
    let blocked: Vec<_> = (0..2)
        .map(|_| {
            let (go, started) = (go.clone(), busy.0.clone());
            store.read(move |_| {
                started.send(()).unwrap();
                while !go.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(1));
                }
                Ok(())
            })
        })
        .collect();
    busy.1.recv().unwrap();
    busy.1.recv().unwrap();
    let ran = Arc::new(AtomicBool::new(false));
    drop(store.read({
        let ran = ran.clone();
        move |_| {
            ran.store(true, Ordering::SeqCst);
            Ok(())
        }
    }));
    go.store(true, Ordering::SeqCst);
    blocked.into_iter().for_each(|b| b.wait().unwrap());
    store.close();
    assert!(!ran.load(Ordering::SeqCst));
}

#[test]
fn a_panic_ends_the_query_and_nothing_else() {
    let folder = Folder::new();
    let store = Store::open(&folder.file("dc.db")).unwrap();
    for _ in 0..4 {
        let answer = store.read(|db| -> Result<(), Error> {
            db.tasks()?;
            panic!("on purpose")
        });
        assert_eq!(answer.wait(), Err(Error::Closed));
    }
    assert!(store.read(|db| db.tasks()).wait().unwrap().is_empty());
}

#[test]
fn a_query_cannot_write() {
    let folder = Folder::new();
    let store = Store::open(&folder.file("dc.db")).unwrap();
    let tried = store.read(|db| db.change("DELETE FROM meta", ())).wait();
    assert_eq!(
        tried,
        Err(Error::Database(
            "attempt to write a readonly database".into()
        ))
    );
}

/// Reading goes on while something is written, and does not see half of it.
#[test]
fn readers_do_not_wait_for_a_writer() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    let store = Store::open(&path).unwrap();
    let mut batch = Batch::new();
    batch.put_task(some_task("a"));
    store.write(batch).wait().unwrap();
    let other = hold(&path);
    other.execute("DELETE FROM tasks", ()).unwrap();
    assert_eq!(
        store.read(|db| db.tasks()).wait().unwrap(),
        [some_task("a")]
    );
    other.execute_batch("COMMIT").unwrap();
    assert!(store.read(|db| db.tasks()).wait().unwrap().is_empty());
}

/// 1 is NORMAL and 2 is FULL. The group of a lasting batch waits for the disk as
/// a whole, and the next one does not any more.
#[test]
fn a_lasting_batch_waits_for_the_disk() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    let store = Store::open(&path).unwrap();
    let (seen, results) = channel::<i64>();
    let asks = |is_lasting: bool| {
        let seen = seen.clone();
        let mut batch = Batch::new();
        batch.push(move |db| {
            let ask = db
                .connection()
                .pragma_query_value(None, "synchronous", |row| row.get(0));
            seen.send(ask.unwrap()).unwrap();
            Ok(0)
        });
        if is_lasting { batch.lasting() } else { batch }
    };
    for (group, wanted) in [
        (&[false][..], 1),
        (&[true], 2),
        (&[false], 1),
        (&[false, true, false], 2),
        (&[false, false], 1),
    ] {
        let other = hold(&path);
        // What the writer takes first, it takes alone
        let first = store.write(meta_batch("first"));
        thread::sleep(Duration::from_millis(50));
        let written: Vec<_> = group
            .iter()
            .map(|lasts| store.write(asks(*lasts)))
            .collect();
        drop(other);
        first.wait().unwrap();
        for written in written {
            written.wait().unwrap();
            assert_eq!(results.recv().unwrap(), wanted, "{group:?}");
        }
    }
}
