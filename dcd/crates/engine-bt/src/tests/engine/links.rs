//! Magnet links.

use std::fs;
use std::sync::Arc;

use dcd_engine::{Add, Command, Connection, State};
use dcd_torrent::Torrent;

use super::super::real::dcbt;
use super::super::swarm::Tracker;
use super::super::world::{PIECE, Scratch, port, random, run_for, torrent_with, within};
use super::{Bt, SOON, TEST, data, global, request};
use dcd_engine::Global;

/// A dc-bt that has a torrent, and a tracker that leads to it.
struct Giver {
    bt: Bt,
    _data: Scratch,
    place: Scratch,
    torrent: (Vec<u8>, String),
    tracker: Tracker,
}

impl Giver {
    async fn new(program: &std::path::Path) -> Giver {
        let (data, place) = (data(), Scratch::new());
        let port = port();
        let tracker = Tracker::with_peers(&[([127, 0, 0, 1].into(), port)]).await;
        let content = random(PIECE * 3 + 7);
        let (a, b) = content.split_at(PIECE);
        let torrent = torrent_with("one", &[("a", a), ("b", b)], "", PIECE);
        let work = place.join("work");
        fs::create_dir_all(work.join("one")).unwrap();
        fs::write(work.join("one/a"), a).unwrap();
        fs::write(work.join("one/b"), b).unwrap();
        let ports = Global {
            port_from: port.into(),
            port_to: port.into(),
            ..global()
        };
        let bt = Bt::with(program, &data, ports).await;
        bt.run(Add {
            check: true,
            ..request(&torrent, &work)
        })
        .await;
        bt.written(&torrent.1).await;
        Giver {
            bt,
            _data: data,
            place,
            torrent,
            tracker,
        }
    }

    fn link(&self) -> String {
        let tracker = self.tracker.url().replace(':', "%3A").replace('/', "%2F");
        format!(
            "magnet:?xt=urn:btih:{}&dn=Called&tr={tracker}",
            self.torrent.1
        )
    }

    fn add(&self, dir: &std::path::Path) -> Add {
        Add {
            torrent: Vec::new(),
            magnet: self.link(),
            ..request(&self.torrent, dir)
        }
    }
}

/// The torrent file is made before anybody hears of the metadata, and is good
/// for the next start.
#[test]
fn a_link_becomes_a_torrent() {
    let program = dcbt!();
    run_for(TEST, async {
        let giver = Giver::new(&program).await;
        let (data, place) = (data(), Scratch::new());
        let hash = &giver.torrent.1;
        let mut bt = Bt::new(&program, &data).await;
        let add = Add {
            select: Some(vec![1]),
            trackers: vec!["udp://192.0.2.1:9/announce".to_owned()],
            ..giver.add(&place.join("work"))
        };
        bt.add(add.clone()).await.unwrap();
        let new = bt.status(hash).await;
        assert_eq!(
            (new.state, new.is_metadata, &new.name[..], new.total),
            (State::Paused, true, "Called", 0)
        );
        bt.ask(hash, Command::Resume).await;
        let file = data.join(format!("torrents/{hash}.torrent"));
        let there = bt
            .until(hash, "its metadata", |status| {
                assert!(status.is_metadata || file.exists());
                !status.is_metadata
            })
            .await;
        assert_eq!(
            (&there.name[..], there.total),
            ("one", 2 * PIECE as i64 + 7)
        );
        bt.written(hash).await;
        let theirs = giver.place.join("work/one/b");
        assert!(fs::read(place.join("work/one/b")).unwrap() == fs::read(theirs).unwrap());
        let paper = Torrent::parse(fs::read(&file).unwrap()).unwrap();
        assert_eq!(paper.info_hash(), hash);
        let trackers: Vec<_> = paper.trackers().map(|url| url.to_string()).collect();
        assert_eq!(
            trackers,
            [giver.tracker.url(), "udp://192.0.2.1:9/announce".to_owned()]
        );
        bt.stop().await;

        // From the link once more: its state has the metadata, so the choice
        // holds and nobody is asked
        fs::remove_file(&file).unwrap();
        bt = Bt::new(&program, &data).await;
        bt.add(add).await.unwrap();
        let back = bt.written(hash).await;
        assert_eq!(
            (back.state, back.total),
            (State::Paused, 2 * PIECE as i64 + 7)
        );
        assert!(file.exists());
        // And from the file
        let add = Add {
            torrent: fs::read(&file).unwrap(),
            ..request(&giver.torrent, &place.join("work"))
        };
        bt.add(add).await.unwrap();
        let status = bt.status(hash).await;
        assert_eq!(status.total, giver.torrent_size());
        bt.stop().await;
        giver.bt.stop().await;
    });
}

