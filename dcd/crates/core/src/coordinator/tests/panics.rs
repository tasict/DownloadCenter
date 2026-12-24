//! A mistake in the program costs one task, not the daemon.

use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::Duration;

use dcd_logs::{Log, Output, set_global};

use super::{World, hash, pause, remove, resume};
use crate::state::{Kind, State};

/// The log of all tests, once one of these is among them.
fn log() -> &'static (Log, PathBuf) {
    static LOG: OnceLock<(Log, PathBuf)> = OnceLock::new();
    LOG.get_or_init(|| {
        let name = format!("dc-coordinator-{}.log", std::process::id());
        let path = std::env::temp_dir().join(name);
        let log = Log::new(Output::File(path.clone()), |_| String::new()).unwrap();
        set_global(log.clone());
        (log, path)
    })
}

fn is_logged(text: &str) -> bool {
    let (log, path) = log();
    log.flush(Duration::from_secs(5));
    fs::read_to_string(path).unwrap().contains(text)
}

#[tokio::test]
async fn a_panic_is_the_failure_of_one_task() {
    log();
    let world = World::new().await;
    let (broken, other) = (hash(0xbad), hash(2));
    let mut new = world.new_task(&broken, Kind::Http);
    new.task.owner = "unlucky".to_owned();
    world.handle().add(new).await.unwrap();
    world.add(&other, Kind::Http).await;
    world.pass(5).await;
    world.nas.panics.store(1, Ordering::Relaxed);
    let answer = world.handle().command(&broken, pause()).await;

    let error = answer.unwrap_err().to_string();
    assert!(error.contains("internal error"), "{error}");
    assert!(is_logged(&broken));
    let State::Failed(failure) = &world.task(&broken).state else {
        panic!("{:?}", world.task(&broken).state);
    };
    assert_eq!(failure.code, "internal");
    world.settle().await;
    assert_eq!(world.told(&broken).await.last().unwrap(), "task.failed");
    assert_eq!(world.state(&other), "downloading");
    world.pass(20).await;
    assert_eq!(world.state(&other), "done");

    // The user can go on with it
    world.command(&broken, resume()).await;
    world.pass(30).await;
    assert_eq!(world.state(&broken), "done");
    world.check();
}

/// Wherever it happens, nothing is left that keeps the task from being removed.
#[tokio::test]
async fn a_task_that_panicked_can_be_removed() {
    log();
    for question in 1..=12 {
        let world = World::new().await;
        let task = hash(0xbad);
        let mut new = world.new_task(&task, Kind::Http);
        new.task.owner = "unlucky".to_owned();
        world.nas.panics.store(question, Ordering::Relaxed);
        world.handle().add(new).await.unwrap();
        world.pass(10).await;
        world.command(&task, remove(true)).await;
        world.pass(70).await;
        world.come_to_rest().await;
    }
}

#[tokio::test]
async fn a_panic_in_work_is_the_failure_of_that_work() {
    log();
    let world = World::new().await;
    let (broken, link, other) = (hash(0xbadd), hash(0xbade), hash(2));
    world.disk().panics.insert(broken.clone());
    let mut new = world.new_task(&link, Kind::Http);
    new.task.options.hoster = "panics".to_owned();
    world.handle().add(new).await.unwrap();
    world.add(&broken, Kind::Http).await;
    world.add(&other, Kind::Http).await;
    world.pass(30).await;
    assert_eq!(world.state(&broken), "error");
    assert_eq!(world.state(&link), "error");
    assert_eq!(world.state(&other), "done");
    assert!(is_logged(&format!("on the files of {broken}")));
    world.disk().panics.clear();
    world.command(&broken, resume()).await;
    world.pass(30).await;
    assert_eq!(world.state(&broken), "done");
}

/// The other folders are looked at all the same, and this one the next time.
#[tokio::test]
async fn a_panic_while_space_is_measured_silences_nobody() {
    log();
    let mut world = World::unstarted();
    world.settings.disk_low_mb = 500;
    world.start().await;
    *world.running().files.free.lock().unwrap() = Some(10 << 20);
    world.urls.state().stalls = true;
    let folders = ["/share/one", "/share/two"];
    for (number, folder) in (1..).zip(folders) {
        let mut new = world.new_task(&hash(number), Kind::Http);
        new.task.move_dir = folder.to_owned();
        world.handle().add(new).await.unwrap();
    }
    world.disk().panics.insert(folders[0].to_owned());
    world.pass(70).await;
    let is_paused = |number| world.task(&hash(number)).state == State::Paused;
    world.wait_for(|| is_paused(2)).await;
    assert!(!is_paused(1));
    world.disk().panics.clear();
    world.pass(60).await;
    world.wait_for(|| is_paused(1)).await;
}

/// Then there is no use in going on: `healthz` tells it, and the watchdog starts
/// the daemon again.
#[tokio::test]
async fn a_panic_that_is_not_about_a_task_ends_the_coordinator() {
    let mut world = World::new().await;
    world.add(&hash(1), Kind::Http).await;
    world.pass(5).await;
    world.bt.state().panics = true;
    world.bt.disconnect("it crashed", 0);
    world.bt.connect();
    world.wait_a_little().await;
    let answer = world.handle().command(&hash(1), pause()).await;
    assert!(answer.is_err());
    world.time.pass(30);
    assert_eq!(world.handle().pulse().late, 30);

    world.bt.state().panics = false;
    world.crash(false, 0).await;
    world.start().await;
    world.come_to_rest().await;
}
