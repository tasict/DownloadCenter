//! Reading, adding and removing.

use std::fs;
use std::os::fd::AsFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use serde_json::json;

use super::super::swarm::Seeder;
use super::super::world::{PIECE, Scratch, random, run, torrent_with};
use super::{Bare, dcbt, folder, given, is_written, opened, settings, to_add, with};
use crate::program::USER;

/// A torrent of three files, the data of it, and who has it.
async fn three() -> (Vec<(&'static str, Vec<u8>)>, (Vec<u8>, String), Seeder) {
    let files = vec![
        ("a", random(PIECE * 3 + 5)),
        ("d/b", random(PIECE * 2)),
        ("d/c", random(10)),
    ];
    let all: Vec<u8> = files.iter().flat_map(|(_, data)| data.clone()).collect();
    let seeder = Seeder::new(all).await;
    let list: Vec<_> = files.iter().map(|(n, d)| (*n, &d[..])).collect();
    let torrent = torrent_with("three", &list, &seeder.url(), PIECE);
    (files, torrent, seeder)
}

#[test]
fn a_torrent_is_downloaded_and_said_to_be_complete() {
    let program = dcbt!();
    run(async {
        let data = Scratch::new();
        let (files, torrent, _seeder) = three().await;
        let mut bt = Bare::new(&program, &data, 27431).await;
        let read = bt.read(1, &torrent).await;
        assert_eq!(
            read,
            json!({"torrent": {
                "files": 3, "size": PIECE * 5 + 15, "pieces": 6, "piece_length": PIECE, "private": false,
            }})
        );
        let stage = folder(&data.join("stage"));
        let added = bt.add(2, &torrent, &stage, json!({})).await;
        assert_eq!(added, json!({"resumed": false, "uploaded": 0}));
        let paused = bt.until(2, "it was added", |_| true).await;
        assert_eq!(paused.entry["paused"], true);
        assert_eq!(paused.complete, None);
        bt.run(2).await;
        let done = bt.until(2, "it is complete", is_written).await;
        assert_eq!(done.entry["state"], "seeding");
        assert_eq!(done.entry["error"], json!(null));
        assert_eq!(done.entry["wanted"], PIECE * 5 + 15);
        assert_eq!(done.entry["done"], PIECE * 5 + 15);
        assert_eq!(done.entry["pieces"], 6);
        assert_eq!(
            (&done.have[..], done.complete.as_deref()),
            ("fc", Some("e"))
        );
        for (name, content) in &files {
            let path = data.join("stage/three").join(name);
            assert!(fs::read(&path).unwrap() == *content, "{name}");
            let meta = fs::metadata(&path).unwrap();
            assert_eq!((meta.uid(), meta.gid()), (USER, USER));
        }
        let top = fs::metadata(data.join("stage/three")).unwrap();
        assert_eq!(top.permissions().mode() & 0o7777, 0o775);

        let body = json!({"id": 2, "from": 1});
        let list = bt.ask("list_files", body, &[]).await;
        assert_eq!(
            list,
            json!({"id": 2, "from": 1, "total": 3, "files": [
                [1, "three/d/b", PIECE * 2, PIECE * 2, false], [2, "three/d/c", 10, 10, false],
            ]})
        );
        bt.remove(2, false).await;
        assert!(!data.join(format!("bt2/{}.resume", torrent.1)).exists());
        bt.quit().await;
    });
}

/// Each of these ends one torrent, and nothing else.
#[test]
fn what_is_refused() {
    let program = dcbt!();
    run(async {
        let data = Scratch::new();
        let torrent = torrent_with("one", &[("a", &random(20000))], "", PIECE);
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;

        let read = bt
            .read(1, &(b"d4:infodee".to_vec(), torrent.1.clone()))
            .await;
        assert!(!read["unreadable"].as_str().unwrap().is_empty(), "{read}");
        let other = "b".repeat(40);
        let read = bt.read(2, &(torrent.0.clone(), other.clone())).await;
        assert_eq!(read, json!({"other": torrent.1}));
        let link = |id: i64, infohash: &str, magnet: &str| json!({"id": id, "infohash": infohash, "magnet": magnet});
        let read = bt
            .ask("read_link", link(3, &other, "magnet:?dn=x"), &[])
            .await;
        assert!(
            !read["result"]["unreadable"].as_str().unwrap().is_empty(),
            "{read}"
        );
        let magnet = format!("magnet:?xt=urn:btih:{}", torrent.1);
        let read = bt.ask("read_link", link(4, &other, &magnet), &[]).await;
        assert_eq!(read["result"], json!({"other": torrent.1}));

        // What was sent without waiting for the answer is ignored
        let file = given(&torrent.0);
        let read = json!({"id": 5, "infohash": other});
        bt.say("read_file", read, &[file.as_fd()]).await;
        bt.say("add", to_add(5), &[stage.as_fd()]).await;
        bt.run(5).await;
        bt.say("list_files", json!({"id": 5, "from": 0}), &[]).await;
        assert_eq!(bt.next("read").await["result"], json!({"other": torrent.1}));

        // Fields of an add
        let wrong = [
            ("files", json!("44")),
            ("files", json!("8")),
            ("files", json!("0")),
            ("top", json!("a/b")),
            ("top", json!("..")),
            ("peers", json!(-1)),
            ("resume", json!("maybe")),
            ("down", json!(1.5)),
            ("guard", json!(null)),
            ("path", json!("a".repeat(4097))),
            ("more", json!(1)),
        ];
        for (id, (field, value)) in (6..).zip(wrong) {
            let added = bt.add(id, &torrent, &stage, json!({field: value})).await;
            assert_eq!(added, json!({"field": field}));
        }

        // Not a folder, and not for dc-bt
        let added = bt.add(20, &torrent, &given(b""), json!({})).await;
        assert_eq!(added, json!({"folder": 20}));
        fs::create_dir(data.join("closed")).unwrap();
        fs::set_permissions(data.join("closed"), fs::Permissions::from_mode(0o700)).unwrap();
        let added = bt
            .add(21, &torrent, &opened(&data.join("closed")), json!({}))
            .await;
        assert_eq!(added, json!({"folder": 13}));

        // Once only
        bt.add(22, &torrent, &stage, json!({})).await;
        // It says so by itself, once
        bt.until(22, "it was added", |_| true).await;
        let added = bt.add(23, &torrent, &stage, json!({})).await;
        assert_eq!(added, json!({"same": 22}));
        assert_eq!(bt.torrents.keys().collect::<Vec<_>>(), [&22]);
        assert_eq!(bt.ask("ping", json!({"number": 7}), &[]).await["number"], 7);
        bt.quit().await;
    });
}

/// dcd never says these: dc-bt ends rather than guess.
#[test]
fn a_broken_rule_ends_it() {
    let program = dcbt!();
    run(async {
        let data = Scratch::new();
        let torrent = torrent_with("one", &[("a", &random(20000))], "", PIECE);
        let stage = folder(&data.join("stage"));
        for (kind, body) in [
            ("sing", json!({})),
            ("ping", json!({})),
            ("ping", json!({"number": 1, "more": 1})),
            ("hello", json!({"protocol": 2})),
            ("set_running", json!({"id": 9, "on": true})),
            ("set_running", json!({"id": 1, "on": 1})),
            ("set_files", json!({"id": 1, "files": "0"})),
            ("set_limits", json!({"id": 1, "down": -1, "up": 0})),
            ("probe", json!({"id": 1, "guard": true})),
            (
                "read_link",
                json!({"id": 1, "infohash": torrent.1, "magnet": "magnet:?"}),
            ),
            ("settings", with(settings(27431), json!({"listen_to": 1}))),
            ("add", to_add(1)),
        ] {
            let mut bt = Bare::new(&program, &data, 27431).await;
            bt.add(1, &torrent, &stage, json!({})).await;
            bt.say(kind, body.clone(), &[]).await;
            if kind == "settings" {
                assert_eq!(
                    bt.next("settings").await["result"],
                    json!({"field": "listen_to"})
                );
                bt.quit().await;
                continue;
            }
            assert_eq!(
                bt.end().await.code(),
                Some(1),
                "{kind} {body}: {}",
                bt.log()
            );
        }
        // Before the settings
        let mut bt = Bare::greeted(&program, &data).await;
        bt.read(1, &torrent).await;
        bt.say("add", to_add(1), &[stage.as_fd()]).await;
        assert_eq!(bt.end().await.code(), Some(1));
    });
}

/// Data that has other names in the folder than in the torrent.
#[test]
fn the_top_can_have_another_name() {
    let program = dcbt!();
    run(async {
        let data = Scratch::new();
        let (files, torrent, _seeder) = three().await;
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, json!({"top": "other (1)"}))
            .await;
        bt.run(1).await;
        bt.until(1, "it is complete", is_written).await;
        for (name, content) in &files {
            let path = data.join("stage/other (1)").join(name);
            assert!(fs::read(&path).unwrap() == *content, "{name}");
        }
        let list = bt.ask("list_files", json!({"id": 1, "from": 0}), &[]).await;
        assert_eq!(list["files"][0][1], "other (1)/a");
        assert_eq!(list["files"][2][1], "other (1)/d/c");
        bt.quit().await;
        // Without it these are not the files of the torrent
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, json!({"resume": "check"}))
            .await;
        bt.run(1).await;
        bt.until(1, "it is complete", is_written).await;
        assert!(fs::read(data.join("stage/three/a")).unwrap() == files[0].1);
        bt.quit().await;
    });
}

/// What cannot be handled takes nothing from what came along with it. Here it
/// is every change of a state.
#[test]
fn what_fails_takes_nothing_along() {
    let program = dcbt!();
    run(async {
        let data = Scratch::new();
        let mut command = tokio::process::Command::new(&program);
        command.args(["--throw-on", "state_changed"]);
        let mut bt = Bare::by(command, &data, settings(27431)).await;
        for id in 1..=5 {
            let (files, torrent, _seeder) = three().await;
            let stage = folder(&data.join(format!("stage{id}")));
            bt.add(id, &torrent, &stage, json!({})).await;
            bt.run(id).await;
            bt.until(id, "it is complete", is_written).await;
            drop(files);
        }
        assert!(bt.log().contains("alert state_changed: "), "{}", bt.log());
        bt.quit().await;
    });
}
