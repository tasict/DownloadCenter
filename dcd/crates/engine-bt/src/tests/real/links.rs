//! Magnet links: the metadata, and looking for it without downloading.

use std::fs::{self, OpenOptions};
use std::os::fd::AsFd;
use std::path::Path;

use serde_json::{Value, json};

use super::super::swarm::Tracker;
use super::super::world::{PIECE, Scratch, port, random, run_for, torrent_with};
use super::{Bare, SOON, a_while, append, dcbt, folder, is_written, to_add, with};

/// One dc-bt that has a torrent, and the tracker that leads to it.
struct Giver {
    bt: Bare,
    data: Scratch,
    torrent: (Vec<u8>, String),
    tracker: Tracker,
}

impl Giver {
    async fn new(program: &Path) -> Giver {
        let data = Scratch::new();
        let port = port();
        let tracker = Tracker::with_peers(&[([127, 0, 0, 1].into(), port)]).await;
        let content = random(PIECE * 3 + 7);
        let torrent = torrent_with(
            "one",
            &[("a", &content[..PIECE]), ("b", &content[PIECE..])],
            "",
            PIECE,
        );
        let stage = folder(&data.join("stage"));
        fs::create_dir(data.join("stage/one")).unwrap();
        fs::write(data.join("stage/one/a"), &content[..PIECE]).unwrap();
        fs::write(data.join("stage/one/b"), &content[PIECE..]).unwrap();
        let mut bt = Bare::new(program, &data, port).await;
        let check = json!({"resume": "check"});
        bt.add(1, &torrent, &stage, check).await;
        bt.run(1).await;
        bt.until(1, "it is checked", is_written).await;
        Giver {
            bt,
            data,
            torrent,
            tracker,
        }
    }

    fn link(&self) -> String {
        let tracker = self.tracker.url().replace(':', "%3A").replace('/', "%2F");
        format!("magnet:?xt=urn:btih:{}&tr={tracker}", self.torrent.1)
    }

    /// The list of files, as `read` and `metadata` give it.
    fn list(&self) -> Value {
        json!({
            "files": 2, "size": PIECE * 3 + 7, "pieces": 4, "piece_length": PIECE, "private": false,
        })
    }
}

async fn read(bt: &mut Bare, id: i64, giver: &Giver) {
    let link = json!({"id": id, "infohash": giver.torrent.1, "magnet": giver.link()});
    let answer = bt.ask("read_link", link, &[]).await;
    assert_eq!(answer, json!({"id": id, "result": "magnet"}));
}

async fn probe(bt: &mut Bare, id: i64, giver: &Giver) -> Value {
    read(bt, id, giver).await;
    bt.say("probe", json!({"id": id, "guard": false}), &[])
        .await;
    bt.next("added").await
}

/// What `info` wrote, with the ends of a torrent.
async fn info(bt: &mut Bare, id: i64, data: &Path) -> Vec<u8> {
    let path = data.join("info");
    let mut create = OpenOptions::new();
    let file = create
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .unwrap();
    let answer = bt.ask("info", json!({"id": id}), &[file.as_fd()]).await;
    let info = fs::read(&path).unwrap();
    assert_eq!(answer, json!({"id": id, "result": {"length": info.len()}}));
    [b"d4:info", &info[..], b"e"].concat()
}

#[test]
fn a_link_becomes_a_torrent() {
    let program = dcbt!();
    run_for(SOON * 3, async {
        let giver = Giver::new(&program).await;
        let data = Scratch::new();
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        read(&mut bt, 1, &giver).await;
        bt.say("add", to_add(1), &[stage.as_fd()]).await;
        let added = bt.next("added").await;
        assert_eq!(added["result"], json!({"resumed": false, "uploaded": 0}));
        let new = bt.until(1, "it was added", |_| true).await;
        assert_eq!(new.entry["state"], "metadata");
        let empty = bt.ask("list_files", json!({"id": 1, "from": 0}), &[]).await;
        assert_eq!((&empty["total"], &empty["files"]), (&json!(0), &json!([])));
        bt.run(1).await;
        let found = bt.next("metadata").await;
        assert_eq!(found, json!({"id": 1, "torrent": giver.list()}));
        assert!(info(&mut bt, 1, &data).await == giver.torrent.0);
        bt.say("set_files", json!({"id": 1, "files": "04"}), &[])
            .await;
        bt.until(1, "it is complete", is_written).await;
        let there = fs::read(data.join("stage/one/b")).unwrap();
        assert!(there == fs::read(giver.data.join("stage/one/b")).unwrap());
        bt.quit().await;

        // Its state has the metadata, so nobody has to be asked for it
        let given = giver.tracker.announces().len();
        let mut bt = Bare::new(&program, &data, 27431).await;
        read(&mut bt, 1, &giver).await;
        bt.say("add", to_add(1), &[stage.as_fd()]).await;
        let added = bt.next("added").await;
        assert_eq!(added["result"], json!({"resumed": true, "uploaded": 0}));
        assert_eq!(bt.next("metadata").await["torrent"], giver.list());
        bt.say("set_files", json!({"id": 1, "files": "04"}), &[])
            .await;
        let there = bt
            .until(1, "it is complete", |heard| heard.complete.is_some())
            .await;
        // All were wanted until the choice was made, so the other one can have
        // come too
        let complete = there.complete.unwrap();
        assert!(["4", "c"].contains(&&complete[..]), "{complete}");
        assert_eq!(giver.tracker.announces().len(), given);
        // The other file, too
        bt.run(1).await;
        bt.say("set_files", json!({"id": 1, "files": "44"}), &[])
            .await;
        let is = |heard: &super::Heard| heard.complete.as_deref() == Some("c");
        bt.until(1, "all is complete", is).await;
        bt.quit().await;
        giver.bt.quit().await;
    });
}

