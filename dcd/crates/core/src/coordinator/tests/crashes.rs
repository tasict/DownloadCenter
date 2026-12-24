//! The daemon is killed, stopped, or finds another database.

use std::fs;

use dcd_store::{Batch, Db, NewEngineOp};

use super::{Handed, World, hash, pause, prepared, remove, torrent, yields};
use crate::state::Kind;

/// At every moment of a download that is not quite like the one before.
#[tokio::test]
async fn killed_at_any_moment_it_comes_to_the_same_end() {
    let task = hash(1);
    for kind in [Kind::Http, Kind::Bt] {
        // Where something happens: the start, the end of the metadata, the end
        // of the download, the move, the end of the seeding
        for seconds in [0, 1, 4, 20, 22, 24, 25, 26, 63, 66] {
            for at in 0..8 {
                let mut world = World::new().await;
                world.add(&task, kind).await;
                world.pass(seconds).await;
                world.urls.pass(1);
                world.bt.pass(1);
                world.time.pass(1);
                yields(at).await;
                world.crash(at % 2 == 1, at / 3).await;
                world.start().await;
                world.settle().await;
                if world.snapshot().task(&task).is_none() {
                    // Nobody was told that it was added
                    assert_eq!(world.told(&task).await, [""; 0]);
                    world.add(&task, kind).await;
                }
                world.come_to_rest().await;
            }
        }
    }
}

/// What it was asked for the engine did, but nobody heard of it any more.
#[tokio::test]
async fn an_engine_that_was_faster_than_the_answer() {
    let task = hash(1);
    let mut world = World::new().await;
    world.bt.state().holds = true;
    world.add(&task, Kind::Bt).await;
    world.settle().await;
    world.crash(false, 1).await;
    assert_eq!(world.bt.state().has.len(), 1);
    world.bt.let_go();
    world.start().await;
    world.pass(30).await;
    assert_eq!(world.state(&task), "seeding");

    // The same with its removal
    world.bt.state().holds = true;
    world.command(&task, remove(true)).await;
    world.settle().await;
    world.crash(false, 1).await;
    assert!(world.bt.state().has.is_empty());
    world.bt.let_go();
    world.start().await;
    world.come_to_rest().await;
    assert!(world.disk().arrived.is_empty());
}

/// A removal is owed until it is done, whoever is away meanwhile.
#[tokio::test]
async fn a_removal_is_not_forgotten() {
    let (first, second) = (hash(1), hash(2));
    let mut world = World::new().await;
    world.add(&first, Kind::Bt).await;
    world.add(&second, Kind::Bt).await;
    world.pass(10).await;
    world.bt.disconnect("it crashed", 0);
    world.command(&first, remove(false)).await;
    world.settle().await;
    world.stop().await;
    world.start().await;
    world.settle().await;
    let owed = world.store().read(|db| db.engine_ops()).await.unwrap();
    assert_eq!(owed.len(), 1);
    world.bt.state().refusals = 3;
    world.bt.connect();
    world.pass(1).await;
    assert_eq!(world.bt.state().has.len(), 2, "it cannot yet");
    // After one second, two and four
    world.pass(8).await;
    assert_eq!(world.bt.state().has.len(), 1);
    let owed = world.store().read(|db| db.engine_ops()).await.unwrap();
    assert!(owed.is_empty());
    let names: Vec<String> = world
        .bt
        .state()
        .done
        .iter()
        .map(|(_, what)| what.clone())
        .collect();
    assert_eq!(names.iter().filter(|what| *what == "remove").count(), 4);
    world.come_to_rest().await;
}

