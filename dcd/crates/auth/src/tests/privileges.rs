use std::collections::BTreeSet;

use dcd_store::Batch;

use super::*;

impl World {
    /// Lets one round run, and returns what was asked and changed.
    async fn round(&self) -> Vec<String> {
        self.nas.calls();
        self.auth.keep_privileges().await;
        self.nas.calls()
    }

    async fn users(&self, names: &[&str]) {
        let mut batch = Batch::new();
        for name in names {
            batch.sign_in(*name, "user", false, 0);
        }
        self.store.write(batch).await.unwrap();
    }
}

/// Whom calls of appriv granted the use.
fn granted(calls: &[String]) -> BTreeSet<&str> {
    let names = calls.iter().filter_map(|call| call.strip_prefix("-A -n "));
    names.filter_map(|rest| rest.split(' ').next()).collect()
}

fn changes(calls: &[String]) -> usize {
    let change = |call: &&String| call.starts_with("-A ") || call.starts_with("--register");
    calls.iter().filter(change).count()
}

const REGISTER: &str = "--register_app DownloadCenter --local 1 --domain 1";
const GROUP: &str = "-A -n administrators --app_name DownloadCenter --is_group 1";

#[tokio::test]
async fn who_may_use_it() {
    let w = World::with(None, |nas| nas.remove("state/registered.DownloadCenter")).await;
    // Administrators need no question
    assert_eq!(w.auth.may_use("someadmin", true).await, Ok(true));
    assert_eq!(w.nas.calls(), [""; 0]);
    // QTS would let everybody use what it does not know
    assert_eq!(w.auth.may_use("alice", false).await, Ok(false));
    w.nas.register("DownloadCenter");
    w.pass(31);
    assert_eq!(w.auth.may_use("alice", false).await, Ok(true));
    assert_eq!(w.auth.may_use("joe", false).await, Ok(false));
    assert_eq!(w.auth.may_use("", false).await, Ok(false));
    // For half a minute that is known
    w.nas.calls();
    assert_eq!(w.auth.may_use("alice", false).await, Ok(true));
    assert_eq!(w.auth.may_use("joe", false).await, Ok(false));
    assert_eq!(w.nas.calls(), [""; 0]);
}

/// The registration is asked about again when QTS's list changes, not every
/// half minute.
#[tokio::test]
async fn the_registration_is_known_from_the_list() {
    let w = World::with(None, |nas| nas.write("etc/config/nas_priv2.db", "1")).await;
    assert_eq!(w.auth.may_use("alice", false).await, Ok(true));
    w.nas.calls();
    w.pass(31);
    assert_eq!(w.auth.may_use("alice", false).await, Ok(true));
    assert_eq!(w.nas.calls(), ["-C -n alice --app_name DownloadCenter"]);
    w.nas.remove("state/registered.DownloadCenter");
    w.nas.write("etc/config/nas_priv2.db", "changed");
    assert_eq!(w.auth.may_use("alice", false).await, Ok(false));
}

/// A program of QTS that hangs is no answer, neither yes nor no.
#[tokio::test]
async fn a_program_that_hangs() {
    let w = World::new().await;
    let mut place = w.nas.place(1);
    place.program_limit = Duration::from_millis(500);
    let auth = Auth::new(
        w.store.clone(),
        Qts::new(place),
        ProxySecret::default(),
        None,
    );
    w.nas.wait();
    assert_eq!(
        auth.may_use("alice", false).await,
        Err(Refusal::Unavailable)
    );
    // In particular it is no reason to register again, which would forget what
    // administrators chose
    w.nas.calls();
    auth.keep_privileges().await;
    assert_eq!(changes(&w.nas.calls()), 0);
    w.nas.go();
    assert_eq!(auth.may_use("alice", false).await, Ok(true));
}

/// Neither is one that was killed. Registering again would forget what the
/// administrators chose, and the list of the official package is asked for only
/// once.
#[tokio::test]
async fn a_program_that_is_killed() {
    let w = World::with(None, |nas| {
        nas.register("DownloadStation");
        nas.rows("DownloadStation", 1, "joe:0:1:1\n");
        nas.write("state/killed", "");
    })
    .await;
    let answer = w.auth.may_use("alice", false).await;
    assert_eq!(answer, Err(Refusal::Unavailable));
    assert_eq!(changes(&w.round().await), 0);
    // It answers again, but not about the official package
    w.nas.remove("state/killed");
    let appriv = include_str!("../../../qts/tests/nas/appriv.sh");
    let dies = "[ \"$2\" != DownloadStation ] || kill -9 $$\ncase $1 in\n";
    let broken = appriv.replacen("case $1 in\n", dies, 1);
    assert_ne!(broken, appriv);
    w.nas.program("sbin/appriv", &broken);
    assert_eq!(changes(&w.round().await), 0);
    assert_eq!(w.meta("app_priv_migrated").await, "");
    w.nas.program("sbin/appriv", appriv);
    let calls = w.round().await;
    assert_eq!(granted(&calls), ["administrators", "joe"].into());
}

