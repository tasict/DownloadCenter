//! From an add to a torrent that is written, and to its end.

use std::fs;
use std::os::unix::fs::MetadataExt;

use dcd_engine::{Add, Command, Connection, Error, Folder, State, Terms};

use super::super::real::dcbt;
use super::super::swarm::Seeder;
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with};
use super::{Bt, TEST, admin, data, request};
use crate::program::USER;

/// All the way through, as the core uses it.
#[test]
fn from_an_add_to_the_end() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let content = random(PIECE * 6);
        let seeder = Seeder::new(content.clone()).await;
        let (a, b) = content.split_at(PIECE * 3);
        let torrent = torrent_with("Show", &[("a", a), ("b", b)], &seeder.url(), PIECE);
        let hash = &torrent.1;
        let dir = place.join("work");
        let mut bt = Bt::new(&program, &data).await;
        let add = Add {
            select: Some(vec![1]),
            ..request(&torrent, &dir)
        };
        let added = bt.add(add.clone()).await.unwrap();
        assert_eq!((&added.reference, added.uploaded), (hash, 0));
        let new = bt.status(hash).await;
        assert_eq!(
            (new.state, &new.name[..], new.total),
            (State::Paused, "Show", b.len() as i64)
        );
        assert!(!new.written && !new.is_metadata && new.pieces == 6);
        bt.ask(hash, Command::Resume).await;
        let there = bt.written(hash).await;
        assert_eq!(
            (there.completed, there.seeding, there.state),
            (b.len() as i64, true, State::Active)
        );
        assert_eq!(there.bitfield, "1c");
        assert!(fs::read(dir.join("Show/b")).unwrap() == b);
        assert_eq!(fs::metadata(dir.join("Show/b")).unwrap().uid(), USER);

        // One more file is wanted, and until it is there it is not complete
        let files = Command::SetFiles {
            select: vec![0, 1],
            priorities: [].into(),
        };
        bt.ask(hash, files).await;
        assert!(!bt.status(hash).await.written);
        bt.ask(hash, Command::RefreshPeers).await;
        bt.written(hash).await;
        assert!(fs::read(dir.join("Show/a")).unwrap() == a);

        // It seeds from another folder, and comes back after a restart
        fs::rename(&dir, place.join("seed")).unwrap();
        let path = place.join("seed").to_str().unwrap().to_owned();
        bt.ask(hash, Command::SetPath(path.clone())).await;
        let given = seeder.given().len();
        bt.stop().await;
        bt = Bt::new(&program, &data).await;
        assert!(bt.session.statuses(false).await.unwrap().is_empty());
        let mut again = add;
        again.select = None;
        again.folder.as_mut().unwrap().path = path;
        bt.add(again).await.unwrap();
        let back = bt.written(hash).await;
        assert_eq!((back.state, back.bitfield.as_str()), (State::Paused, "fc"));
        assert_eq!(seeder.given().len(), given);
        assert_eq!(bt.remove(hash, false).await, Ok(true));
        let gone = bt.session.status(hash).await;
        assert_eq!(gone, Err(Error::NotFound));
        assert!(!data.join(format!("bt2/{hash}.resume")).exists());
        bt.stop().await;
    });
}

/// Adding it again takes the place of what was there, with nothing lost.
#[test]
fn added_twice() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let content = random(PIECE * 4);
        let seeder = Seeder::new(content.clone()).await;
        let torrent = torrent_with("one", &[("a", &content)], &seeder.url(), PIECE);
        let bt = Bt::new(&program, &data).await;
        let add = request(&torrent, &place.join("work"));
        bt.run(add.clone()).await;
        bt.written(&torrent.1).await;
        let given = seeder.given().len();
        let (one, two) = tokio::join!(bt.add(add.clone()), bt.add(add));
        assert!(one.is_ok() || two.is_ok(), "{one:?} {two:?}");
        let there = bt.written(&torrent.1).await;
        assert_eq!(there.state, State::Paused);
        assert_eq!(seeder.given().len(), given);
        assert_eq!(bt.session.statuses(false).await.unwrap().len(), 1);
        bt.stop().await;
    });
}

