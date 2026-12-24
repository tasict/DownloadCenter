//! Everybody hears of everything that happened, and of nothing else.

use serde_json::{Map, Value};

use super::{PATIENCE, World, hash, pause, remove, yields};
use crate::event::Viewer;
use crate::state::Kind;

#[tokio::test]
async fn a_slow_reader_misses_nothing() {
    let world = World::new().await;
    let mut slow = world.handle().events();
    let task = hash(1);
    world.add(&task, Kind::Http).await;
    for number in 0..10_000 {
        let data = Map::from_iter([("number".to_owned(), Value::from(number))]);
        world.handle().emit("test.number", "admin", data);
        if number % 1000 == 0 {
            world.pass(5).await;
        }
    }
    world.settle().await;
    let mut late = world.handle().journal().after(0);
    let last = world.handle().journal().last_id().await.unwrap();
    for reader in [&mut slow, &mut late] {
        let mut events = Vec::new();
        while reader.position() < last {
            events.extend(reader.next().await.unwrap());
        }
        assert!(events.is_sorted_by(|a, b| a.id < b.id));
        let numbers = events.iter().filter(|event| event.kind == "test.number");
        let numbers = numbers.map(|event| event.data.as_ref().unwrap()["number"].as_u64());
        assert!(numbers.eq((0..10_000).map(Some)));
        let others = events.iter().filter(|event| event.task.is_some());
        let others: Vec<&str> = others.map(|event| event.kind.as_str()).collect();
        assert_eq!(others, ["task.added", "task.started", "task.completed"]);
    }
    // And it goes on with what comes next
    let next = tokio::spawn(async move { slow.next().await.unwrap() });
    yields(5).await;
    world.command(&task, remove(false)).await;
    assert_eq!(next.await.unwrap()[0].kind, "task.removed");
}

/// Where a task came from, for those who listen.
#[tokio::test]
async fn an_added_task_says_what_it_came_with() {
    let world = World::new().await;
    let mut events = world.handle().events();
    for (number, kind, imported) in [
        (1, Kind::Http, false),
        (2, Kind::Bt, false),
        (3, Kind::Http, true),
        (4, Kind::Bt, true),
    ] {
        let mut new = world.new_task(&hash(number), kind);
        new.task.imported = imported;
        world.handle().add(new).await.unwrap();
    }
    world.settle().await;
    let events = events.next().await.unwrap();
    let added = events.iter().filter(|event| event.kind == "task.added");
    let sources = added.map(|event| event.data.as_ref().unwrap()["source"].as_str());
    let want = ["url", "magnet", "import", "import"].map(Some);
    assert_eq!(sources.collect::<Vec<_>>(), want);
}

/// The event is stored in the very moment in which the reader looks.
#[tokio::test]
async fn what_happens_while_somebody_looks_wakes_them() {
    let world = World::new().await;
    let mut events = world.handle().events();
    for number in 0..500 {
        let next = tokio::spawn(async move {
            let found = events.next().await.unwrap();
            (events, found)
        });
        yields(number % 7).await;
        world.handle().emit("test.number", "", Map::new());
        let next = tokio::time::timeout(PATIENCE, next).await;
        let found;
        (events, found) = next.expect("it is not told").unwrap();
        assert_eq!(found.len(), 1);
    }
}

#[tokio::test]
async fn whoever_listens_late_hears_what_happened_at_the_start() {
    let mut world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Bt).await;
    world.pass(20).await;
    world.crash(false, 0).await;
    // It is complete before the daemon is back
    world.bt.pass(20);
    world.start().await;
    world.pass(10).await;
    let told = world.told(&task).await;
    assert_eq!(told, ["task.added", "task.started", "task.completed"]);

    let mut events = world.handle().events();
    let since = events.next().await.unwrap();
    let since: Vec<&str> = since.iter().map(|event| event.kind.as_str()).collect();
    assert!(since.contains(&"task.completed"));
    assert!(!since.contains(&"task.started"), "that was before");
}