/// The engine crashes before it answers, and is started again.
#[tokio::test]
async fn a_removal_under_way_is_asked_for_again() {
    let world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Bt).await;
    world.pass(10).await;
    world.bt.state().holds = true;
    world.command(&task, remove(true)).await;
    world.settle().await;
    world.bt.disconnect("it crashed", 0);
    world.settle().await;
    world.bt.let_go();
    world.bt.connect();
    world.pass(2).await;
    assert!(world.bt.state().has.is_empty());
    assert!(world.disk().work.is_empty(), "nobody writes there any more");
    let owed = world.store().read(|db| db.engine_ops()).await.unwrap();
    assert!(owed.is_empty());
    world.come_to_rest().await;
}

/// The user could have changed their mind for a minute. That is long over.
#[tokio::test]
async fn cleaning_up_goes_on_however_late_the_next_start_is() {
    let mut world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Http).await;
    world.pass(5).await;
    world.gate.close(Some(&task));
    world.command(&task, remove(true)).await;
    world.settle_unless_held().await;
    world.crash(false, 0).await;
    assert!(!world.disk().work.is_empty());
    world.time.pass(3600);
    world.start().await;
    world.pass(2).await;
    assert!(world.disk().work.is_empty());
    world.come_to_rest().await;
}

/// One that was forgotten is back at once. An engine that never has what it took
/// is asked less and less often.
#[tokio::test]
async fn an_engine_that_denies_what_it_took_keeps_nobody_busy() {
    for (kind, quiet) in [(Kind::Http, false), (Kind::Http, true), (Kind::Bt, false)] {
        let world = World::new().await;
        let (task, engine) = match kind {
            Kind::Bt => (world.add_torrent(&torrent(1)).await, &world.bt),
            _ => (hash(1), &world.urls),
        };
        if kind != Kind::Bt {
            world.add(&task, kind).await;
        }
        engine.state().stalls = true;
        world.pass(3).await;
        engine.state().has.clear();
        for _ in 0..3 {
            world.pass(1).await;
        }
        assert!(engine.state().has.contains_key(&task));

        let adds = || {
            let done = engine.state().done.clone().into_iter();
            done.filter(|(_, what)| what == "add").count()
        };
        engine.state().loses = Some(quiet);
        engine.state().has.clear();
        let (before, rounds) = (adds(), world.handle().pulse().rounds);
        for _ in 0..60 {
            world.pass(1).await;
        }
        let tries = adds() - before;
        assert!((3..=7).contains(&tries), "{kind:?}: {tries}");
        let rounds = world.handle().pulse().rounds - rounds;
        assert!(rounds < 600, "{kind:?}: {rounds}");
        engine.state().loses = None;
        engine.state().stalls = false;
        world.come_to_rest().await;
        assert_eq!(world.state(&task), "done");
    }
}

/// It keeps something of every torrent it had, also of those it does not run.
#[tokio::test]
async fn an_engine_forgets_a_torrent_that_ended_without_it() {
    let world = World::new().await;
    let (seed, unwanted) = (hash(1), hash(2));
    world.bt.state().seeds_on = true;
    world.add(&seed, Kind::Bt).await;
    world.pass(30).await;
    assert_eq!(world.state(&seed), "seeding");
    // All of it is lost, also in the private folder
    world.disk().arrived.remove(&seed);
    world.disk().work.remove(&seed);
    world.bt.disconnect("it crashed", 0);
    world.bt.state().has.clear();
    world.bt.connect();
    world.pass(3).await;
    assert_eq!(world.state(&seed), "done");
    assert!(world.bt.state().kept.is_empty());

    // It takes this one, forgets it, and its user removes it before it is back
    world.add(&unwanted, Kind::Bt).await;
    world.pass(2).await;
    world.bt.state().loses = Some(false);
    world.bt.state().has.clear();
    world.pass(20).await;
    assert!(world.bt.state().kept.contains(&unwanted));
    world.bt.state().done.clear();
    for task in [&unwanted, &seed] {
        world.command(task, remove(false)).await;
    }
    world.pass(20).await;
    assert!(world.bt.state().kept.is_empty());
    assert!(!world.disk().work.contains_key(&unwanted));
    let once = |task: &String| (task.clone(), "remove".to_owned());
    assert_eq!(world.bt.state().done, [once(&unwanted), once(&seed)]);
    world.bt.state().loses = None;
}

