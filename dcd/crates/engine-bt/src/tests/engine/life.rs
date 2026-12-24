//! From the start of dc-bt to its end, and what its settings have to do with
//! that.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::time::Duration;

use dcd_engine::{Command, Connection, Engine, Error, Global, Health, State};
use dcd_sidecar::Account;
use tokio::time::{sleep, timeout};

use super::super::real::dcbt;
use super::super::swarm::Tracker;
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, within};
use super::{Bt, SOON, TEST, data, global, hasty, is_up, kill, log_of, net, request, start, up};
use crate::program::USER;
use crate::{TorrentEngine, usual_caps};

#[test]
fn from_its_start_to_its_end() {
    let program = dcbt!();
    run_for(TEST, async {
        let data = data();
        let engine = start(&program, &data, global());
        assert!(matches!(&*engine.health().borrow(), Health::Starting));
        assert!(engine.session().is_none() && engine.name() == "libtorrent");
        let session = up(&engine, None).await;
        let about = session.about();
        assert!(about.version.starts_with("2.") && about.libtorrent.starts_with("2.0."));
        assert_eq!(session.caps(), usual_caps());
        let state = fs::metadata(data.join("bt2")).unwrap();
        assert_eq!(
            (
                state.uid(),
                state.gid(),
                state.permissions().mode() & 0o7777
            ),
            (0, USER, 0o770)
        );
        let pid = Bt::pid(&data);
        assert_eq!(fs::metadata(format!("/proc/{pid}")).unwrap().uid(), USER);
        timeout(SOON, engine.stop()).await.unwrap();
        assert!(engine.session().is_none());
        assert!(!fs::exists(format!("/proc/{pid}")).unwrap());
        // An older version would do what it finds there, as root
        assert!(!data.join("bt").exists());
        assert_eq!(
            session.statuses(false).await.err(),
            Some(Error::Unreachable)
        );
        assert_eq!(session.status("x").await, Err(Error::Unreachable));
    });
}

/// Dropped by a daemon that ends in another way, it ends as well.
#[test]
fn a_handle_that_is_dropped() {
    let program = dcbt!();
    run_for(TEST, async {
        let data = data();
        let bt = Bt::new(&program, &data).await;
        let pid = Bt::pid(&data);
        drop(bt.engine);
        within(SOON, "it ends", async || {
            !fs::exists(format!("/proc/{pid}")).unwrap()
        })
        .await;
    });
}

/// It is started again, and knows nothing of what it had. Whoever waited hears
/// of it.
#[test]
fn a_crash() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let torrent = torrent_with("one", &[("a", &random(PIECE))], "", PIECE);
        let mut bt = Bt::new(&program, &data).await;
        let add = request(&torrent, &place.join("work"));
        bt.add(add.clone()).await.unwrap();
        let mut health = bt.engine.health();
        let first = bt.session.clone();
        kill(Bt::pid(&data));
        let is_not = |health: &Health| !is_up(health);
        timeout(SOON, health.wait_for(is_not))
            .await
            .unwrap()
            .unwrap();
        for command in [Command::Resume, Command::Remove { comes_back: true }] {
            let answer = first.command(&torrent.1, command).await;
            assert_eq!(answer, Err(Error::Unreachable));
        }
        assert_eq!(
            first.add(add.clone(), super::admin()).await,
            Err(Error::Unreachable)
        );
        bt.next().await;
        assert!(bt.session.statuses(true).await.unwrap().is_empty());
        bt.add(add).await.unwrap();
        assert_eq!(bt.status(&torrent.1).await.state, State::Paused);
        bt.stop().await;
    });
}

