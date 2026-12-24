use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::{Folder, OLD, dump, meta, old_database, raw, set_meta, some_task};
use crate::{Batch, Error, NewEngineOp, Store};

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

/// A build must not open a database written by a newer version, and the backup
/// made before an update must open again. (1.x: TestNewerSchemaRefusedAndBackup)
#[test]
fn a_newer_database_is_refused_and_a_backup_opens() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    let store = Store::open(&path).unwrap();
    assert_eq!(meta(&store, "schema_version").as_deref(), Some("2"));
    set_meta(&store, "who", "before").unwrap();
    let backup = folder.file("backup.db");
    fs::write(&backup, "something older").unwrap();
    store.backup(&backup).wait().unwrap();
    assert_eq!(mode(&backup), 0o600);
    set_meta(&store, "who", "after").unwrap();
    store.close();

    let copy = Store::open(&backup).unwrap();
    assert_eq!(meta(&copy, "who").as_deref(), Some("before"));
    assert!(!copy.is_new());
    copy.close();

    let db = raw(&path);
    db.execute(
        "UPDATE meta SET value = '3' WHERE key = 'schema_version'",
        (),
    )
    .unwrap();
    // A newer version can have dropped or changed anything
    db.execute_batch("DROP TABLE task_log; DROP INDEX events_time")
        .unwrap();
    drop(db);
    let before = fs::read(&path).unwrap();
    let error = Store::open(&path).unwrap_err();
    assert_eq!(error, Error::NewerSchema { found: 3 });
    assert_eq!(
        error.to_string(),
        "the database was written by a newer version of Download Center (schema 3, this build \
         reads up to 2): install that version again or restore a backup from data/backups"
    );
    assert!(
        fs::read(&path).unwrap() == before,
        "a refused database was changed"
    );
}

#[test]
fn a_backup_that_fails_leaves_nothing() {
    let folder = Folder::new();
    let store = Store::open(&folder.file("dc.db")).unwrap();
    let nowhere = folder.file("no/such/folder/backup.db");
    assert!(matches!(store.backup(&nowhere).wait(), Err(Error::File(_))));
    assert_eq!(meta(&store, "schema_version").as_deref(), Some("2"));
}

#[test]
fn a_new_database_is_only_readable_by_its_owner() {
    let folder = Folder::new();
    let path = folder.file("data/dc.db");
    let store = Store::open(&path).unwrap();
    assert!(store.is_new());
    set_meta(&store, "a", "b").unwrap();
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    for name in ["dc.db", "dc.db-wal", "dc.db-shm"] {
        assert_eq!(mode(&path.with_file_name(name)), 0o600, "{name}");
    }
    store.close();
    assert!(
        !path.with_file_name("dc.db-wal").exists(),
        "the log file was not folded in"
    );

    // One that was opened up by somebody is closed again
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    let store = Store::open(&path).unwrap();
    assert!(!store.is_new());
    assert_eq!(mode(&path), 0o600);
}

/// Opening the data of every version since 0.9.1 changes no row, and what is
/// read of it can be written back without changing one.
#[test]
fn old_databases_open_unchanged() {
    for version in OLD {
        let folder = Folder::new();
        let path = old_database(&folder, version);
        let before = dump(&path);
        assert!(
            before
                .iter()
                .any(|(name, rows)| name == "tasks" && rows.len() > 10),
            "{version}"
        );

        let store = Store::open(&path).unwrap();
        assert!(!store.is_new());
        let rows = store
            .read(|db| {
                Ok((
                    db.tasks()?,
                    db.removed_tasks(None, 1000)?,
                    db.tokens(None)?,
                    db.accounts(None)?,
                    db.channels()?,
                    db.users()?,
                ))
            })
            .wait()
            .unwrap();
        let (tasks, history, tokens, accounts, channels, users) = rows;
        let count = |name: &str| before.iter().find(|(n, _)| n == name).unwrap().1.len();
        assert_eq!(tasks.len() + history.len(), count("tasks"), "{version}");
        assert_eq!(tokens.len(), count("tokens"), "{version}");
        assert_eq!(accounts.len(), count("accounts"), "{version}");
        assert_eq!(channels.len(), count("channels"), "{version}");
        assert_eq!(users.len(), count("users"), "{version}");

        let mut batch = Batch::new();
        for task in tasks.into_iter().chain(history) {
            let hash = task.hash.clone();
            batch.put_task(task);
            let files = store
                .read({
                    let hash = hash.clone();
                    move |db| db.files(&hash)
                })
                .wait()
                .unwrap();
            batch.put_files(hash, files);
        }
        for row in tokens {
            batch.update_token(row);
        }
        for row in accounts {
            batch.put_account(row);
        }
        for row in channels {
            batch.put_channel(row);
        }
        store.write(batch).wait().unwrap();
        store.close();

        let after = dump(&path);
        for (name, rows) in &before {
            let now = &after.iter().find(|(n, _)| n == name).unwrap().1;
            if name == "meta" {
                // Only what says how far the database was updated may differ
                let others = |rows: &[String]| -> Vec<String> {
                    let plain = |row: &str| row.split_once(" | ").unwrap().1.to_owned();
                    let mut rows: Vec<String> = rows.iter().map(|r| plain(r)).collect();
                    let is_ours =
                        |r: &String| r.starts_with("text schema_") || r.contains("_cleaned |");
                    rows.retain(|r| !is_ours(r));
                    rows
                };
                assert_eq!(others(rows), others(now), "{version}: meta");
                assert!(
                    now.iter()
                        .any(|r| r.contains("text schema_version | text 2"))
                );
                assert!(now.iter().any(|r| r.contains("text schema_minor | text 1")));
            } else if name == "task_files" {
                // Written anew, so with other row ids
                let plain = |rows: &[String]| -> Vec<String> {
                    let mut rows: Vec<_> = rows
                        .iter()
                        .map(|r| r.split_once(" | ").unwrap().1.to_owned())
                        .collect();
                    rows.sort();
                    rows
                };
                assert_eq!(plain(rows), plain(now), "{version}: {name}");
            } else {
                assert_eq!(rows, now, "{version}: {name}");
            }
        }
        let added: Vec<&str> = after
            .iter()
            .filter(|(name, _)| before.iter().all(|(n, _)| n != name))
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(added, ["engine_ops", "task_extra"], "{version}");

        // From then on, opening writes nothing at all
        let bytes = fs::read(&path).unwrap();
        Store::open(&path).unwrap().close();
        assert!(
            fs::read(&path).unwrap() == bytes,
            "{version}: opened again, and changed"
        );
    }
}