/// The engine for URLs does that when its helper dies: nobody asked for it, and
/// there is no error.
#[tokio::test]
async fn a_task_its_engine_pauses_by_itself_goes_on() {
    for is_new_connection in [false, true] {
        let world = World::new().await;
        let task = hash(1);
        world.add(&task, Kind::Http).await;
        world.pass(5).await;
        if is_new_connection {
            world.urls.disconnect("it crashed", 0);
            world.settle().await;
        }
        let done = {
            let mut engine = world.urls.state();
            engine.done.clear();
            let has = engine.has.get_mut(&task).unwrap();
            has.running = false;
            has.done
        };
        if is_new_connection {
            world.urls.connect();
        }
        world.pass(2).await;
        let resumed = (task.clone(), "resume".to_owned());
        assert!(world.urls.state().done.contains(&resumed));
        world.pass(2).await;
        assert!(world.task(&task).done > done);
        assert_eq!(world.state(&task), "downloading");
        world.come_to_rest().await;
    }
}

/// A request that waits until its batch is stored is as void as any other when
/// the connection is lost: the task asks for it again.
#[tokio::test]
async fn what_waited_for_the_database_is_not_asked_of_the_next_connection() {
    let world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Bt).await;
    world.pass(5).await;
    world.faults.fail_batches(1000);
    world.command(&task, remove(false)).await;
    world.settle().await;
    let removals = || {
        let state = world.bt.state();
        state
            .done
            .iter()
            .filter(|(_, what)| what == "remove")
            .count()
    };
    assert_eq!(removals(), 0, "it is not stored yet");
    world.bt.disconnect("it crashed", 0);
    world.settle().await;
    world.bt.connect();
    world.settle().await;
    world.faults.fail_batches(0);
    world.pass(40).await;
    assert_eq!(removals(), 1);
    assert!(world.bt.state().has.is_empty());
    assert!(world.disk().work.is_empty());
    world.check();
}

/// The database could not be written since the task was added again, so after the
/// crash there is only the one that was removed before.
#[tokio::test]
async fn a_successor_that_was_never_stored_leaves_nothing() {
    for kind in [Kind::Http, Kind::Bt] {
        let mut world = World::new().await;
        let task = hash(1);
        world.add(&task, kind).await;
        world.pass(10).await;
        // It is being cleaned up when it is added again
        world.gate.close(Some(&task));
        world.command(&task, remove(false)).await;
        world.wait_for(|| world.gate.waiting() > 0).await;
        world.faults.fail_batches(1000);
        world.add(&task, kind).await;
        world.gate.open();
        world.pass(10).await;
        assert!(!world.disk().work.contains_key(&task));
        let has_it = |world: &World| {
            let engines = [&world.urls, &world.bt];
            engines.iter().any(|e| e.state().has.contains_key(&task))
        };
        assert!(!has_it(&world), "nothing is done before it is stored");
        world.crash(false, 0).await;
        world.faults.fail_batches(0);
        world.start().await;
        world.pass(2).await;
        assert!(world.snapshot().task(&task).is_none());
        assert!(world.disk().work.is_empty());
        assert!(!has_it(&world));
        world.add(&task, kind).await;
        world.come_to_rest().await;
        assert_eq!(world.state(&task), "done");
    }
}

