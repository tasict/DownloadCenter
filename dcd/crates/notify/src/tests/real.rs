//! With the coordinator itself in the place of the list of the other tests.

use dcd_core::{Handle, Host, Loaded, MemoryProfile, Resolving, Sites, SystemClocks};
use dcd_store::TaskRow;

use super::*;
use crate::tasks::Tasks;

/// Nobody has an account at a site, and folders are as they are.
struct Nothing;

impl Sites for Nothing {
    fn resolve(&self, _: Arc<Task>) -> Resolving {
        Box::pin(std::future::pending())
    }

    fn login(&self, _: &Task) -> Option<(String, String)> {
        None
    }
}

impl Host for Nothing {
    fn is_admin(&self, account: &str) -> bool {
        account == "carol"
    }

    fn shown_folder(&self, _: &str, folder: &str) -> String {
        folder.to_owned()
    }
}

async fn coordinator(world: &World) -> Handle {
    let setup = dcd_core::Setup {
        store: world.store.clone(),
        settings: Loaded {
            settings: Settings::new(MemoryProfile::Normal, "/share/Download"),
            migrated: false,
            password_to: None,
        },
        memory: MemoryProfile::Normal,
        net: net(&[]),
        urls: None,
        torrents: None,
        files: Arc::new(Files::new(world.nas.qts())),
        sites: Arc::new(Nothing),
        host: Arc::new(Nothing),
        torrent_dir: world.nas.path("torrents"),
        time: Arc::new(SystemClocks::new()),
        dev: true,
        ticks: false,
    };
    Handle::start(setup).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_reach_the_tasks() {
    let world = World::new().await;
    for (id, position) in [("b", 2), ("a", 1)] {
        let row = TaskRow {
            hash: id.repeat(40),
            owner: "alice".into(),
            kind: "http".into(),
            source: format!("http://h/{id}"),
            name: id.into(),
            state: "queued".into(),
            position,
            options: "{}".into(),
            ..TaskRow::default()
        };
        world
            .write(|batch| {
                batch.put_task(row);
            })
            .await;
    }
    let handle = coordinator(&world).await;
    let mut events = Tasks::events(&handle);
    let notifications = world.for_tasks(Arc::new(handle.clone()));
    let alice = person("alice");
    let say = async |by: &Principal, message: &str| {
        let english = Some(dcd_i18n::Language::ENGLISH);
        let reply = notifications.command(by, english, message).await;
        (reply.ok, reply.reply)
    };
    let yes = |text: &str| (true, text.to_owned());
    assert_eq!(
        say(&alice, "/list").await,
        yes("1. a — Waiting\n2. b — Waiting")
    );
    assert_eq!(say(&alice, "/pause 1").await, yes("Paused: a"));
    assert_eq!(
        say(&alice, "/list").await,
        yes("1. a — Paused\n2. b — Waiting")
    );
    assert_eq!(say(&alice, "/resume all").await, yes("Resumed 1 tasks"));
    assert_eq!(
        say(&alice, "/del 2 confirm").await,
        yes("Removed from the list: b (the files are kept)")
    );
    let kinds = events.next().await.unwrap();
    let kinds = Vec::from_iter(kinds.into_iter().map(|event| event.kind));
    assert_eq!(kinds[0], "task.paused");

    let carol = person("carol");
    let limit = "Download speed limit (for URLs, FTP and torrents each): 2.0 MB/s";
    assert_eq!(say(&carol, "/limit 2M").await, yes(limit));
    assert_eq!(say(&carol, "/sched on").await, yes("Schedule turned on"));
    let settings = handle.snapshot().settings.clone();
    let rates = [&settings.http, &settings.ftp, &settings.bt].map(|kind| kind.max_down);
    assert_eq!((rates, settings.schedule.enabled), ([2048; 3], true));

    Tasks::emit(&handle, "notify.disabled", "carol", Map::new());
    let found = async {
        loop {
            let events = events.next().await.unwrap();
            if events.iter().any(|event| event.kind == "notify.disabled") {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), found)
        .await
        .unwrap();
    handle.stop().await;
}