/// Most settings are taken as they come. For peer exchange and for the client
/// identity it starts again.
#[test]
fn settings_that_change() {
    let program = dcbt!();
    run_for(TEST, async {
        let data = data();
        let mut bt = Bt::new(&program, &data).await;
        let pid = Bt::pid(&data);
        let faster = Global {
            max_down: 1 << 20,
            ..global()
        };
        bt.engine.apply(faster.clone());
        within(SOON, "it has them", async || {
            bt.session.settings().down == 1 << 20
        })
        .await;
        assert_eq!(Bt::pid(&data), pid);

        let pex = Global {
            pex: true,
            ..faster
        };
        bt.engine.apply(pex.clone());
        bt.next().await;
        assert!(bt.session.settings().pex && bt.session.settings().down == 1 << 20);
        assert_ne!(Bt::pid(&data), pid);

        let another = Global {
            peer_id: "-TR3000-".to_owned(),
            peer_agent: "Transmission/3.00".to_owned(),
            ..pex
        };
        bt.engine.apply(another.clone());
        bt.next().await;
        assert_eq!(bt.session.settings().peer_id, "-TR3000-");
        assert!(bt.session.own_identity().peer_id.starts_with("-LT20"));

        // The same once more changes nothing
        let pid = Bt::pid(&data);
        bt.engine.apply(another);
        sleep(Duration::from_secs(1)).await;
        assert_eq!(Bt::pid(&data), pid);
        assert!(is_up(&bt.engine.health().borrow()));
        bt.stop().await;
    });
}

/// Settings that come while it starts are not lost.
#[test]
fn settings_during_a_start() {
    let program = dcbt!();
    run_for(TEST, async {
        let data = data();
        let engine = start(&program, &data, global());
        for down in 1..=20 {
            engine.apply(Global {
                pex: down % 2 == 0,
                max_down: down << 10,
                ..global()
            });
            sleep(Duration::from_millis(7)).await;
        }
        let mut health = engine.health();
        within(SOON, "it has the last ones", async || {
            health.borrow_and_update();
            let settings = engine.session().map(|session| session.settings());
            settings.is_some_and(|settings| settings.pex && settings.down == 20 << 10)
        })
        .await;
        engine.stop().await;
    });
}

/// A port below 1024 needs a right, which it only has when it needs it.
#[test]
fn a_low_port() {
    let program = dcbt!();
    run_for(TEST, async {
        let data = data();
        let rights = || {
            let status = fs::read_to_string(format!("/proc/{}/status", Bt::pid(&data))).unwrap();
            let line = status.lines().find_map(|line| line.strip_prefix("CapEff:"));
            u64::from_str_radix(line.unwrap().trim(), 16).unwrap()
        };
        let mut bt = Bt::new(&program, &data).await;
        assert_eq!(rights(), 0);
        bt.engine.apply(Global {
            port_from: 881,
            port_to: 889,
            ..global()
        });
        bt.next().await;
        assert_eq!(rights(), 1 << 10);
        let listens = async || {
            let address = ("127.0.0.1", 881);
            tokio::net::TcpStream::connect(address).await.is_ok()
        };
        within(SOON, "it listens there", listens).await;
        bt.engine.apply(global());
        bt.next().await;
        assert_eq!(rights(), 0);
        bt.stop().await;
    });
}

