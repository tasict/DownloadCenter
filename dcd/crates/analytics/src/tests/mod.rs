#![allow(clippy::unwrap_used)]

#[path = "../../../trackers/src/tests/server.rs"]
mod server;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use dcd_auth::Scope;
use dcd_core::{EventRecord, EventTask, Journal, KindSettings, Settings};
use dcd_engine::Caps;
use dcd_net::{Net, Roots};
use dcd_qts::{Place, Qts};
use dcd_store::{AccountRow, Batch, ChannelRow, NewEvent, Store, TaskRow, TokenRow, TokenUse};
use serde_json::{Value, json};

use crate::report::{Failure, Failures};
use crate::*;
use server::{Answer, Server, net};

const HOSTERS: [&str; 6] = [
    "site",
    "cookies",
    "1fichier",
    "rapidgator",
    "realdebrid",
    "alldebrid",
];
const CHANNELS: [&str; 3] = ["telegram", "line", "webhook"];

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let folder = format!("dcd-analytics-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        Folder(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn facts() -> Facts {
    Facts {
        settings: Arc::default(),
        torrents: false,
        urls: None,
        search: None,
    }
}

fn setup(folder: &Folder, store: &Store) -> Setup {
    Setup {
        net: Net::new(Roots::load(&folder.0.join("none"))),
        store: store.clone(),
        qts: Qts::new(Place {
            root: folder.0.clone(),
            ..Place::default()
        }),
        data: folder.0.clone(),
        version: "1.2.3",
        arch: "x86_64".to_owned(),
        keys: None,
        hosters: &HOSTERS,
        channels: &CHANNELS,
        facts: Box::new(facts),
    }
}

/// With an installation that has nothing yet, of which no report is sent.
async fn open(folder: &Folder) -> (Analytics, Store) {
    let store = Store::open(&folder.0.join("dc.db")).unwrap();
    let analytics = Analytics::open(setup(folder, &store)).await.unwrap();
    (analytics, store)
}

impl Analytics {
    fn sums(&self) -> BTreeMap<String, i64> {
        self.counted().counts.clone()
    }

    fn sum(&self, name: &str) -> i64 {
        self.sums().get(name).copied().unwrap_or(0)
    }
}

fn counts<const N: usize>(counts: [(&str, i64); N]) -> BTreeMap<String, i64> {
    let counts = counts.map(|(name, count)| (name.to_owned(), count));
    counts.into_iter().collect()
}

fn events(requests: &[Value]) -> Vec<&Value> {
    let events = requests.iter().map(|r| r["events"].as_array().unwrap());
    events.flatten().collect()
}

/// Whatever was counted, each request is one the receiving side takes, and
/// nothing is missing.
#[tokio::test]
async fn requests_keep_to_the_limits() {
    let folder = Folder::new();
    let (analytics, _) = open(&folder).await;
    let mut many = BTreeMap::new();
    for n in 0..300 {
        many.insert(format!("ui_k{n:03}"), n + 1);
        many.insert(format!("add_k{n:03}"), 1);
    }
    let requests = analytics.requests(&many, 1_700_000_000).await.unwrap();
    assert!(requests.len() > 24);
    for request in &requests {
        assert_eq!(request["client_id"].as_str().unwrap().len(), 32);
        let about = request["user_properties"].as_object().unwrap();
        assert_eq!(about["app_version"]["value"], "1.2.3");
        assert_eq!(about["arch"]["value"], "x86_64");
        for (name, value) in about {
            assert!(name.len() <= 24 && value["value"].as_str().unwrap().len() <= 36);
        }
        let events = request["events"].as_array().unwrap();
        assert!((1..=25).contains(&events.len()));
        for event in events {
            assert!(names::is_name(event["name"].as_str().unwrap()));
            let params = event["params"].as_object().unwrap();
            assert_eq!(params["engagement_time_msec"], 1);
            assert_eq!(params["session_id"], 1_700_000_000);
            for (name, value) in params {
                assert!(names::is_name(name));
                assert!(value.is_i64() || value.is_u64() || value.as_str().unwrap().len() <= 40);
            }
        }
    }
    let all = events(&requests);
    let of = |name| all.iter().filter(move |event| event["name"] == name);
    assert_eq!(of("usage").count(), 600);
    let k299 = of("usage").find(|event| event["params"]["key"] == "ui_k299");
    let expected = json!({
        "engagement_time_msec": 1, "session_id": 1_700_000_000,
        "group": "ui", "key": "ui_k299", "n": 300,
    });
    assert_eq!(k299.unwrap()["params"], expected);
    assert_eq!(all[0]["name"], "heartbeat");
    assert_eq!(all[1]["name"], "install");
}

