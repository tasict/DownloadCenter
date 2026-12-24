//! Trackers, the guard, peers, limits and goals.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::time::timeout;

use super::super::engine::sources::own_address;
use super::super::swarm::{Seeder, Tracker, ask_any};
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, within};
use super::{Bare, SOON, a_while, dcbt, folder, is_written, settings, with};

async fn trackers(bt: &mut Bare, id: i64) -> Vec<Value> {
    let list = bt
        .ask("list_trackers", json!({"id": id, "from": 0}), &[])
        .await;
    let trackers = list["trackers"].as_array().unwrap().clone();
    assert_eq!(
        (&list["id"], &list["total"]),
        (&json!(id), &json!(trackers.len()))
    );
    trackers
}

async fn urls(bt: &mut Bare, id: i64) -> Vec<String> {
    let list = trackers(bt, id).await.into_iter();
    list.map(|tracker| tracker["url"].as_str().unwrap().to_owned())
        .collect()
}

fn set(id: i64, replace: bool, trackers: &[String], guarded: &[String]) -> Value {
    json!({"id": id, "replace": replace, "trackers": trackers, "guarded_trackers": guarded})
}

#[test]
fn trackers_and_the_guard() {
    let program = dcbt!();
    run_for(SOON * 4, async {
        let data = Scratch::new();
        let (a, b) = (
            Tracker::with_peers(&[]).await,
            Tracker::with_peers(&[]).await,
        );
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        let one = torrent_with("one", &[("a", &random(9))], &a.url(), PIECE);
        bt.add(1, &one, &stage, json!({})).await;
        assert_eq!(urls(&mut bt, 1).await, [a.url()]);
        bt.run(1).await;
        within(SOON, "an announce", async || a.count(&one.1) > 0).await;
        // The answer of the tracker is heard after its question
        within(SOON, "the answer", async || {
            trackers(&mut bt, 1).await[0]["contacted"] == true
        })
        .await;
        let tracker = &trackers(&mut bt, 1).await[0];
        assert_eq!(
            (&tracker["fails"], &tracker["unusable"]),
            (&json!(0), &json!(false))
        );
        let before = a.count(&one.1);
        assert_eq!(
            bt.ask("refresh_peers", json!({"id": 1}), &[]).await,
            json!({"id": 1, "done": true})
        );
        within(SOON, "another announce", async || a.count(&one.1) > before).await;

        // One more, and one that may not be asked
        bt.say(
            "set_trackers",
            set(1, false, &[b.url()], &[a.url_at("127.0.0.2")]),
            &[],
        )
        .await;
        within(SOON, "an announce to the other", async || {
            b.count(&one.1) > 0
        })
        .await;
        assert_eq!(urls(&mut bt, 1).await, [a.url(), b.url()]);
        // Only this one
        bt.say("set_trackers", set(1, true, &[b.url()], &[]), &[])
            .await;
        assert_eq!(urls(&mut bt, 1).await, [b.url()]);
        // An announce that is under way may still arrive
        within(SOON, "the answer of the other", async || {
            trackers(&mut bt, 1).await[0]["contacted"] == true
        })
        .await;
        let mut count = 0;
        within(SOON, "it is silent", async || {
            let before = std::mem::replace(&mut count, b.count(&one.1));
            a_while().await;
            before == count
        })
        .await;
        // Nobody on the NAS from now on, until that is over
        bt.say("set_guard", json!({"id": 1, "on": true}), &[]).await;
        assert!(urls(&mut bt, 1).await.is_empty());
        let before = b.count(&one.1);
        bt.ask("refresh_peers", json!({"id": 1}), &[]).await;
        a_while().await;
        // It may be told that this was the last time
        let asked = b.events(&one.1);
        assert!(
            asked[before..].iter().all(|event| event == "stopped"),
            "{asked:?}"
        );
        bt.say("set_guard", json!({"id": 1, "on": false}), &[])
            .await;
        assert_eq!(urls(&mut bt, 1).await, [b.url()]);

        // From the beginning, whatever leads to the machine
        let two = torrent_with("two", &[("a", &random(9))], &a.url(), PIECE);
        let port = a.url().rsplit_once(':').unwrap().1.to_owned();
        let more: Vec<_> = ["localhost", "0x7f.1", "[::1]", "2130706433", "169.254.1.1"]
            .map(|host| format!("http://{host}:{port}"))
            .into();
        let add = json!({"guard": true, "trackers": more});
        bt.add(2, &two, &stage, add).await;
        bt.run(2).await;
        a_while().await;
        assert!(urls(&mut bt, 2).await.is_empty());
        assert_eq!(a.count(&two.1), 0);
        bt.quit().await;
    });
}

