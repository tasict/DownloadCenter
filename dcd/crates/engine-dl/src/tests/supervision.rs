//! dc-dl as a program that crashes, stands still, is not there or is not needed,
//! and what becomes of the downloads. That whoever starts it does its part is
//! tested where that is (`dcd_sidecar`).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use dcd_engine::State;
use dcd_sidecar::{Health, Patience, Runs};
use rustix::process::{Pid, Signal, kill_process};
use tokio::time::{Instant, sleep};

use super::program::status;
use super::world::{
    Answer, File, FileServer, Rig, Scratch, Server, Setup, add, check, eventually, noise, patience,
    run,
};

fn send(pid: u32, signal: Signal) {
    let pid = Pid::from_raw(pid.cast_signed()).unwrap();
    kill_process(pid, signal).unwrap();
}

fn is_gone(pid: u32) -> bool {
    !Path::new(&format!("/proc/{pid}")).exists()
}

/// The same for one whose parent is gone too, and which nobody may have collected.
fn has_ended(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/status")) {
        Ok(text) => text.contains("\nState:\tZ"),
        Err(_) => true,
    }
}

fn slow(data: &std::sync::Arc<Vec<u8>>) -> File {
    File {
        data: data.clone(),
        etag: "\"s\"".into(),
        ranges: true,
        delay: Duration::from_millis(20),
        held: true,
        ..File::default()
    }
}

/// Asks more often than in real life.
fn hasty(silence: u64) -> Setup {
    Setup {
        patience: Some(crate::engine::Patience {
            program: Patience {
                look: Duration::from_millis(100),
                silence: Duration::from_millis(silence),
                restart: Duration::from_millis(50),
                ..crate::sidecar::PATIENCE
            },
            ..patience()
        }),
        ..Setup::default()
    }
}

/// It crashes, or stands still until it is ended, in the middle of a download.
/// That is no mistake of the task, which goes on when somebody says so, with
/// what had been written.
#[test]
fn it_ends_during_a_download() {
    run(async {
        for signal in [Signal::KILL, Signal::STOP] {
            let data = noise(12 << 20, 80);
            let server = FileServer::start(slow(&data)).await;
            let rig = Rig::start(hasty(1000)).await?;
            let dir = Scratch::new();
            rig.run(add("t", server.url("/f"), &dir)).await;
            rig.reach("t", 5 << 20).await;
            let first = rig.pid();
            send(first, signal);
            let there = rig.wait("t", State::Paused).await.completed;
            // Less what is not a whole piece yet, on each of the connections
            assert!(there > 1 << 20, "{there}");
            assert!(is_gone(first));
            server.change(|f| f.held = false);
            server.forget();
            rig.resume("t").await;
            rig.complete("t").await;
            check(dir.join("f"), &data);
            assert_ne!(rig.pid(), first);
            // Nothing that was complete is fetched again
            let parts = server
                .seen()
                .iter()
                .map(|a| a.range().unwrap())
                .collect::<Vec<_>>();
            assert!(parts.iter().all(|(from, _)| *from > 0), "{parts:?}");
            assert!(rig.logs().is_empty(), "{:?}", rig.logs());
        }
        Some(())
    });
}

/// It runs for as long as there is something to do and a little longer, and
/// comes back for the next download. Nobody sees that.
#[test]
fn it_rests() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "data")).await;
        let rig = Rig::start(Setup {
            patience: Some(crate::engine::Patience {
                runs: Runs::WhenNeeded(Duration::from_millis(300)),
                ..patience()
            }),
            ..Setup::default()
        })
        .await?;
        let mut health = rig.engine.watch();
        let dir = Scratch::new();
        for name in ["a", "b"] {
            rig.run(add(name, server.url(&format!("/{name}")), &dir))
                .await;
            rig.complete(name).await;
            check(dir.join(name), b"data");
            let rests = |health: &Health<_>| matches!(health, Health::Resting);
            health.wait_for(rests).await.unwrap();
            eventually("the end", || !rig.home.join("run/dc-dl.pid").exists()).await;
            // What it can do is still known
            assert!(rig.engine.about().is_some());
        }
        Some(())
    });
}

/// It has none of the rights of dcd, and nothing it opened is writable.
#[test]
fn what_it_may() {
    run(async {
        let data = noise(12 << 20, 81);
        let server = FileServer::start(slow(&data)).await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("t", server.url("/f"), &dir)).await;
        rig.reach("t", 1 << 20).await;
        let pid = rig.pid();
        for (field, value) in [
            ("Name", "dc-dl"),
            ("Uid", "59993"),
            ("Gid", "59993"),
            ("CapEff", "0000000000000000"),
            ("NoNewPrivs", "1"),
            ("Seccomp", "2"),
        ] {
            assert_eq!(status(pid, field), value, "{field}");
        }
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&rig.home.join("run")), 0o700);
        assert_eq!(mode(&rig.home.join("run/dc-dl.pid")), 0o600);
        assert_eq!(mode(&rig.home.join("logs/dc-dl.log")), 0o600);
        Some(())
    });
}