/// The page can only add to counters it has, and not much at once.
#[tokio::test(start_paused = true)]
async fn clicks_are_known_names() {
    let folder = Folder::new();
    let (analytics, _) = open(&folder).await;
    let sent = counts([
        ("tab_peers", 3),
        ("lang_ENG", 1),
        ("lang_XX", 1),
        ("lang_eng", 1),
        ("/share/Download/secret.mkv", 1),
        ("ui_evil", 1),
        ("sort_eta", 1000),
        ("tab_log", -5),
        ("search_run", 3),
        ("search_q_private", 1),
        ("private keyword", 1),
        ("skill_download", 1),
    ]);
    analytics.clicks("alice", &sent);
    let expected = counts([
        ("ui_tab_peers", 3),
        ("ui_lang_eng", 1),
        ("ui_sort_eta", 50),
        ("ui_search_run", 3),
        ("ui_skill_download", 1),
    ]);
    assert_eq!(analytics.sums(), expected);
    // Too soon, but only for the same account
    analytics.clicks("alice", &counts([("tab_log", 1)]));
    assert_eq!(analytics.sums(), expected);
    analytics.clicks("bob", &counts([("tab_log", 1)]));
    assert_eq!(analytics.sum("ui_tab_log"), 1);
}

/// All names that the page can count, whatever is added to them.
#[test]
fn names_of_the_page() {
    // Those of 1.5.1
    assert_eq!(names::OF_THE_PAGE.len(), 84);
    for name in names::OF_THE_PAGE {
        assert!(names::is_name(&names::of_the_page(name).unwrap()), "{name}");
    }
    let page = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../shared/web/js");
    let mut used = 0;
    for file in fs::read_dir(page).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "js") {
            let text = fs::read_to_string(&path).unwrap();
            for call in text.split("DC.track('").skip(1) {
                let (name, rest) = call.split_once('\'').unwrap();
                // The others put a name together
                if rest.starts_with(')') {
                    let known = names::of_the_page(name).is_some();
                    assert!(known, "{name} in {}", path.display());
                    used += 1;
                }
            }
        }
    }
    assert!(used > 30, "{used}");
}

fn event(kind: &str, task: Value, data: Value) -> EventRecord {
    let task: EventTask = serde_json::from_value(task).unwrap();
    EventRecord {
        id: 1,
        kind: kind.to_owned(),
        time: String::new(),
        owner: "alice".to_owned(),
        task: Some(task),
        data: data.as_object().cloned(),
    }
}

/// Text that comes from somebody never becomes a name.
#[tokio::test]
async fn events_without_what_they_say() {
    let folder = Folder::new();
    let (analytics, _) = open(&folder).await;
    let url = json!({ "id": "x", "name": "secret.mkv", "kind": "url" });
    for code in [
        "/share/x y",
        "dl_6",
        "Secret",
        "a_code_that_is_far_too_long",
    ] {
        let data = json!({ "error": { "code": code, "message": "secret" } });
        let failed = event("task.failed", url.clone(), data);
        analytics.happened(&failed).await;
    }
    let torrent = json!({ "id": "x", "kind": "torrent", "size": 3 << 20 });
    let dead = json!({ "waiting_secs": 259_200, "reason": "no_seeders" });
    for (kind, data) in [
        ("task.completed", Value::Null),
        ("task.likely_dead", dead),
        ("task.seeding_finished", json!({ "ratio": 1 })),
        ("task.merged", json!({ "source": "secret" })),
        ("task.removed", Value::Null),
        ("secret", Value::Null),
    ] {
        analytics
            .happened(&event(kind, torrent.clone(), data))
            .await;
    }
    let expected = counts([
        ("res_failed", 4),
        ("res_err_dl_6", 1),
        ("res_done", 1),
        ("res_done_bt", 1),
        ("res_mb", 3),
        ("res_likely_dead", 1),
        ("res_seeded", 1),
        ("add_merged", 1),
    ]);
    assert_eq!(analytics.sums(), expected);
    let requests = analytics.requests(&analytics.sums(), 1).await.unwrap();
    let requests = Value::from(requests).to_string().to_lowercase();
    assert!(!requests.contains("secret") && !requests.contains("share"));
}