/// Also when it was removed and added again between two looks at the database.
#[tokio::test]
async fn what_was_noted_about_a_task_is_not_about_the_next() {
    let world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Bt).await;
    world.pass(10).await;
    let mut batch = Batch::new();
    batch.set_extra(&task, "moved", "here");
    world.store().write(batch).await.unwrap();
    let noted = || async {
        let task = task.clone();
        let read = move |db: &Db<'_>| db.extra(&task, "moved");
        world.store().read(read).await.unwrap()
    };
    assert_eq!(noted().await.as_deref(), Some("here"));
    world.faults.fail_batches(1);
    world.command(&task, remove(false)).await;
    world.add(&task, Kind::Bt).await;
    world.settle().await;
    world.time.pass(1);
    world.settle().await;
    assert_eq!(noted().await, None);
    world.come_to_rest().await;
}

/// Without its engine nothing keeps a removed task from being cleaned up at once,
/// but its folder is still that of the task which had the id before.
#[tokio::test]
async fn a_folder_is_cleaned_up_by_one_task_at_a_time() {
    let world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Http).await;
    world.pass(5).await;
    world.gate.close(Some(&task));
    world.command(&task, remove(false)).await;
    world.wait_for(|| world.gate.waiting() > 0).await;
    world.add(&task, Kind::Http).await;
    world.urls.disconnect("it crashed", 0);
    world.settle_unless_held().await;
    world.command(&task, remove(true)).await;
    world.settle_unless_held().await;
    assert_eq!(world.gate.waiting(), 1);
    world.add(&task, Kind::Http).await;
    world.settle_unless_held().await;
    world.come_to_rest().await;
    assert_eq!(world.state(&task), "done");
}

/// The database still lists it: a daemon that ends now starts with it again.
#[tokio::test]
async fn nothing_leaves_the_engine_before_that_is_stored() {
    let world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Bt).await;
    world.pass(5).await;
    world.faults.fail_batches(1000);
    world.command(&task, remove(true)).await;
    world.add(&task, Kind::Bt).await;
    world.bt.disconnect("it crashed", 0);
    world.settle().await;
    world.bt.connect();
    world.pass(100).await;
    assert!(world.bt.state().has.contains_key(&task));
    world.faults.fail_batches(0);
    world.come_to_rest().await;
}

/// Whoever added it: it takes a slot and bandwidth, and nobody can stop it.
#[tokio::test]
async fn a_torrent_that_no_task_knows_leaves_the_engine_within_a_minute() {
    let world = World::new().await;
    let task = hash(1);
    world.bt.state().seeds_on = true;
    world.add(&task, Kind::Bt).await;
    world.pass(30).await;
    let theirs = world.bt.state().has[&task].clone();
    world.bt.state().has.insert(hash(2), theirs);
    world.pass(60).await;
    let has: Vec<String> = world.bt.state().has.keys().cloned().collect();
    assert_eq!(has, [task]);
    world.bt.state().seeds_on = false;
    world.come_to_rest().await;
}

/// Another database was put in place: an older one, or one that 1.5.1 used in
/// between.
#[tokio::test]
async fn what_does_not_fit_the_database_goes() {
    let (known, unknown) = (hash(1), hash(2));
    let mut world = World::new().await;
    let content = torrent(1);
    let known_torrent = world.add_torrent(&content).await;
    world.add(&known, Kind::Bt).await;
    world.pass(5).await;
    world.stop().await;
    let older = fs::read(world.database()).unwrap();
    world.start().await;
    world.add(&unknown, Kind::Bt).await;
    world.pass(5).await;
    assert_eq!(world.bt.state().has.len(), 3);
    world.stop().await;
    fs::write(world.database(), older).unwrap();
    // What 2.x noted is gone, and an owed removal is of a task that is there
    prepared(&world.database(), |batch| {
        batch.delete_extra(&known_torrent, "torrent");
        batch.add_engine_op(NewEngineOp {
            engine: "libtorrent".to_owned(),
            engine_ref: known.clone(),
            op: "remove".to_owned(),
        });
    });
    world.bt.state().seeds_on = true;
    world.start().await;
    world.pass(60).await;
    let has: Vec<String> = world.bt.state().has.keys().cloned().collect();
    assert!(has.contains(&known) && !has.contains(&unknown), "{has:?}");
    let done = world.bt.state().done.clone();
    assert!(!done.contains(&(known.clone(), "remove".to_owned())));
    let facts = world.snapshot().facts(&known_torrent).cloned();
    assert_eq!(
        facts.expect("read again").trackers,
        ["https://one.example/"]
    );
    world.bt.state().seeds_on = false;
    world.pass(80).await;
    for task in [&known, &known_torrent] {
        assert_eq!(world.state(task), "done");
    }
    // Its folder is found by the daily pass
    assert!(world.disk().work.contains_key(&unknown));
    world.time.pass(86_400);
    world.settle().await;
    assert!(world.disk().work.is_empty());
    world.check();
}

