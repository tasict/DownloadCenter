//! Which error a request gets, and what is written down about it.

use std::sync::atomic::Ordering;

use dcd_auth::{Admin, Principal, Session};
use serde_json::json;

use super::*;
use crate::{AdminSession, Answer, Call, Error, routes};

type Answered = Result<Answer, Error>;

/// A route of every kind, with a handler that says who came.
async fn world() -> World {
    async fn anyone(_: &(), by: &Principal, _: &mut Call) -> Answered {
        Ok(Answer::json(&json!({ "by": by.user() })))
    }
    async fn page(_: &(), by: Session<'_>, _: &mut Call) -> Answered {
        Ok(Answer::json(&json!({ "by": by.user() })))
    }
    async fn admin(_: &(), by: Admin<'_>, _: &mut Call) -> Answered {
        Ok(Answer::json(&json!({ "by": by.user() })))
    }
    async fn admin_page(_: &(), by: AdminSession<'_>, _: &mut Call) -> Answered {
        Ok(Answer::json(&json!({ "by": by.user() })))
    }
    async fn anybody(_: &(), (): (), _: &mut Call) -> Answered {
        Ok(Answer::json(&json!({ "by": null })))
    }
    World::attached(|api| {
        let nothing = Arc::new(());
        api.serve(routes::TASKS, &nothing, anyone);
        api.serve(routes::ADD_TASKS, &nothing, anyone);
        api.serve(routes::ACCOUNTS, &nothing, page);
        api.serve(routes::ADD_ACCOUNT, &nothing, page);
        api.serve(routes::SETTINGS, &nothing, admin);
        api.serve(routes::CHANGE_SETTINGS, &nothing, admin);
        api.serve(routes::IMPORT, &nothing, admin_page);
        api.serve(routes::LINE, &nothing, anybody);
    })
    .await
}

#[tokio::test]
async fn who_gets_in() {
    let w = world().await;
    let of_carol = w.token("carol", |_| {}).await;
    let settings = |token: &mut Token| {
        token.scopes = vec!["settings:read".into(), "settings:write".into()];
    };
    let settings = w.token("carol", settings).await;
    let bare = "Cookie: NAS_SID=carol-1\r\n";
    let all = [
        CAROL,
        bare,
        ALICE,
        "Cookie: NAS_SID=joe-1\r\n",
        "",
        &of_carol,
        &settings,
    ];
    for (route, answers) in [
        (
            "GET /tasks",
            [
                "200",
                "200",
                "200",
                "403 not_on_list",
                "401 not_signed_in",
                "200",
                "403 insufficient_scope",
            ],
        ),
        (
            "POST /tasks",
            [
                "200",
                "403 csrf",
                "200",
                "403 not_on_list",
                "401 not_signed_in",
                "403 insufficient_scope",
                "403 insufficient_scope",
            ],
        ),
        (
            "POST /accounts",
            [
                "200",
                "403 csrf",
                "200",
                "403 not_on_list",
                "401 not_signed_in",
                "403 session_required",
                "403 session_required",
            ],
        ),
        (
            "PUT /settings",
            [
                "200",
                "403 csrf",
                "403 admin_only",
                "403 not_on_list",
                "401 not_signed_in",
                "403 insufficient_scope",
                "200",
            ],
        ),
        (
            "POST /import",
            [
                "200",
                "403 csrf",
                "403 admin_only",
                "403 not_on_list",
                "401 not_signed_in",
                "403 session_required",
                "403 session_required",
            ],
        ),
        ("POST /line/x", ["200"; 7]),
        (
            // Nobody has made this one: the checks come first all the same
            "PUT /schedule",
            [
                "503 not_built_yet",
                "403 csrf",
                "403 admin_only",
                "403 not_on_list",
                "401 not_signed_in",
                "403 insufficient_scope",
                "503 not_built_yet",
            ],
        ),
    ] {
        let mut got = Vec::new();
        for who in all {
            got.push(w.call(who, route, "").await.short());
        }
        assert_eq!(got, answers, "{route}");
    }
    let answer = w.call(ALICE, "GET /tasks", "").await;
    assert_eq!(answer.json()["by"], "alice");
}

/// A token can be made that sees the tasks, but not what is in their files.
#[tokio::test]
async fn tokens_without_the_contents_of_files() {
    let w = World::new().await;
    let limited = w.token("alice", |token| token.no_file_content = true).await;
    let free = w.token("alice", |_| {}).await;
    for (path, answer) in [
        ("preview?file=0", "403 insufficient_scope"),
        ("archive?file=0", "403 insufficient_scope"),
        ("torrent", "403 insufficient_scope"),
        ("preview-info?file=0", "503 not_built_yet"),
        ("files", "503 not_built_yet"),
    ] {
        let line = format!("GET /tasks/x/{path}");
        assert_eq!(w.call(&limited, &line, "").await.short(), answer, "{path}");
        for who in [&free, ALICE] {
            assert_eq!(w.call(who, &line, "").await.short(), "503 not_built_yet");
        }
    }
}

