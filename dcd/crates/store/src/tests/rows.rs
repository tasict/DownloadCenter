use std::collections::HashSet;

use super::{Folder, raw, some_task};
use crate::{
    AccountRow, AuditRow, Batch, Census, ChannelRow, Delivered, Error, FileRow, LinkRow,
    NewDelivery, NewEvent, PairCodeRow, SourceRow, Store, TaskRow, TokenRow, TokenUse,
};

struct Open {
    store: Store,
    folder: Folder,
}

fn open() -> Open {
    let folder = Folder::new();
    Open {
        store: Store::open(&folder.file("dc.db")).unwrap(),
        folder,
    }
}

impl Open {
    fn write<T>(&self, fill: impl FnOnce(&mut Batch) -> T) {
        let mut batch = Batch::new();
        fill(&mut batch);
        self.store.write(batch).wait().unwrap();
    }

    fn read<T: Send + 'static>(
        &self,
        query: impl FnOnce(&crate::Db<'_>) -> Result<T, Error> + Send + 'static,
    ) -> T {
        self.store.read(query).wait().unwrap()
    }
}

/// A row with another value in every column, so that two that are mixed up show.
fn full_task() -> TaskRow {
    let text = |n: u32| format!("text {n}");
    TaskRow {
        hash: "h".into(),
        owner: text(1),
        kind: text(2),
        source: text(3),
        name: "名稱\u{fffd}\"<&>".into(),
        engine: text(5),
        engine_ref: text(6),
        state: text(7),
        user_paused: true,
        wake_time: 1,
        position: -2,
        temp_dir: text(8),
        move_dir: text(9),
        work_dir: text(10),
        data_path: text(11),
        size: i64::MAX,
        done_bytes: 4,
        down_total: 5,
        up_total: 6,
        up_base: 7,
        down_base: 8,
        files_total: 9,
        files_chosen: 10,
        is_folder: false,
        error_code: text(12),
        error_msg: text(13),
        created_at: 11,
        started_at: 12,
        finished_at: 13,
        seeded_at: 14,
        active_secs: 15,
        auto_remove: text(14),
        account: text(15),
        options: r#"{ "z": 1.50, "a": {"\u003c": null}, "z": 2 }"#.into(),
        comment: text(17),
        caller: text(18),
        imported: true,
        removed_at: 0,
    }
}

#[test]
fn a_task_that_is_there_is_not_replaced_by_a_new_one() {
    let db = open();
    let add = |id: &str, owner: &str, removed_at: i64| {
        let mut batch = Batch::new();
        // Undone with the rest
        batch.set_meta("last", owner);
        batch.expect_no_task(id);
        batch.put_task(TaskRow {
            owner: owner.into(),
            removed_at,
            ..some_task(id)
        });
        db.store.write(batch).wait().map(|_| ())
    };
    // One in the list, one in the history
    for (id, removed_at) in [("a", 0), ("b", 7)] {
        assert_eq!(add(id, "first", removed_at), Ok(()));
        assert_eq!(add(id, "second", 0), Err(Error::Exists));
        let id = id.to_owned();
        let owner = db.read(move |db| Ok(db.task(&id)?.map(|task| task.owner)));
        assert_eq!(owner.as_deref(), Some("first"));
    }
    let last = db.read(|db| db.meta("last"));
    assert_eq!(last.as_deref(), Some("first"));
}

#[test]
fn every_column_of_a_task_is_in_its_place() {
    let db = open();
    db.write(|b| b.put_task(full_task()));
    assert_eq!(db.read(|db| db.task("h")), Some(full_task()));
    // By name, as another program would read it
    let names = "owner, kind, name, engine_ref, user_paused, position, data_path, size, up_base,
        down_base, is_folder, seeded_at, active_secs, account, options, imported";
    let sql = format!("SELECT json_array({names}) FROM tasks");
    let raw: String = raw(&db.folder.file("dc.db"))
        .query_row(&sql, (), |r| r.get(0))
        .unwrap();
    assert_eq!(
        raw,
        r#"["text 1","text 2","名稱�\"<&>","text 6",1,-2,"text 11",9223372036854775807,7,8,0,14,15,"text 15","{ \"z\": 1.50, \"a\": {\"\\u003c\": null}, \"z\": 2 }",1]"#
    );
    // Replaced as a whole
    db.write(|b| b.put_task(some_task("h")));
    assert_eq!(db.read(|db| db.task("h")), Some(some_task("h")));
}

