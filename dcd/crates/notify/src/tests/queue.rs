//! What is sent when, how often, and when no more.

use super::*;
use crate::outgoing::{Config, sign};
use crate::telegram;
use dcd_net::{Profile, Proxies, ProxyKind};

/// A service that answers with an error and something that is nobody's business.
fn broken(_: &Asked) -> Answer {
    Answer::new(500, &[], "secret text")
}

#[tokio::test]
async fn webhook() {
    let world = World::new().await;
    world.webhook(|_| {}).await;
    let event = world.emit("task.completed", "carol").await;
    world.send().await;
    let [asked] = &world.server.asked()[..] else {
        panic!("{:?}", world.server.asked());
    };
    assert_eq!(asked.header("x-dc-event"), Some("task.completed"));
    assert_eq!(asked.header("x-dc-delivery").unwrap().len(), 24);
    let signature = sign("s3cret", world.now(), asked.body.as_bytes());
    assert_eq!(asked.header("x-dc-signature"), Some(&*signature));
    let body = body(asked);
    assert_eq!(body["type"], "task.completed");
    assert_eq!(body["id"], event.id);
    assert_eq!(body["task"]["name"], "debian \"13\".iso");
}

#[tokio::test]
async fn retries_and_gives_up() {
    let world = World::with(broken).await;
    let id = world.webhook(|channel| channel.name = "home".into()).await;
    world.emit("task.failed", "carol").await;
    world.send().await;
    for (tried, delay) in [60, 300, 1800, 7200, 21600].into_iter().enumerate() {
        let [row] = &world.deliveries(&id).await[..] else {
            panic!();
        };
        assert_eq!(row.status, "pending");
        assert_eq!(row.attempt, tried as i64 + 1);
        assert_eq!(row.next_at, world.now() + delay);
        world.time.advance(delay as u64 - 1);
        world.send().await;
        assert_eq!(world.server.count(), tried + 1, "too early");
        world.time.advance(1);
        world.send().await;
        assert_eq!(world.server.count(), tried + 2);
    }
    let [row] = &world.deliveries(&id).await[..] else {
        panic!();
    };
    assert_eq!((row.status.as_str(), row.attempt), ("failed", 6));
    // Every attempt has the same id
    let asked = world.server.asked();
    let ids = asked
        .iter()
        .map(|asked| asked.header("x-dc-delivery").unwrap());
    assert!(ids.clone().all(|id| id == row.delivery) && ids.count() == 6);

    for _ in 0..20 {
        world.emit("task.failed", "carol").await;
    }
    world.send().await;
    let channel = world.row(&id).await;
    assert_eq!((channel.enabled, channel.fail_count), (false, 20));
    // What waited is not sent any more
    assert_eq!(world.server.count(), 20);
    let rows = world.deliveries(&id).await;
    assert!(rows.iter().any(|row| row.status == "cancelled"));
    let emitted = world.tasks.emitted.lock().unwrap().clone();
    let [(kind, owner, data)] = &emitted[..] else {
        panic!("{emitted:?}");
    };
    assert_eq!(
        (kind.as_str(), owner.as_str()),
        ("notify.disabled", "carol")
    );
    let want = json!({ "channel": "home", "service": "webhook", "error": "HTTP 500" });
    assert_eq!(Value::from(data.clone()), want);
}

#[tokio::test]
async fn a_success_starts_the_count_anew() {
    let answers = Mutex::new(vec![200, 500, 500]);
    let world = World::with(move |_| {
        let status = answers.lock().unwrap().pop().unwrap();
        Answer::new(status, &[], "")
    })
    .await;
    let id = world.webhook(|_| {}).await;
    for fails in [1, 2, 0] {
        world.emit("task.failed", "carol").await;
        world.send().await;
        assert_eq!(world.row(&id).await.fail_count, fails);
    }
}