/// The torrent of a link cannot be written down: it goes on, and so does the
/// trying.
#[test]
fn a_file_that_cannot_be_written() {
    let program = dcbt!();
    run_for(TEST, async {
        let giver = Giver::new(&program).await;
        let (data, place) = (data(), Scratch::new());
        let hash = &giver.torrent.1;
        let torrents = data.join("torrents");
        fs::remove_dir(&torrents).unwrap();
        fs::write(&torrents, "").unwrap();
        let bt = Bt::new(&program, &data).await;
        bt.run(giver.add(&place.join("work"))).await;
        let all = giver.torrent_size();
        bt.until(hash, "the data", |status| status.completed == all)
            .await;
        let status = bt.status(hash).await;
        assert!(status.is_metadata && !status.written, "{status:?}");
        fs::remove_file(&torrents).unwrap();
        let begun = tokio::time::Instant::now();
        within(SOON * 2, "it is written", async || {
            bt.status(hash).await.written
        })
        .await;
        assert!(begun.elapsed() < SOON + SOON / 2);
        assert!(data.join(format!("torrents/{hash}.torrent")).exists());
        bt.stop().await;
        giver.bt.stop().await;
    });
}

impl Giver {
    fn torrent_size(&self) -> i64 {
        PIECE as i64 * 3 + 7
    }
}

/// The core makes the folder, begins, looks how it is, and finds the file.
#[test]
fn a_probe() {
    let program = dcbt!();
    run_for(TEST, async {
        let giver = Giver::new(&program).await;
        let (data, place) = (data(), Scratch::new());
        let hash = &giver.torrent.1;
        let bt = Bt::new(&program, &data).await;
        let folder = data.join("probe");
        fs::create_dir(&folder).unwrap();
        let dir = folder.to_str().unwrap();
        let file = folder.join(format!("{hash}.torrent"));
        let gone = async || bt.session.status(hash).await.is_err();
        for _ in 0..3 {
            assert_eq!(bt.session.probe(&giver.link(), dir, false).await, Ok(true));
            if let Ok(status) = bt.session.status(hash).await {
                assert!(status.is_metadata && status.state == State::Active);
                assert_eq!(status.name, "Called");
            }
            within(SOON, "it is found", gone).await;
            assert_eq!(
                Torrent::parse(fs::read(&file).unwrap())
                    .unwrap()
                    .info_hash(),
                hash
            );
            fs::remove_file(&file).unwrap();
        }
        assert!(bt.session.statuses(true).await.unwrap().is_empty());
        assert_eq!(fs::read_dir(data.join("bt2")).unwrap().count(), 0);

        // Nobody has it, so it goes on until it is ended
        let nobody = "magnet:?xt=urn:btih:00000000000000000000000000000000000000aa&dn=x";
        let name = "00000000000000000000000000000000000000aa";
        for _ in 0..3 {
            assert_eq!(bt.session.probe(nobody, dir, true).await, Ok(true));
            assert_eq!(bt.session.probe(nobody, dir, true).await, Ok(true));
            assert_eq!(bt.session.status(name).await.unwrap().state, State::Active);
            assert_eq!(bt.session.end_probe(name).await, Ok(()));
            assert!(bt.session.status(name).await.is_err());
        }
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);

        // A task takes over from it
        assert_eq!(bt.session.probe(nobody, dir, true).await, Ok(true));
        let add = Add {
            hash: name.to_owned(),
            magnet: nobody.to_owned(),
            ..giver.add(&place.join("work"))
        };
        bt.add(add).await.unwrap();
        let begins = async || bt.session.probe(nobody, dir, true).await == Ok(false);
        within(SOON, "the probe is over", begins).await;
        assert_eq!(bt.session.end_probe(name).await, Ok(()));
        assert_eq!(bt.status(name).await.state, State::Paused);
        bt.stop().await;
        giver.bt.stop().await;
    });
}

/// Another torrent under the info hash of a task is not what was asked for.
#[test]
fn a_torrent_with_another_name() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let torrent = torrent_with("one", &[("a", b"data")], "", PIECE);
        let bt = Bt::new(&program, &data).await;
        let add = Add {
            hash: "00000000000000000000000000000000000000aa".to_owned(),
            ..request(&torrent, &place.join("work"))
        };
        // The id of a task is its own business
        let added = bt.add(add.clone()).await.unwrap();
        assert_eq!(added.reference, torrent.1);
        let (one, two) = (bt.status(&torrent.1).await, bt.status(&add.hash).await);
        assert!(Arc::ptr_eq(&one, &two));
        assert_eq!(bt.remove(&add.hash, false).await, Ok(true));
        assert!(bt.session.statuses(false).await.unwrap().is_empty());
        bt.stop().await;
    });
}
