//! What is saved, and what a torrent goes on with.

use std::fs;

use serde_json::json;

use super::super::swarm::Seeder;
use super::super::world::{PIECE, Scratch, random, run, torrent_with};
use super::{Bare, Heard, dcbt, folder, given, is_written, to_add};
use std::os::fd::AsFd;

#[test]
fn a_torrent_goes_on_with_its_state() {
    let program = dcbt!();
    run(async {
        let data = Scratch::new();
        let content = random(PIECE * 4);
        let seeder = Seeder::new(content.clone()).await;
        let torrent = torrent_with("one", &[("a", &content)], &seeder.url(), PIECE);
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, json!({})).await;
        bt.run(1).await;
        // libtorrent counts once a second, and not at all when it ends before
        let counted = |heard: &Heard| is_written(heard) && heard.entry["downloaded"] == PIECE * 4;
        bt.until(1, "it is complete, and counted", counted).await;
        bt.quit().await;
        let asked = seeder.given().len();

        // In the folder under its new name, and paused as every torrent
        fs::rename(data.join("stage"), data.join("moved")).unwrap();
        let mut bt = Bare::new(&program, &data, 27431).await;
        let added = bt.add(1, &torrent, &stage, json!({"path": "/moved"})).await;
        assert_eq!(added, json!({"resumed": true, "uploaded": 0}));
        let there = bt.until(1, "it is complete", is_written).await;
        assert_eq!(there.entry["paused"], true);
        assert_eq!(
            (&there.have[..], there.complete.as_deref()),
            ("f", Some("8"))
        );
        assert_eq!(there.entry["downloaded"], PIECE * 4);
        assert_eq!(seeder.given().len(), asked);

        // Gone again before libtorrent has looked at what its state says: that is
        // not lost, although there is something new to be saved
        for id in 2..20 {
            bt.remove(id - 1, true).await;
            let path = json!({"path": format!("/moved{id}")});
            let added = bt.add(id, &torrent, &stage, path).await;
            assert_eq!(added["resumed"], true);
        }
        bt.quit().await;
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, json!({})).await;
        assert_eq!(bt.until(1, "it is complete", is_written).await.have, "f");

        // Left with its state, checked on its return, and then without a state
        bt.remove(1, true).await;
        assert!(data.join(format!("bt2/{}.resume", torrent.1)).exists());
        let added = bt
            .add(2, &torrent, &stage, json!({"resume": "check"}))
            .await;
        assert_eq!(added, json!({"resumed": false, "uploaded": 0}));
        let checked = bt.until(2, "it was added", |_| true).await;
        assert_eq!(
            (&checked.entry["done"], checked.complete),
            (&json!(0), None)
        );
        bt.run(2).await;
        let checked = bt.until(2, "it is complete", is_written).await;
        assert_eq!(checked.entry["downloaded"], PIECE * 4);
        bt.remove(2, false).await;
        holds_no_state(&data);
        bt.quit().await;
    });
}

fn holds_no_state(data: &Scratch) {
    let left: Vec<_> = fs::read_dir(data.join("bt2")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn the_state_of_a_torrent_that_is_not_there_can_be_deleted() {
    let program = dcbt!();
    run(async {
        let data = Scratch::new();
        let torrent = torrent_with("one", &[("a", b"data")], "", PIECE);
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, json!({})).await;
        bt.remove(1, true).await;
        let forget = json!({"infohash": torrent.1});
        let answer = bt.ask("forget", forget.clone(), &[]).await;
        assert_eq!(answer, json!({"infohash": torrent.1, "result": "deleted"}));
        holds_no_state(&data);
        let answer = bt.ask("forget", forget.clone(), &[]).await;
        assert_eq!(answer["result"], "none");

        // One that is added at once does not go on with what is being deleted
        bt.add(2, &torrent, &stage, json!({})).await;
        bt.remove(2, true).await;
        let file = given(&torrent.0);
        bt.say("forget", forget, &[]).await;
        let read = json!({"id": 3, "infohash": torrent.1});
        bt.say("read_file", read, &[file.as_fd()]).await;
        bt.say("add", to_add(3), &[stage.as_fd()]).await;
        assert_eq!(bt.next("added").await["result"]["resumed"], false);
        assert_eq!(bt.next("forgotten").await["result"], "deleted");
        bt.quit().await;
        assert!(data.join(format!("bt2/{}.resume", torrent.1)).exists());
    });
}