/// A channel is told that another one of the same account was switched off,
/// whatever it was told to say, and with digests at once.
#[tokio::test]
async fn others_say_that_a_channel_is_off() {
    let world = World::new().await;
    let quiet = |channel: &mut Channel| {
        channel.events.clear();
        channel.digest = 60;
    };
    let id = world.webhook(quiet).await;
    let data = json!({ "data": { "channel": "home", "error": "HTTP 500" } });
    world
        .emit_data("notify.disabled", "carol", data.clone())
        .await;
    world.emit_data("notify.disabled", "alice", data).await;
    world.send().await;
    assert_eq!(world.deliveries(&id).await.len(), 1);
    assert_eq!(world.bodies()[0]["channel"], "home");
}

#[tokio::test]
async fn who_hears_what() {
    let world = World::new().await;
    let own = world.webhook(|_| {}).await;
    let everybody = |channel: &mut Channel| {
        channel.scope = "all".into();
        channel.events = vec!["task.completed".into()];
    };
    let all = world.webhook(everybody).await;
    let nothing = world.webhook(|channel| channel.events.clear()).await;
    let off = world.webhook(|channel| channel.enabled = false).await;
    let config = json!({ "url": world.server.url("/") });
    let (url, none) = (config.clone(), json!({}));
    let alice = world
        .channel("alice", "webhook", url, none.clone(), everybody)
        .await;
    // He may not use Download Center
    let joe = world.channel("joe", "webhook", config, none, |_| {}).await;

    world.emit("task.completed", "alice").await;
    world.emit("task.added", "alice").await;
    world.emit("task.added", "joe").await;
    // Only administrators hear of it
    world.emit_data("engine.down", "", json!({})).await;
    let counts = [&own, &all, &nothing, &off, &alice, &joe].map(|id| world.deliveries(id));
    let mut found = Vec::new();
    for rows in counts {
        found.push(rows.await.len());
    }
    assert_eq!(found, [1, 1, 0, 0, 1, 0]);
}

/// A channel of an account that is no administrator reaches nothing of the NAS
/// itself.
#[tokio::test]
async fn the_nas_is_out_of_reach_for_others() {
    let world = World::new().await;
    let config = json!({ "url": world.server.url("/") });
    let id = world.channel("alice", "webhook", config, json!({}), |_| {});
    let id = id.await;
    world.emit("task.completed", "alice").await;
    world.send().await;
    assert_eq!(world.server.count(), 0);
    let error = &world.deliveries(&id).await[0].error;
    let want = format!("Post {}: address 127.0.0.1 is not allowed", world.server.at);
    assert_eq!(*error, want);
}

#[tokio::test]
async fn a_message_waits_for_the_end_of_the_quiet_hours() {
    let world = World::new().await;
    // It is eight in the morning
    assert_eq!(world.now() % 86400, 8 * 3600);
    let id = world.webhook(|channel| channel.quiet = "07:00-09:30".into());
    let id = id.await;
    world.emit("task.completed", "carol").await;
    let end = world.now() + 5400;
    assert_eq!(world.deliveries(&id).await[0].next_at, end);
    let next = world.notifications().start_sending().await.unwrap();
    assert_eq!(next, Some(end));
    assert_eq!(world.server.count(), 0);
}