/// The state of an older version, or of one that ran as another user.
#[test]
fn the_state_of_somebody_else() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let (before, state) = (data.join("bt"), data.join("bt2"));
        let saved = format!("{}.resume", "4".repeat(40));
        fs::create_dir(&before).unwrap();
        fs::write(before.join("ca.pem"), "").unwrap();
        fs::write(place.join("theirs"), "").unwrap();
        fs::hard_link(place.join("theirs"), before.join("linked.resume")).unwrap();
        std::os::unix::fs::symlink(place.join("theirs"), before.join("link.resume")).unwrap();
        let uid = |path: PathBuf| fs::symlink_metadata(path).unwrap().uid();

        for (n, user) in [Some(USER), Some(USER), None, Some(USER)]
            .into_iter()
            .enumerate()
        {
            // Whatever an older version wrote since
            fs::write(before.join(&saved), format!("{n}")).unwrap();
            fs::write(before.join("session.state"), "").unwrap();
            fs::write(before.join("x.json"), "{}").unwrap();
            if n == 1 {
                // Brought there by the engine
                fs::write(state.join("conf"), "").unwrap();
            }
            let engine = TorrentEngine::with(
                &program,
                &data,
                Account {
                    user,
                    why_root: None,
                },
                global(),
                net(),
                hasty(),
            );
            up(&engine, None).await;
            let number = user.unwrap_or(0);
            assert_eq!(uid(state.join(&saved)), number);
            assert_eq!(
                fs::read_to_string(state.join(&saved)).unwrap(),
                format!("{n}")
            );
            if n == 1 {
                assert_eq!(uid(state.join("conf")), 0);
                fs::remove_file(state.join("conf")).unwrap();
            }
            let left = fs::read_dir(&before).unwrap();
            let mut left = Vec::from_iter(left.map(|name| name.unwrap().file_name()));
            left.sort_unstable();
            assert_eq!(left, ["ca.pem", "link.resume", "linked.resume"]);
            let folder = fs::metadata(&state).unwrap();
            let mode = if user.is_some() { 0o770 } else { 0o700 };
            assert_eq!(
                (
                    folder.uid(),
                    folder.gid(),
                    folder.permissions().mode() & 0o7777
                ),
                (0, number, mode)
            );
            engine.stop().await;
        }
        assert_eq!(uid(place.join("theirs")), 0);
    });
}

/// One that cannot start says why.
#[test]
fn a_start_that_fails() {
    let program = dcbt!();
    run_for(TEST, async {
        let data = data();
        let bad = Scratch::new();
        let path = bad.join("dc-bt");
        fs::write(&path, "#!/bin/sh\necho no good >&2\nexit 3\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let engine = start(&path, &data, global());
        let mut health = engine.health();
        let is_down = |health: &Health| matches!(health, Health::Down(_));
        let down = timeout(SOON, health.wait_for(is_down)).await;
        let Health::Down(why) = down.unwrap().unwrap().clone() else {
            unreachable!()
        };
        assert!(why.contains("dc-bt"), "{why}");
        // Another one is put there
        fs::remove_file(&path).unwrap();
        fs::copy(&program, &path).unwrap();
        up(&engine, None).await;
        engine.stop().await;
        assert!(!log_of(&data).is_empty());
    });
}

/// No announce mixes the peer id of one identity with the name of another.
#[test]
fn identity_of_the_client() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let tracker = Tracker::with_peers(&[]).await;
        let torrent = torrent_with("one", &[("a", &random(PIECE))], &tracker.url(), PIECE);
        let hash = &torrent.1;
        let mut bt = Bt::new(&program, &data).await;
        let own = bt.session.own_identity();
        let add = request(&torrent, &place.join("work"));
        bt.run(add.clone()).await;
        let heard = async |id: &str, agent: &str| {
            within(SOON, "an announce", async || {
                let all = tracker.announces();
                let is = |a: &super::super::swarm::Announce| {
                    a.torrent == *hash && a.peer_id.starts_with(id) && a.agent == agent
                };
                all.iter().any(is)
            })
            .await;
        };
        heard(&own.peer_id, &own.agent).await;
        bt.engine.apply(Global {
            peer_id: "-TR3000-".to_owned(),
            peer_agent: "Transmission/3.00".to_owned(),
            ..global()
        });
        bt.next().await;
        bt.run(add).await;
        heard("-TR3000-", "Transmission/3.00").await;
        bt.stop().await;
        for announce in tracker.announces() {
            let is_own = announce.peer_id.starts_with(&own.peer_id);
            assert_eq!(is_own, announce.agent == own.agent, "{announce:?}");
        }
        assert_eq!(
            tracker.events(hash).last().map(String::as_str),
            Some("stopped")
        );
    });
}
