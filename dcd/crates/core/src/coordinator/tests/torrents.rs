//! A torrent belongs to one task, and so does its file: the trackers in there can
//! hold a key of its owner.

use std::fs;

use dcd_torrent::Torrent;

use super::{Handed, NewSource, World, remove, torrent};
use crate::coordinator::{Held, SaveError};
use crate::error::Error;
use crate::state::Kind;

/// Another file for the same torrent: only the tracker is another one.
fn with_other_tracker(content: &[u8]) -> Vec<u8> {
    let text = String::from_utf8(content.to_vec()).unwrap();
    let other = text.replace("//one.", "//bad.").replace("//two.", "//bad.");
    assert_ne!(text, other);
    assert_eq!(id(content), id(other.as_bytes()));
    other.into_bytes()
}

fn id(content: &[u8]) -> String {
    Torrent::parse(content).unwrap().info_hash().to_owned()
}

impl World {
    fn save(&self, content: &[u8]) -> Result<Held, SaveError> {
        self.handle().torrents().save(&id(content), content)
    }

    fn is_taken(&self, content: &[u8]) -> bool {
        matches!(self.save(content), Err(SaveError::Taken))
    }

    fn file(&self, hash: &str) -> Vec<u8> {
        fs::read(self.torrent_dir().join(format!("{hash}.torrent"))).unwrap()
    }

    async fn add_source(&self, task: &str, content: &[u8]) {
        let source = NewSource {
            task: task.to_owned(),
            hash: id(content),
            name: "movie".to_owned(),
            torrent: self.save(content).unwrap(),
        };
        let added = self.handle().add_source(source).await;
        assert!(matches!(added, Ok(Handed::New(_))));
    }

    async fn undo(&self, hash: &str) -> Result<(), Error> {
        self.handle().undo(hash, None).await
    }
}

#[tokio::test]
async fn the_file_of_a_task_is_not_replaced() {
    let mut world = World::new().await;
    let (own, other) = (torrent(1), torrent(2));
    let task = world.add_torrent(&own).await;
    world.add_source(&task, &other).await;
    for starts_again in [false, true] {
        if starts_again {
            world.stop().await;
            world.start().await;
        }
        for content in [&own, &other] {
            assert!(world.is_taken(&with_other_tracker(content)));
            assert!(world.is_taken(content), "nor by the same file");
            assert_eq!(world.file(&id(content)), *content);
            let whose = world.handle().whose(&id(content)).await.unwrap();
            assert_eq!(whose.unwrap().hash, task);
        }
    }
    world.come_to_rest().await;
}

/// Two of them could be stored before one of them is added.
#[tokio::test]
async fn a_torrent_is_added_by_one_at_a_time() {
    let world = World::new().await;
    let content = torrent(1);
    let task = id(&content);
    let held = world.save(&content).unwrap();
    assert!(world.is_taken(&with_other_tracker(&content)));
    // Nor by a link, which would then go on with this file
    let by_link = world.handle().add(world.new_task(&task, Kind::Bt)).await;
    assert!(matches!(by_link, Err(Error::Duplicate)));
    assert_eq!(world.file(&task), content);
    assert!(world.handle().whose(&task).await.unwrap().is_none());
    // It was given up
    drop(held);
    world.add_torrent(&with_other_tracker(&content)).await;
    assert_eq!(world.file(&task), with_other_tracker(&content));
    world.come_to_rest().await;
}

#[tokio::test]
async fn a_removed_task_leaves_its_torrent_to_others() {
    let world = World::new().await;
    let (own, other) = (torrent(1), torrent(2));
    let task = world.add_torrent(&own).await;
    world.add_source(&task, &other).await;
    world.pass(5).await;
    // Brought back, it has both of them as before
    world.command(&task, remove(false)).await;
    world.undo(&task).await.unwrap();
    assert!(world.is_taken(&own) && world.is_taken(&other));

    // Only stored, and never added: the file is another one all the same
    world.command(&task, remove(false)).await;
    drop(world.save(&with_other_tracker(&other)).unwrap());
    assert!(!world.is_taken(&other), "nobody has it now");
    assert!(matches!(world.undo(&task).await, Err(Error::NotFound)));

    // What is refused leaves the other one free. Nothing is left of the task
    // before, which kept its own here while it went on with the other
    let kept = world.torrent_dir().join(format!("{task}.orig.torrent"));
    fs::write(&kept, &own).unwrap();
    let new = with_other_tracker(&own);
    assert_eq!(world.add_torrent(&new).await, task);
    assert_eq!(world.file(&task), new);
    assert!(!kept.exists());
    world.command(&task, remove(false)).await;
    world.undo(&task).await.unwrap();
    let facts = world.snapshot().facts(&task).cloned().unwrap();
    assert_eq!(facts.trackers, ["https://bad.example/"]);
    world.come_to_rest().await;
}

/// The file of a finished task stays, so that it can be added again from the
/// history. Whoever has only a link gets the torrent from others.
#[tokio::test]
async fn a_link_does_not_find_the_file_of_a_removed_task() {
    for starts_again in [false, true] {
        let mut world = World::new().await;
        let content = torrent(1);
        let task = world.add_torrent(&content).await;
        world.come_to_rest().await;
        world.command(&task, remove(false)).await;
        world.pass(62).await;
        assert_eq!(world.file(&task), content);
        world.bt.disconnect("it crashed", 0);
        world.add(&task, Kind::Bt).await;
        world.settle().await;
        if starts_again {
            world.crash(false, 0).await;
            world.start().await;
        }
        assert!(world.snapshot().facts(&task).is_none());
        world.bt.connect();
        world.pass(2).await;
        assert_eq!(world.state(&task), "metadata");
        world.come_to_rest().await;
    }
}

/// What is in memory is gone after a crash, but not the file of the other one.
#[tokio::test]
async fn a_task_never_goes_on_with_the_file_of_another() {
    for is_stored in [false, true] {
        let mut world = World::new().await;
        let content = torrent(1);
        let task = world.add_torrent(&content).await;
        world.pass(5).await;
        if !is_stored {
            world.faults.fail_batches(1000);
        }
        world.command(&task, remove(false)).await;
        world.settle().await;
        let held = world.save(&with_other_tracker(&content)).unwrap();
        world.crash(false, 0).await;
        drop(held);
        world.faults.fail_batches(0);
        {
            let mut engine = world.bt.state();
            engine.has.clear();
            engine.done.clear();
        }
        world.start().await;
        if is_stored {
            world.undo(&task).await.unwrap();
        }
        world.pass(5).await;
        assert_eq!(world.state(&task), "error");
        assert_eq!(world.bt.state().done, []);
        world.command(&task, remove(false)).await;
        world.add_torrent(&content).await;
        world.come_to_rest().await;
        assert_eq!(world.state(&task), "done");
    }
}