/// Corrected since 1.5: a digest and a test have a number like other messages.
/// It is that of no event.
#[tokio::test]
async fn digests_and_tests_have_a_number() {
    let world = World::new().await;
    let id = world.webhook(|channel| channel.digest = 10).await;
    let first = world.emit("task.completed", "carol").await;
    world.time.advance(30);
    world.emit("task.completed", "carol").await;
    let last = world.emit("task.completed", "carol").await;
    let next = world.notifications().start_sending().await.unwrap();
    assert_eq!(next, Some(world.now() - 30 + 600));
    assert_eq!(world.server.count(), 0, "too early");

    world.time.advance(570);
    world.send().await;
    let carol = person("carol");
    let test = world.notifications().test(&carol, &id, None).await;
    assert_eq!(test, Ok(None));
    world.time.advance(1);
    let next = world.happen("task.completed", "carol", json!({})).await;

    let [digest, test] = &world.bodies()[..] else {
        panic!("{:?}", world.bodies());
    };
    assert_eq!(
        (&digest["type"], &test["type"]),
        (&json!("digest"), &json!("test"))
    );
    assert_eq!(digest["events"].as_array().unwrap().len(), 3);
    assert_eq!(digest["events"][0]["id"], first.id);
    let numbers = [last.id, id_of(digest), id_of(test), next.id];
    assert!(numbers.is_sorted_by(|a, b| a < b), "{numbers:?}");

    let [test, digest] = &world.deliveries(&id).await[..] else {
        panic!();
    };
    assert_eq!((digest.event_id, digest.status.as_str()), (-1, "ok"));
    assert!(digest.delivery.starts_with("digest-") && test.delivery.starts_with("test-"));
    assert_eq!((test.event_id, test.attempt, test.next_at), (0, 1, 0));
    // The next digest is one of what comes from now on
    assert_eq!(world.notifications().start_sending().await.unwrap(), None);
}

fn id_of(body: &Value) -> i64 {
    body["id"].as_i64().unwrap()
}

/// What a digest was made of is kept until it is sent, and no longer.
#[tokio::test]
async fn a_digest_keeps_its_number() {
    let answers = Mutex::new(vec![200, 200, 200, 500]);
    let world = World::with(move |_| {
        let status = answers.lock().unwrap().pop().unwrap();
        Answer::new(status, &[], "")
    })
    .await;
    let id = world.webhook(|channel| channel.digest = 1).await;
    let mut digests = Vec::new();
    for _ in 0..3 {
        world.emit("task.completed", "carol").await;
        world.time.advance(60);
        world.send().await;
        digests.push(world.deliveries(&id).await[0].delivery.clone());
    }
    let [first, again, second, _] = &world.bodies()[..] else {
        panic!("{:?}", world.bodies());
    };
    assert_eq!(first["id"], again["id"]);
    assert_ne!(first["id"], second["id"]);
    let mut kept = Vec::new();
    for delivery in digests {
        let sent = world.store.read(move |db| db.sent_digest(&delivery));
        kept.push(sent.await.unwrap().is_some());
    }
    assert_eq!(kept, [false, false, true]);
}

/// Corrected since 1.5: the owner of a channel may have lost the right to use
/// Download Center, or to see everything, after the message was made.
#[tokio::test]
async fn the_right_is_checked_again_before_sending() {
    let world = World::new().await;
    world.nas.allow(&["alice", "joe"]);
    let config = json!({ "url": world.server.url("/") });
    let id = world
        .channel("joe", "webhook", config, json!({}), |_| {})
        .await;
    let digest = world.webhook(|channel| {
        channel.scope = "all".into();
        channel.digest = 1;
    });
    let digest = digest.await;
    let all = world.webhook(|channel| channel.scope = "all".into()).await;
    world.emit("task.completed", "joe").await;
    assert_eq!(world.deliveries(&id).await[0].status, "pending");

    world.nas.allow(&["alice", "carol"]);
    world.nas.write("etc/group", "administrators:x:0:admin\n");
    // QTS is asked again after half a minute
    world.time.advance(60);
    world.send().await;
    assert_eq!(world.server.count(), 0);
    for id in [&id, &digest, &all] {
        let [row] = &world.deliveries(id).await[..] else {
            panic!();
        };
        assert_eq!((row.status.as_str(), row.attempt), ("cancelled", 0));
        assert_eq!(world.row(id).await.fail_count, 0);
    }
}

/// When nobody can say whether the owner has the right, it is asked later. That
/// is not the fault of the channel.
#[tokio::test]
async fn a_message_waits_until_qts_answers() {
    let world = World::new().await;
    world.nas.allow(&["alice", "joe"]);
    let config = json!({ "url": world.server.url("/") });
    let id = world
        .channel("joe", "webhook", config, json!({}), |_| {})
        .await;
    world.nas.write("state/killed", "");
    world.emit("task.completed", "joe").await;
    world.send().await;
    let [row] = &world.deliveries(&id).await[..] else {
        panic!("it is lost");
    };
    let want = ("pending", 0, world.now() + 60);
    assert_eq!((row.status.as_str(), row.attempt, row.next_at), want);
    assert_eq!(world.row(&id).await.fail_count, 0);
}