/// The fingerprint is stored, so another version has to come to the same.
#[test]
fn the_fingerprint_of_a_task_covers_every_column() {
    assert_eq!(some_task("a").fingerprint(), "5f5060f1c8587071");
    let folder = Folder::new();
    let path = folder.file("dc.db");
    Store::open(&path).unwrap().close();
    let mut seen = HashSet::from([full_task().fingerprint()]);
    let columns: Vec<String> = raw(&path)
        .prepare("SELECT name FROM pragma_table_info('tasks')")
        .unwrap()
        .query_map((), |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(columns.len(), 38);
    for column in columns.iter().filter(|c| *c != "hash") {
        let store = Store::open(&path).unwrap();
        let mut batch = Batch::new();
        batch.put_task(full_task());
        store.write(batch).wait().unwrap();
        // A flag has only two values
        let sql = format!(
            "UPDATE tasks SET {column} = CASE WHEN typeof({column}) = 'text' THEN {column} || 'x'
             WHEN {column} IN (0, 1) THEN 1 - {column} ELSE {column} - 1 END"
        );
        raw(&path).execute(&sql, ()).unwrap();
        let changed = store.read(|db| db.task("h")).wait().unwrap().unwrap();
        assert!(
            seen.insert(changed.fingerprint()),
            "{column} does not count"
        );
    }
}

#[test]
fn history_and_files_of_tasks() {
    let db = open();
    let removed = |hash: &str, owner: &str, removed_at| TaskRow {
        owner: owner.into(),
        removed_at,
        ..some_task(hash)
    };
    let file = |index, path: &str| FileRow {
        index,
        path: path.into(),
        size: 5,
        done: 0,
        priority: 4,
    };
    db.write(|b| {
        b.put_task(some_task("live"));
        b.put_task(removed("old", "alice", 100));
        b.put_task(removed("new", "bob", 300));
        b.put_task(removed("newer", "alice", 400));
        for hash in ["live", "old", "new"] {
            b.put_files(hash, vec![file(1, "b"), file(0, "a")]);
            b.add_log(hash, 1, "Added");
            b.set_extra(hash, "k", "v");
        }
    });
    let hashes = |rows: Vec<TaskRow>| rows.into_iter().map(|t| t.hash).collect::<Vec<_>>();
    assert_eq!(hashes(db.read(|db| db.tasks())), ["live"]);
    assert_eq!(
        hashes(db.read(|db| db.removed_tasks(None, 2))),
        ["newer", "new"]
    );
    assert_eq!(
        hashes(db.read(|db| db.removed_tasks(Some("alice"), 9))),
        ["newer", "old"]
    );
    assert_eq!(db.read(|db| db.files("live")), [file(0, "a"), file(1, "b")]);

    db.write(|b| {
        b.set_file_priority("live", 1, 0);
        b.delete_tasks_removed_before(200);
        // Only what is in the history
        b.delete_removed_task("live");
        b.delete_removed_task("new");
    });
    assert_eq!(hashes(db.read(|db| db.removed_tasks(None, 9))), ["newer"]);
    assert_eq!(db.read(|db| db.files("live"))[1].priority, 0);
    assert!(db.read(|db| db.files("old")).is_empty());
    assert!(db.read(|db| db.task_log("old", 9)).is_empty());
    // As in 1.x the files of a task that is added again are replaced later
    assert_eq!(db.read(|db| db.files("new")).len(), 2);
    let extras = db.read(|db| db.all_extras());
    assert_eq!(extras, [("live".into(), "k".into(), "v".into())]);
    assert_eq!(
        db.read(|db| db.extra("live", "")),
        None,
        "the fingerprint is nobody's business"
    );
}

#[test]
fn a_log_repeats_a_line_only_after_ten_minutes() {
    let db = open();
    db.write(|b| {
        b.add_log("a", 1000, "Retrying");
        b.add_log("b", 1000, "Retrying");
        b.add_log("a", 1599, "Retrying");
        b.add_log("a", 1600, "Retrying");
        b.add_log("a", 1601, "Done");
        b.add_log("a", 1602, "Retrying");
    });
    let log = |hash: &'static str, limit| {
        let rows = db.read(move |db| db.task_log(hash, limit));
        rows.into_iter().map(|l| l.time).collect::<Vec<_>>()
    };
    assert_eq!(log("a", 9), [1602, 1601, 1600, 1000]);
    assert_eq!(log("b", 9), [1000]);
    assert_eq!(log("a", 1), [1602]);
    db.write(|b| b.trim_logs(2));
    assert_eq!(log("a", 9), [1602, 1601]);
    assert_eq!(log("b", 9), [1000]);
}