#[tokio::test]
async fn a_stop_waits_for_what_is_under_way() {
    let task = hash(1);
    let mut world = World::new().await;
    world.add(&task, Kind::Http).await;
    world.pass(19).await;
    world.gate.close(Some(&task));
    world.urls.pass(5);
    world.time.pass(5);
    world.wait_for(|| world.gate.waiting() == 1).await;
    assert_eq!(world.state(&task), "moving");
    // An engine that hangs does not matter
    world.bt.state().holds = true;

    let handle = world.handle().clone();
    let stopping = tokio::spawn(async move { handle.stop().await });
    world.wait_a_little().await;
    assert!(!stopping.is_finished(), "files are being moved");
    let late = world.handle().command(&task, pause()).await;
    assert!(late.is_err(), "nothing new is begun");
    world.gate.open();
    stopping.await.unwrap();
    let id = task.clone();
    let row = world.store().read(move |db| db.task(&id)).await.unwrap();
    assert_eq!(row.unwrap().state, "done");
    world.running.take().unwrap().store.close();
    world.bt.let_go();
    world.start().await;
    world.come_to_rest().await;
}

/// The database cannot be written. The daemon ends all the same, soon.
#[tokio::test]
async fn a_stop_does_not_wait_for_a_database_for_ever() {
    let world = World::new().await;
    world.faults.fail_batches(1000);
    world.add(&hash(1), Kind::Http).await;
    let handle = world.handle().clone();
    let stopping = tokio::spawn(async move { handle.stop().await });
    for _ in 0..10 {
        world.wait_a_little().await;
        world.time.pass(1);
    }
    world.wait_for(|| stopping.is_finished()).await;
}

/// The small things after the end that no step asks for again.
#[tokio::test]
async fn tidying_goes_on_after_a_crash() {
    let mut world = World::new().await;
    let task = hash(1);
    world.add(&task, Kind::Bt).await;
    world.pass(30).await;
    // It hangs while the private folder is deleted
    world.gate.close(Some(&task));
    while world.state(&task) != "done" {
        world.bt.pass(1);
        world.time.pass(1);
        world.wait_a_little().await;
    }
    world.wait_for(|| world.gate.waiting() == 1).await;
    // Until that is stored
    world.wait_a_little().await;
    world.crash(false, 0).await;
    assert!(world.disk().work.contains_key(&task));
    world.start().await;
    world.settle().await;
    assert!(world.disk().work.is_empty());
    assert_eq!(
        world.told(&task).await.last().unwrap(),
        "task.seeding_finished"
    );
}

/// Handed over a moment before the daemon was killed, or never.
#[tokio::test]
async fn a_task_whose_user_heard_nothing_can_be_added_again() {
    let task = hash(1);
    let mut world = World::new().await;
    world.faults.fail_batches(1000);
    let handed = world.add(&task, Kind::Http).await;
    assert!(matches!(handed, Handed::New(_)));
    world.crash(false, 0).await;
    world.faults.fail_batches(0);
    world.start().await;
    assert!(world.snapshot().task(&task).is_none());
    assert!(matches!(world.add(&task, Kind::Http).await, Handed::New(_)));
    world.come_to_rest().await;
}
