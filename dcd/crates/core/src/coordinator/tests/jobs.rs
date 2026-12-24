//! The threads for work that takes long.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::coordinator::jobs::Jobs;

/// What was begun, and a way to end it.
struct Work {
    jobs: Jobs,
    began: Receiver<&'static str>,
    says: Sender<&'static str>,
}

impl Work {
    fn new(most: usize) -> Work {
        let (says, began) = channel();
        Work {
            jobs: Jobs::new("test", most, || {}),
            began,
            says,
        }
    }

    /// It ends when what is returned is dropped.
    fn start(&self, group: &str, name: &'static str) -> Sender<()> {
        let (end, ended) = channel();
        let says = self.says.clone();
        self.jobs.start_for(group, move || {
            says.send(name).unwrap();
            let _ = ended.recv();
        });
        end
    }

    fn next(&self) -> &'static str {
        let limit = Duration::from_secs(20);
        self.began.recv_timeout(limit).expect("nothing begins")
    }

    fn nothing(&self) {
        let more = self.began.recv_timeout(Duration::from_millis(100));
        assert!(more.is_err(), "{more:?}");
    }
}

#[test]
fn one_of_a_group_at_a_time() {
    let work = Work::new(2);
    let first = work.start("alice", "first");
    assert_eq!(work.next(), "first");
    let second = work.start("alice", "second");
    let third = work.start("alice", "third");
    work.nothing();
    // Somebody else's comes before those
    let hers = work.start("bob", "hers");
    assert_eq!(work.next(), "hers");
    let last = work.start("carol", "last");
    work.nothing();
    drop(first);
    assert_eq!(work.next(), "second");
    drop(hers);
    assert_eq!(work.next(), "last");
    drop(second);
    assert_eq!(work.next(), "third");
    drop((third, last));
}

/// The group is free again after one that panicked.
#[test]
fn a_panic_ends_only_that_one() {
    let work = Work::new(1);
    work.jobs.start_for("alice", || panic!("on purpose"));
    let _next = work.start("alice", "next");
    assert_eq!(work.next(), "next");
}

#[test]
fn every_thread_begins_as_it_is_told() {
    static BEGAN: Mutex<usize> = Mutex::new(0);
    let jobs = Jobs::new("test", 3, || *BEGAN.lock().unwrap() += 1);
    let done = Arc::new(());
    for _ in 0..20 {
        let done = done.clone();
        jobs.start(move || drop(done));
    }
    for _ in 0..2000 {
        if Arc::strong_count(&done) == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(Arc::strong_count(&done), 1);
    assert!((1..=3).contains(&*BEGAN.lock().unwrap()));
}