#[test]
fn torrents_merged_into_a_task() {
    let db = open();
    let source = |source_hash: &str, active, added_at| SourceRow {
        task_hash: "t".into(),
        source_hash: source_hash.into(),
        kind: "torrent".into(),
        source: "a.torrent".into(),
        name: "a".into(),
        active,
        added_at,
    };
    db.write(|b| {
        b.add_source(source("other", false, 9));
        b.add_source(source("t", true, 5));
        b.add_source(source("t", false, 7));
    });
    assert_eq!(
        db.read(|db| db.sources("t")),
        [source("t", true, 5), source("other", false, 9)]
    );
    db.write(|b| b.activate_source("t", "other"));
    assert_eq!(
        db.read(|db| db.all_sources()),
        [source("t", false, 5), source("other", true, 9)]
    );
    db.write(|b| b.delete_sources("t"));
    assert!(db.read(|db| db.sources("t")).is_empty());
}

#[test]
fn values_and_secrets() {
    let db = open();
    let json = r#"{"new_key":[1,2.0],"schedule":{"x":"\u003c"}}"#;
    db.write(|b| {
        b.set_setting("config", json);
        b.set_secret("account:1", "one");
        b.set_secret("channel:a:token", "two");
        b.set_secret("channel:ab:token", "three");
        b.set_secret("gone", "x");
        b.set_secret("gone", "");
        b.delete_secrets("channel:a:");
    });
    assert_eq!(db.read(|db| db.setting("config")).as_deref(), Some(json));
    assert_eq!(db.read(|db| db.setting("other")), None);
    let secret = |key: &'static str| db.read(move |db| db.secret(key));
    assert_eq!(secret("account:1").as_deref(), Some("one"));
    assert_eq!(secret("gone"), None);
    assert_eq!(secret("channel:a:token"), None);
    assert_eq!(secret("channel:ab:token").as_deref(), Some("three"));
}

#[test]
fn accounts_with_their_secret() {
    let db = open();
    let account = |id: &str, owner: &str, host: &str| AccountRow {
        id: id.into(),
        owner: owner.into(),
        kind: "site".into(),
        host: host.into(),
        username: "u".into(),
        enabled: true,
        info: r#"{"unknown":1}"#.into(),
        created_at: 5,
    };
    db.write(|b| {
        b.put_account(account("1", "alice", "b.example"));
        b.put_account(account("2", "alice", "a.example"));
        b.put_account(account("3", "bob", "c.example"));
        b.set_secret("account:1", "pw");
        // The owner and the age stay
        b.put_account(AccountRow {
            created_at: 9,
            ..account("1", "mallory", "d.example")
        });
        b.set_account_info("2", "{}");
    });
    let ids = |rows: Vec<AccountRow>| rows.into_iter().map(|a| a.id).collect::<Vec<_>>();
    assert_eq!(ids(db.read(|db| db.accounts(Some("alice")))), ["2", "1"]);
    assert_eq!(db.read(|db| db.accounts(None)).len(), 3);
    assert_eq!(
        db.read(|db| db.account("1")),
        Some(account("1", "alice", "d.example"))
    );
    assert_eq!(db.read(|db| db.account("2")).unwrap().info, "{}");
    db.write(|b| b.delete_account("1"));
    assert_eq!(db.read(|db| db.account("1")), None);
    assert_eq!(db.read(|db| db.secret("account:1")), None);
}