/// What cannot be added is refused, and nothing is left of it.
#[test]
fn what_is_refused() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let torrent = torrent_with("one", &[("a", b"data"), ("b", b"more")], "", PIECE);
        let bt = Bt::new(&program, &data).await;
        let good = || request(&torrent, &place.join("work"));
        let refused = async |add: Add, why: &str| {
            let error = bt.add(add).await.unwrap_err();
            assert_eq!(error, Error::Other(why.to_owned()));
        };
        let broken = Add {
            torrent: b"d4:infoi1ee".to_vec(),
            ..good()
        };
        refused(broken, "dc-bt: invalid torrent").await;
        let without_pieces = Add {
            torrent: b"d4:infod4:name1:aee".to_vec(),
            ..good()
        };
        let why = "dc-bt: invalid torrent: invalid or missing 'piece length' entry in torrent file";
        refused(without_pieces, why).await;
        let nothing = Add {
            torrent: Vec::new(),
            ..good()
        };
        refused(nothing, "dc-bt: only torrents and magnet links").await;
        let unwanted = Add {
            select: Some(vec![7]),
            ..good()
        };
        refused(unwanted, "at least one file must be selected").await;
        let nowhere = Add {
            folder: None,
            ..good()
        };
        refused(nowhere, "dc-bt: the torrent has no folder").await;
        let mut top = good();
        top.folder.as_mut().unwrap().top = "../x".to_owned();
        refused(top, "dc-bt: bad top").await;

        // Whoever may not reach the NAS has to say so
        let by_program = Terms {
            by_program: true,
            ..admin()
        };
        for terms in [Terms::default(), by_program] {
            let error = bt.session.add(good(), terms.clone()).await.unwrap_err();
            assert!(error.to_string().contains("address guard"), "{error}");
            let guarded = Add {
                guard: true,
                ..good()
            };
            bt.session.add(guarded, terms).await.unwrap();
            assert_eq!(bt.remove(&torrent.1, false).await, Ok(true));
        }
        assert!(bt.session.statuses(false).await.unwrap().is_empty());
        let left = fs::read_dir(data.join("bt2")).unwrap().count();
        assert_eq!(left, 0);
        for command in [
            Command::Resume,
            Command::RefreshPeers,
            Command::SetGuard(true),
        ] {
            let answer = bt.session.command(&torrent.1, command).await;
            assert_eq!(answer, Err(Error::NotFound));
        }
        bt.stop().await;
    });
}

/// Where files of the user are, dc-bt only gets a torrent whose names are those
/// they were put there by.
#[test]
fn files_of_the_user() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let content = random(PIECE * 3);
        let (a, b) = content.split_at(PIECE);
        let seeder = Seeder::new(content.clone()).await;
        let torrent = torrent_with("Show", &[("a", a), ("b", b)], &seeder.url(), PIECE);
        let theirs = |torrent: &(Vec<u8>, String), name: &str, top: &str| {
            let mut add = request(torrent, &place.join(name));
            let folder = add.folder.take().unwrap();
            add.folder = Some(Folder {
                top: top.to_owned(),
                has_theirs: true,
                ..folder
            });
            add.check = true;
            add
        };
        let bt = Bt::new(&program, &data).await;
        let add = theirs(&torrent, "work", "Show (1)");
        fs::create_dir(place.join("work/Show (1)")).unwrap();
        let link = place.join("work/Show (1)/a");
        fs::write(place.join("mine"), a).unwrap();
        fs::hard_link(place.join("mine"), &link).unwrap();
        // The engine may enter what the core has made for the data
        let work = place.join("work/Show (1)");
        std::os::unix::fs::chown(&work, None, Some(USER)).unwrap();
        fs::set_permissions(&work, std::os::unix::fs::PermissionsExt::from_mode(0o770)).unwrap();
        bt.run(add).await;
        let there = bt.written(&torrent.1).await;
        assert_eq!(there.completed, content.len() as i64);
        assert_eq!(seeder.given(), [1, 2]);
        assert_eq!(fs::metadata(&link).unwrap().uid(), 0);
        assert!(fs::read(&link).unwrap() == a);

        // Two files that differ only in their case: libtorrent calls the second
        // one something else
        let odd = torrent_with("Odd", &[("a", a), ("A", b)], "", PIECE);
        assert_eq!(
            bt.add(theirs(&odd, "odd", "")).await,
            Err(Error::Names),
            "{:?}",
            bt.session.statuses(false).await
        );
        assert_eq!(bt.session.statuses(false).await.unwrap().len(), 1);
        // Nobody can know the names of a link
        let link = Add {
            magnet: format!("magnet:?xt=urn:btih:{}", odd.1),
            torrent: Vec::new(),
            ..theirs(&odd, "link", "")
        };
        assert_eq!(bt.add(link).await, Err(Error::Names));
        bt.stop().await;
    });
}

/// What dc-bt has saved of a torrent can be deleted without it being there.
#[test]
fn removed_while_it_is_not_there() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let torrent = torrent_with("one", &[("a", &random(PIECE))], "", PIECE);
        let (hash, bt) = (&torrent.1, Bt::new(&program, &data).await);
        let state = data.join(format!("bt2/{hash}.resume"));
        assert_eq!(bt.remove(hash, false).await, Err(Error::NotFound));
        assert_eq!(bt.remove("../x", false).await, Err(Error::NotFound));
        let add = request(&torrent, &place.join("work"));
        bt.add(add.clone()).await.unwrap();
        assert_eq!(bt.remove(hash, true).await, Ok(true));
        assert!(state.exists());
        assert_eq!(bt.remove(hash, true).await, Err(Error::NotFound));
        assert!(state.exists());
        assert_eq!(bt.remove(hash, false).await, Ok(true));
        assert!(!state.exists());
        // The same when it is on its way out already
        bt.add(add).await.unwrap();
        let (kept, not) = tokio::join!(bt.remove(hash, true), bt.remove(hash, false));
        assert!(kept.is_ok() && not.is_ok(), "{kept:?} {not:?}");
        assert!(!state.exists());
        bt.stop().await;
    });
}