/// A torrent can say where the DHT begins. No filter is asked for those.
#[test]
fn nodes_of_a_torrent() {
    let program = dcbt!();
    let Some(own) = own_address() else {
        eprintln!("there is no network, so no DHT either: NOTHING WAS TESTED");
        return;
    };
    run_for(SOON * 4, async {
        let data = Scratch::new();
        let stage = folder(&data.join("stage"));
        let dht = with(settings(27431), json!({"dht": true}));
        let mut bt = Bare::greeted(&program, &data).await;
        assert_eq!(bt.ask("settings", dht, &[]).await["result"], "done");
        let mut buffer = [0; 1500];
        for (id, guard) in [(1, true), (2, false)] {
            let node = UdpSocket::bind("0.0.0.0:0").await.unwrap();
            let port = node.local_addr().unwrap().port();
            let name = format!("t{id}");
            let (mut torrent, hash) = torrent_with(&name, &[("a", &random(9))], "", PIECE);
            assert_eq!(torrent.pop(), Some(b'e'));
            let named = |host: String| format!("l{}:{host}i{port}ee", host.len());
            let nodes = [named("127.0.0.1".into()), named(own.to_string())].concat();
            torrent.extend(format!("5:nodesl{nodes}ee").bytes());
            let more = json!({"guard": guard});
            let added = bt.add(id, &(torrent, hash), &stage, more).await;
            assert_eq!(added["resumed"], false, "{added}");
            bt.run(id).await;
            let asked = timeout(Duration::from_secs(8), node.recv_from(&mut buffer)).await;
            assert_eq!(asked.is_ok(), !guard, "{asked:?}");
        }
        bt.quit().await;
    });
}

/// Each web seed of a torrent with the guard has to be looked up.
#[test]
fn more_web_seeds_than_anybody_needs() {
    let program = dcbt!();
    run_for(SOON * 4, async {
        let data = Scratch::new();
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        let (mut torrent, hash) = torrent_with("one", &[("a", &random(9))], "", PIECE);
        assert_eq!(torrent.pop(), Some(b'e'));
        let long = format!("http://{}.test/", "x".repeat(5000));
        let seeds = (0..2000).map(|n| format!("http://n{n}.invalid/"));
        let seeds = std::iter::once(long).chain(seeds);
        let seeds: String = seeds.map(|url| format!("{}:{url}", url.len())).collect();
        torrent.extend(format!("8:url-listl{seeds}ee").bytes());
        let more = json!({"guard": true});
        bt.add(1, &(torrent, hash), &stage, more).await;
        let log = bt.log();
        assert!(log.contains("500 of its 2001 web seeds"), "{log}");
        bt.quit().await;
    });
}

/// Goals are reached with what was uploaded, and are not begun anew.
#[test]
fn when_it_has_seeded_enough() {
    let program = dcbt!();
    run_for(SOON * 4, async {
        let data = Scratch::new();
        let content = random(PIECE * 4);
        let seeder = Seeder::new(content.clone()).await;
        let torrent = torrent_with("one", &[("a", &content)], &seeder.url(), PIECE);
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        // Not at all
        bt.add(1, &torrent, &stage, json!({"goal": "none"})).await;
        bt.run(1).await;
        let is = |heard: &super::Heard| heard.entry["goal_reached"] == true;
        let done = bt.until(1, "it is done", is).await;
        assert!(is_written(&done), "{done:?}");
        assert_eq!(done.entry["paused"], true);

        // A quarter of it
        let goal = json!({"id": 1, "goal": {"ratio": 250_000, "minutes": 0}});
        bt.say("set_goal", goal, &[]).await;
        bt.run(1).await;
        let on = bt
            .until(1, "it runs", |heard| heard.entry["paused"] == false)
            .await;
        assert_eq!(on.entry["goal_reached"], false);
        assert!(ask_any(&torrent.1, 0).await == content[..PIECE]);
        let done = bt.until(1, "it is done", is).await;
        assert_eq!(done.entry["uploaded"], PIECE);
        bt.remove(1, true).await;

        // What it uploaded counts on
        let more = json!({"goal": {"ratio": 250_000, "minutes": 0}});
        let added = bt.add(2, &torrent, &stage, more).await;
        assert_eq!(added, json!({"resumed": true, "uploaded": PIECE}));
        bt.run(2).await;
        bt.until(2, "it is done", is).await;
        bt.quit().await;
    });
}

#[test]
fn everything_again() {
    let program = dcbt!();
    run_for(SOON * 2, async {
        let data = Scratch::new();
        let mut bt = Bare::new(&program, &data, 27431).await;
        let stage = folder(&data.join("stage"));
        for id in 1..=3 {
            let torrent = torrent_with(&format!("n{id}"), &[("a", &random(9))], "", PIECE);
            bt.add(
                id,
                &torrent,
                &stage,
                json!({"path": "/x", "sequential": true}),
            )
            .await;
            bt.say("set_limits", json!({"id": id, "down": 5, "up": 6}), &[])
                .await;
            bt.say("set_sequential", json!({"id": id, "on": false}), &[])
                .await;
            bt.say("set_path", json!({"id": id, "path": "/y"}), &[])
                .await;
            let peers = bt.ask("list_peers", json!({"id": id}), &[]).await;
            assert_eq!(peers, json!({"id": id, "peers": []}));
        }
        let is_ready = |heard: &super::Heard| heard.entry["state"] != "checking";
        while !(1..=3).all(|id| bt.torrents.get(&id).is_some_and(is_ready)) {
            bt.hear().await.unwrap();
        }
        let known = std::mem::take(&mut bt.torrents);
        bt.say("tell_all", json!({}), &[]).await;
        for id in 1..=3 {
            let told = bt.until(id, "it is told", |_| true).await;
            assert_eq!(told.entry, known[&id].entry);
        }
        // Nothing changes, so nothing is said
        a_while().await;
        let mut silent = bt.ask("ping", json!({"number": 1}), &[]).await;
        assert_eq!(silent["number"].take(), 1);
        bt.quit().await;
    });
}