#[test]
fn stopping() {
    run(async {
        let rig = Rig::start(Setup::default()).await?;
        eventually("dc-dl", || rig.engine.about().is_some()).await;
        let pid = rig.pid();
        assert!(!is_gone(pid));
        let begun = Instant::now();
        rig.engine.stop().await;
        assert!(begun.elapsed() < Duration::from_secs(3));
        assert!(is_gone(pid) && !rig.home.join("run/dc-dl.pid").exists());
        // Twice does no harm
        rig.engine.stop().await;
        assert!(rig.engine.about().is_none());
        Some(())
    });
}

/// Without it nothing is downloaded, and the tasks wait for it.
#[test]
fn programs_that_cannot_be_used() {
    run(async {
        for (binary, why) in [
            ("/nonexistent/dc-dl", "dc-dl is not installed"),
            // Ends at once, whatever it is called
            ("/bin/true", "dc-dl exited at start, see logs/dc-dl.log"),
        ] {
            let rig = Rig::start(Setup {
                binary: Some(PathBuf::from(binary)),
                ..hasty(1000)
            })
            .await?;
            let mut health = rig.engine.watch();
            let dir = Scratch::new();
            rig.run(add("t", "http://127.0.0.1:1/f", &dir)).await;
            let is_down = |health: &Health<_>| matches!(health, Health::Down(_));
            let health = health.wait_for(is_down).await.unwrap().clone();
            assert!(
                matches!(&health, Health::Down(said) if said == why),
                "{binary}"
            );
            rig.wait("t", State::Paused).await;
            assert!(rig.engine.about().is_none());
        }
        Some(())
    });
}

/// Not a test: a dcd of its own, which downloads `$PLAY_URL` until it is killed.
#[test]
#[ignore = "is run by another test"]
fn player() {
    let Ok(url) = std::env::var("PLAY_URL") else {
        return;
    };
    run(async {
        let place = |name: &str| Scratch::at(std::env::var(name).unwrap());
        let (home, dir) = (place("PLAY_HOME"), place("PLAY_DIR"));
        let rig = Rig::start(Setup {
            home: Some(home),
            patience: Some(crate::engine::Patience {
                record: Duration::from_millis(100),
                ..patience()
            }),
            ..Setup::default()
        })
        .await?;
        rig.run(add("t", url, &dir)).await;
        std::future::pending().await
    });
}

/// Both are killed at any moment, dcd first. dc-dl does not outlive it, and what
/// the record on the disk calls complete is. The next dcd goes on from there.
#[test]
fn both_are_killed() {
    run(async {
        super::world::dcdl()?;
        let data = noise((40 << 20) + 12_345, 82);
        let server = FileServer::start(File {
            delay: Duration::from_millis(5),
            ..slow(&data)
        })
        .await;
        let (home, dir) = (Scratch::new(), Scratch::new());
        let mut claimed = Vec::new();
        for goal in [2, 7, 13, 18, 24] {
            let exe = std::env::current_exe().unwrap();
            let mut player = Command::new(exe)
                .args(["--ignored", "--exact", "tests::supervision::player"])
                .env("PLAY_URL", server.url("/f"))
                .env("PLAY_HOME", home.text())
                .env("PLAY_DIR", dir.text())
                .spawn()
                .unwrap();
            let record = || fs::read_to_string(dir.join(".f.dcdl")).unwrap_or_default();
            let there = || fs::read(dir.join("f")).unwrap_or_default();
            let count = || match record() {
                text if text.is_empty() => 0,
                text => super::control::claims(&text, &there(), &data),
            };
            eventually("a record", || count() >= goal).await;
            let pid = fs::read_to_string(home.join("run/dc-dl.pid")).unwrap();
            let pid: u32 = pid.trim().parse().unwrap();
            player.kill().unwrap();
            player.wait().unwrap();
            let begun = Instant::now();
            while !has_ended(pid) {
                assert!(begun.elapsed() < Duration::from_secs(2), "dc-dl goes on");
                sleep(Duration::from_millis(5)).await;
            }
            println!("dc-dl ended {:?} after dcd", begun.elapsed());
            claimed.push(count());
        }
        println!("pieces in the record: {claimed:?}");
        server.change(|f| f.held = false);
        server.forget();
        let rig = Rig::start(Setup::default()).await?;
        rig.run(add("t", server.url("/f"), &dir)).await;
        rig.complete("t").await;
        check(dir.join("f"), &data);
        let fetched: usize = {
            let seen = server.seen();
            let parts = seen.iter().map(|a| a.range().unwrap());
            parts.map(|(from, to)| to.unwrap() + 1 - from).sum()
        };
        let missing = 41 - claimed.last().unwrap();
        assert!(fetched <= missing << 20, "{fetched} for {missing} pieces");
        Some(())
    });
}
