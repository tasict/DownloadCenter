use dcd_store::{AuditRow, Batch};

use super::*;
use crate::AuditEntry;

const HERE: &str = "192.0.2.1";

impl World {
    fn asked(&self, token: &str, path: impl AsRef<str>) {
        let path = path.as_ref();
        self.auth.audit(token, "alice", &at(HERE), "GET", path, 200);
    }

    async fn rows(&self) -> Vec<AuditRow> {
        self.store.read(|db| db.audit(None, 100_000)).await.unwrap()
    }
}

/// Requests are written together, each with a row of its own.
#[tokio::test]
async fn requests_are_written_together() {
    let w = World::new().await;
    let alice = person("alice");
    let (made, value) = w.make(&alice, |_| {}).await;
    for i in 0..5 {
        w.token(&value, &format!("192.0.2.{i}")).await.unwrap();
        w.asked(&made.id, format!("/tasks/{i}"));
        w.pass(1);
    }
    assert_eq!(w.rows().await, []);
    assert_eq!(w.row(&made.id).await.use_count, 0);
    w.auth.flush().await.unwrap();
    let paths: Vec<_> = w.rows().await.into_iter().map(|row| row.path).collect();
    assert_eq!(
        paths,
        ["/tasks/4", "/tasks/3", "/tasks/2", "/tasks/1", "/tasks/0"]
    );
    let row = w.row(&made.id).await;
    let used = (row.use_count, row.last_used_ip.as_str(), row.last_used_at);
    assert_eq!(used, (5, "192.0.2.4", nas::START + 4));
    // Nothing is written twice
    w.auth.flush().await.unwrap();
    assert_eq!(w.rows().await.len(), 5);
    assert_eq!(w.row(&made.id).await.use_count, 5);
}

/// Who looks sees everything up to this moment, as in 1.x.
#[tokio::test]
async fn looking_shows_what_waits() {
    let w = World::new().await;
    let alice = person("alice");
    let (made, value) = w.make(&alice, |_| {}).await;
    w.token(&value, HERE).await.unwrap();
    w.asked(&made.id, "/tasks");
    let log = w
        .auth
        .audit_log(alice.session().unwrap(), 200)
        .await
        .unwrap();
    let entry = AuditEntry {
        time: nas::START,
        token_id: made.id,
        owner: "alice".into(),
        ip: HERE.into(),
        method: "GET".into(),
        path: "/tasks".into(),
        status: 200,
    };
    assert_eq!(log, [entry]);
    let text = serde_json::to_string(&log[0]).unwrap();
    assert!(
        text.starts_with(r#"{"time":1800000000,"token_id":"tok_"#),
        "{text}"
    );
    let carol = person("carol");
    let own = w.auth.audit_log(carol.session().unwrap(), 200).await;
    assert_eq!(own.unwrap(), []);
    let all = w.auth.whole_audit_log(carol.admin().unwrap(), 200).await;
    assert_eq!(all.unwrap(), log);
    w.token(&value, HERE).await.unwrap();
    let listed = w.auth.tokens(alice.session().unwrap()).await.unwrap();
    assert_eq!(
        (listed[0].use_count, listed[0].last_used_ip.as_str()),
        (2, HERE)
    );
}

/// What cannot be written waits, in order and once, and does not grow without
/// end.
#[tokio::test]
async fn when_it_cannot_be_written() {
    let w = World::new().await;
    let (made, value) = w.make(&person("alice"), |_| {}).await;
    w.token(&value, HERE).await.unwrap();
    w.asked(&made.id, "/1");
    w.faults.fail_batches(1);
    assert!(w.auth.flush().await.is_err());
    w.asked(&made.id, "/2");
    w.token(&value, HERE).await.unwrap();
    w.faults.fail_commits(1);
    assert!(w.auth.flush().await.is_err());
    w.asked(&made.id, "/3");
    w.auth.flush().await.unwrap();
    let paths: Vec<_> = w.rows().await.into_iter().map(|row| row.path).collect();
    assert_eq!(paths, ["/3", "/2", "/1"]);
    assert_eq!(w.row(&made.id).await.use_count, 2);

    // Of two tokens, so that neither has too many of its own
    let both = async |from: usize, to: usize| {
        for i in from..to {
            w.asked(["tok_a", "tok_b"][i % 2], format!("/{i}"));
        }
        w.auth.flush().await
    };
    w.faults.fail_batches(2);
    assert!(both(0, 20_000).await.is_err());
    assert!(both(20_000, 30_000).await.is_err());
    both(30_000, 30_010).await.unwrap();
    let rows = w.rows().await;
    // With the three from before
    assert_eq!(rows.len(), 20_003);
    assert_eq!(
        (rows[0].path.as_str(), rows[19_999].path.as_str()),
        ("/30009", "/10010")
    );
}

/// The request that asked for the log goes away while it is written, and that
/// fails.
#[tokio::test]
async fn nobody_waits_for_it() {
    let w = World::new().await;
    w.asked("tok_x", "/1");
    w.faults.fail_batches(1);
    {
        let mut flush = std::pin::pin!(w.auth.flush());
        std::future::poll_fn(|cx| {
            assert!(flush.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
    }
    w.auth.flush().await.unwrap();
    w.auth.flush().await.unwrap();
    assert_eq!(w.rows().await.len(), 1);
}

/// A token cannot fill the disk; those of others are not touched.
#[tokio::test]
async fn how_many_are_kept() {
    let w = World::new().await;
    w.asked("tok_other", "/other");
    let mut batch = Batch::new();
    for i in 0..25_000 {
        batch.add_audit(AuditRow {
            time: i,
            token_id: "tok_busy".into(),
            owner: "alice".into(),
            ip: HERE.into(),
            method: "GET".into(),
            path: "/old".into(),
            status: 200,
        });
    }
    w.store.write(batch).await.unwrap();
    let count = async || {
        let rows = w.rows().await;
        let busy = rows.iter().filter(|row| row.token_id == "tok_busy").count();
        (busy, rows.len() - busy)
    };
    // What a version before left is cut the first time the token is used
    w.asked("tok_busy", "/new");
    w.auth.flush().await.unwrap();
    assert_eq!(count().await, (20_000, 1));
    for _ in 0..999 {
        w.asked("tok_busy", "/new");
    }
    w.auth.flush().await.unwrap();
    assert_eq!(count().await, (20_999, 1));
    w.asked("tok_busy", "/newest");
    w.auth.flush().await.unwrap();
    assert_eq!(count().await, (20_000, 1));
    assert_eq!(w.rows().await[0].path, "/newest");
}

/// Rows wait in memory, so none may be large.
#[tokio::test]
async fn a_long_path_is_cut() {
    let w = World::new().await;
    let (made, _) = w.make(&person("alice"), |_| {}).await;
    w.asked(&made.id, format!("/{}", "\u{4f60}".repeat(1000)));
    w.asked(&made.id, "/tasks");
    w.auth.flush().await.unwrap();
    let paths: Vec<_> = w.rows().await.into_iter().map(|row| row.path).collect();
    // Between two characters: 1 byte and 341 times 3
    let cut = format!("/{}", "\u{4f60}".repeat(341));
    assert_eq!(paths, ["/tasks".to_owned(), cut]);
}