#[test]
fn users_sign_in() {
    let db = open();
    db.write(|b| {
        b.sign_in("alice", "user", false, 100);
        b.set_prefs("alice", r#"{"theme":"dark"}"#);
        b.sign_in("alice", "admin", true, 900);
    });
    let alice = db.read(|db| db.user("alice")).unwrap();
    assert_eq!((alice.created_at, alice.last_login_at), (100, 900));
    assert_eq!((alice.role.as_str(), alice.qts_admin), ("admin", true));
    assert_eq!(alice.prefs, r#"{"theme":"dark"}"#);
    let mut batch = Batch::new();
    let nobody = batch.set_prefs("nobody", "{}");
    assert_eq!(db.store.write(batch).wait().unwrap().rows(nobody), 0);
    assert_eq!(db.read(|db| db.users()).len(), 1);
}

fn token(id: &str, owner: &str) -> TokenRow {
    TokenRow {
        id: id.into(),
        owner: owner.into(),
        name: "n".into(),
        secret_hash: "00ff".into(),
        scopes: r#"["tasks:read"]"#.into(),
        tasks: "own".into(),
        folders: "[]".into(),
        sources: r#"["url"]"#.into(),
        ip_allow: "null".into(),
        expires_at: 7,
        rate_limit: 120,
        created_at: 1,
        last_used_at: 0,
        last_used_ip: String::new(),
        use_count: 0,
    }
}

#[test]
fn tokens_and_their_use() {
    let db = open();
    db.write(|b| {
        b.add_token(token("a", "alice"));
        b.add_token(TokenRow {
            created_at: 2,
            ..token("b", "alice")
        });
        b.token_used(TokenUse {
            token_id: "a".into(),
            time: 50,
            ip: "192.0.2.1".into(),
            count: 3,
        });
    });
    let mut batch = Batch::new();
    let changes = TokenRow {
        name: "new".into(),
        secret_hash: "11".into(),
        ..token("a", "alice")
    };
    let own = batch.update_token(changes.clone());
    let foreign = batch.update_token(token("a", "bob"));
    let taken = batch.delete_token("b", "bob");
    let done = db.store.write(batch).wait().unwrap();
    assert_eq!([own, foreign, taken].map(|op| done.rows(op)), [1, 0, 0]);
    let used = TokenRow {
        last_used_at: 50,
        last_used_ip: "192.0.2.1".into(),
        use_count: 3,
        ..changes
    };
    let all = db.read(|db| db.tokens(Some("alice")));
    assert_eq!(
        all,
        [
            TokenRow {
                created_at: 2,
                ..token("b", "alice")
            },
            used
        ]
    );
    assert!(
        !format!("{all:?}").contains("00ff"),
        "a hash in a debug text"
    );

    let mut batch = Batch::new();
    batch.add_token(token("a", "bob"));
    assert_eq!(db.store.write(batch).wait(), Err(Error::Exists));
}

/// How many there are of everything, for the statistics.
#[test]
fn the_census() {
    let db = open();
    let now = 100 * 86_400;
    assert_eq!(db.read(move |db| db.census(now)), Census::default());
    db.write(|b| {
        b.sign_in("alice", "admin", true, 1);
        b.sign_in("bob", "user", false, 1);
        for (id, kind, removed_at) in [("1", "bt", 0), ("2", "http", 0), ("3", "bt", 9)] {
            b.put_task(TaskRow {
                hash: id.into(),
                kind: kind.into(),
                removed_at,
                ..TaskRow::default()
            });
        }
        let day = 86_400;
        for (id, owner, time) in [
            ("a", "alice", now - day),
            ("b", "alice", now - day - 1),
            ("c", "bob", now - 30 * day),
            ("d", "bob", now - 30 * day - 1),
            ("e", "bob", 0),
        ] {
            b.add_token(token(id, owner));
            b.token_used(TokenUse {
                token_id: id.into(),
                time,
                ip: String::new(),
                count: 1,
            });
        }
        for (id, service, operate) in [
            ("1", "line", true),
            ("2", "line", false),
            ("3", "qts", true),
        ] {
            b.put_channel(ChannelRow {
                service: service.into(),
                operate,
                ..channel(id)
            });
        }
    });
    let scope = r#"["tasks:read"]"#.to_owned();
    let expected = Census {
        users: 2,
        admins: 1,
        tasks: 2,
        torrents: 1,
        tokens: 5,
        tokens_day: 1,
        tokens_month: 3,
        token_owners: 2,
        scopes: vec![scope; 5],
        channels: vec![("line".into(), 2), ("qts".into(), 1)],
        operating: 2,
        accounts: Vec::new(),
    };
    assert_eq!(db.read(move |db| db.census(now)), expected);
}

#[test]
fn the_audit_keeps_the_last_of_every_token() {
    let db = open();
    let row = |time, token_id: &str, owner: &str| AuditRow {
        time,
        token_id: token_id.into(),
        owner: owner.into(),
        ip: "192.0.2.1".into(),
        method: "GET".into(),
        path: "/tasks".into(),
        status: 200,
    };
    db.write(|b| {
        for time in 1..=10 {
            b.add_audit(row(time, "a", "alice"));
        }
        b.add_audit(row(3, "b", "bob"));
        b.trim_audit("a", 4);
        b.trim_audit("b", 4);
    });
    let times = |rows: Vec<AuditRow>| rows.into_iter().map(|r| r.time).collect::<Vec<_>>();
    assert_eq!(
        times(db.read(|db| db.audit(Some("alice"), 100))),
        [10, 9, 8, 7]
    );
    assert_eq!(db.read(|db| db.audit(None, 1)), [row(3, "b", "bob")]);
    db.write(|b| b.delete_audit_before(9));
    assert_eq!(times(db.read(|db| db.audit(None, 100))), [10, 9]);
}

#[test]
fn events_have_rising_numbers() {
    let db = open();
    assert_eq!(db.read(|db| db.last_event_id()), 0);
    let event = |time| NewEvent {
        kind: "task.added".into(),
        time,
        data: "{}".into(),
        ..NewEvent::default()
    };
    let mut batch = Batch::new();
    let ops = [10, 20, 30].map(|time| batch.add_event(event(time)));
    let done = db.store.write(batch).wait().unwrap();
    let ids = ops.map(|op| done.id(op));
    assert_eq!(ids, [1, 2, 3]);
    let after = db.read(|db| db.events_after(1, 1));
    assert_eq!((after.len(), after[0].id, after[0].time), (1, 2, 20));
    db.write(|b| b.delete_events_before(100));
    assert_eq!(db.read(|db| db.event(3)), None);
    // A number is not used twice, also after everything is gone
    let mut batch = Batch::new();
    let op = batch.add_event(event(200));
    assert_eq!(db.store.write(batch).wait().unwrap().id(op), 4);
}

fn channel(id: &str) -> ChannelRow {
    ChannelRow {
        id: id.into(),
        owner: "alice".into(),
        service: "adapter:x".into(),
        name: "n".into(),
        config: r#"{"lang":"TCH","unknown":"1"}"#.into(),
        events: r#"["task.completed"]"#.into(),
        operate: true,
        scope: "all".into(),
        quiet: "22:00-07:00".into(),
        digest: 15,
        template: "{{x}}".into(),
        enabled: true,
        fail_count: 2,
        state: r#"{"offset":5}"#.into(),
        created_at: 3,
    }
}

#[test]
fn channels_and_what_belongs_to_them() {
    let db = open();
    let link = |user: &str| LinkRow {
        channel_id: "c".into(),
        chat_user: user.into(),
        qts_user: "alice".into(),
        scopes: "[]".into(),
        created_at: 1,
    };
    let code = |code: &str, expires_at| PairCodeRow {
        code: code.into(),
        channel_id: "c".into(),
        qts_user: "alice".into(),
        scopes: "[]".into(),
        expires_at,
    };
    db.write(|b| {
        b.put_channel(channel("c"));
        b.put_channel(channel("cc"));
        b.put_channel(ChannelRow {
            owner: "bob".into(),
            service: "line".into(),
            ..channel("c")
        });
        b.set_secret("channel:c:token", "x");
        b.set_secret("channel:cc:token", "y");
        b.put_link(link("7"));
        b.put_link(LinkRow {
            qts_user: "bob".into(),
            ..link("7")
        });
        b.add_pair_code(code("111111", 50));
        b.add_pair_code(code("222222", 60));
        b.delete_pair_codes_before(60);
    });
    assert_eq!(
        db.read(|db| db.channel("c")),
        Some(channel("c")),
        "owner and service stay"
    );
    assert_eq!(db.read(|db| db.link("c", "7")).unwrap().qts_user, "bob");
    assert_eq!(db.read(|db| db.links("c")).len(), 1);
    assert_eq!(db.read(|db| db.pair_code("c", "111111")), None);
    assert_eq!(db.read(|db| db.pair_code("cc", "222222")), None);
    assert_eq!(
        db.read(|db| db.pair_code("c", "222222")),
        Some(code("222222", 60))
    );
    let mut batch = Batch::new();
    batch.add_pair_code(code("222222", 70));
    assert_eq!(db.store.write(batch).wait(), Err(Error::Exists));

    db.write(|b| {
        b.count_failure("c", true);
        b.count_failure("cc", false);
        b.set_channel_state("cc", "{}");
        b.disable_channel("cc");
    });
    assert_eq!(db.read(|db| db.channel("c")).unwrap().fail_count, 3);
    let cc = db.read(|db| db.channel("cc")).unwrap();
    assert_eq!(
        (cc.fail_count, cc.enabled, cc.state.as_str()),
        (0, false, "{}")
    );

    db.write(|b| {
        b.collect("c", 5);
        b.delete_channel("c");
    });
    assert_eq!(db.read(|db| db.channels()).len(), 1);
    assert!(db.read(|db| db.links("c")).is_empty());
    assert!(db.read(|db| db.digest("c")).is_empty());
    assert_eq!(db.read(|db| db.secret("channel:c:token")), None);
    assert_eq!(
        db.read(|db| db.secret("channel:cc:token")).as_deref(),
        Some("y")
    );
}

#[test]
fn deliveries_and_digests() {
    let db = open();
    let new = |channel: &str, event_id, next_at| NewDelivery {
        channel_id: channel.into(),
        event_id,
        delivery: format!("{channel}-{event_id}"),
        next_at,
        time: 1,
    };
    db.write(|b| {
        b.add_event(NewEvent {
            kind: "task.failed".into(),
            time: 1,
            ..NewEvent::default()
        });
        b.put_channel(channel("a"));
        b.add_delivery(new("b", 1, 100));
        b.add_delivery(new("a", 1, 100));
        b.add_delivery(new("a", 2, 200));
        for id in [4, 1, 2, 4] {
            b.collect("a", id);
        }
    });
    assert_eq!(db.read(|db| db.channels_due(99)), [""; 0]);
    assert_eq!(db.read(|db| db.channels_due(200)), ["b", "a"]);
    let due = db.read(|db| db.deliveries_due("a", 150, 20));
    assert_eq!(due.len(), 1);
    assert_eq!(
        (due[0].event_kind.as_str(), due[0].status.as_str()),
        ("task.failed", "pending")
    );

    let result = |status: &str| Delivered {
        status: status.into(),
        attempt: 1,
        http_status: 500,
        duration_ms: 12,
        error: "HTTP 500".into(),
        next_at: 300,
        time: 2,
    };
    let id = due[0].id;
    db.write(|b| {
        b.set_delivered(id, result("pending"));
        b.add_delivered(new("a", 0, 0), result("ok"));
    });
    assert_eq!(db.read(|db| db.deliveries_due("a", 250, 20)).len(), 1);
    db.write(|b| {
        b.cancel_delivery(id, "");
        b.cancel_delivery(id + 1, "event expired");
    });
    let all = db.read(|db| db.deliveries("a", 50));
    let errors: Vec<_> = all
        .iter()
        .map(|d| (d.status.as_str(), d.error.as_str()))
        .collect();
    assert_eq!(
        errors,
        [
            ("ok", "HTTP 500"),
            ("cancelled", "event expired"),
            ("cancelled", "HTTP 500")
        ]
    );

    assert_eq!(db.read(|db| db.digest("a")), [1, 2, 4]);
    db.write(|b| b.send_digest(new("a", 0, 5), "[1,2]", 2));
    assert_eq!(db.read(|db| db.digest("a")), [4]);
    assert_eq!(
        db.read(|db| db.sent_digest("a-0")).as_deref(),
        Some("[1,2]")
    );
    let digest = &db.read(|db| db.deliveries("a", 1))[0];
    assert_eq!(
        (digest.event_id, digest.status.as_str(), digest.next_at),
        (-1, "pending", 5)
    );

    db.write(|b| b.trim_deliveries("a", 1));
    assert_eq!(
        db.read(|db| db.deliveries("a", 50)).len(),
        2,
        "one finished, one to be sent"
    );
    db.write(|b| {
        b.disable_channel("a");
        b.delete_deliveries_before(9);
    });
    assert!(db.read(|db| db.deliveries("a", 50)).is_empty());
    assert_eq!(db.read(|db| db.deliveries("b", 50)).len(), 1);
}

#[test]
fn adapters() {
    let db = open();
    let row = |title: &str, created_at| crate::AdapterRow {
        id: "x".into(),
        title: title.into(),
        manifest: r#"{"id":"x"}"#.into(),
        created_at,
    };
    db.write(|b| {
        b.put_adapter(row("One", 1));
        b.put_adapter(row("Two", 2));
        b.put_channel(channel("c"));
        b.put_channel(ChannelRow {
            service: "adapter:xy".into(),
            ..channel("d")
        });
    });
    assert_eq!(db.read(|db| db.adapters()), [row("Two", 1)]);
    db.write(|b| b.delete_adapter("x"));
    assert!(db.read(|db| db.adapters()).is_empty());
    let on = db
        .read(|db| db.channels())
        .into_iter()
        .map(|c| c.enabled)
        .collect::<Vec<_>>();
    assert_eq!(on, [false, true]);
}