/// How a task came, read from the table of events as the daemon does.
#[tokio::test]
async fn added_tasks() {
    let folder = Folder::new();
    let (analytics, store) = open(&folder).await;
    let journal = Journal::new(store.clone());
    let mut batch = Batch::new();
    for (id, source, added, caller, hoster) in [
        ("1", "HTTPS://u:p@host/secret", "url", "", ""),
        ("2", "sftp://host/a", "url", "API: my secret token", ""),
        ("3", "gopher://host/a", "url", "Qget 2.0", ""),
        ("4", "https://host/a", "url", "AI agent", "1fichier"),
        ("5", "https://host/a", "url", "Link", "gdrive"),
        ("6", "https://host/a", "url", "Link x", "/share/x"),
        ("7", "magnet:?xt=secret", "magnet", "Chat", ""),
        ("8", "", "torrent", "Deskpane", ""),
        ("9", "", "import", "Download Center", ""),
        ("gone", "", "url", "", ""),
    ] {
        if id != "gone" {
            batch.put_task(TaskRow {
                hash: id.to_owned(),
                kind: if added == "url" { "http" } else { "bt" }.to_owned(),
                source: source.to_owned(),
                caller: caller.to_owned(),
                options: json!({ "hoster": hoster }).to_string(),
                ..TaskRow::default()
            });
        }
        let data = json!({ "task": { "id": id }, "data": { "source": added } });
        batch.add_event(NewEvent {
            kind: "task.added".to_owned(),
            task: id.to_owned(),
            data: data.to_string(),
            ..NewEvent::default()
        });
    }
    store.write(batch).await.unwrap();
    // The first one was there before
    let events = journal.after(0);
    let watch = tokio::spawn({
        let analytics = analytics.clone();
        async move { analytics.watch(events).await }
    });
    let expected = counts([
        ("add_https", 4),
        ("add_sftp", 1),
        ("add_other", 1),
        ("add_magnet", 1),
        ("add_torrent", 1),
        ("add_import", 1),
        ("add_hoster_1fichier", 1),
        ("add_hoster_gdrive", 1),
        ("add_hoster_other", 1),
        ("add_via_ui", 1),
        ("add_via_api", 1),
        ("add_via_other", 2),
        ("add_via_webmcp", 1),
        ("add_via_link", 1),
        ("add_via_chat", 1),
        ("add_via_widget", 1),
    ]);
    let end = Instant::now() + Duration::from_secs(20);
    while analytics.sums() != expected && Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(analytics.sums(), expected);
    drop(journal);
    watch.await.unwrap();
}

/// Others count in their own groups only, and nobody counts while it is off.
#[tokio::test]
async fn counted_by_others() {
    let folder = Folder::new();
    let (analytics, _) = open(&folder).await;
    let count = analytics.counter();
    let names = [
        "api_get_tasks",
        "tok_created",
        "ui_session",
        "/share/x",
        "add_https",
        "v4_task_query",
        "api_Get",
        "api_with a space",
    ];
    names.into_iter().for_each(|name| count(name));
    let expected = counts([("api_get_tasks", 1), ("tok_created", 1)]);
    assert_eq!(analytics.sums(), expected);
    analytics.choose(false).await.unwrap();
    names.into_iter().for_each(|name| count(name));
    analytics.clicks("alice", &counts([("session", 1)]));
    assert_eq!(analytics.sums(), counts([]));
}