/// A session id or a token in the address would be in the logs of every server
/// on the way: refused before anybody looks whether it is good.
#[tokio::test]
async fn nothing_secret_in_the_address() {
    let w = world().await;
    for query in [
        "sid=carol-1",
        "token=x",
        "a=1&access_token=",
        "%73id=x",
        "sid",
    ] {
        for who in ["", CAROL] {
            let answer = w.call(who, &format!("GET /tasks?{query}"), "").await;
            assert_eq!(answer.short(), "400 credentials_in_query", "{query}");
        }
    }
    for query in ["SID=x", "tokens=x", "a;sid=x"] {
        let answer = w.call(CAROL, &format!("GET /tasks?{query}"), "").await;
        assert_eq!(answer.short(), "200", "{query}");
    }
    assert!(
        w.server
            .asked()
            .iter()
            .all(|asked| asked.sid() == "carol-1")
    );
}

#[tokio::test]
async fn what_an_answer_looks_like() {
    let w = world().await;
    let answer = w.call("X-DC-Lang: TCH\r\n", "GET /tasks", "").await;
    assert_eq!(
        answer.body,
        "{\"error\":{\"code\":\"not_signed_in\",\"message\":\"請先登入。\"}}\n"
    );
    for (name, value) in [
        ("content-type", "application/json; charset=utf-8"),
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
    ] {
        assert_eq!(answer.header(name), Some(value));
    }
    let head = w.call(CAROL, "HEAD /tasks", "").await;
    assert_eq!((head.status, head.body.as_str()), (200, ""));
    assert_eq!(head.header("content-length"), Some("15"));
    let options = w.call(CAROL, "OPTIONS /tasks", "").await;
    assert_eq!(options.status, 405);
    assert_eq!(options.header("allow"), Some("GET, HEAD, POST"));
}

/// The HTTP library is stricter than 1.5.1 with what no browser sends as it is.
/// The NAS's web server passes a query on unchanged.
#[tokio::test]
async fn characters_in_a_query() {
    let w = world().await;
    for (query, status) in [
        (&b"%3Cx%3E"[..], 200),
        ("\u{e9}\u{5f71}".as_bytes(), 200),
        (b"{x}|[y]^`\\'", 200),
        (b"\"x\"", 400),
        (b"<x>", 400),
        (b"\xe9", 400),
    ] {
        let mut request = format!("GET {API}/tasks?q=").into_bytes();
        request.extend(query);
        let end = format!(" HTTP/1.1\r\nHost: nas\r\n{CAROL}Connection: close\r\n\r\n");
        request.extend(end.as_bytes());
        let answer = Reply::read(&w.raw(&request).await);
        assert_eq!(answer.status, status, "{}", query.escape_ascii());
    }
}

/// Calls with a token are counted by route, kind of client and error; those of
/// the page are not, and nothing out of a request becomes a name.
#[tokio::test]
async fn calls_with_a_token_are_counted() {
    let w = world().await;
    let token = w.token("carol", |_| {}).await;
    let curl = format!("{token}User-Agent: curl/8.7.1\r\n");
    w.call(&curl, "POST /tasks", "{}").await;
    assert_eq!(
        w.counted(),
        "api_client_curl=1 api_post_tasks=1 api_status_403=1"
    );
    let wrong = "Authorization: Bearer dct_nothere_abc\r\nUser-Agent: curl/8.7.1\r\n";
    w.call(wrong, "GET /tasks", "").await;
    assert_eq!(w.counted(), "api_status_401=1");
    for _ in 0..3 {
        w.call(&curl, "GET /tasks", "").await;
    }
    assert_eq!(w.counted(), "api_client_curl=3 api_get_tasks=3");
    w.call(CAROL, "GET /tasks", "").await;
    w.call(CAROL, "GET /me", "").await;
    w.call("", "GET /tasks", "").await;
    assert_eq!(w.counted(), "");
    let bot = format!("{token}User-Agent: MyBot/1.0 (secret)\r\n");
    w.call(&bot, "GET /tasks/9f86d081884c7d65/files", "").await;
    assert_eq!(
        w.counted(),
        "api_client_other=1 api_get_tasks_id_files=1 api_status_503=1"
    );
}