/// The daemon is killed at many moments, and what it was writing is lost or
/// not. The events in the table and the rows of the tasks have to agree.
#[tokio::test]
async fn an_event_is_there_if_and_only_if_its_change_is() {
    let task = hash(1);
    let mut seen = [0; 4];
    for at in 0..90 {
        let mut world = World::new().await;
        world.add(&task, Kind::Http).await;
        // Around the start, the end, and the removal
        let (seconds, rest) = [(0, 0), (1, 0), (2, 0), (20, 0), (21, 0), (22, 1)][at / 15];
        world.pass(seconds).await;
        if rest == 1 {
            drop(world.handle().command(&task, remove(true)));
        } else {
            world.urls.pass(1);
            world.time.pass(1);
        }
        yields(at % 15).await;
        world.crash(at % 2 == 0, 0).await;

        let store = dcd_store::Store::open(&world.database()).unwrap();
        let row = {
            let task = task.clone();
            store.read(move |db| db.task(&task)).await.unwrap()
        };
        let events = store.read(|db| db.events_after(0, 100)).await.unwrap();
        store.close();
        let is_told = |kind: &str| events.iter().any(|event| event.kind == kind);
        let row = row.unwrap_or_default();
        let changes = [
            ("task.added", !row.hash.is_empty()),
            ("task.started", row.started_at > 0),
            ("task.completed", row.finished_at > 0),
            ("task.removed", row.removed_at > 0),
        ];
        for (seen, (event, has_changed)) in seen.iter_mut().zip(changes) {
            assert_eq!(is_told(event), has_changed, "{event} at {at}: {row:?}");
            *seen += usize::from(has_changed);
        }
    }
    // It has to be there sometimes and sometimes not to tell anything
    assert!(seen.iter().all(|n| (1..90).contains(n)), "{seen:?}");
}

#[tokio::test]
async fn low_space_is_told_once_with_the_folder() {
    let mut world = World::unstarted();
    world.settings.disk_low_mb = 500;
    world.start().await;
    *world.running().files.free.lock().unwrap() = Some(10 << 20);
    let mut new = world.new_task(&hash(1), Kind::Http);
    new.task.move_dir = "/share/homes/ann/films".to_owned();
    world.handle().add(new).await.unwrap();
    world.urls.state().holds = true;
    world.pass(150).await;
    let task = world.task(&hash(1));
    assert!(
        task.user_paused || task.state.name() == "paused",
        "{task:?}"
    );

    let ask = |user, admin| Viewer {
        user,
        admin,
        all_tasks: admin,
    };
    let journal = world.handle().journal();
    for (viewer, folder) in [
        (ask("admin", true), "homes/ann/films"),
        (ask("ann", false), "homes/ann/films"),
        (ask("bob", false), "homes"),
    ] {
        let page = journal.page(None, 0, viewer).await.unwrap();
        let low = page.events.iter().filter(|event| event.kind == "disk.low");
        let low: Vec<_> = low.map(|event| event.data.clone().unwrap()).collect();
        assert_eq!(low.len(), 1);
        assert_eq!(low[0]["folder"], folder);
    }
}

#[tokio::test]
async fn a_page_says_where_to_go_on() {
    let world = World::new().await;
    for number in 1..=3 {
        world.add(&hash(number), Kind::Http).await;
    }
    world.settle().await;
    let journal = world.handle().journal();
    let admin = Viewer {
        user: "admin",
        admin: true,
        all_tasks: true,
    };
    let first = journal.page(Some(0), 2, admin).await.unwrap();
    assert_eq!((first.events.len(), first.last_id), (2, 2));
    let rest = journal.page(Some(first.last_id), 2, admin).await.unwrap();
    assert_eq!((rest.events.len(), rest.last_id), (1, 3));
    // Whoever may not see them still gets on
    let other = Viewer {
        user: "bob",
        admin: false,
        all_tasks: false,
    };
    let nothing = journal.page(Some(0), 2, other).await.unwrap();
    assert_eq!((nothing.events.len(), nothing.last_id), (0, 2));
    // And somebody who has seen nothing yet begins at the end
    world.command(&hash(1), pause()).await;
    world.settle().await;
    let newest = journal.page(None, 1, admin).await.unwrap();
    assert_eq!(newest.last_id, journal.last_id().await.unwrap());
}

#[tokio::test]
async fn that_an_engine_is_gone_is_told_once_and_only_if_it_crashed() {
    let world = World::new().await;
    world.add(&hash(1), Kind::Bt).await;
    world.pass(5).await;
    let told = async || {
        let events = world.events().await.into_iter();
        let events = events.filter(|event| event.kind.starts_with("engine."));
        events.map(|event| event.kind).collect::<Vec<_>>()
    };
    world.bt.restart_for_settings();
    world.pass(2).await;
    world.bt.connect();
    world.pass(2).await;
    assert_eq!(told().await, [""; 0]);
    assert!(world.bt.state().has[&hash(1)].running);

    for _ in 0..3 {
        world.bt.disconnect("it crashed", 0);
        world.pass(2).await;
    }
    world.bt.connect();
    world.pass(2).await;
    assert_eq!(told().await, ["engine.down", "engine.up"]);
    assert_eq!(world.state(&hash(1)), "downloading");
}