/// Each group reaches the report under its name, others do not: 1.4.5 counted
/// `v4`.
#[tokio::test]
async fn groups_of_a_report() {
    let folder = Folder::new();
    let (analytics, _) = open(&folder).await;
    let counted = counts([
        ("tok_created", 1),
        ("api_get_tasks", 3),
        ("v4_task_query", 2),
        ("chat_add", 1),
        ("wdg_queue_l", 1),
        ("zz_x", 1),
        ("ui_session", 0),
        ("ui_A b", 1),
    ]);
    let requests = analytics.requests(&counted, 1).await.unwrap();
    let mut found = BTreeMap::new();
    for event in events(&requests) {
        let params = &event["params"];
        let text = |key: &str| params[key].as_str().unwrap().to_owned();
        match event["name"].as_str().unwrap() {
            "usage" => {
                found.insert(text("key"), text("group"));
            }
            "state" => assert_eq!(text("group"), "st"),
            _ => assert_eq!(params["key"], Value::Null),
        }
    }
    let expected = [
        ("api_get_tasks", "api"),
        ("chat_add", "chat"),
        ("tok_created", "tok"),
        ("wdg_queue_l", "wdg"),
    ];
    let expected = expected.map(|(key, group)| (key.to_owned(), group.to_owned()));
    assert_eq!(found, BTreeMap::from(expected));
}

/// The choice and the counts are there after a new start, and turning it off
/// forgets what was counted.
#[tokio::test]
async fn the_choice_stays() {
    let folder = Folder::new();
    let (analytics, store) = open(&folder).await;
    let choice = |enabled, asked| Choice { enabled, asked };
    let again = || Analytics::open(setup(&folder, &store));
    assert_eq!(analytics.choice(), choice(true, false));
    assert_eq!(again().await.unwrap().0.id, analytics.0.id);

    analytics.add("ui_session", 2);
    analytics.save().await;
    assert_eq!(again().await.unwrap().sum("ui_session"), 2);

    let off = analytics.choose(false).await.unwrap();
    assert_eq!(off, choice(false, true));
    assert_eq!(analytics.sums(), counts([]));
    let next = again().await.unwrap();
    assert_eq!((next.choice(), next.sums()), (off, counts([])));

    let on = next.choose(true).await.unwrap();
    assert_eq!(on, choice(true, true));
    assert_eq!(again().await.unwrap().choice(), on);
    assert_eq!(
        serde_json::to_value(on).unwrap(),
        json!({ "enabled": true, "asked": true })
    );
}

