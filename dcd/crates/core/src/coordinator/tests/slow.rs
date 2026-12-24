//! Whatever hangs, nobody else waits for it.

use std::time::{Duration, Instant};

use super::{World, hash, pause, resume};
use crate::state::{Kind, State};

/// The answer to a user has to be there by then.
const SOON: Duration = Duration::from_millis(50);

/// Looks at the list, and pauses and resumes a task, again and again.
async fn check_answers(world: &World, task: &str) {
    let mut times = Vec::new();
    for _ in 0..20 {
        for (command, is_paused) in [(pause(), true), (resume(), false)] {
            let began = Instant::now();
            world.command(task, command).await;
            let snapshot = world.snapshot();
            times.push(began.elapsed());
            assert_eq!(snapshot.task(task).unwrap().user_paused, is_paused);
        }
    }
    // The machine may do something else now and then
    times.sort();
    let usual = times[times.len() * 9 / 10];
    assert!(usual < SOON, "{times:?}");
}

#[tokio::test]
async fn an_engine_that_does_not_answer_holds_up_nobody() {
    let world = World::new().await;
    let (torrent, url, new) = (hash(1), hash(2), hash(3));
    world.add(&torrent, Kind::Bt).await;
    world.add(&url, Kind::Http).await;
    world.pass(8).await;
    assert_eq!(world.state(&torrent), "downloading");

    world.bt.state().holds = true;
    world.add(&new, Kind::Bt).await;
    check_answers(&world, &url).await;
    // Of the torrent itself they are what the user wanted, not yet what is
    check_answers(&world, &torrent).await;
    world.command(&torrent, pause()).await;
    world.pass(10).await;
    assert!(world.bt.state().has[&torrent].running);
    check_answers(&world, &url).await;
    assert!(world.task(&url).done > 0, "it goes on meanwhile");

    world.bt.let_go();
    world.pass(2).await;
    assert!(!world.bt.state().has[&torrent].running);
    world.come_to_rest().await;
    assert_eq!(world.state(&new), "done");
}

#[tokio::test]
async fn a_disk_that_hangs_holds_up_nobody() {
    let world = World::new().await;
    let (hangs, other) = (hash(1), hash(2));
    world.gate.close(Some(&hangs));
    world.add(&hangs, Kind::Http).await;
    world.add(&other, Kind::Http).await;
    let is_waiting = || world.gate.waiting() == 1;
    world.wait_for(is_waiting).await;
    check_answers(&world, &hangs).await;
    for _ in 0..40 {
        world.time.pass(1);
        world.urls.pass(1);
        world.wait_a_little().await;
    }
    assert_eq!(world.state(&other), "done");
    assert_eq!(world.task(&hangs).state, State::Queued);

    // Even when every thread there is waits for the disk
    world.gate.close(None);
    for number in 3..20 {
        world.add(&hash(number), Kind::Http).await;
    }
    world.wait_for(|| world.gate.waiting() == 8).await;
    check_answers(&world, &hash(19)).await;

    world.gate.open();
    world.pass(200).await;
    assert!(
        world
            .snapshot()
            .tasks()
            .all(|task| task.state == State::Done)
    );
    world.check();
}

#[tokio::test]
async fn a_database_that_fails_holds_up_nobody_and_loses_nothing() {
    let world = World::new().await;
    let (before, during) = (hash(1), hash(2));
    world.add(&before, Kind::Http).await;
    world.pass(5).await;

    world.faults.fail_batches(4);
    world.add(&during, Kind::Http).await;
    check_answers(&world, &before).await;
    world.pass(1).await;
    assert_eq!(world.told(&during).await, [""; 0]);
    let asked = |hash: &str| {
        let state = world.urls.state();
        state.done.iter().any(|(task, _)| task == hash)
    };
    assert!(
        !asked(&during),
        "nobody could tell after a crash whose that is"
    );

    world.pass(60).await;
    assert!(asked(&during));
    for task in [&before, &during] {
        assert_eq!(world.state(task), "done");
        let told = world.told(task).await;
        let is_by_user = |name: &String| ["task.paused", "task.resumed"].contains(&&**name);
        let told: Vec<&String> = told.iter().filter(|name| !is_by_user(name)).collect();
        assert_eq!(told, ["task.added", "task.started", "task.completed"]);
    }
    let pauses = world.told(&before).await;
    let pauses = pauses.iter().filter(|name| *name == "task.paused");
    assert_eq!(pauses.count(), 20, "each time it was paused");
    world.check();
}

#[tokio::test]
async fn a_site_that_does_not_answer_holds_up_nobody() {
    let world = World::new().await;
    let (hangs, other) = (hash(1), hash(2));
    let mut new = world.new_task(&hangs, Kind::Http);
    new.task.options.hoster = "hangs".to_owned();
    world.handle().add(new).await.unwrap();
    world.add(&other, Kind::Http).await;
    check_answers(&world, &hangs).await;
    world.pass(30).await;
    assert_eq!(world.state(&other), "done");
    world.command(&hangs, super::remove(true)).await;
    world.pass(1).await;
    assert_eq!(world.told(&hangs).await.last().unwrap(), "task.removed");
    world.check();
}
