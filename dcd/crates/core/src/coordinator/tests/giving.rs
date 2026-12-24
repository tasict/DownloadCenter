//! Torrents the daemon hands over itself, and what it takes over.

use super::disk::Folder;
use super::engine::SIZE;
use super::{BEGAN, DOWNLOAD, World, pause, remove, torrent};
use crate::state::{Kind, State};
use dcd_torrent::Torrent;

impl World {
    /// Adds a torrent whose name is at the destination already.
    async fn add_found(&self, number: i64, owner: &str) -> String {
        let content = torrent(number);
        let parsed = Torrent::parse(&*content).unwrap();
        let hash = parsed.info_hash().to_owned();
        let held = self.handle().torrents().save(&hash, &content).unwrap();
        let mut new = self.new_task(&hash, Kind::Bt);
        new.task.source = "movie.torrent".to_owned();
        new.task.owner = owner.to_owned();
        new.task.state = State::Queued;
        new.task.options.adopt_from = DOWNLOAD.to_owned();
        new.torrent = Some((held, super::Facts::new(&parsed)));
        self.handle().add(new).await.unwrap();
        hash
    }

    fn engine_did(&self, hash: &str) -> Vec<String> {
        let state = self.bt.state();
        let done = state.done.iter().filter(|(of, _)| of == hash);
        done.map(|(_, what)| what.clone()).collect()
    }
}

#[tokio::test]
async fn a_torrent_goes_its_way() {
    let world = World::new().await;
    let hash = world.add_torrent(&torrent(1)).await;
    world.pass(30).await;
    assert_eq!(world.state(&hash), "seeding");
    let task = world.task(&hash);
    assert_eq!(task.data_path, format!("{DOWNLOAD}/movie"));
    // It goes on seeding from its private folder
    let folder = Folder {
        of: BEGAN,
        done: SIZE,
    };
    assert_eq!(world.disk().work.get(&hash), Some(&folder));
    world.pass(60).await;
    assert_eq!(world.state(&hash), "done");
    let expected = [
        "task.added",
        "task.started",
        "task.completed",
        "task.seeding_finished",
    ];
    assert_eq!(world.told(&hash).await, expected);
    assert!(world.disk().work.is_empty());
    assert_eq!(world.disk().arrived.len(), 1);
    world.check();
}

#[tokio::test]
async fn another_volume_comes_first() {
    let world = World::new().await;
    let hash = world.add_torrent(&torrent(1)).await;
    world.disk().far.insert(hash.clone());
    world.pass(90).await;
    assert_eq!(world.state(&hash), "done");
    let did = world.engine_did(&hash);
    assert_eq!(did.iter().filter(|what| *what == "add").count(), 2);
    assert_eq!(world.told(&hash).await.len(), 4);
    world.check();
}

/// Killed while the data is handed over, or before anybody heard that it was.
#[tokio::test]
async fn a_hand_over_survives_the_daemon() {
    for after in [false, true] {
        let mut world = World::new().await;
        let hash = world.add_torrent(&torrent(1)).await;
        world.pass(15).await;
        world.gate.close(Some(&hash));
        for _ in 0..10 {
            world.bt.pass(1);
            world.time.pass(1);
            world.settle_unless_held().await;
        }
        assert_eq!(world.state(&hash), "moving");
        if after {
            world.disk().arrived.insert(hash.clone(), BEGAN);
        }
        world.crash(false, 1).await;
        world.start().await;
        world.settle().await;
        world.pass(90).await;
        assert_eq!(world.state(&hash), "done");
        let told = world.told(&hash).await;
        assert_eq!(
            told[1..],
            ["task.started", "task.completed", "task.seeding_finished"]
        );
        world.check();
    }
}

#[tokio::test]
async fn what_is_there_is_not_downloaded() {
    let world = World::new().await;
    let hash = Torrent::parse(torrent(1)).unwrap().info_hash().to_owned();
    world.disk().arrived.insert(hash.clone(), BEGAN);
    world.add_found(1, "admin").await;
    world.pass(3).await;
    assert_eq!(world.state(&hash), "seeding");
    assert!(world.task(&hash).options.adopted);
    // The other one has nothing there
    let other = world.add_found(2, "admin").await;
    world.pass(3).await;
    assert_eq!(world.state(&other), "downloading");
    world.check();
}

/// It takes hours, and nobody else has to wait for that; nor does it go on for
/// nobody.
#[tokio::test]
async fn a_long_look_holds_up_nobody() {
    let world = World::new().await;
    *world.running().files.looks_long.lock().unwrap() = true;
    let first = world.add_found(1, "admin").await;
    world.settle_unless_held().await;
    assert_eq!(world.state(&first), "queued");
    // Everything else goes on, also for the same account
    let others: Vec<_> = (10..20).map(super::hash).collect();
    for hash in &others {
        world.add(hash, Kind::Http).await;
    }
    for _ in 0..200 {
        world.urls.pass(1);
        world.time.pass(1);
        world.settle_unless_held().await;
    }
    assert!(others.iter().all(|hash| world.state(hash) == "done"));
    world.command(&first, pause()).await;
    assert!(world.engine_did(&first).is_empty());

    // The second one of an account waits for the first
    let second = world.add_found(2, "admin").await;
    world.command(&second, remove(false)).await;
    world.command(&first, remove(false)).await;
    // Both end although the look does not
    world.settle().await;
    assert_eq!(world.snapshot().tasks().count(), 10);
    assert!(world.disk().work.is_empty(), "{:?}", world.disk().work);
    world.check();
}