#[tokio::test]
async fn the_registration_is_kept() {
    let w = World::with(None, |nas| {
        nas.remove("state/registered.DownloadCenter");
        nas.register("DownloadStation");
        nas.rows("DownloadStation", 1, "alice:0:1:1\njoe:0:1:1\n");
        nas.rows("DownloadCenter", 1, "alice:0:1:1\ncarol:0:1:1\njoe:0:1:1\n");
        nas.rows("DownloadCenter", 2, "administrators:0:2:1\n");
    })
    .await;
    w.users(&["carol", "ghost", "joe"]).await;
    // The first time: the administrators, the accounts of the old list and
    // whoever could use the official package, but nobody who is gone
    let calls = w.round().await;
    assert_eq!(calls[..2], ["--get_app DownloadCenter", REGISTER]);
    assert_eq!(
        granted(&calls),
        ["administrators", "alice", "carol", "joe"].into()
    );
    assert!(calls.iter().any(|call| call == GROUP));
    let grants = w.meta("app_priv_grants").await;
    let known = r#"[{"name":"alice","type":1},{"name":"carol","type":1},{"name":"joe","type":1},{"name":"administrators","type":2}]"#;
    assert_eq!(grants, known);
    assert_eq!(w.meta("app_priv_pending").await, "");
    // The registration is gone: those QTS had come back, not everybody who
    // ever signed in
    w.users(&["mallory", "guest"]).await;
    w.nas.remove("state/registered.DownloadCenter");
    let calls = w.round().await;
    assert_eq!(calls[1], REGISTER);
    assert_eq!(
        granted(&calls),
        ["administrators", "alice", "carol", "joe"].into()
    );
    // It is there: nothing is changed
    assert_eq!(changes(&w.round().await), 0);
    // QTS suddenly lists nobody: those known last are kept
    for kind in [1, 2] {
        w.nas.rows("DownloadCenter", kind, "");
    }
    assert_eq!(changes(&w.round().await), 0);
    assert_eq!(w.meta("app_priv_grants").await, known);
    // An administrator's choice is taken over
    w.nas.rows("DownloadCenter", 2, "administrators:0:2:1\n");
    w.round().await;
    let one = r#"[{"name":"administrators","type":2}]"#;
    assert_eq!(w.meta("app_priv_grants").await, one);
}

/// A grant that fails is tried again, not for ever, and it is not forgotten
/// when the daemon starts again.
#[tokio::test]
async fn grants_that_fail() {
    let w = World::with(None, |nas| {
        nas.remove("state/registered.DownloadCenter");
        nas.write("state/refused", "alice\n");
    })
    .await;
    w.users(&["alice", "joe"]).await;
    let calls = w.round().await;
    assert_eq!(granted(&calls), ["administrators", "alice", "joe"].into());
    let pending = r#"[{"name":"alice","type":1}]"#;
    assert_eq!(w.meta("app_priv_pending").await, pending);
    for _ in 0..9 {
        let calls = w.round().await;
        assert_eq!((granted(&calls), changes(&calls)), (["alice"].into(), 1));
    }
    assert_eq!(w.meta("app_priv_tries").await, "10");
    assert_eq!(changes(&w.round().await), 1);
    assert_eq!(w.meta("app_priv_pending").await, "");
    assert_eq!(changes(&w.round().await), 0);
}

/// What is to be granted is written down before anything is granted, and when
/// that fails it is decided again.
#[tokio::test]
async fn the_first_grants_are_not_lost() {
    let w = World::with(None, |nas| nas.remove("state/registered.DownloadCenter")).await;
    w.users(&["alice"]).await;
    w.faults.fail_batches(1);
    let calls = w.round().await;
    assert_eq!(changes(&calls), 1, "{calls:?}");
    let calls = w.round().await;
    assert_eq!(granted(&calls), ["administrators", "alice"].into());
}

/// Every question starts a program, so none is asked while QTS's list stays
/// the same.
#[tokio::test]
async fn an_idle_nas_is_left_alone() {
    let list = "etc/config/nas_priv2.db";
    let w = World::with(None, |nas| nas.write(list, "1")).await;
    assert!(!w.round().await.is_empty());
    for _ in 0..9 {
        w.pass(60);
        assert_eq!(w.round().await, [""; 0]);
    }
    w.pass(60);
    assert_eq!(w.round().await.len(), 5);
    w.pass(60);
    w.nas.write(list, "changed");
    assert_eq!(w.round().await.len(), 5);
}

/// A QTS without application privileges: only administrators.
#[tokio::test]
async fn a_nas_without_privileges() {
    let w = World::with(None, |nas| nas.remove("sbin/appriv")).await;
    w.auth.keep_privileges().await;
    let access = w.auth.members(person("carol").admin().unwrap()).await;
    assert!(!access.available && !access.registered && access.groups.is_empty());
    let names: Vec<_> = access.members.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["admin", "carol"]);
}

#[tokio::test]
async fn the_members() {
    let w = World::with(None, |nas| {
        nas.rows("DownloadCenter", 2, "administrators:0:2:1\nfamily:0:2:1\n");
    })
    .await;
    w.session("alice-1", "192.0.2.1").await.unwrap();
    let access = w.auth.members(person("carol").admin().unwrap()).await;
    let text = r#"{"available":true,"registered":true,"members":[{"name":"admin","admin":true,"last_login_at":0},{"name":"alice","admin":false,"last_login_at":1800000000},{"name":"carol","admin":true,"last_login_at":0}],"groups":["administrators","family"]}"#;
    assert_eq!(json::string(&access).unwrap(), text);
    // Somebody is let in, which counts at once
    w.nas.calls();
    assert_eq!(
        w.auth
            .grant(person("carol").admin().unwrap(), "nobody")
            .await
            .unwrap_err(),
        "QTS account not found"
    );
    assert_eq!(w.nas.calls(), [""; 0]);
    w.auth
        .grant(person("carol").admin().unwrap(), "joe")
        .await
        .unwrap();
    w.nas.allow(&["alice", "joe"]);
    assert_eq!(w.nas.calls(), ["-A -n joe --app_name DownloadCenter"]);
    w.session("joe-1", "192.0.2.1").await.unwrap();
}