#[test]
fn a_probe() {
    let program = dcbt!();
    run_for(SOON * 4, async {
        let giver = Giver::new(&program).await;
        let data = Scratch::new();
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        // Alone
        let added = probe(&mut bt, 1, &giver).await;
        assert_eq!(added["result"], json!({"resumed": false, "uploaded": 0}));
        assert_eq!(
            probe(&mut bt, 2, &giver).await["result"],
            json!({"same": 1})
        );
        assert_eq!(
            bt.next("metadata").await,
            json!({"id": 1, "torrent": giver.list()})
        );
        assert!(info(&mut bt, 1, &data).await == giver.torrent.0);
        let list = bt.ask("list_files", json!({"id": 1, "from": 0}), &[]).await;
        assert_eq!(
            list["files"][1],
            json!([1, "one/b", PIECE * 2 + 7, 0, false])
        );
        assert!(!bt.torrents.contains_key(&1), "a probe is no torrent");
        bt.remove(1, false).await;
        assert!(fs::read_dir(data.join("bt2")).unwrap().next().is_none());

        // With a torrent that comes after it, and gets the metadata for both
        probe(&mut bt, 3, &giver).await;
        read(&mut bt, 4, &giver).await;
        bt.say("add", to_add(4), &[stage.as_fd()]).await;
        assert!(bt.next("added").await["result"]["uploaded"].is_number());
        bt.run(4).await;
        let mut both = [
            bt.next("metadata").await["id"].as_i64().unwrap(),
            bt.next("metadata").await["id"].as_i64().unwrap(),
        ];
        both.sort_unstable();
        assert_eq!(both, [3, 4]);
        bt.until(4, "it is complete", is_written).await;
        bt.remove(3, false).await;
        assert!(info(&mut bt, 4, &data).await == giver.torrent.0);
        assert_eq!(
            probe(&mut bt, 5, &giver).await["result"],
            json!({"same": 4})
        );
        bt.remove(4, false).await;

        // The torrent leaves before there is any
        let nobody = format!("magnet:?xt=urn:btih:{}", "c".repeat(40));
        for id in [6, 7] {
            let link = json!({"id": id, "infohash": "c".repeat(40), "magnet": nobody});
            bt.ask("read_link", link, &[]).await;
            if id == 6 {
                bt.say("probe", json!({"id": id, "guard": true}), &[]).await;
            } else {
                bt.say("add", to_add(id), &[stage.as_fd()]).await;
            }
            bt.next("added").await;
        }
        let gone = [
            bt.ask("remove", json!({"id": 7, "keep_state": false}), &[])
                .await,
            { bt.next("removed").await },
        ];
        let mut gone = gone.map(|gone| gone["id"].as_i64().unwrap());
        gone.sort_unstable();
        assert_eq!(gone, [6, 7]);
        bt.quit().await;
        giver.bt.quit().await;
    });
}

/// A link names two torrents, or the peers give another one.
#[test]
fn a_link_for_two_readers() {
    let program = dcbt!();
    run_for(SOON * 2, async {
        let data = Scratch::new();
        let mut bt = Bare::new(&program, &data, 27431).await;
        let (ours, other) = ("a".repeat(40), "b".repeat(40));
        let magnet = format!("magnet:?x%74=urn:btih:{other}&xt.1=urn:btih:{ours}");
        let link = json!({"id": 1, "infohash": other, "magnet": magnet});
        let read = bt.ask("read_link", link, &[]).await;
        assert_eq!(read["result"], json!({"other": ours}));
        a_while().await;
        assert!(fs::read_dir(data.join("bt2")).unwrap().next().is_none());
        // Nothing but the metadata can be chosen before it is there
        let stage = folder(&data.join("stage"));
        for (id, field, value) in [(2, "files", json!("4")), (3, "top", json!("x"))] {
            let magnet = format!("magnet:?xt=urn:btih:{ours}");
            let link = json!({"id": id, "infohash": ours, "magnet": magnet});
            bt.ask("read_link", link, &[]).await;
            bt.say(
                "add",
                with(to_add(id), json!({field: value})),
                &[stage.as_fd()],
            )
            .await;
            assert_eq!(bt.next("added").await["result"], json!({"field": field}));
        }
        append(&bt.log, b"");
        bt.quit().await;
    });
}
