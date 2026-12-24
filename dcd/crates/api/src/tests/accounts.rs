//! What an account sees of itself, and what is counted about tokens.

use serde_json::json;

use super::*;

/// The name, scopes and more of a new token are counted as fixed names, once it
/// is there.
#[tokio::test]
async fn tokens_are_counted() {
    let w = World::new().await;
    let made = w
        .call(
            CAROL,
            "POST /tokens",
            r#"{"name":"Robert","scopes":["tasks:read","tasks:add","tasks:control","tasks:remove","stats:read","events:read"],"expires_days":90}"#,
        )
        .await
        .json();
    assert_eq!(
        w.counted(),
        "tok_by_admin=1 tok_created=1 tok_exp_90=1 tok_preset_full=1 tok_scope_events_read=1 \
         tok_scope_stats_read=1 tok_scope_tasks_add=1 tok_scope_tasks_control=1 \
         tok_scope_tasks_read=1 tok_scope_tasks_remove=1"
    );
    let id = made["token"]["id"].as_str().unwrap();
    assert_eq!(
        w.events(),
        [(
            "security.token_created",
            json!({ "token": id, "owner": "carol", "name": "Robert" }),
        )]
    );
    for (line, body, answer, counted) in [
        (
            format!("PATCH /tokens/{id}"),
            r#"{"expires_days":0}"#,
            "200",
            "tok_edited=1",
        ),
        (
            format!("POST /tokens/{id}/regenerate"),
            "{}",
            "200",
            "tok_regenerated=1",
        ),
        ("DELETE /tokens/tok_missing".into(), "", "200", ""),
        (format!("DELETE /tokens/{id}"), "", "200", "tok_revoked=1"),
        (
            format!("PATCH /tokens/{id}"),
            r#"{"name":"x"}"#,
            "404 not_found",
            "",
        ),
        (
            format!("POST /tokens/{id}/regenerate"),
            "{}",
            "404 not_found",
            "",
        ),
    ] {
        assert_eq!(w.call(CAROL, &line, body).await.short(), answer, "{line}");
        assert_eq!(w.counted(), counted, "{line}");
    }
    // Refused: not counted, nobody is told
    let body = r#"{"name":"x","scopes":["settings:write"]}"#;
    assert_eq!(
        w.call(ALICE, "POST /tokens", body).await.short(),
        "400 failed"
    );
    assert_eq!((w.counted(), w.events()), (String::new(), vec![]));
}

/// An administrator sees and ends the tokens of everybody, in person: not a
/// program in the page, nor a window that a link opened.
#[tokio::test]
async fn an_administrator_has_every_token_in_hand() {
    let w = World::new().await;
    w.token("alice", |_| {}).await;
    let ids = async |who: &str, line| {
        let answer = w.call(who, line, "").await.json();
        let tokens = answer["tokens"].as_array().unwrap().clone();
        let tokens = tokens.iter().map(|token| {
            assert!(token.get("secret_hash").is_none());
            assert_eq!(token["owner"], "alice");
            token["id"].as_str().unwrap().to_owned()
        });
        tokens.collect::<Vec<_>>()
    };
    let of_alice = ids(ALICE, "GET /tokens").await;
    assert_eq!(of_alice.len(), 1);
    let end = format!("DELETE /tokens/{}", of_alice[0]);
    assert!(ids(CAROL, "GET /tokens").await.is_empty());
    assert_eq!(ids(CAROL, "GET /tokens?all=1").await, of_alice);
    for via in ["webmcp", "link"] {
        let who = format!("{CAROL}X-DC-Via: {via}\r\n");
        assert!(ids(&who, "GET /tokens?all=1").await.is_empty(), "{via}");
        w.call(&who, &end, "").await;
        assert_eq!(ids(ALICE, "GET /tokens").await, of_alice, "{via}");
    }
    assert_eq!(w.call(CAROL, &end, "").await.json(), json!({ "ok": true }));
    assert!(ids(ALICE, "GET /tokens").await.is_empty());
    // Its owner can see who did it
    w.auth.flush().await.unwrap();
    let audit = w.call(ALICE, "GET /tokens/audit", "").await.json();
    assert_eq!(audit["audit"].as_array().unwrap().len(), 1);
    let entry = &audit["audit"][0];
    assert_eq!(entry["token_id"], of_alice[0]);
    assert_eq!(
        (&entry["method"], &entry["status"]),
        (&"DELETE".into(), &200.into())
    );
}

