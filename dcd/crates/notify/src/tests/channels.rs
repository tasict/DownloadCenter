//! What a channel can be, and who may do what with it.

use dcd_auth::{Kind, Scope};
use dcd_i18n::Language;

use super::*;
use crate::{ChannelInput, Refused};

fn input(value: &Value) -> ChannelInput {
    let mut input = ChannelInput::default();
    decode(value.to_string().as_bytes(), &mut input).unwrap();
    input
}

impl World {
    async fn add(&self, by: &Principal, value: Value) -> Result<Value, Refused> {
        let made = self.notifications().add(by, input(&value), None).await?;
        Ok(view(&made.channel))
    }

    async fn change(&self, by: &Principal, id: &str, value: Value) -> Result<Value, Refused> {
        let change = self.notifications().change(by, id, None, input(&value));
        Ok(view(&change.await?.channel))
    }

    async fn list(&self, by: &Principal, everybody: bool) -> Vec<Value> {
        let list = self.notifications().list(by, None, everybody).await;
        list.unwrap().iter().map(view).collect()
    }
}

fn id_of(channel: &Value) -> &str {
    channel["id"].as_str().unwrap()
}

fn invalid(why: &str) -> Refused {
    Refused::Invalid(why.to_owned())
}

#[tokio::test]
async fn a_webhook() {
    let world = World::new().await;
    let alice = person("alice");
    let hook = json!({ "url": "https://example.com/hook", "events": ["task.completed", "x", "*"] });
    let made = world
        .notifications()
        .add(&alice, input(&hook), Some("webhook"))
        .await;
    let made = made.unwrap();
    let secret = made.secret.unwrap();
    assert!(secret.len() == 48 && secret.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(made.pair.is_none());
    let shown = view(&made.channel);
    let want = json!({
        "id": shown["id"], "owner": "alice", "service": "webhook", "name": "Webhook",
        "config": { "url": "https://example.com/hook" }, "secret_fields_set": ["secret"],
        "events": ["task.completed", "*"], "operate": false, "scope": "own", "quiet": "",
        "digest": 0, "template": "", "enabled": true, "fail_count": 0, "linked": 0,
        "created_at": world.now(), "lang": "",
    });
    assert_eq!(shown, want);
    assert_eq!(id_of(&shown).len(), 13);
    let all = world.list(&alice, false).await;
    assert_eq!(all, std::slice::from_ref(&shown));
    assert!(!all[0].to_string().contains(&secret));

    // It is kept until another one is given, and never shown again
    let changed = json!({ "config": { "url": "", "secret": "" } });
    let refused = world.change(&alice, id_of(&shown), changed).await;
    assert_eq!(refused, Err(invalid("Enter “URL”")));
    let changed = json!({ "name": " x ", "config": { "secret": "" } });
    let change =
        world
            .notifications()
            .change(&alice, id_of(&shown), Some("webhook"), input(&changed));
    let change = change.await.unwrap();
    assert!(change.secret.is_none());
    assert_eq!(view(&change.channel)["name"], "x");
    let key = crate::send::secret_key(id_of(&shown), "secret");
    let stored = world.store.read(move |db| db.secret(&key)).await.unwrap();
    assert_eq!(stored, Some(secret));

    let given = json!({ "url": "https://example.com/", "config": { "secret": "mine" } });
    let made = world
        .notifications()
        .add(&alice, input(&given), Some("webhook"))
        .await;
    assert_eq!(made.unwrap().secret.as_deref(), Some("mine"));
}

#[tokio::test]
async fn what_is_refused() {
    let world = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    let long = "x".repeat(4001);
    let hook = |change: Value| {
        let mut hook = json!({ "service": "webhook", "url": "http://h/" });
        let hook_members = hook.as_object_mut().unwrap();
        hook_members.extend(change.as_object().unwrap().clone());
        hook
    };
    for (value, want) in [
        (json!({}), Refused::NoService),
        (
            json!({ "service": "smoke" }),
            invalid("This service is not supported"),
        ),
        (
            json!({ "service": "adapter:x" }),
            invalid("This service is not supported"),
        ),
        (
            json!({ "service": "qts" }),
            invalid("Only administrators can use this service"),
        ),
        (
            json!({ "service": "discord" }),
            invalid("Enter “Webhook URL”"),
        ),
        (
            json!({ "service": "discord", "config": { "webhook_url": "ftp://h/x" } }),
            invalid("Invalid URL format"),
        ),
        (json!({ "service": "webhook" }), invalid("Enter “URL”")),
        (
            hook(json!({ "url": "h/x" })),
            invalid("“URL” Invalid URL format"),
        ),
        (
            hook(json!({ "lang": "XX" })),
            invalid("This language is not supported"),
        ),
        (
            hook(json!({ "quiet": "22-7" })),
            invalid("Quiet hours must be in the format 22:00-07:00"),
        ),
        (
            hook(json!({ "template": long })),
            invalid("Message template is too long"),
        ),
    ] {
        let got = world.add(&alice, value.clone()).await;
        assert_eq!(got, Err(want), "{value}");
    }
    assert!(world.list(&alice, false).await.is_empty());
    let line = json!({
        "service": "line", "operate": true,
        "config": { "to": "U", "access_token": "a", "channel_secret": "s" },
    });
    let refused = world.add(&carol, line.clone()).await.unwrap_err();
    let want = "To control downloads in the channel with LINE, first enter the NAS's public HTTPS URL in the settings";
    assert_eq!(refused, invalid(want));
    world
        .tasks
        .change(|settings| settings.external_url = "https://nas.example/".into());
    let made = world.add(&carol, line).await.unwrap();
    let inbound = format!(
        "https://nas.example/DownloadCenter/api/v1/line/{}",
        id_of(&made)
    );
    assert_eq!(made["inbound_url"], inbound);
    assert!(world.add(&carol, json!({ "service": "qts" })).await.is_ok());
}

#[tokio::test]
async fn what_is_made_to_fit() {
    let world = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    let wanted = json!({
        "service": "gotify", "scope": "all", "operate": true, "digest": 5000, "lang": " jpn ",
        "quiet": " 22:00-07:00 ",
        "config": { "server": " https://gotify.example/ ", "token": 1.5, "other": "x" },
    });
    let own = world.add(&alice, wanted.clone()).await.unwrap();
    let want = json!({
        "scope": "own", "operate": false, "digest": 1440, "lang": "JPN", "quiet": "22:00-07:00",
        "name": "Gotify", "config": { "server": "https://gotify.example/" },
        "events": ["task.completed", "task.failed", "disk.low"], "secret_fields_set": ["token"],
    });
    for (name, value) in want.as_object().unwrap() {
        assert_eq!(own[name], *value, "{name}");
    }
    let all = world.add(&carol, wanted).await.unwrap();
    assert_eq!(all["scope"], "all");

    let id = id_of(&own);
    let row = world.row(id).await;
    assert_eq!(
        row.config,
        r#"{"lang":"JPN","server":"https://gotify.example/"}"#
    );
    let kept = world
        .change(&alice, id, json!({ "name": "x" }))
        .await
        .unwrap();
    assert_eq!(
        (&kept["lang"], &kept["digest"]),
        (&json!("JPN"), &json!(1440))
    );
    let changed = world
        .change(&alice, id, json!({ "lang": "", "digest": -1 }))
        .await
        .unwrap();
    assert_eq!(
        (&changed["lang"], &changed["digest"]),
        (&json!(""), &json!(0))
    );
}

/// Whoever switches a channel on again wants it to stay on.
#[tokio::test]
async fn switching_on_forgets_the_failures() {
    let world = World::new().await;
    let id = world
        .webhook(|channel| (channel.enabled, channel.fail_count) = (false, 20))
        .await;
    let carol = person("carol");
    let on = world
        .change(&carol, &id, json!({ "enabled": true }))
        .await
        .unwrap();
    assert_eq!(
        (&on["enabled"], &on["fail_count"]),
        (&json!(true), &json!(0))
    );
}

#[tokio::test]
async fn how_many() {
    let world = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    let ntfy = json!({ "service": "ntfy", "config": { "topic": "t" } });
    for _ in 0..10 {
        world.add(&alice, ntfy.clone()).await.unwrap();
    }
    assert_eq!(world.add(&alice, ntfy.clone()).await, Err(Refused::TooMany));
    for _ in 0..11 {
        world.add(&carol, ntfy.clone()).await.unwrap();
    }
}

/// Two requests at the same time do not make one more than allowed.
#[tokio::test(flavor = "multi_thread")]
async fn how_many_at_once() {
    let world = Arc::new(World::new().await);
    let adds = (0..20).map(|_| {
        let world = world.clone();
        tokio::spawn(async move {
            let ntfy = json!({ "service": "ntfy", "config": { "topic": "t" } });
            world.add(&person("alice"), ntfy).await.is_ok()
        })
    });
    let mut made = 0;
    for add in Vec::from_iter(adds) {
        made += u32::from(add.await.unwrap());
    }
    assert_eq!(made, 10);
}

#[tokio::test]
async fn whose() {
    let world = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    let made = world.add(
        &alice,
        json!({ "service": "webhook", "url": "http://h/", "scope": "all" }),
    );
    let made = made.await.unwrap();
    let id = id_of(&made);
    let hook = world.webhook(|_| {}).await;
    assert_eq!(world.list(&carol, false).await.len(), 1);
    assert_eq!(world.list(&carol, true).await.len(), 2);
    assert_eq!(world.list(&alice, true).await.len(), 1);
    assert_eq!(
        world.change(&alice, &hook, json!({})).await,
        Err(Refused::NotFound)
    );

    // An administrator at the page may change it, but it stays that of alice
    let changed = world
        .change(&carol, id, json!({ "name": "y", "scope": "all" }))
        .await
        .unwrap();
    assert_eq!(
        (&changed["owner"], &changed["scope"]),
        (&json!("alice"), &json!("own"))
    );
    let pair = world.notifications().pair(&carol, id, &[]).await;
    assert_eq!(pair, Err(Refused::NotOwner));
    // A program of theirs may not
    let token = Principal::pretend("carol", true, Kind::Token);
    assert_eq!(
        world.change(&token, id, json!({})).await,
        Err(Refused::NotFound)
    );
    let other = world
        .notifications()
        .check(&alice, id, Some("telegram"))
        .await;
    assert_eq!(other, Err(Refused::NotFound));
    let gone = async |by: &Principal| world.notifications().remove(by, id, None).await;
    assert_eq!(gone(&token).await, Err(Refused::NotFound));
    assert_eq!(gone(&alice).await, Ok(()));
    assert_eq!(gone(&alice).await, Err(Refused::NotFound));
}

/// Everybody's channels are for an administrator at the page, and everybody's
/// tasks for whoever sees them.
#[tokio::test]
async fn what_a_program_of_an_administrator_gets() {
    let world = World::new().await;
    world.webhook(|_| {}).await;
    let hook = json!({ "service": "webhook", "url": "http://h/", "scope": "all" });
    world.add(&person("alice"), hook.clone()).await.unwrap();
    let token = Principal::pretend("carol", true, Kind::Token);
    assert_eq!(world.list(&token, true).await.len(), 1);
    assert_eq!(world.list(&person("carol"), true).await.len(), 2);

    let narrow = token.clone().with_own_tasks();
    assert_eq!(
        world.add(&token, hook.clone()).await.unwrap()["scope"],
        "all"
    );
    let made = world.add(&narrow, hook.clone()).await.unwrap();
    assert_eq!(made["scope"], "own");
    // Nor can it have those of a channel that is there sent somewhere else
    let made = world.add(&person("carol"), hook).await.unwrap();
    assert_eq!(made["scope"], "all");
    let elsewhere = json!({ "url": "http://elsewhere/" });
    let changed = world.change(&narrow, id_of(&made), elsewhere).await;
    assert_eq!(changed.unwrap()["scope"], "own");
}

/// Taking commands begins with a code, and its end makes that void.
#[tokio::test]
async fn codes_come_with_operating() {
    let world = World::new().await;
    let alice = person("alice");
    let bot = json!({ "service": "telegram", "config": { "bot_token": "x" }, "operate": true });
    let made = world
        .notifications()
        .add(&alice, input(&bot), None)
        .await
        .unwrap();
    let (id, code) = (made.channel.id.clone(), made.pair.unwrap().code);
    let mut pairs = Vec::new();
    for operate in [false, true, true] {
        let change = input(&json!({ "operate": operate }));
        let change = world
            .notifications()
            .change(&alice, &id, None, change)
            .await;
        pairs.push(change.unwrap().pair.is_some());
    }
    assert_eq!(pairs, [false, true, false]);
    let late = world.notifications().link(&id, "1", &code).await;
    assert_eq!(late.unwrap(), None);

    // A program has the channel as well, but a code is for the account in person:
    // whoever sends it acts with more than the token may do
    let token = Principal::pretend("alice", false, Kind::Token);
    let made = world.notifications().add(&token, input(&bot), None).await;
    let made = made.unwrap();
    assert!(made.pair.is_none() && view(&made.channel)["operate"] == true);
    let id = made.channel.id;
    for (by, operate, has_code) in [
        (&token, false, false),
        (&token, true, false),
        (&alice, false, false),
        // Nor does an administrator get one for somebody else
        (&person("carol"), true, false),
        (&alice, false, false),
        (&alice, true, true),
    ] {
        let change = input(&json!({ "operate": operate }));
        let changed = world.notifications().change(by, &id, None, change).await;
        assert_eq!(changed.unwrap().pair.is_some(), has_code, "{:?}", by.kind());
    }

    // Whoever may do nothing has the channel, but no code
    let nobody =
        Principal::pretend("alice", false, Kind::Person).with_scopes([Scope::NotifyManage]);
    let made = world.notifications().add(&nobody, input(&bot), None).await;
    assert!(made.unwrap().pair.is_none());
}

#[tokio::test]
async fn links() {
    let world = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    let bot = json!({ "bot_token": "x" });
    let id = world
        .channel("alice", "telegram", json!({}), bot, |channel| {
            channel.operate = true
        })
        .await;
    let pair = world
        .notifications()
        .pair(&alice, &id, &["tasks:read".to_owned()])
        .await;
    let linked = world
        .notifications()
        .link(&id, "42", &pair.unwrap().code)
        .await;
    assert_eq!(linked.unwrap().as_deref(), Some("alice"));
    let link = json!({
        "chat_user": "42", "qts_user": "alice", "scopes": ["tasks:read"], "created_at": world.now(),
    });
    let links = world.notifications().links(&alice, &id).await.unwrap();
    assert_eq!(view(&links), json!([link]));
    let mut all = link;
    for (name, value) in [
        ("channel_id", &*id),
        ("channel_name", "telegram"),
        ("service", "telegram"),
        ("owner", "alice"),
    ] {
        all[name] = value.into();
    }
    let everybody = world
        .notifications()
        .chat_links(carol.admin().unwrap())
        .await;
    assert_eq!(view(&everybody.unwrap()), json!([all]));
    assert_eq!(world.list(&alice, false).await[0]["linked"], 1);
    world
        .notifications()
        .unlink(&alice, &id, "42")
        .await
        .unwrap();
    assert!(
        world
            .notifications()
            .links(&alice, &id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn services() {
    let world = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    let chinese = Language::from_code("TCH").unwrap();
    let services = async |by: &Principal, language| {
        let services = world.notifications().services(by, language).await.unwrap();
        let services = view(&services);
        services.as_array().unwrap().clone()
    };
    let ids = |services: &[Value]| {
        Vec::from_iter(
            services
                .iter()
                .map(|s| s["id"].as_str().unwrap().to_owned()),
        )
    };
    let all = services(&carol, chinese).await;
    assert_eq!(ids(&all), crate::SERVICES);
    let others = services(&alice, Language::ENGLISH).await;
    assert!(others.len() == all.len() - 1 && !ids(&others).contains(&"qts".to_owned()));
    let title = |services: &[Value]| services[1]["fields"][0]["label"].clone();
    assert_eq!(
        (title(&all), title(&others)),
        (json!("Webhook 網址"), json!("Webhook URL"))
    );
}

#[tokio::test]
async fn adapters() {
    let world = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    let admin = carol.admin().unwrap();
    let manifest = json!({
        "adapter": "mattermost", "title": "Mattermost",
        "fields": [{ "key": "url", "label": "URL", "type": "url", "secret": true }],
        "request": {
            "method": "POST", "url": "{{fields.url}}", "headers": { "Content-Type": "application/json" },
            "body": { "text": "{{event.title}}\n{{task.name}}（{{task.size_h}}）" },
        },
    });
    let added = world
        .notifications()
        .add_adapter(admin, manifest.to_string().as_bytes())
        .await;
    assert_eq!(added.unwrap().id, "mattermost");
    let url = world.server.url("/x");
    let made =
        json!({ "service": "adapter:mattermost", "events": ["*"], "config": { "url": url } });
    let made = world.add(&carol, made).await.unwrap();
    assert_eq!(
        (&made["name"], &made["config"]),
        (&json!("adapter:mattermost"), &json!({}))
    );
    world.emit("task.completed", "carol").await;
    world.send().await;
    let text = world.bodies()[0]["text"].as_str().unwrap().to_owned();
    assert!(text.ends_with("\ndebian \"13\".iso（633 MB）"), "{text}");

    let services = view(
        &world
            .notifications()
            .services(&alice, Language::ENGLISH)
            .await
            .unwrap(),
    );
    let last = services.as_array().unwrap().last().unwrap().clone();
    assert_eq!(
        (&last["id"], &last["adapter"]),
        (&made["service"], &json!(true))
    );
    let adapters = world.notifications().adapters().await.unwrap();
    assert_eq!((adapters.len(), adapters[0].method.as_str()), (1, "POST"));

    let id = id_of(&made).to_owned();
    world
        .notifications()
        .remove_adapter(admin, "mattermost")
        .await
        .unwrap();
    assert!(!world.row(&id).await.enabled);
    let test = world.notifications().test(&carol, &id, None).await.unwrap();
    assert_eq!(test.as_deref(), Some("This adapter has been removed"));
    let refused = world.notifications().add_adapter(admin, b"{}").await;
    assert!(matches!(refused, Err(Refused::Invalid(_))));
}

/// Messages are in the language of the channel, or else in that of its owner,
/// or else in Traditional Chinese as up to 1.4.
#[tokio::test]
async fn languages() {
    let world = World::new().await;
    let id = world.webhook(|_| {}).await;
    let titles = async || {
        world.emit("task.completed", "carol").await;
        world.send().await;
        world.bodies().pop().unwrap()["title"].clone()
    };
    assert_eq!(titles().await, "下載完成：debian \"13\".iso");
    world.speaks("carol", "ENG").await;
    assert_eq!(titles().await, "Download complete: debian \"13\".iso");
    world
        .change(&person("carol"), &id, json!({ "lang": "TCH" }))
        .await
        .unwrap();
    assert_eq!(titles().await, "下載完成：debian \"13\".iso");
}
