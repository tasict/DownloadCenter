//! What comes out of a database, whatever is in it.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use rusqlite::Connection;

use super::vectors::Random;
use super::world::{BEGAN, hash};
use crate::database::{Database, Login, OfficialTask, read};

const NOW: i64 = 1_800_000_000;
const TABLES: &str = "
    CREATE TABLE UserInfo (uid INTEGER PRIMARY KEY, username TEXT);
    CREATE TABLE UserTask (task_hash TEXT, uid, create_time, temp TEXT, move TEXT, caller TEXT);
    CREATE TABLE Task (hash TEXT, type, source TEXT, size, state, start_time, finish_time);
    CREATE TABLE TaskFile (hash TEXT, no, priority);
    CREATE TABLE UserAccount (uid, host TEXT, huser TEXT, hpass TEXT, enable);
    INSERT INTO UserInfo VALUES (1, 'alice'), (2, 'bob');";

struct File(PathBuf);

impl File {
    fn new(sql: &str) -> File {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!("dc-official-{}-{number}.db", std::process::id());
        let file = File(std::env::temp_dir().join(name));
        let _ = fs::remove_file(&file.0);
        let db = Connection::open(&file.0).unwrap();
        // Not a write to the disk for every row
        db.execute_batch(&format!("BEGIN; {sql} COMMIT;")).unwrap();
        file
    }

    fn read(&self) -> Database {
        read(&self.0, NOW).unwrap()
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn of(sql: &str) -> Database {
    File::new(&format!("{TABLES}{sql}")).read()
}

#[test]
fn tasks_with_their_owners() {
    let (upper, lower) = ("A".repeat(40), "a".repeat(40));
    let found = of(&format!(
        "INSERT INTO Task VALUES ('{upper}', 2, 'http://x.example/f', 12.9, 5, {BEGAN}, {NOW}),
             ('../../x', 0, 'odd.torrent', 1, 2, 0, 0), ('*', 1, NULL, NULL, NULL, NULL, NULL);
         INSERT INTO UserTask VALUES ('{upper}', 2, 7, 'Download', 'home/x', 'DS');"
    ));
    let nobodys = |kind, source: &str, size| OfficialTask {
        kind,
        source: source.into(),
        size,
        ..OfficialTask::default()
    };
    let bobs = OfficialTask {
        hash: lower,
        state: 5,
        started_at: BEGAN,
        finished_at: NOW,
        owner: "bob".into(),
        created_at: 7,
        temp: "Download".into(),
        move_to: "home/x".into(),
        caller: "DS".into(),
        ..nobodys(2, "http://x.example/f", 12)
    };
    // An id that is none is not used
    let odd = OfficialTask {
        state: 2,
        ..nobodys(0, "odd.torrent", 1)
    };
    assert_eq!(found.tasks, [bobs, odd, nobodys(1, "", 0)]);
    assert!(found.logins.is_empty());
}

/// As 1.5.1 had it: a task is left out when a number of it is none, and has no
/// number that makes no sense.
#[test]
fn numbers_of_any_kind() {
    let size = |sql: &str| {
        let sql = format!("INSERT INTO Task VALUES ('', 2, 'x', {sql}, 0, 0, 0);");
        of(&sql).tasks.first().map(|task| task.size)
    };
    for (sql, want) in [
        ("5", Some(5)),
        ("5.9", Some(5)),
        ("'5'", Some(5)),
        ("'5.9'", Some(5)),
        ("NULL", Some(0)),
        ("-5", Some(0)),
        ("9e999", Some(0)),
        ("1e300", Some(0)),
        ("17592186044416", Some(1 << 44)),
        ("17592186044417", Some(0)),
        ("'x'", None),
        ("''", None),
        ("x'35'", None),
    ] {
        assert_eq!(size(sql), want, "{sql}");
    }
    let times = of(&format!(
        "INSERT INTO Task VALUES ('', 2, 'x', 0, 0, -1, {NOW} + 1), ('', 2, 'x', 0, 0, 1, {NOW});"
    ));
    let times = times.tasks.iter().map(|t| (t.started_at, t.finished_at));
    assert_eq!(times.collect::<Vec<_>>(), [(0, 0), (1, NOW)]);
}

#[test]
fn texts_of_any_kind() {
    let found =
        of("INSERT INTO Task VALUES ('', 2, x'61ff62', 0, 0, 0, 0), ('', 2, 17, 0, 0, 0, 0);");
    let sources = found.tasks.iter().map(|task| &*task.source);
    assert_eq!(sources.collect::<Vec<_>>(), ["a\u{fffd}b", "17"]);
}

#[test]
fn the_files_that_are_wanted() {
    let mut sql = String::new();
    let files: [&[(i64, &str)]; 6] = [
        &[],
        &[(0, "1"), (1, "7")],
        // In no order, one twice, one of another kind
        &[(3, "1"), (1, "1"), (0, "0"), (1, "4"), (2, "'x'")],
        &[(0, "0"), (1, "NULL")],
        &[(0, "0")],
        &[(0, "1")],
    ];
    for (number, files) in files.iter().enumerate() {
        let kind = if number == 4 { 2 } else { 0 };
        let hash = hash(number as u8);
        sql += &format!("INSERT INTO Task VALUES ('{hash}', {kind}, 'x', 0, 0, 0, 0);");
        for (file, priority) in *files {
            sql += &format!("INSERT INTO TaskFile VALUES ('{hash}', {file}, {priority});");
        }
    }
    let select = of(&sql).tasks.into_iter().map(|task| task.select);
    assert_eq!(
        select.collect::<Vec<_>>(),
        [None, None, Some(vec![1, 3]), Some(vec![]), None, None]
    );
}

#[test]
fn logins_of_sites() {
    let found = of(
        "INSERT INTO UserAccount VALUES (1, 'Files.example', 'al', 'secret', 1),
             (2, 'x.example', '', '', 0), (9, 'y.example', NULL, NULL, NULL);",
    );
    let login = |owner: &str, host: &str, username: &str, has_password, enabled| Login {
        owner: owner.into(),
        host: host.into(),
        username: username.into(),
        has_password,
        enabled,
    };
    assert_eq!(
        found.logins,
        [
            login("alice", "Files.example", "al", true, true),
            login("bob", "x.example", "", false, false),
            login("", "y.example", "", false, true),
        ]
    );
}

/// Longer than what may be in memory, and not much shorter.
#[test]
fn a_value_without_end_costs_nobody_elses_task() {
    for long in ["zeroblob(3000000)", "zeroblob(17000000)"] {
        let found = of(&format!(
            "CREATE UNIQUE INDEX i ON UserTask (task_hash);
             INSERT INTO Task VALUES ('', 2, 'before', 0, 0, 0, 0), ('', 2, {long}, 0, 0, 0, 0),
                 ('', 2, 'between', 0, 0, 0, 0), ('', 2, printf('%*s', 70000, 'x'), 0, 0, 0, 0),
                 ('{0}', 2, 'folder', 0, 0, 0, 0), ('', 2, 'after', 0, 0, 0, 0);
             INSERT INTO UserTask VALUES ('{0}', 1, 0, {long}, '', '');",
            hash(1)
        ));
        let sources = found.tasks.iter().map(|task| &*task.source);
        assert_eq!(sources.collect::<Vec<_>>(), ["before", "between", "after"]);
    }
}

/// Without an index SQLite has to look at all of it to find the owners.
#[test]
fn a_value_that_has_to_be_in_memory_has_an_end() {
    let file = File::new(&format!(
        "{TABLES} INSERT INTO Task VALUES ('', 2, 'x', 0, 0, 0, 0);
         INSERT INTO UserTask VALUES ('a', 1, 0, zeroblob(17000000), '', '');"
    ));
    let error = read(&file.0, NOW).unwrap_err();
    assert!(error.to_string().contains("too big"), "{error}");
}

#[test]
fn many_rows_end_some_time() {
    // Each of these is there 300 times 300 times
    let same = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300)";
    let found = of(&format!(
        "INSERT INTO Task {same} SELECT 'a', 2, 'x', 0, 0, 0, 0 FROM n;
         INSERT INTO UserTask {same} SELECT 'a', 1, 0, '', '', '' FROM n;"
    ));
    assert_eq!(found.tasks.len(), 20_000);
}

/// A table can be a program, too.
#[test]
fn a_table_that_never_ends_is_no_table() {
    let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i FROM n) SELECT";
    let tables = TABLES.replace("CREATE TABLE UserTask", "CREATE TABLE Other");
    let file = File::new(&format!(
        "{tables} CREATE VIEW UserTask AS {endless} 'x' AS task_hash, 1 AS uid, 0 AS create_time,
             '' AS temp, '' AS move, '' AS caller FROM n;
         INSERT INTO Task VALUES ('', 2, 'x', 0, 0, 0, 0);"
    ));
    let start = Instant::now();
    assert!(read(&file.0, NOW).is_err());
    assert!(start.elapsed().as_secs() < 5);
}