/// Corrected since 1.5: what a server inside says is not for whoever has a
/// channel. Of one outside it helps to find out what is wrong.
#[tokio::test]
async fn answers_from_inside_are_not_told() {
    let world = World::with(broken).await;
    let id = world.webhook(|_| {}).await;
    let carol = person("carol");
    let sent = world.notifications().test(&carol, &id, None).await;
    assert_eq!(sent, Ok(Some("HTTP 500".to_owned())));
    assert_eq!(world.deliveries(&id).await[0].error, "HTTP 500");
    let url = world
        .server
        .url("/hook")
        .replace("127.0.0.1", "inside.test");
    let hook = json!({ "url": url });
    let id = world
        .channel("carol", "webhook", hook, json!({}), |_| {})
        .await;
    let sent = world.notifications().test(&carol, &id, None).await;
    assert_eq!(sent, Ok(Some("HTTP 500".to_owned())));

    // Or a proxy knows it, and dcd could only ask for the name once more
    let port = world.server.url("").rsplit(':').next().unwrap().to_owned();
    let proxy = Profile {
        id: "p".into(),
        name: String::new(),
        kind: ProxyKind::Http,
        host: "127.0.0.1".into(),
        port: port.parse().unwrap(),
        user: String::new(),
        password: String::new(),
        sites: String::new(),
        no_proxy: String::new(),
        for_users: false,
    };
    world.inner().client.net.set_proxies(Proxies {
        profiles: vec![proxy],
        notifications: "p".into(),
        ..Proxies::default()
    });
    let hook = json!({ "url": "http://outside.test/hook" });
    let id = world
        .channel("carol", "webhook", hook, json!({}), |_| {})
        .await;
    let before = world.server.count();
    let sent = world.notifications().test(&carol, &id, None).await;
    assert_eq!(sent, Ok(Some("HTTP 500".to_owned())));
    assert_eq!(world.server.count(), before + 1);

    let outside = Failure::of_answer(500, Some(b"secret text"));
    assert_eq!(outside.text, "HTTP 500 secret text");
}

/// Addresses hold keys.
#[tokio::test]
async fn errors_hide_the_address() {
    let world = World::new().await;
    let hook = json!({ "webhook_url": "http://127.0.0.1:1/T000/KEY1?token=KEY2" });
    let id = world
        .channel("carol", "slack", json!({}), hook, |_| {})
        .await;
    world.emit("task.completed", "carol").await;
    world.send().await;
    let carol = person("carol");
    let said = world.notifications().test(&carol, &id, None).await;
    let said = said.unwrap().unwrap();
    assert!(said == "Post 127.0.0.1:1: connection refused", "{said}");
    for row in world.deliveries(&id).await {
        assert_eq!(row.error, said);
    }

    let mut config = Config::default();
    config.set("bot_token", "123:KEY");
    let call = telegram::call("http://127.0.0.1:1", &config, "sendMessage", &json!({}));
    let failure = world.inner().client.deliver(&call.unwrap(), true).await;
    assert_eq!(failure.unwrap_err().text, said);
}

