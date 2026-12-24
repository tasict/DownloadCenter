//! What the database costs. Not a test: `cargo test --release -p dcd-store --
//! --ignored --nocapture figures`, on the machine the numbers are wanted for.

use std::time::{Duration, Instant};

use super::{Folder, some_task};
use crate::{AuditRow, Batch, FileRow, NewEvent, Store, TaskRow};

/// VmRSS and VmHWM in KiB, where there is a /proc.
fn memory() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let of = |name: &str| {
        let line = status.lines().find(|l| l.starts_with(name))?;
        line.split_whitespace().nth(1)?.parse().ok()
    };
    (of("VmRSS:").unwrap_or(0), of("VmHWM:").unwrap_or(0))
}

fn timed<T>(what: &str, times: u32, mut run: impl FnMut(u32) -> T) {
    let start = Instant::now();
    let mut worst = Duration::ZERO;
    for i in 0..times {
        let one = Instant::now();
        run(i);
        worst = worst.max(one.elapsed());
    }
    let (now, peak) = memory();
    println!(
        "{what}: {:.1} us each, at most {:.1} us; {now} KiB, peak {peak} KiB",
        start.elapsed().as_secs_f64() * 1e6 / f64::from(times),
        worst.as_secs_f64() * 1e6,
    );
}

#[test]
#[ignore = "prints figures"]
fn figures() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    println!("before: {} KiB", memory().0);
    let store = Store::open(&path).unwrap();
    timed("a read, first", 1, |_| {
        store.read(|db| db.meta("x")).wait().unwrap()
    });
    println!("open: {} KiB", memory().0);
    let row = |i: u32| TaskRow {
        done_bytes: i.into(),
        ..some_task(&format!("{:040x}", i % 1000))
    };
    timed("one task, one transaction", 1000, |i| {
        let mut batch = Batch::new();
        batch.put_task(row(i));
        store.write(batch).wait().unwrap()
    });
    timed("1000 tasks in one batch", 10, |i| {
        let mut batch = Batch::new();
        for j in 0..1000 {
            batch.put_task(row(i * 1000 + j));
        }
        store.write(batch).wait().unwrap()
    });
    timed("1000 tasks in batches of their own, all waiting", 10, |i| {
        let answers: Vec<_> = (0..1000)
            .map(|j| {
                let mut batch = Batch::new();
                batch.put_task(row(i * 1000 + j));
                store.write(batch)
            })
            .collect();
        answers
            .into_iter()
            .for_each(|answer| drop(answer.wait().unwrap()));
    });
    timed("10000 files of a torrent", 5, |_| {
        let file = |index| FileRow {
            index,
            path: format!("folder/file {index}.bin"),
            size: 1,
            done: 1,
            priority: 4,
        };
        let mut batch = Batch::new();
        batch.put_files("a", (0..10_000).map(file).collect());
        store.write(batch).wait().unwrap()
    });
    timed("an event", 1000, |i| {
        let mut batch = Batch::new();
        batch.add_event(NewEvent {
            kind: "task.added".into(),
            time: i.into(),
            data: "{}".into(),
            ..NewEvent::default()
        });
        store.write(batch).wait().unwrap()
    });
    timed("100 rows of the audit", 1000, |i| {
        let mut batch = Batch::new();
        for _ in 0..100 {
            batch.add_audit(AuditRow {
                time: i.into(),
                token_id: format!("tok_{}", i % 10),
                owner: "alice".into(),
                ip: "192.0.2.1".into(),
                method: "GET".into(),
                path: "/tasks".into(),
                status: 200,
            });
        }
        batch.trim_audit(format!("tok_{}", i % 10), 5000);
        store.write(batch).wait().unwrap()
    });
    timed("read one task", 5000, |i| {
        store
            .read(move |db| db.task(&format!("{:040x}", i % 1000)))
            .wait()
            .unwrap()
    });
    timed("read 1000 tasks", 20, |_| {
        store.read(|db| db.tasks()).wait().unwrap()
    });
    timed("read 200 rows of the audit", 200, |_| {
        store.read(|db| db.audit(None, 200)).wait().unwrap()
    });
    timed("a backup", 3, |_| {
        store.backup(&folder.file("copy.db")).wait().unwrap()
    });
    println!(
        "database: {} KiB",
        std::fs::metadata(&path).unwrap().len() / 1024
    );
    println!(
        "log file: {} KiB",
        std::fs::metadata(folder.file("dc.db-wal")).unwrap().len() / 1024
    );
    let start = Instant::now();
    store.close();
    println!("close: {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
    let start = Instant::now();
    let store = Store::open(&path).unwrap();
    println!("open again: {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
    drop(store);
    println!("closed: {} KiB", memory().0);
}
