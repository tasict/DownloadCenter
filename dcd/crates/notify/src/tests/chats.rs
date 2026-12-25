//! Telegram, LINE, and who somebody in a chat is.

use std::time::Instant;

use dcd_auth::Scope;
use dcd_compat::encoding::hex;
use ring::hmac;

use super::*;
use crate::{ChannelInput, Unheard};

/// A bot with these updates, each given once: those before the offset are gone.
struct Bot {
    updates: Mutex<Vec<Value>>,
}

impl Bot {
    fn new(updates: Vec<Value>) -> Arc<Bot> {
        let updates = Mutex::new(updates);
        Arc::new(Bot { updates })
    }

    fn answer(&self, asked: &Asked) -> Answer {
        assert!(asked.path().starts_with("/botTOKEN/"), "{asked:?}");
        let mut result = json!(true);
        if asked.path().ends_with("/getUpdates") {
            let mut updates = self.updates.lock().unwrap();
            let offset = body(asked)["offset"].as_i64().unwrap();
            updates.retain(|update| update["update_id"].as_i64().unwrap() >= offset);
            result = updates.clone().into();
        }
        Answer::ok(json!({ "ok": true, "result": result }).to_string())
    }
}

fn written(id: i64, from: i64, text: &str) -> Value {
    json!({ "update_id": id, "message": { "from": { "id": from }, "chat": { "id": from }, "text": text } })
}

/// Hears once, with an offset of its own as after a start.
async fn hear(world: &World, channel: &str) -> bool {
    let heard = world.notifications().hear(channel, &mut 0).await;
    heard.unwrap()
}

/// What was said in chats, and to whom.
fn said(world: &World) -> Vec<(String, String)> {
    let asked = world.server.asked().into_iter();
    let sent = asked.filter(|asked| asked.path().ends_with("/sendMessage"));
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    sent.map(|asked| body(&asked))
        .map(|body| (text(&body["chat_id"]), text(&body["text"])))
        .collect()
}

impl World {
    async fn telegram(&self, owner: &str, change: impl FnOnce(&mut Channel)) -> String {
        let secret = json!({ "bot_token": "TOKEN" });
        let operating = |channel: &mut Channel| {
            channel.operate = true;
            change(channel);
        };
        let config = json!({});
        self.channel(owner, "telegram", config, secret, operating)
            .await
    }

    async fn line(&self) -> String {
        let secrets = json!({ "access_token": "ACCESS", "channel_secret": "S" });
        let config = json!({ "to": "U1" });
        let operating = |channel: &mut Channel| channel.operate = true;
        self.channel("carol", "line", config, secrets, operating)
            .await
    }

    async fn state(&self, id: &str) -> String {
        self.row(id).await.state
    }

    /// Links a chat account to one that may do that.
    async fn link(&self, channel: &str, chat_user: &str, user: &str, scopes: &[&str]) {
        let row = dcd_store::LinkRow {
            channel_id: channel.to_owned(),
            chat_user: chat_user.to_owned(),
            qts_user: user.to_owned(),
            scopes: string(&scopes).unwrap(),
            created_at: 1,
        };
        self.write(|batch| {
            batch.put_link(row);
        })
        .await;
    }
}

#[tokio::test]
async fn telegram_sends_and_links() {
    let bot = Bot::new(Vec::new());
    let answers = bot.clone();
    let world = World::with(move |asked| answers.answer(asked)).await;
    let id = world.telegram("carol", |channel| {
        channel.config.insert("chat_id".into(), "99".into());
    });
    let id = id.await;
    world.emit("task.failed", "carol").await;
    world.send().await;
    let [sent] = &world.bodies()[..] else {
        panic!("{:?}", world.bodies());
    };
    assert_eq!(sent["chat_id"], "99");
    assert!(sent["text"].as_str().unwrap().contains("下載失敗"));
    let button = &sent["reply_markup"]["inline_keyboard"][0][0];
    assert_eq!(button["callback_data"], "/retry c9e1aa");

    let carol = person("carol");
    let pair = world.notifications().pair(&carol, &id, &[]).await.unwrap();
    bot.updates
        .lock()
        .unwrap()
        .push(written(5, 77, &pair.command));
    assert!(hear(&world, &id).await);
    let (chat, text) = said(&world).pop().unwrap();
    assert_eq!(chat, "77");
    assert!(text.contains("已連結"), "{text}");
    let linked = world.notifications().linked(&id, "77").await.unwrap();
    assert_eq!(linked.user(), "carol");
}