#[test]
fn a_table_that_is_missing() {
    // Those that 1.5.1 did without
    let sql = TABLES
        .replace("TaskFile", "Other")
        .replace("UserAccount", "Another");
    let sql = format!("{sql} INSERT INTO Task VALUES ('', 0, 'x', 0, 0, 0, 0);");
    assert_eq!(File::new(&sql).read().tasks.len(), 1);
    let file = File::new(&TABLES.replace("UserInfo", "Other"));
    let error = read(&file.0, NOW).unwrap_err();
    assert!(error.to_string().contains("UserInfo"), "{error}");
}

#[test]
fn damaged_files_are_read_to_some_end() {
    let mut sql = TABLES.to_owned();
    for number in 0..200 {
        let hash = hash(number);
        sql += &format!(
            "INSERT INTO Task VALUES ('{hash}', 0, 'magnet:?xt=urn:btih:{hash}', 1, 2, {BEGAN}, 0);
             INSERT INTO UserTask VALUES ('{hash}', 1, {BEGAN}, 'Download', '', 'DS');
             INSERT INTO TaskFile VALUES ('{hash}', 0, 1), ('{hash}', 1, 0);
             INSERT INTO UserAccount VALUES (1, 'x{number}.example', 'a', 'b', 1);"
        );
    }
    let file = File::new(&sql);
    let good = fs::read(&file.0).unwrap();
    assert_eq!(file.read().tasks.len(), 200);
    let (mut random, mut whole, start) = (Random::new(1), 0, Instant::now());
    for _ in 0..600 {
        let mut bad = good.clone();
        for _ in 0..=random.below(20) {
            // Where the trees are described, as often as anywhere
            let page = random.below(bad.len() / 4096) * 4096;
            let within = [12, 200, 4096][random.below(3)];
            let at = page + random.below(within);
            bad[at] = random.below(256) as u8;
        }
        fs::write(&file.0, &bad).unwrap();
        whole += usize::from(read(&file.0, NOW).is_ok_and(|found| found.tasks.len() <= 20_000));
    }
    assert!(whole > 100, "{whole}");
    assert!(start.elapsed().as_secs() < 60);
}
