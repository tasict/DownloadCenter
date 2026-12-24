//! The engine as the task core has it: through `dcd_engine`'s interface only.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dcd_engine::{
    Added, Command, Connection, Engine, Error, Health, State, Status, Statuses, Terms,
};
use rustix::process::{Pid, Signal, kill_process};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

use super::fake::Door;
use super::world::{File, FileServer, Rig, Scratch, Setup, add, check, eventually, noise, run};
use crate::engine::Step;
use crate::{NAME, UrlEngine};

const ADMIN: Terms = Terms {
    admin: true,
    by_program: false,
    proxy: String::new(),
    official: false,
};

/// The connection that comes next, or is there.
async fn connected(health: &mut watch::Receiver<Health>) -> Arc<dyn Connection> {
    let up = health.wait_for(|health| matches!(health, Health::Up(_)));
    match &*up.await.unwrap() {
        Health::Up(connection) => connection.clone(),
        _ => unreachable!(),
    }
}

/// The task `id`, once it is in this state.
async fn state(connection: &dyn Connection, id: &str, state: State) -> Arc<Status> {
    loop {
        let statuses = connection.statuses(false).await.unwrap();
        let status = &statuses[id];
        if status.state == state {
            return status.clone();
        }
        assert_ne!(status.state, State::Error, "{}", status.error_message);
        sleep(Duration::from_millis(20)).await;
    }
}

fn end(rig: &Rig) {
    let pid = Pid::from_raw(rig.pid().cast_signed()).unwrap();
    kill_process(pid, Signal::KILL).unwrap();
}

#[test]
fn a_download() {
    run(async {
        let data = noise(300_000, 71);
        let server = FileServer::start(File {
            data: data.clone(),
            ..File::default()
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let engine = UrlEngine::with(rig.engine.clone());
        assert_eq!(engine.name(), NAME);
        let mut health = engine.health();
        let connection = connected(&mut health).await;
        assert!(connection.caps().urls && !connection.caps().torrents);
        assert!(engine.version()?.starts_with("dc-dl 2."));

        let dir = Scratch::new();
        let added = connection.add(add("a", server.url("/a"), &dir), ADMIN);
        let expected = Added {
            reference: "a".into(),
            uploaded: 0,
        };
        assert!(matches!(added.await, Ok(added) if added == expected));
        let paused = connection.statuses(true).await.unwrap();
        assert_eq!(paused["a"].state, State::Paused);
        // The same value as long as nothing changes
        let again = connection.statuses(true).await.unwrap();
        assert!(Arc::ptr_eq(&paused["a"], &again["a"]));

        // Asked for, though nobody waits
        drop(connection.command("a", Command::Resume));
        let done = state(&*connection, "a", State::Complete).await;
        assert_eq!((done.completed, done.files.as_ref()?.len()), (300_000, 1));
        check(dir.join("a"), &data);
        assert_eq!(connection.peers("a").await, Err(Error::Unsupported));
        assert_eq!(connection.trackers("a").await, Err(Error::Unsupported));
        let missing = connection.command("b", Command::Resume).await;
        assert_eq!(missing, Err(Error::NotFound));
        assert_eq!(
            connection
                .command("a", Command::Remove { comes_back: false })
                .await,
            Ok(true)
        );
        assert_eq!(connection.statuses(true).await, Ok(Statuses::new()));

        engine.stop().await;
        eventually("the end", || matches!(&*health.borrow(), Health::Down(_))).await;
        assert_eq!(connection.statuses(true).await, Err(Error::Unreachable));
        Some(())
    });
}

/// dc-dl ends in the middle of a download: that is another connection, with the
/// download still there, and nothing that was asked of the old one is done.
#[test]
fn dc_dl_ends() {
    run(async {
        let data = noise(8 << 20, 72);
        let server = FileServer::start(File {
            data: data.clone(),
            etag: "\"e\"".into(),
            ranges: true,
            delay: Duration::from_millis(20),
            held: true,
            ..File::default()
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let engine = UrlEngine::with(rig.engine.clone());
        let mut health = engine.health();
        let former = connected(&mut health).await;
        let dir = Scratch::new();
        let added = former.add(add("e", server.url("/e"), &dir), ADMIN).await;
        assert!(added.is_ok());
        former.command("e", Command::Resume).await.unwrap();
        rig.reach("e", 1 << 20).await;
        server.change(|f| f.held = false);
        health.borrow_and_update();
        end(&rig);
        health.changed().await.unwrap();
        let connection = connected(&mut health).await;
        assert!(!Arc::ptr_eq(&former, &connection));
        let late = former
            .command("e", Command::Remove { comes_back: false })
            .await;
        assert_eq!(late, Err(Error::Unreachable));
        assert_eq!(former.statuses(true).await, Err(Error::Unreachable));

        connection.command("e", Command::Resume).await.unwrap();
        state(&*connection, "e", State::Complete).await;
        check(dir.join("e"), &data);
        Some(())
    });
}

/// What was asked for just before is done when the next connection comes, so
/// that it changes nothing the task core sees there.
#[test]
fn nothing_is_done_late() {
    run(async {
        let server = FileServer::start(File {
            data: noise(6 << 20, 73),
            ranges: true,
            held: true,
            ..File::default()
        })
        .await;
        let door = Door::shut();
        let (way, is_pausing) = (door.clone(), Arc::new(AtomicBool::new(false)));
        let is_time = is_pausing.clone();
        let rig = Rig::start(Setup {
            watch: Some(Arc::new(move |step| {
                if step == Step::Sync && is_time.load(Ordering::SeqCst) {
                    way.hold();
                }
                Ok(())
            })),
            ..Setup::default()
        })
        .await?;
        let engine = UrlEngine::with(rig.engine.clone());
        let mut health = engine.health();
        let former = connected(&mut health).await;
        let dir = Scratch::new();
        let added = former.add(add("n", server.url("/n"), &dir), ADMIN).await;
        assert!(added.is_ok());
        former.command("n", Command::Resume).await.unwrap();
        rig.reach("n", 2 << 20).await;
        is_pausing.store(true, Ordering::SeqCst);
        let pause = former.command("n", Command::Pause);
        // It waits for the disk
        door.is_reached().await;
        health.borrow_and_update();
        end(&rig);
        health.changed().await.unwrap();
        let next = timeout(Duration::from_secs(1), connected(&mut health)).await;
        assert!(next.is_err(), "it is not done yet");
        assert!(rig.engine.about().is_some());
        door.open();
        let connection = connected(&mut health).await;
        assert_eq!(pause.await, Ok(true));
        let statuses = connection.statuses(true).await.unwrap();
        assert_eq!(statuses["n"].state, State::Paused);
        Some(())
    });
}