/// Without a chat of its own, a channel writes to the accounts linked to it, but
/// only of what they may know.
#[tokio::test]
async fn telegram_writes_to_linked_accounts() {
    let answers = Bot::new(Vec::new());
    let world = World::with(move |asked| answers.answer(asked)).await;
    let id = world.telegram("carol", |channel| channel.scope = "all".into());
    let id = id.await;
    let error = "No recipient: enter a chat id, or link a chat account first";
    let carol = person("carol");
    let test = world.notifications().test(&carol, &id, None);
    assert_eq!(test.await, Ok(Some(error.to_owned())));
    world.link(&id, "1", "carol", &["tasks:read"]).await;
    world.link(&id, "2", "alice", &["tasks:read"]).await;
    world.link(&id, "3", "bob", &["tasks:read"]).await;
    world.emit("task.completed", "alice").await;
    world.send().await;
    let chats = said(&world).into_iter().map(|(chat, _)| chat);
    assert_eq!(chats.collect::<Vec<_>>(), ["1", "2"]);
}

/// Corrected in 2.0: nothing is kept about people who write to a bot, and
/// nothing is stored while nobody does. Up to 1.5 every stranger left an entry.
#[tokio::test]
async fn strangers_leave_nothing_behind() {
    let first = vec![written(7, 41, "/list"), written(8, 42, "hello")];
    let bot = Bot::new(first);
    let answers = bot.clone();
    let world = World::with(move |asked| answers.answer(asked)).await;
    let old = r#"{"chat:40":"40","tg_offset":3}"#;
    let id = world.telegram("carol", |channel| channel.state = old.into());
    let id = id.await;
    assert!(hear(&world, &id).await);
    assert_eq!(body(&world.server.asked()[0])["offset"], 3);
    assert_eq!(world.state(&id).await, r#"{"tg_offset":9}"#);
    for (_, text) in said(&world) {
        assert!(text.contains("還沒有連結"), "{text}");
    }

    let quiet = r#"{"tg_offset" : 9}"#;
    let set = world.write(|batch| {
        batch.set_channel_state(&id, quiet);
    });
    set.await;
    assert!(hear(&world, &id).await);
    assert_eq!(said(&world).len(), 2);
    assert_eq!(world.state(&id).await, quiet, "it was written again");
}

#[tokio::test]
async fn telegram_takes_buttons_and_files() {
    let tap = json!({ "update_id": 1, "callback_query": {
        "id": "tap", "from": { "id": 7 }, "data": "/help", "message": { "chat": { "id": -50 } },
    }});
    let file = |id: i64, from: i64, size: i64| {
        json!({ "update_id": id, "message": {
            "from": { "id": from }, "chat": { "id": from }, "caption": "/speed",
            "document": { "file_id": "F", "file_name": "A.TORRENT", "file_size": size },
        }})
    };
    let caption = json!({ "update_id": 6, "message": {
        "from": { "id": 7 }, "chat": { "id": 7 }, "caption": "/nope", "photo": [],
    }});
    let updates = vec![
        tap,
        file(2, 7, 100),
        file(3, 8, 100),
        file(4, 9, 100),
        file(5, 7, (16 << 20) + 1),
        caption,
    ];
    let (bot, torrent) = (Bot::new(updates), one_file());
    let world = World::with(move |asked| match asked.path() {
        "/file/botTOKEN/documents/a%20b.torrent" => Answer::ok(&torrent),
        "/botTOKEN/getFile" => {
            assert_eq!(body(asked), json!({ "file_id": "F" }));
            Answer::ok(r#"{"ok":true,"result":{"file_path":"documents/a b.torrent"}}"#)
        }
        _ => bot.answer(asked),
    })
    .await;
    let id = world.telegram("carol", |channel| channel.language = "ENG".into());
    let id = id.await;
    world.link(&id, "7", "carol", &["tasks:add"]).await;
    world.link(&id, "8", "alice", &["tasks:read"]).await;
    *world.downloads.says_of_torrents.lock().unwrap() = Some(Ok(Added {
        id: "1".repeat(40),
        name: "a.iso".into(),
        merged: false,
    }));
    assert!(hear(&world, &id).await);
    let said = said(&world);
    let texts = said
        .iter()
        .map(|(chat, text)| (&**chat, text.lines().next().unwrap()));
    let want = [
        ("-50", "Commands you can use:"),
        ("7", "Added: a.iso (Waiting)"),
        ("8", "You may not add torrents."),
        (
            "9",
            "This chat account is not linked to Download Center yet. In Download Center, open Settings › Notifications & integrations, click “Link my account”, then send me /link and the 6-digit pairing code.",
        ),
        ("7", "The torrent file is too large."),
        ("7", "Unknown command. Send /help to see the commands."),
    ];
    assert_eq!(texts.collect::<Vec<_>>(), want);
    let added = world.downloads.torrents.lock().unwrap();
    assert_eq!(added.len(), 1);
    assert_eq!((added[0].0.as_str(), added[0].1.name()), ("carol", "a.iso"));
    let taps = world.server.asked().into_iter();
    let taps = taps.filter(|asked| asked.path().ends_with("/answerCallbackQuery"));
    assert_eq!(
        taps.map(|asked| body(&asked)).collect::<Vec<_>>(),
        [json!({ "callback_query_id": "tap" })]
    );
}

/// A torrent with one file.
fn one_file() -> Vec<u8> {
    let info = format!(
        "d6:lengthi5e4:name5:a.iso12:piece lengthi16384e6:pieces20:{}e",
        "x".repeat(20)
    );
    format!("d4:info{info}e").into_bytes()
}

/// Corrected in 2.0: a request waits at Telegram for 50 seconds, but up to 1.5
/// it was given up after ten when nothing had been written.
#[tokio::test(flavor = "multi_thread")]
async fn telegram_may_take_its_time() {
    let server = Server::slow(|asked| async move {
        if asked.path().ends_with("/getUpdates") {
            assert_eq!(body(&asked)["timeout"], 50);
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
        let bot = Bot::new(vec![written(1, 41, "/list")]);
        bot.answer(&asked)
    });
    let world = World::at(server.await);
    let id = world.telegram("carol", |_| {}).await;
    let start = Instant::now();
    assert!(hear(&world, &id).await);
    assert!(start.elapsed() >= Duration::from_secs(20));
    assert_eq!(said(&world).len(), 1);
}

/// It listens to the channels there are, and to no others.
#[tokio::test(flavor = "multi_thread")]
async fn telegram_follows_the_channels() {
    let server = Server::slow(|asked| async move {
        if asked.path().ends_with("/getUpdates") {
            // Nobody writes
            std::future::pending::<()>().await;
        }
        fine(&asked)
    });
    let world = World::at(server.await);
    let bot = |token: &str| json!({ "bot_token": token });
    let on = |channel: &mut Channel| channel.operate = true;
    let first = world.channel("carol", "telegram", json!({}), bot("FIRST"), on);
    let first = first.await;
    world
        .channel("carol", "telegram", json!({}), bot("SILENT"), |_| {})
        .await;
    let runs = tokio::spawn({
        let notifications = world.notifications().clone();
        async move { notifications.run().await }
    });
    let asks = async |paths: &[&str]| {
        for _ in 0..1000 {
            if world.server.count() >= paths.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let asked = world.server.asked();
        let asked = Vec::from_iter(asked.iter().map(|asked| asked.path().to_owned()));
        assert_eq!(asked, paths);
    };
    asks(&["/botFIRST/getUpdates"]).await;

    let carol = person("carol");
    let input = |json: &str| {
        let mut input = crate::ChannelInput::default();
        decode(json.as_bytes(), &mut input).unwrap();
        input
    };
    let second = r#"{"service":"telegram","config":{"bot_token":"SECOND"},"operate":true}"#;
    let made = world.notifications().add(&carol, input(second), None).await;
    assert!(made.unwrap().pair.is_some());
    let both = ["/botFIRST/getUpdates", "/botSECOND/getUpdates"];
    asks(&both).await;

    for (change, asked) in [(r#"{"enabled":false}"#, 2), (r#"{"enabled":true}"#, 3)] {
        let changed = world
            .notifications()
            .change(&carol, &first, None, input(change));
        changed.await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(world.server.count(), asked);
    }
    runs.abort();
}

/// After a failure it waits, longer each time.
#[tokio::test(flavor = "multi_thread")]
async fn telegram_is_left_alone_after_a_failure() {
    let world = World::with(|_| Answer::ok(r#"{"ok":false,"description":"Unauthorized"}"#)).await;
    let id = world.telegram("carol", |_| {}).await;
    let listens = tokio::spawn(world.notifications().clone().listen(id));
    for (count, pause) in [5, 10, 20].into_iter().enumerate() {
        while world.server.count() <= count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        world.time.advance(pause - 1);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(world.server.count(), count + 1);
        world.time.advance(1);
    }
    listens.abort();
}

fn signed(secret: &str, body: &str) -> String {
    use base64::Engine;
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let signature = hmac::sign(&key, body.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(signature)
}

fn line_event(id: &str, seconds: i64, text: &str) -> Value {
    json!({
        "type": "message", "webhookEventId": id, "timestamp": seconds * 1000, "replyToken": "R",
        "source": { "userId": "U7" }, "message": { "type": "text", "text": text },
    })
}

impl World {
    async fn hears(&self, channel: &str, events: &[Value]) {
        let body = json!({ "events": events }).to_string();
        let signature = signed("S", &body);
        let heard = self
            .notifications()
            .hear_line(channel, &signature, body.as_bytes());
        assert_eq!(heard.await.unwrap(), Ok(()));
    }

    /// What LINE was told, once it is that much.
    async fn replies(&self, count: usize) -> Vec<String> {
        for _ in 0..200 {
            if self.server.count() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let bodies = self.bodies().into_iter();
        let text = |body: Value| body["messages"][0]["text"].as_str().unwrap().to_owned();
        bodies.map(text).collect()
    }
}

#[tokio::test]
async fn line_has_to_sign() {
    let world = World::new().await;
    let id = world.line().await;
    let notifications = &world.notifications();
    let hear = async |channel: &str, signature: &str| {
        notifications
            .hear_line(channel, signature, b"{}")
            .await
            .unwrap()
    };
    assert_eq!(hear(&id, &signed("S", "{}")).await, Ok(()));
    for wrong in [
        "",
        "bogus",
        &signed("other", "{}"),
        &signed("S", "{ }"),
        &hex(b"S"),
    ] {
        assert_eq!(hear(&id, wrong).await, Err(Unheard::BadSignature));
    }
    assert_eq!(
        hear("ch_none", &signed("S", "{}")).await,
        Err(Unheard::NoChannel)
    );
    let hook = world.webhook(|_| {}).await;
    assert_eq!(hear(&hook, "").await, Err(Unheard::NoChannel));
    // Without a secret nobody can sign
    let none = world
        .channel("carol", "line", json!({}), json!({}), |_| {})
        .await;
    assert_eq!(
        hear(&none, &signed("", "{}")).await,
        Err(Unheard::BadSignature)
    );
}

#[tokio::test]
async fn line_answers() {
    let world = World::new().await;
    let id = world.line().await;
    world.link(&id, "U7", "carol", &["tasks:read"]).await;
    let sticker = json!({
        "type": "message", "webhookEventId": "s", "replyToken": "R",
        "source": { "userId": "U7" }, "message": { "type": "sticker" },
    });
    world
        .hears(&id, &[sticker, line_event("a", world.now(), "/list")])
        .await;
    assert_eq!(world.replies(1).await, ["沒有符合的任務。"]);
    let asked = &world.server.asked()[0];
    assert_eq!(asked.path(), "/v2/bot/message/reply");
    assert_eq!(asked.header("authorization"), Some("Bearer ACCESS"));
    assert_eq!(body(asked)["replyToken"], "R");
}

/// Whoever knows the secret of a channel can write as anybody linked to it. A
/// program that sets one is to have no more rights by that than its token has.
#[tokio::test]
async fn a_secret_set_by_a_program_ends_the_links() {
    let world = World::new().await;
    let address = "https://nas.example".to_owned();
    world
        .tasks
        .change(|settings| settings.external_url = address);
    let (page, token) = (
        person("carol"),
        Principal::pretend("carol", true, Kind::Token).with_scopes([Scope::NotifyManage]),
    );
    let notifications = world.notifications();
    let change = async |by: &Principal, id: &str, config: Value| {
        let mut input = ChannelInput::default();
        let text = json!({ "config": config }).to_string();
        decode(text.as_bytes(), &mut input).unwrap();
        notifications.change(by, id, None, input).await.unwrap();
        notifications.links(&page, id).await.unwrap().len()
    };
    let id = world.line().await;
    world.link(&id, "U7", "carol", &["tasks:read"]).await;
    // Neither by its owner in person, nor by what is no secret
    assert_eq!(
        change(&page, &id, json!({ "channel_secret": "S" })).await,
        1
    );
    assert_eq!(change(&token, &id, json!({ "to": "U2" })).await, 1);
    let code = notifications.pair(&page, &id, &[]).await.unwrap().code;

    assert_eq!(
        change(&token, &id, json!({ "channel_secret": "S" })).await,
        0
    );
    assert_eq!(notifications.link(&id, "U7", &code).await.unwrap(), None);
    world
        .hears(&id, &[line_event("a", world.now(), "/list")])
        .await;
    let [reply] = &world.replies(1).await[..] else {
        panic!("{:?}", world.bodies());
    };
    assert!(reply.contains("/link"), "{reply}");

    let bot = world.telegram("carol", |_| {}).await;
    world.link(&bot, "7", "carol", &["tasks:read"]).await;
    assert_eq!(change(&token, &bot, json!({ "bot_token": "9:z" })).await, 0);
}

/// What is sent again is done once.
#[tokio::test]
async fn line_repeats_itself() {
    let world = World::new().await;
    let (id, other) = (world.line().await, world.line().await);
    let now = world.now();
    let event = line_event("a", now, "/list");
    world.hears(&id, std::slice::from_ref(&event)).await;
    world
        .hears(&id, &[event.clone(), line_event("b", now, "/list")])
        .await;
    world.hears(&other, &[event]).await;
    assert_eq!(world.replies(3).await.len(), 3);
    // Those without a number are told apart by what was sent
    let mut unnamed = line_event("", now, "/list");
    unnamed.as_object_mut().unwrap().remove("timestamp");
    for _ in 0..2 {
        world.hears(&id, &[unnamed.clone(), unnamed.clone()]).await;
    }
    assert_eq!(world.replies(5).await.len(), 5);
}

/// Corrected in 2.0: an event is remembered for ten minutes, so one that is
/// older is not done at all. Up to 1.5 whoever had seen a request could have it
/// done again after that time.
#[tokio::test]
async fn line_does_nothing_twice() {
    let world = World::new().await;
    let id = world.line().await;
    let event = line_event("a", world.now(), "/list");
    world.hears(&id, std::slice::from_ref(&event)).await;
    assert_eq!(world.replies(1).await.len(), 1);
    for seconds in [600, 1, 100_000] {
        world.time.advance(seconds);
        world.hears(&id, std::slice::from_ref(&event)).await;
        assert_eq!(world.replies(2).await.len(), 1);
    }
    assert!(world.inner().seen.lock().unwrap().len() <= 1);
}

#[tokio::test]
async fn pairing() {
    let world = World::new().await;
    let alice = person("alice");
    let deaf = world
        .telegram("alice", |channel| channel.operate = false)
        .await;
    let refused = world
        .notifications()
        .pair(&alice, &deaf, &[])
        .await
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "“Control downloads in the channel” is not turned on for this channel"
    );

    let id = world.telegram("alice", |_| {}).await;
    let pair = async |scopes: &[&str]| {
        let scopes = Vec::from_iter(scopes.iter().map(|scope| (*scope).to_owned()));
        world.notifications().pair(&alice, &id, &scopes).await
    };
    let nothing = pair(&["settings:write"]).await.unwrap_err();
    assert_eq!(nothing.to_string(), "No permissions to grant");
    let code = pair(&["tasks:read", "settings:write", "x"]).await.unwrap();
    assert!(code.code.len() == 6 && code.code.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(code.command, format!("/link {}", code.code));
    assert_eq!(code.expires_at, world.now() + 600);
    let link = async |channel: &str, user: &str, code: &str| {
        world
            .notifications()
            .link(channel, user, code)
            .await
            .unwrap()
    };
    assert_eq!(link("other", "42", &code.code).await, None);
    assert!(world.notifications().linked(&id, "42").await.is_none());
    assert_eq!(link(&id, "42", &code.code).await.unwrap(), "alice");
    let linked = world.notifications().linked(&id, "42").await.unwrap();
    assert_eq!(linked.user(), "alice");
    assert_eq!(
        linked.scopes().iter().collect::<Vec<_>>(),
        [Scope::TasksRead]
    );
    assert_eq!(link(&id, "43", &code.code).await, None, "it is used up");

    let code = pair(&[]).await.unwrap();
    world.time.advance(601);
    assert_eq!(link(&id, "44", &code.code).await, None);

    let id = world
        .telegram("alice", |channel| channel.language = "ENG".into())
        .await;
    let world_says = async |text: &str| {
        let channel = world.notifications().channel(&id).await.unwrap().unwrap();
        let writer = crate::chat::Writer {
            notifications: world.notifications(),
            channel: &channel,
            kind: "tg",
            user: "42",
        };
        writer.run(text).await.reply
    };
    let wrong = "The pairing code is wrong or has expired. Create a new one in Download Center.";
    assert_eq!(world_says("/LINK@bot 000").await, wrong);
    let code = world.notifications().pair(&alice, &id, &[]).await.unwrap();
    let linked =
        "Linked to the Download Center account alice. Send /help to see the commands you can use.";
    assert_eq!(world_says(&code.command).await, linked);
    assert_eq!(world_says("/link 000").await, wrong);

    // The right of the account counts, not what the link says
    world.nas.allow(&[]);
    world.time.advance(60);
    assert!(world.notifications().linked(&id, "42").await.is_none());
}

/// Six digits could be guessed.
#[tokio::test]
async fn wrong_codes_void_the_right_one() {
    let world = World::new().await;
    let id = world.telegram("carol", |_| {}).await;
    let carol = person("carol");
    let make = async || {
        world
            .notifications()
            .pair(&carol, &id, &[])
            .await
            .unwrap()
            .code
    };
    let link = async |code: &str| {
        world
            .notifications()
            .link(&id, "42", code)
            .await
            .unwrap()
            .is_some()
    };
    let code = make().await;
    for _ in 0..4 {
        assert!(!link("x").await);
    }
    assert!(link(&code).await);
    let code = make().await;
    assert!(!link("x").await);
    assert!(!link(&code).await, "five were wrong");
    world.time.advance(601);
    let code = make().await;
    assert!(!link("x").await);
    assert!(link(&code).await, "that was long ago");
}