#[tokio::test]
async fn others_say_something_about_themselves() {
    let w = World::attached(|api| {
        api.tell_admins("v4_removed", |_, _| true.into());
        api.tell(
            "search",
            |by, language| json!({ "by": by.user(), "in": language.code() }),
        );
    })
    .await;
    let me = w.call(CAROL, "GET /me", "").await.json();
    assert_eq!(me["v4_removed"], true);
    let alice = format!("{ALICE}X-DC-Lang: GER\r\n");
    let me = w.call(&alice, "GET /me", "").await.json();
    assert_eq!(me.get("v4_removed"), None);
    assert_eq!(me["search"], json!({ "by": "alice", "in": "GER" }));
}

/// Notifications are in the language somebody uses the page in, which is only
/// what a person does.
#[tokio::test]
async fn the_language_of_a_person_is_kept() {
    let w = World::new().await;
    let ask = async |headers: &str| {
        let who = format!("{CAROL}{headers}");
        let me = w.call(&who, "GET /me", "").await.json();
        me["prefs"]["lang"].as_str().map(str::to_owned)
    };
    assert_eq!(ask("X-DC-Lang: JPN\r\nX-DC-Via: webmcp\r\n").await, None);
    let is = |code: &str| Some(code.to_owned());
    assert_eq!(ask("X-DC-Lang: jpn\r\n").await, is("JPN"));
    assert_eq!(ask("X-DC-Lang: GER\r\nX-DC-Via: link\r\n").await, is("JPN"));
    assert_eq!(ask("X-DC-Lang: xx\r\n").await, is("ENG"));
    assert_eq!(ask("").await, is("ENG"));
}

#[tokio::test]
async fn who_sees_all_tasks() {
    let w = World::new().await;
    let all = w.token("carol", |token| token.tasks = "all".into()).await;
    let own = w.token("carol", |_| {}).await;
    for (who, tasks) in [(CAROL, "all"), (ALICE, "own"), (&all, "all"), (&own, "own")] {
        let me = w.call(who, "GET /me", "").await.json();
        assert_eq!(me["tasks"], tasks, "{who}");
    }
}

/// A token learns of its limits before it runs into them.
#[tokio::test]
async fn what_a_token_may_not_do() {
    let w = World::new().await;
    let free = w.token("carol", |_| {}).await;
    let limited = w.token("carol", |token| token.no_file_content = true).await;
    for (who, limit) in [(&free, None), (&limited, Some(&json!(true)))] {
        let me = w.call(who, "GET /me", "").await.json();
        assert_eq!(me["token"].get("no_file_content"), limit);
    }
}

#[tokio::test]
async fn numbers_are_those_of_the_tasks_one_sees() {
    let w = World::new().await;
    *w.desk.engines.lock().unwrap() = vec![an_engine("builtin", EngineKind::Urls, true)];
    let mut stats = w.call(CAROL, "GET /stats", "").await.json();
    for folder in stats["folders"].as_array_mut().unwrap() {
        assert!(folder["free"].is_i64());
        folder["free"] = 0.into();
    }
    assert_eq!(
        stats,
        json!({
            "down_rate": 11,
            "up_rate": 0,
            "downloading": 2,
            "engines": { "builtin": "up" },
            "folders": [{ "path": "Download", "free": 0 }, { "path": "Media", "free": 0 }],
            "schedule": { "enabled": false, "mode": "full" },
        })
    );
    let stats = w.call(ALICE, "GET /stats", "").await.json();
    assert_eq!(
        (&stats["down_rate"], &stats["downloading"]),
        (&1.into(), &1.into())
    );
    assert_eq!(stats["folders"][0]["path"], "homes/alice/Download");
    assert_eq!(stats.get("engines"), None);
    let of_carol = w.token("carol", |token| token.scopes = vec!["stats:read".into()]);
    let stats = w.call(&of_carol.await, "GET /stats", "").await.json();
    assert_eq!(stats["down_rate"], 10, "a token for one's own tasks");
}

/// The widget of a user, who is counted once a day for each of its forms.
#[tokio::test]
async fn the_widget_of_deskpane() {
    let w = World::new().await;
    for (query, counted) in [
        ("size=l&show=all", "wdg_queue_desktop=1 wdg_queue_l=1"),
        ("size=l&shell=phone", "wdg_queue_phone=1"),
        ("size=x", "wdg_queue_m=1"),
        ("size=l", ""),
    ] {
        let line = format!("GET /widget/queue?{query}");
        let reply = w.call(ALICE, &line, "").await;
        let expected = json!({
            "open": "/DownloadCenter/#tasks", "refresh": 60, "empty": "No downloads yet",
        });
        assert_eq!(reply.json(), expected, "{query}");
        assert_eq!(w.counted(), counted, "{query}");
    }
}