/// A new database has the tables of 1.5.1, column for column, in its order.
#[test]
fn a_new_database_is_like_that_of_1_5_1() {
    let columns = |path: &Path| -> Vec<String> {
        let db = raw(path);
        let mut all = db
            .prepare(
                "SELECT m.type || ' ' || m.name || ' ' || c.cid || ' ' || c.name || ' ' || c.type || ' '
                 || c.\"notnull\" || ' ' || COALESCE(c.dflt_value, '-') || ' ' || c.pk
                 FROM sqlite_master m JOIN pragma_table_info(m.name) c WHERE m.type = 'table'
                 UNION ALL SELECT 'index ' || m.tbl_name || ' ' || m.name || ' ' || i.seqno || ' '
                 || i.name FROM sqlite_master m JOIN pragma_index_info(m.name) i
                 WHERE m.type = 'index' ORDER BY 1",
            )
            .unwrap();
        let rows = all.query_map((), |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let folder = Folder::new();
    let old = old_database(&folder, "1.5.1");
    Store::open(&old).unwrap().close();
    let new = folder.file("new.db");
    Store::open(&new).unwrap().close();
    let (old, new) = (columns(&old), columns(&new));
    assert!(old.len() > 150);
    assert_eq!(old, new);
}

/// What 2.x notes about a task counts only for the row it was written for:
/// 1.5.1, which does not know of it, can have changed the row since.
#[test]
fn notes_about_a_task_go_when_1_5_1_changed_it() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    let store = Store::open(&path).unwrap();
    let mut batch = Batch::new();
    for hash in ["same", "changed", "gone"] {
        batch.put_task(some_task(hash));
        batch.set_extra(hash, "identity", "{}");
    }
    let nobody = batch.set_extra("unknown", "identity", "{}");
    // Written again by this version: the note stays valid
    batch.put_task(crate::TaskRow {
        state: "done".into(),
        ..some_task("same")
    });
    let done = store.write(batch).wait().unwrap();
    assert_eq!(done.rows(nobody), 0);
    store.close();

    let extras = |path: &Path| {
        let store = Store::open(path).unwrap();
        let mut all = store.read(|db| db.all_extras()).wait().unwrap();
        all.sort();
        store.close();
        all.into_iter().map(|(hash, ..)| hash).collect::<Vec<_>>()
    };
    assert_eq!(extras(&path), ["changed", "gone", "same"]);
    let db = raw(&path);
    db.execute("UPDATE tasks SET options = '{}' WHERE hash = 'changed'", ())
        .unwrap();
    db.execute("DELETE FROM tasks WHERE hash = 'gone'", ())
        .unwrap();
    drop(db);
    assert_eq!(extras(&path), ["same"]);
}

/// Up to 1.5 the errors of two file hosters had logins in them.
#[test]
fn logins_go_out_of_old_messages() {
    const LOGIN: &str = r#"Get "https://rapidgator.net/api/v2/user/login?login=me%40example.com&password=S3cret": dial tcp: lookup rapidgator.net: no such host"#;
    const KEY: &str = r#"Get "https://api.alldebrid.com/v4/link/unlock?agent=DownloadCenter&apikey=K3y&link=x": EOF, see https://example.com/?token=1"#;
    let folder = Folder::new();
    let path = folder.file("dc.db");
    Store::open(&path).unwrap().close();
    let write = |number: i64| {
        let db = raw(&path);
        let json = |text: &str| serde_json::json!({ "error": text, "n": [text, 1.5] }).to_string();
        let event = json(LOGIN).replace('&', "\\u0026");
        assert!(event.contains(r"\u0026password="));
        db.execute(
            "INSERT INTO tasks (hash, owner, kind, source, state, error_msg, created_at)
             VALUES (?1, 'alice', 'http', 'https://rapidgator.net/file/1?a=b', 'error', ?2, 1)",
            (number, LOGIN),
        )
        .unwrap();
        db.execute(
            "INSERT INTO accounts (id, owner, kind, info, created_at) VALUES (?1, 'alice', 'alldebrid', ?2, 1)",
            (number, json(KEY)),
        )
        .unwrap();
        db.execute(
            "INSERT INTO events (type, time, data) VALUES ('task.failed', 1, ?1)",
            [event],
        )
        .unwrap();
        db.execute(
            "INSERT INTO task_log (hash, time, msg) VALUES ('1', 1, ?1)",
            [KEY],
        )
        .unwrap();
        // Nothing else is touched, not even what is no JSON
        db.execute(
            "INSERT INTO events (type, time, data) VALUES ('odd', 1, '{ \"a\" :1, \"b\":\"https://rapidgator.net/file/1\"}')",
            (),
        )
        .unwrap();
    };
    // Also after somebody went back to 1.5 and returned
    for number in 1..=2 {
        write(number);
        Store::open(&path).unwrap().close();
        let rows = dump(&path);
        let all = |table: &str| {
            let rows = &rows.iter().find(|(name, _)| name == table).unwrap().1;
            assert!(rows.len() as i64 >= number, "{table}");
            rows.join("\n")
        };
        for table in ["tasks", "accounts", "events", "task_log"] {
            let rows = all(table);
            for secret in ["S3cret", "K3y", "example.com&", "me%40"] {
                assert!(!rows.contains(secret), "{table}: {rows}");
            }
        }
        assert!(all("tasks").contains(
            r#"Get "https://rapidgator.net/…": dial tcp: lookup rapidgator.net: no such host"#
        ));
        assert!(all("tasks").contains("https://rapidgator.net/file/1?a=b"));
        assert!(all("accounts").contains(
            r#"{"error":"Get \"https://api.alldebrid.com/…\": EOF, see https://example.com/?token=1","n":["#
        ));
        assert!(all("events").contains(r#"{ "a" :1, "b":"https://rapidgator.net/file/1"}"#));
        assert!(all("task_log").contains(r#"Get "https://api.alldebrid.com/…": EOF"#));
    }
}

#[test]
fn a_removal_is_forgotten_when_a_task_uses_the_torrent_again() {
    let folder = Folder::new();
    let path = folder.file("dc.db");
    let store = Store::open(&path).unwrap();
    let mut batch = Batch::new();
    let op = |engine_ref: &str, op: &str| NewEngineOp {
        engine: "libtorrent".into(),
        engine_ref: engine_ref.into(),
        op: op.into(),
    };
    let first = batch.add_engine_op(op("again", "remove"));
    let second = batch.add_engine_op(op("away", "remove"));
    batch.add_engine_op(op("again", "other"));
    let done = store.write(batch).wait().unwrap();
    assert!(done.id(first) < done.id(second));
    let mut batch = Batch::new();
    batch.retry_engine_op(done.id(second), 60);
    store.write(batch).wait().unwrap();
    store.close();

    // 1.5.1 adds the torrent
    let db = raw(&path);
    db.execute(
        "INSERT INTO tasks (hash, owner, kind, source, state, engine, engine_ref, created_at)
         VALUES ('again', 'alice', 'bt', '', 'seeding', 'libtorrent', 'again', 1)",
        (),
    )
    .unwrap();
    drop(db);
    let store = Store::open(&path).unwrap();
    let left = store.read(|db| db.engine_ops()).wait().unwrap();
    let left: Vec<_> = left
        .iter()
        .map(|o| (&*o.op.engine_ref, &*o.op.op, o.tries, o.next_at))
        .collect();
    assert_eq!(left, [("away", "remove", 1, 60), ("again", "other", 0, 0)]);
    let mut batch = Batch::new();
    batch.delete_engine_ops("libtorrent", "again");
    batch.delete_engine_op(done.id(second));
    store.write(batch).wait().unwrap();
    assert!(store.read(|db| db.engine_ops()).wait().unwrap().is_empty());
}