/// A slow service holds up nobody else, and gets one message at a time.
#[tokio::test]
async fn a_slow_channel_holds_up_only_itself() {
    let open = watch::Sender::new(false);
    let gate = open.clone();
    let server = Server::slow(move |asked| {
        let mut open = gate.subscribe();
        async move {
            if asked.path() == "/slow" {
                open.wait_for(|open| *open).await.unwrap();
            }
            fine(&asked)
        }
    });
    let world = World::at(server.await);
    let at = |path: &str| json!({ "webhook_url": world.server.url(path) });
    let slow = at("/slow");
    let slow = world
        .channel("carol", "slack", json!({}), slow, |_| {})
        .await;
    let fast = at("/fast");
    let fast = world
        .channel("carol", "slack", json!({}), fast, |_| {})
        .await;
    for _ in 0..2 {
        world.emit("task.completed", "carol").await;
        world.notifications().start_sending().await.unwrap();
        let mut busy = world.inner().busy.subscribe();
        let left = busy.wait_for(|busy| !busy.contains(&fast)).await.unwrap();
        assert_eq!(left.iter().collect::<Vec<_>>(), [&slow]);
    }
    let asked = world.server.asked();
    let slow = asked.iter().filter(|asked| asked.path() == "/slow");
    assert_eq!((slow.count(), asked.len()), (1, 3));
    open.send_replace(true);
    world.send().await;
    assert_eq!(world.server.count(), 4);
}

/// Only so many deliveries of a channel are kept, but nothing that waits.
#[tokio::test]
async fn old_deliveries_go() {
    let world = World::new().await;
    let id = world.webhook(|_| {}).await;
    for _ in 0..55 {
        world.emit("task.completed", "carol").await;
    }
    assert_eq!(world.deliveries(&id).await.len(), 55);
    world.send().await;
    assert_eq!(world.server.count(), 55);
    assert_eq!(world.deliveries(&id).await.len(), 50);
}

/// From an event to the message, with nobody but the clock to wake anything.
#[tokio::test(flavor = "multi_thread")]
async fn runs_by_itself() {
    let answers = Mutex::new(vec![200, 500]);
    let world = World::with(move |_| {
        let status = answers.lock().unwrap().pop().unwrap();
        Answer::new(status, &[], "")
    })
    .await;
    let id = world.webhook(|_| {}).await;
    let runs = tokio::spawn({
        let notifications = world.notifications().clone();
        async move { notifications.run().await }
    });
    world.happen("task.completed", "carol", json!({})).await;
    until(&world, &id, |row| row.attempt == 1).await;
    world.time.advance(60);
    until(&world, &id, |row| row.status == "ok").await;
    assert_eq!(world.server.count(), 2);
    runs.abort();
    world.notifications().stop().await;
}

async fn until(world: &World, id: &str, what: impl Fn(&DeliveryRow) -> bool) {
    for _ in 0..1000 {
        if world.deliveries(id).await.first().is_some_and(&what) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{:?}", world.deliveries(id).await);
}

/// What is being sent when the daemon stops still arrives, and is noted.
#[tokio::test(flavor = "multi_thread")]
async fn stops_when_nothing_is_under_way() {
    let server = Server::slow(|asked| async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        fine(&asked)
    });
    let world = World::at(server.await);
    let id = world.webhook(|_| {}).await;
    for _ in 0..3 {
        world.emit("task.completed", "carol").await;
    }
    world.notifications().start_sending().await.unwrap();
    while world.server.count() == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    world.notifications().stop().await;
    let rows = world.deliveries(&id).await;
    let mut found = rows.iter().map(|row| row.status.as_str());
    assert!(found.by_ref().eq(["pending", "pending", "ok"]), "{rows:?}");
}

#[tokio::test]
async fn the_event_log_of_qts() {
    let world = World::new().await;
    let id = world.channel("carol", "qts", json!({}), json!({}), |_| {});
    let id = id.await;
    world
        .emit_data(
            "engine.down",
            "",
            json!({ "data": { "engine": "builtin" } }),
        )
        .await;
    world.send().await;
    let row = &world.deliveries(&id).await[0];
    assert_eq!((row.status.as_str(), row.http_status), ("ok", 0), "{row:?}");
    let log = std::fs::read_to_string(world.nas.path("state/log")).unwrap();
    let log = Vec::from_iter(log.lines());
    assert_eq!(log[0], "-t1");
    assert!(log[5].starts_with("[Download Center] "), "{log:?}");
}