/// Every call with a good token is in the audit once, with its answer.
#[tokio::test]
async fn calls_with_a_token_are_audited() {
    let w = world().await;
    let token = w.token("alice", |_| {}).await;
    w.call(&token, "GET /tasks?limit=1", "").await;
    w.call(&token, "DELETE /tasks/a%20b", "").await;
    w.call(&token, "GET /tokens", "").await;
    w.auth.flush().await.unwrap();
    let audit = w.call(ALICE, "GET /tokens/audit", "").await.json();
    let mut lines: Vec<String> = audit["audit"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| format!("{} {} {}", entry["method"], entry["path"], entry["status"]))
        .collect();
    lines.sort();
    assert_eq!(
        lines,
        [
            "\"DELETE\" \"/DownloadCenter/api/v1/tasks/a b\" 403",
            "\"GET\" \"/DownloadCenter/api/v1/tasks\" 200",
            "\"GET\" \"/DownloadCenter/api/v1/tokens\" 403",
        ]
    );
}

/// Somebody who guesses is told off, and administrators hear of it once.
#[tokio::test]
async fn guesses_are_reported() {
    let w = world().await;
    let from = |address: &str| {
        format!(
            "X-DC-Auth: {SECRET}\r\nX-DC-Remote: {address}\r\n\
             Authorization: Bearer dct_aaaaaaaa_x\r\n"
        )
    };
    let mut answers = BTreeMap::<String, usize>::new();
    for _ in 0..22 {
        let answer = w.call(&from("192.0.2.1"), "GET /tasks", "").await;
        *answers.entry(answer.short()).or_default() += 1;
    }
    assert_eq!(
        format!("{answers:?}"),
        r#"{"401 token_invalid": 20, "429 rate_limited": 2}"#
    );
    w.call(&from("192.0.2.2"), "GET /tasks", "").await;
    let refused = |ip| {
        (
            "security.token_rejected",
            json!({ "ip": ip, "reason": "token_invalid" }),
        )
    };
    assert_eq!(w.events(), [refused("192.0.2.1"), refused("192.0.2.2")]);
}

/// The API of the official package is gone: its programs are to see that, not
/// the page, which other unknown paths get.
#[tokio::test]
async fn paths_of_the_official_package_are_gone() {
    let w = World::new().await;
    for line in [
        "GET =/DownloadCenter/downloadstation/V4/Task/Query",
        "POST =/DownloadCenter/downloadstation/V4/Misc/Login",
        "GET =/DownloadCenter/downloadstation/",
        "GET =/DownloadCenter/downloadstation",
        "POST =/DownloadCenter/downloadstation/V4/Task/AddUrl",
    ] {
        let answer = w.call("", line, "user=admin&pass=x").await;
        assert_eq!(answer.status, 404, "{line}");
        assert!(!answer.body.contains("the page"), "{line}");
    }
    let page = w.call("", "GET =/DownloadCenter/anything", "").await;
    assert_eq!((page.status, page.body.as_str()), (200, "<p>the page</p>"));
}

/// The address the NAS's web server passes on is believed only with the key.
#[tokio::test]
async fn addresses_need_the_key() {
    let w = world().await;
    let only = |token: &mut Token| token.ip_allow = Some(vec!["192.0.2.7".into()]);
    let token = w.token("carol", only).await;
    let ask = async |headers: &str| {
        let who = format!("{token}{headers}");
        w.call(&who, "GET /tasks", "").await.short()
    };
    let remote = "X-DC-Remote: 192.0.2.7\r\n";
    assert_eq!(
        ask(&format!("X-DC-Auth: {SECRET}\r\n{remote}")).await,
        "200"
    );
    for wrong in ["".to_owned(), format!("X-DC-Auth: {}\r\n", "0".repeat(32))] {
        let answer = ask(&format!("{wrong}{remote}")).await;
        assert_eq!(answer, "403 ip_not_allowed");
    }
}

#[tokio::test]
async fn it_says_whether_it_works() {
    let w = World::new().await;
    *w.desk.engines.lock().unwrap() = vec![
        an_engine("builtin", EngineKind::Urls, true),
        an_engine("libtorrent", EngineKind::Torrents, false),
    ];
    let answer = w.call("", "GET =/DownloadCenter/healthz", "").await;
    let mut health = answer.json();
    assert!(health["time"].as_i64().unwrap() > 1_700_000_000);
    health["time"] = 1.into();
    assert_eq!(
        health,
        json!({
            "engines": { "builtin": "up", "libtorrent": "down" },
            "ok": true,
            "time": 1,
            "version": "1.2.3",
        })
    );
    assert_eq!(answer.header("cache-control"), None);

    w.desk.hangs.store(true, Ordering::Relaxed);
    let answer = w.call("", "GET =/DownloadCenter/healthz", "").await;
    assert_eq!((answer.status, &answer.json()["ok"]), (503, &json!(false)));
}
