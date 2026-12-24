use dcd_store::{Batch, UserRow};

use super::*;
use crate::PrefsError;

impl World {
    async fn stored(&self, name: &'static str) -> Option<UserRow> {
        self.store.read(move |db| db.user(name)).await.unwrap()
    }
}

/// The first sign-in makes the row, and the role follows QTS.
#[tokio::test]
async fn signing_in_is_noted() {
    let w = World::new().await;
    assert_eq!(w.auth.user("alice").await.unwrap(), None);
    w.session("alice-1", "192.0.2.1").await.unwrap();
    let row = w.stored("alice").await.unwrap();
    assert_eq!((row.role.as_str(), row.qts_admin), ("user", false));
    assert_eq!(
        (row.created_at, row.last_login_at),
        (nas::START, nas::START)
    );
    let user = w.auth.user("alice").await.unwrap().unwrap();
    assert!(user.last_login_at == nas::START && user.prefs.is_empty());
    // She became an administrator
    w.nas.write("etc/group", "administrators:x:0:admin,alice\n");
    let member = w.auth.for_chat("alice", []).await.unwrap();
    assert!(member.is_admin());
    w.auth.signed_in("alice", true).await;
    let row = w.stored("alice").await.unwrap();
    assert_eq!((row.role.as_str(), row.qts_admin), ("admin", true));
}

/// Somebody who has the page open does not cause a write with every request.
#[tokio::test]
async fn the_last_sign_in() {
    let w = World::new().await;
    let sign_in = async || {
        w.session("alice-1", "192.0.2.1").await.unwrap();
        let shown = w.auth.user("alice").await.unwrap().unwrap().last_login_at;
        assert_eq!(w.stored("alice").await.unwrap().last_login_at, shown);
        shown
    };
    assert_eq!(sign_in().await, nas::START);
    w.pass(300);
    assert_eq!(sign_in().await, nas::START);
    w.pass(1);
    assert_eq!(sign_in().await, nas::START + 301);
    // A sign-in that could not be written is written with the next request
    w.pass(301);
    w.faults.fail_batches(1);
    w.session("alice-1", "192.0.2.1").await.unwrap();
    assert_eq!(sign_in().await, nas::START + 602);
}

#[tokio::test]
async fn preferences() {
    let w = World::new().await;
    let set = async |name: &str, text: &str| {
        let by = person(name);
        w.auth.set_prefs(by.session().unwrap(), &prefs(text)).await
    };
    assert_eq!(set("alice", "{}").await, Err(PrefsError::Unknown));
    w.session("alice-1", "192.0.2.1").await.unwrap();
    set(
        "alice",
        r#"{"theme":"dark","notice":3,"deep":{"b":[1.0,null],"a":"<x>"},"gone":1}"#,
    )
    .await
    .unwrap();
    set("alice", r#"{"gone":null,"theme":"light","never":null}"#)
        .await
        .unwrap();
    let text = r#"{"deep":{"a":"\u003cx\u003e","b":[1,null]},"notice":3,"theme":"light"}"#;
    assert_eq!(w.stored("alice").await.unwrap().prefs, text);
    let user = w.auth.user("alice").await.unwrap().unwrap();
    assert_eq!(json::string(&user.prefs).unwrap(), text);
    assert_eq!(user.prefs["theme"].value().as_str().unwrap(), "light");
    // What was there stays when the new ones cannot be taken
    let long = format!(r#"{{"x":"{}"}}"#, "y".repeat(20_000));
    assert_eq!(set("alice", &long).await, Err(PrefsError::TooLarge));
    let deep = format!(r#"{{"x":{}1{}}}"#, "[".repeat(5000), "]".repeat(5000));
    assert_eq!(set("alice", &deep).await, Err(PrefsError::TooLarge));
    assert_eq!(PrefsError::TooLarge.to_string(), "prefs too large");
    w.faults.fail_batches(1);
    let failed = set("alice", r#"{"theme":"auto"}"#).await;
    assert!(matches!(failed, Err(PrefsError::Store(_))));
    assert_eq!(w.stored("alice").await.unwrap().prefs, text);
    let user = w.auth.user("alice").await.unwrap().unwrap();
    assert_eq!(json::string(&user.prefs).unwrap(), text);
}

/// What an old version or somebody else wrote there does no harm.
#[tokio::test]
async fn preferences_that_are_none() {
    let w = World::new().await;
    let mut batch = Batch::new();
    batch.sign_in("alice", "user", false, 5);
    batch.set_prefs("alice", "[1");
    w.store.write(batch).await.unwrap();
    let user = w.auth.user("alice").await.unwrap().unwrap();
    assert!(user.prefs.is_empty() && user.last_login_at == 5);
    let theme = prefs(r#"{"theme":"dark"}"#);
    w.auth
        .set_prefs(person("alice").session().unwrap(), &theme)
        .await
        .unwrap();
    assert_eq!(
        w.stored("alice").await.unwrap().prefs,
        r#"{"theme":"dark"}"#
    );
}