/// What was counted by 1.5.1, and what cannot be read.
#[tokio::test]
async fn notes_of_before() {
    let folder = Folder::new();
    let (analytics, store) = open(&folder).await;
    for (kept, expected) in [
        (r#"{"api_get_tasks":3,"ui_session":1}"#, 3),
        ("", 0),
        ("nonsense", 0),
    ] {
        let mut batch = Batch::new();
        batch.set_meta("analytics_counts", kept);
        batch.set_meta("analytics_id", "0123456789abcdef0123456789abcdef");
        store.write(batch).await.unwrap();
        let next = Analytics::open(setup(&folder, &store)).await.unwrap();
        assert_eq!(next.sum("api_get_tasks"), expected);
        assert_eq!(next.0.id, "0123456789abcdef0123456789abcdef");
    }
    assert_ne!(analytics.0.id, "0123456789abcdef0123456789abcdef");
}

/// Nothing goes out unless somebody agreed, once a day, and only when there is
/// somewhere to send it to.
#[tokio::test]
async fn when_a_report_is_due() {
    let folder = Folder::new();
    let (analytics, store) = open(&folder).await;
    let keys = Some(Keys {
        measurement_id: "G-TEST",
        secret: "secret",
    });
    analytics.choose(true).await.unwrap();
    assert!(!analytics.is_due().await, "nowhere to send it to");

    let with_keys = || {
        Analytics::open(Setup {
            keys,
            ..setup(&folder, &store)
        })
    };
    let mut batch = Batch::new();
    batch.set_meta(ASKED, "");
    store.write(batch).await.unwrap();
    assert!(!with_keys().await.unwrap().is_due().await, "not asked yet");
    analytics.choose(false).await.unwrap();
    assert!(!with_keys().await.unwrap().is_due().await, "off");
    analytics.choose(true).await.unwrap();
    let ready = with_keys().await.unwrap();
    for (sent, due) in [
        (0, true),
        (unix_time() - DAY - 5, true),
        (unix_time() - DAY + 60, false),
        (unix_time(), false),
        // The clock was put back
        (unix_time() + 1000, true),
    ] {
        let mut batch = Batch::new();
        batch.set_meta(SENT, sent.to_string());
        store.write(batch).await.unwrap();
        assert_eq!(ready.is_due().await, due, "{sent}");
    }
}

/// A report takes what it has out of the counts, and the next one says that
/// there is a new version.
#[tokio::test]
async fn after_a_report() {
    let folder = Folder::new();
    fs::write(folder.0.join("analytics_dryrun"), "").unwrap();
    let (analytics, store) = open(&folder).await;
    analytics.add("ui_session", 2);
    analytics.choose(true).await.unwrap();
    assert!(analytics.is_due().await);
    analytics.send().await.unwrap();
    assert_eq!(analytics.sums(), counts([]));
    assert!(!analytics.is_due().await);

    let next = Setup {
        version: "1.3.0",
        ..setup(&folder, &store)
    };
    let next = Analytics::open(next).await.unwrap();
    let requests = next.requests(&counts([]), 1).await.unwrap();
    let upgrade = events(&requests)[1].clone();
    assert_eq!(upgrade["name"], "upgrade");
    assert_eq!(upgrade["params"]["from_version"], "1.2.3");
    for (before, second) in [("1.3.0", "state"), ("secret", "state"), ("", "install")] {
        let mut batch = Batch::new();
        batch.set_meta(VERSION, before);
        store.write(batch).await.unwrap();
        let requests = next.requests(&counts([]), 1).await.unwrap();
        assert_eq!(events(&requests)[1]["name"], second, "{before:?}");
    }
}

/// How things are set up: how many, never which.
#[tokio::test]
async fn the_state() {
    let folder = Folder::new();
    let (_, store) = open(&folder).await;
    let now = unix_time();
    let mut batch = Batch::new();
    for (id, owner, scopes, used) in [
        (
            "1",
            "alice",
            vec!["tasks:read", "tasks:add"],
            now - 3 * 3600,
        ),
        (
            "2",
            "alice",
            vec!["tasks:read", "files:delete"],
            now - 60 * DAY,
        ),
        ("3", "bob", vec!["stats:read"], 0),
        ("4", "bob", vec!["tasks:read_all"], now - 2 * DAY),
    ] {
        batch.add_token(TokenRow {
            id: id.to_owned(),
            owner: owner.to_owned(),
            name: "secret".to_owned(),
            secret_hash: id.to_owned(),
            scopes: json!(scopes).to_string(),
            tasks: "own".to_owned(),
            folders: "[]".to_owned(),
            sources: "[]".to_owned(),
            ip_allow: "[]".to_owned(),
            expires_at: 0,
            rate_limit: 120,
            created_at: 1,
            last_used_at: 0,
            last_used_ip: String::new(),
            use_count: 0,
        });
        batch.token_used(TokenUse {
            token_id: id.to_owned(),
            time: used,
            ip: String::new(),
            count: 1,
        });
    }
    for (id, removed_at, kind) in [("a", 0, "bt"), ("b", 0, "http"), ("c", 5, "bt")] {
        batch.put_task(TaskRow {
            hash: id.to_owned(),
            kind: kind.to_owned(),
            removed_at,
            ..TaskRow::default()
        });
    }
    for (id, service, operate) in [("1", "line", true), ("2", "line", false), ("3", "x", false)] {
        batch.put_channel(ChannelRow {
            id: id.to_owned(),
            service: service.to_owned(),
            operate,
            owner: String::new(),
            name: String::new(),
            config: "{}".to_owned(),
            events: "[]".to_owned(),
            scope: String::new(),
            quiet: String::new(),
            digest: 0,
            template: String::new(),
            enabled: true,
            fail_count: 0,
            state: "{}".to_owned(),
            created_at: 1,
        });
    }
    batch.put_account(AccountRow {
        id: "1".to_owned(),
        kind: "cookies".to_owned(),
        owner: "alice".to_owned(),
        host: "secret".to_owned(),
        username: "secret".to_owned(),
        enabled: true,
        info: "{}".to_owned(),
        created_at: 1,
    });
    batch.sign_in("alice", "admin", true, now);
    batch.sign_in("bob", "user", false, now);
    store.write(batch).await.unwrap();

    let mut settings = Settings {
        move_dir: "/share/secret".to_owned(),
        auto_remove: "seeded".to_owned(),
        ftp: KindSettings {
            max_up: 5,
            ..KindSettings::default()
        },
        ..Settings::default()
    };
    settings.torrent.dht = true;
    settings.torrent.peer_mode = 2;
    settings.proxy.bt = "secret".to_owned();
    let settings = Arc::new(settings);
    let known = Setup {
        facts: Box::new(move || Facts {
            settings: settings.clone(),
            torrents: true,
            urls: Some(Caps {
                sftp: true,
                ..Caps::default()
            }),
            search: Some(Sources {
                enabled: 5,
                custom: 2,
                torznab: 1,
                programs: 3,
            }),
        }),
        ..setup(&folder, &store)
    };
    let known = Analytics::open(known).await.unwrap().state().await.unwrap();
    let expected = [
        ("st_users", 2),
        ("st_admins", 1),
        ("st_tasks", 2),
        ("st_tasks_bt", 1),
        ("st_tokens", 4),
        ("st_tokens_1d", 1),
        ("st_tokens_30d", 2),
        ("st_token_owners", 2),
        ("st_tok_tasks_read", 2),
        ("st_tok_tasks_add", 1),
        ("st_tok_files_delete", 1),
        ("st_tok_stats_read", 1),
        ("st_tok_settings_write", 0),
        ("st_channels", 3),
        ("st_chat_ops", 1),
        ("st_ch_line", 2),
        ("st_ch_telegram", 0),
        ("st_acct_cookies", 1),
        ("st_acct_site", 0),
        ("st_schedule", 0),
        ("st_speed_limit", 1),
        ("st_move_default", 1),
        ("st_auto_remove", 2),
        ("st_proxies", 0),
        ("st_proxy_bt", 1),
        ("st_dht", 1),
        ("st_peer_mode", 2),
        ("st_bt_engine", 1),
        ("st_url_ftp", 0),
        ("st_url_sftp", 1),
        ("st_search_sources", 5),
        ("st_search_custom", 2),
        ("st_search_torznab", 1),
        ("st_search_code", 3),
    ];
    for (name, value) in expected {
        assert_eq!(known.get(name), Some(&value), "{name}");
    }
    assert_eq!(known.get("st_ch_x"), None);
    assert!(known.keys().all(|name| names::is_name(name)), "{known:?}");
    // Without an engine or the search nothing is said about them
    let less = Analytics::open(setup(&folder, &store)).await.unwrap();
    let less = less.state().await.unwrap();
    assert_eq!(less["st_bt_engine"], 0);
    assert!(!less.contains_key("st_url_ftp") && !less.contains_key("st_search_code"));
    // As many as 1.5.1 has with all services and hosters
    assert_eq!(
        known.len() - Scope::ALL.len(),
        30 + CHANNELS.len() + HOSTERS.len()
    );
}

/// What is sent, and that nothing is lost when it does not arrive. The log
/// never has the address, in which the secret is.
#[tokio::test]
async fn sending() {
    let folder = Folder::new();
    let store = Store::open(&folder.0.join("dc.db")).unwrap();
    let status = Arc::new(AtomicU32::new(200));
    let answers = status.clone();
    let receiver =
        Server::start(move |_| Answer::new(answers.load(Ordering::Relaxed) as u16, &[], "said"));
    let receiver = receiver.await;
    let gone = "http://127.0.0.1:1/collect";
    let to = |address: &str| {
        let keys = Some(Keys {
            measurement_id: "G-TEST",
            secret: "se cret",
        });
        let setup = Setup {
            keys,
            net: net(&[]),
            ..setup(&folder, &store)
        };
        Analytics::sending(setup, address.to_owned().leak(), false)
    };
    let analytics = to(&receiver.url("/mp/collect")).await.unwrap();
    analytics.add("ui_session", 2);
    analytics.send().await.unwrap();
    assert_eq!(analytics.sums(), counts([]));
    let asked = receiver.asked();
    // More than 25 events
    assert!(asked.len() > 1);
    let mut events = Vec::new();
    for asked in asked {
        assert_eq!(asked.method, "POST");
        assert_eq!(
            asked.target,
            "/mp/collect?measurement_id=G-TEST&api_secret=se+cret"
        );
        assert_eq!(asked.header("user-agent"), Some("DownloadCenter/1.2.3"));
        assert_eq!(asked.header("content-type"), Some("application/json"));
        let body: Value = serde_json::from_str(&asked.body).unwrap();
        assert_eq!(body["client_id"], analytics.0.id);
        events.extend(body["events"].as_array().unwrap().clone());
    }
    let session = events.iter().find(|e| e["params"]["key"] == "ui_session");
    assert_eq!(session.unwrap()["params"]["n"], 2);

    let mut batch = Batch::new();
    batch.set_meta(SENT, "5");
    store.write(batch).await.unwrap();
    status.store(500, Ordering::Relaxed);
    for analytics in [analytics, to(gone).await.unwrap()] {
        analytics.add("ui_session", 3);
        let why = analytics.send().await.unwrap_err().to_string();
        assert!(why.starts_with("send: "), "{why}");
        assert!(!why.contains("cret") && !why.contains("TEST"), "{why}");
        assert_eq!(analytics.sum("ui_session"), 3);
        let sent = store.read(|db| db.meta(SENT)).await.unwrap();
        assert_eq!(sent.as_deref(), Some("5"));
    }
}

/// It is logged when reports begin to fail, once a day after that, and when
/// they go through again: not every half an hour.
#[test]
fn failures_in_the_log() {
    let start = Instant::now();
    let later = |hours: u64| start + Duration::from_secs(hours * 3600);
    let mut failures = Failures::default();
    let mut lines = Vec::new();
    for checks in 0..96 {
        let now = start + Duration::from_secs(checks * 1800);
        lines.extend(failures.another(&Failure::Status(503), now));
    }
    assert_eq!(
        lines,
        [
            "send: HTTP 503 (logged again once a day while it fails)",
            "still failing: send: HTTP 503"
        ]
    );
    assert_eq!(failures.over().unwrap(), "sent again");
    assert_eq!(failures.over(), None);
    let line = failures.another(&Failure::Status(503), later(49)).unwrap();
    assert!(!line.contains("still"));
}

#[test]
fn versions_and_properties() {
    for version in ["1.5.1", "2.0.0-rc1", "10.20.30", "1.2.3.4", "1.2.3+b"] {
        assert!(names::is_version(version), "{version}");
    }
    for version in [
        "",
        "1",
        "1.2",
        "1..3",
        "1.2.",
        "v1.2.3",
        "1.2.3 x",
        "1.2.3-RC",
        "1.2.3-aaaaaaaaaaaaaaaaaa",
        ".1.2.3",
        "1.2.x",
    ] {
        assert!(!names::is_version(version), "{version}");
    }
    assert!(names::is_property("TS-x73 A+_1.0"));
    assert!(!names::is_property("") && !names::is_property("a/b") && !names::is_property("é"));
    assert!(!names::is_property(&"a".repeat(37)));
}
