//! While nothing happens the daemon does nothing, so that the disks and the
//! processor can sleep.

use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::{Time, World, hash, new_task, pause, prepared, yields};
use crate::state::{Kind, State};
use crate::task::Task;

/// Fifty torrents that seed, with nobody who wants anything of them.
async fn fifty_seeds(ticks: bool) -> World {
    let mut world = World::unstarted();
    world.settings.bt.max_num = 50;
    world.settings.torrent.max_seeding = 0;
    world.ticks = ticks;
    world.bt.state().seeds_on = true;
    world.start().await;
    for number in 1..=50 {
        world.add(&hash(number), Kind::Bt).await;
    }
    world.pass(130).await;
    let seeds = |world: &World| {
        let snapshot = world.snapshot();
        snapshot
            .tasks()
            .filter(|task| task.state == State::Seeding)
            .count()
    };
    assert_eq!(seeds(&world), 50);
    world
}

fn database(world: &World) -> [Option<Vec<u8>>; 2] {
    let file = |name| fs::read(world.folder.join(name)).ok();
    [file("dc.db"), file("dc.db-wal")]
}

/// Lets time pass without asking anything, which would be something to do.
async fn sleep(world: &World, seconds: usize) -> u64 {
    let before = world.handle().pulse().rounds;
    for _ in 0..seconds {
        world.bt.pass(1);
        world.time.pass(1);
        yields(10).await;
    }
    world.handle().pulse().rounds - before
}

#[tokio::test]
async fn idle_seeds_have_nothing_written() {
    let world = fifty_seeds(false).await;
    let before = database(&world);
    assert!(before[1].as_ref().is_some_and(|wal| !wal.is_empty()));
    let listed = world.bt.state().listings;
    let rounds = sleep(&world, 1800).await;
    assert!(database(&world) == before, "something was written");
    // Every five seconds the engine is asked, and now and then all is compared
    let listed = world.bt.state().listings - listed;
    assert!((300..=420).contains(&listed), "{listed}");
    // All of them every 45 seconds, and their files once a minute
    assert!(rounds <= 40 + 30, "{rounds}");
}

#[tokio::test]
async fn what_the_seeds_did_is_written_once_a_minute() {
    let world = fifty_seeds(false).await;
    let task = hash(7);
    let stored = async || {
        let task = task.clone();
        let row = world.store().read(move |db| db.task(&task)).await;
        row.unwrap().unwrap().up_total
    };
    let upload = |total| world.bt.state().has.get_mut(&task).unwrap().uploaded = total;
    upload(5000);
    world.pass(6).await;
    // The last time was long ago
    assert_eq!(stored().await, 5000);
    upload(9000);
    world.pass(50).await;
    assert_eq!(world.task(&task).up_total, 9000);
    assert_eq!(stored().await, 5000);
    world.pass(10).await;
    assert_eq!(stored().await, 9000);
}

#[tokio::test]
async fn five_hundred_idle_tasks_wake_nobody() {
    let mut world = World::unstarted();
    prepared(&world.database(), |batch| {
        for number in 1..=500 {
            let kind = Kind::ALL[number % 3];
            let mut task = new_task(&hash(number), kind).task;
            task.position = number as i64;
            if number % 2 == 0 {
                task.user_paused = true;
            } else {
                task.state = State::Done;
                task.finished_at = 1_760_000_000;
                task.data_path = "/share/Download/movie".to_owned();
            }
            batch.put_task(task.row());
        }
    });
    world.start().await;
    world.settle().await;
    // The first daily pass comes a minute after the start
    world.pass(70).await;
    assert_eq!(world.snapshot().tasks().len(), 500);
    let before = database(&world);
    // Engines have their paused tasks too, and all of these are compared every
    // 45 seconds, for each of the two at the same moment. Nothing else is due
    let rounds = sleep(&world, 3600).await;
    assert!((1..=2 * 80).contains(&rounds), "{rounds}");
    assert!(database(&world) == before);
    let pulse = world.handle().pulse();
    assert_eq!(pulse.late, 0, "it has nothing to do");

    // It wakes when something is due, not when somebody looks
    let wakes = world.time.now().unix + 600;
    world.command(&hash(2), super::resume()).await;
    let minutes = super::Command::Pause {
        minutes: 10,
        by: "user".to_owned(),
    };
    world.command(&hash(2), minutes).await;
    world.settle().await;
    assert_eq!(world.task(&hash(2)).wake_time, wakes);
    let rounds = sleep(&world, 595).await;
    // Also once a minute, for somebody may set the clock
    assert!(rounds <= 2 * 14 + 10, "{rounds}");
    assert!(world.task(&hash(2)).user_paused);
    sleep(&world, 10).await;
    assert!(!world.task(&hash(2)).user_paused);
}

/// Whoever writes a list again and again goes by that.
#[tokio::test]
async fn a_task_that_did_not_change_is_the_same_value() {
    let world = fifty_seeds(false).await;
    world.settle().await;
    let mut before = world.snapshot();
    let mut replaced = 0;
    for _ in 0..90 {
        world.handle().look();
        world.pass(1).await;
        let now = world.snapshot();
        let is_other = |task: &&Arc<Task>| !Arc::ptr_eq(task, before.task(&task.hash).unwrap());
        replaced += now.tasks().filter(is_other).count();
        before = now;
    }
    // Only when all of them are compared, every 45 seconds
    assert!((50..=150).contains(&replaced), "{replaced}");
}

#[tokio::test]
async fn without_tasks_it_sleeps_till_the_next_day() {
    let world = World::new().await;
    world.pass(70).await;
    assert_eq!(sleep(&world, 7200).await, 0);
}

/// The switch for measurements: once a second, as versions up to 1.5 worked.
/// The folders it would sweep belong to the installed Download Center.
#[tokio::test]
async fn an_instance_for_development_leaves_the_shares_alone() {
    for dev in [false, true] {
        let mut world = World::unstarted();
        world.dev = dev;
        world.start().await;
        world.pass(5).await;
        world.time.pass(2 * 86_400);
        world.settle().await;
        let sweeps = *world.running().files.sweeps.lock().unwrap();
        assert_eq!(sweeps == 0, dev, "{sweeps}");
    }
}

#[tokio::test]
async fn with_ticks_it_works_every_second() {
    let world = fifty_seeds(true).await;
    let listed = world.bt.state().listings;
    let rounds = sleep(&world, 60).await;
    assert!(rounds >= 60, "{rounds}");
    assert!(world.bt.state().listings - listed >= 59);
}

/// What `healthz` goes by.
#[tokio::test]
async fn a_coordinator_that_hangs_is_late() {
    let world = World::new().await;
    world.add(&hash(1), Kind::Http).await;
    world.settle().await;
    let before = world.handle().pulse();
    assert_eq!((before.late, before.last), (0, world.time.now().unix));

    world.nas.gate.close(Some("admin"));
    // The coordinator has the only thread of this runtime
    let (handle, nas, time) = (
        world.handle().clone(),
        world.nas.clone(),
        world.time.clone(),
    );
    let watcher = thread::spawn(move || {
        while nas.gate.waiting() == 0 {
            thread::sleep(Duration::from_millis(1));
        }
        time.pass(30);
        let late = handle.pulse().late;
        nas.gate.open();
        late
    });
    world.command(&hash(1), pause()).await;
    assert_eq!(watcher.join().unwrap(), 30);
    world.settle().await;
    assert_eq!(world.handle().pulse().late, 0);
}
