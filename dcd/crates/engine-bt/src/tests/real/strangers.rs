//! What a stranger can put into a torrent or call himself, and what another
//! program can leave in a state: it is the end of one torrent at most.

use std::fs;
use std::net::Ipv4Addr;
use std::os::fd::AsFd;
use std::path::Path;

use serde_json::{Value, json};
use tokio::process::Command;

use super::super::swarm::{Tracker, stranger};
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, whole, within};
use super::lists::{list_of, text};
use super::{Bare, Heard, SOON, dcbt, folder, given, settings, take, to_add};

type Torrent = (Vec<u8>, String);

/// The longest path below the folder of a torrent with which a file can still
/// be opened.
const LONGEST: usize = 4096 - "/proc/self/fd/65535/\0".len();

fn text_of(value: &str) -> String {
    format!("{}:{value}", value.len())
}

/// A torrent with these trackers, a tier for each.
fn with_trackers(torrent: &Torrent, trackers: &[String]) -> Torrent {
    let tiers = trackers.iter().map(|url| format!("l{}e", text_of(url)));
    let head = format!("d13:announce-listl{}e", tiers.collect::<String>());
    let content = [head.as_bytes(), &torrent.0[1..]].concat();
    (content, torrent.1.clone())
}

/// Resume data with these fields, which are in the order of their names.
fn state(hash: &str, before_the_hash: &[u8], after_it: &[u8]) -> Vec<u8> {
    let byte = |at: usize| u8::from_str_radix(&hash[at * 2..at * 2 + 2], 16).unwrap();
    let raw: Vec<u8> = (0..20).map(byte).collect();
    [
        &b"d11:file-format22:libtorrent resume file12:file-versioni1e"[..],
        before_the_hash,
        b"9:info-hash",
        &text(raw),
        after_it,
        b"e",
    ]
    .concat()
}

/// It is there before dc-bt starts.
fn leave_state(data: &Path, hash: &str, state: &[u8]) {
    let bt = data.join("bt2");
    drop(folder(&bt));
    fs::write(bt.join(format!("{hash}.resume")), state).unwrap();
    take(&bt);
}

/// All trackers of a torrent, in as many parts as it takes.
async fn urls(bt: &mut Bare, id: i64) -> Vec<String> {
    let mut all = Vec::new();
    loop {
        let from = json!({"id": id, "from": all.len()});
        let list = bt.ask("list_trackers", from, &[]).await;
        let part = list["trackers"].as_array().unwrap();
        all.extend(part.iter().map(|t| t["url"].as_str().unwrap().to_owned()));
        if all.len() as u64 >= list["total"].as_u64().unwrap() {
            all.sort();
            return all;
        }
        assert!(!part.is_empty());
    }
}

async fn add_link(bt: &mut Bare, id: i64, hash: &str, tracker: &str, stage: &Path) -> Value {
    let link = format!("magnet:?xt=urn:btih:{hash}&tr={tracker}");
    let body = json!({"id": id, "infohash": hash, "magnet": link});
    let read = bt.ask("read_link", body, &[]).await;
    assert_eq!(read["result"], "magnet", "{read}");
    let stage = folder(stage);
    bt.say("add", to_add(id), &[stage.as_fd()]).await;
    bt.answer("added", id).await
}

/// The other torrent is there, and dc-bt says so.
async fn goes_on(bt: &mut Bare, id: i64) {
    bt.say("tell_all", json!({}), &[]).await;
    let there = bt.until(id, "it is there", |_| true).await;
    assert_eq!(there.entry["error"], json!(null));
}

/// A tracker with an address of a megabyte, wherever it comes from, and far too
/// many of them.
#[test]
fn trackers_nobody_can_ask() {
    let program = dcbt!();
    run_for(SOON * 4, async {
        let data = Scratch::new();
        let url = |fill: &str, length: usize| {
            let head = "http://127.0.0.1:9/";
            head.to_owned() + &fill.repeat(length - head.len())
        };
        let (short, longest) = (url("a", 30), url("b", 4096));
        let (long, huge) = (url("c", 4097), url("d", 1_200_000));
        let torrents: Vec<_> = ["one", "two", "three", "four", "five"]
            .map(|name| torrent_with(name, &[("a", &random(9))], "", PIECE))
            .into();
        let of_all = [&huge, &short, &longest, &long].map(Clone::clone);
        let tiers = of_all.iter().map(|url| format!("l{}e", text_of(url)));
        let theirs = format!("8:trackersl{}e", tiers.collect::<String>());
        let hash = &torrents[2].1;
        leave_state(&data, hash, &state(hash, b"", theirs.as_bytes()));

        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        // Of the torrent, and given besides
        let one = with_trackers(&torrents[0], &of_all);
        bt.add(1, &one, &stage, json!({"trackers": [long]})).await;
        assert_eq!(urls(&mut bt, 1).await, [&short[..], &longest]);
        let more = url("e", 31);
        let set = |replace: bool| {
            json!({
                "id": 1, "replace": replace, "trackers": [long, more], "guarded_trackers": [long],
            })
        };
        bt.say("set_trackers", set(false), &[]).await;
        assert_eq!(urls(&mut bt, 1).await, [&short[..], &longest, &more]);
        bt.say("set_trackers", set(true), &[]).await;
        assert_eq!(urls(&mut bt, 1).await, [&more[..]]);
        // Of a link
        let both = format!("{long}&tr={short}");
        let hash = &torrents[1].1;
        add_link(&mut bt, 2, hash, &both, &data.join("two")).await;
        assert_eq!(urls(&mut bt, 2).await, [&short[..]]);
        // Of its state, and of that of another program
        let added = bt.add(3, &torrents[2], &stage, json!({})).await;
        assert_eq!(added["resumed"], true);
        assert_eq!(urls(&mut bt, 3).await, [&short[..], &longest]);
        bt.read(4, &torrents[3]).await;
        let foreign = given(&state(&torrents[3].1, b"", theirs.as_bytes()));
        bt.say("resume_data", json!({"id": 4}), &[foreign.as_fd()])
            .await;
        bt.say("add", to_add(4), &[stage.as_fd()]).await;
        assert_eq!(bt.answer("added", 4).await["resumed"], true);
        assert_eq!(urls(&mut bt, 4).await, [&short[..], &longest]);

        // More than anybody has use for
        let many: Vec<_> = (0..2500)
            .map(|i| format!("http://127.0.0.1:9/{i}"))
            .collect();
        let five = with_trackers(&torrents[4], &many);
        bt.add(5, &five, &stage, json!({"trackers": [short]})).await;
        assert_eq!(urls(&mut bt, 5).await.len(), 2000);
        let set =
            json!({"id": 5, "replace": false, "trackers": [more, many[0]], "guarded_trackers": []});
        bt.say("set_trackers", set, &[]).await;
        assert_eq!(urls(&mut bt, 5).await.len(), 2000);

        // A line for each torrent, without the address
        let log = bt.log();
        for torrent in &torrents[..4] {
            let line = format!("{}: a tracker is left out", torrent.1);
            assert_eq!(log.matches(&line).count(), 1, "{line}");
        }
        assert_eq!(log.matches("more trackers than 2000").count(), 1);
        assert!(!log.contains("cccc") && !log.contains("dddd"));
        bt.quit().await;
    });
}

/// The metadata of a torrent whose only file has a path of that length, below
/// the name of the torrent.
fn info_with_path(length: usize) -> Vec<u8> {
    let mut path = String::new();
    let mut rest = length - 1; // the name, and a slash before each part
    while rest > 0 {
        let part = match rest - 1 {
            // Nothing would be left for the last one but its slash
            201 => 199,
            all => all.min(200),
        };
        path += &text_of(&"p".repeat(part));
        rest -= part + 1;
    }
    let list = format!("d6:lengthi5e4:pathl{path}ee");
    let head = format!("d5:filesl{list}e4:name1:n12:piece lengthi16384e6:pieces20:");
    [head.as_bytes(), &[b'x'; 20], b"e"].concat()
}

/// Somebody gives the metadata of a link that nobody can use. It is refused each
/// time it comes, and is not in the way of any other torrent.
#[test]
fn metadata_with_a_long_path() {
    let program = dcbt!();
    run_for(SOON * 6, async {
        let data = Scratch::new();
        let info = info_with_path(5000);
        let (_, hash) = whole(&info);
        let peer = stranger("somebody", info).await;
        let tracker = Tracker::with_peers(&[(Ipv4Addr::LOCALHOST, peer.port)]).await;
        let other = torrent_with("other", &[("a", &random(9))], "", PIECE);
        let stage = folder(&data.join("other"));
        let is_refused = |heard: &Heard| {
            let error = &heard.entry["error"];
            error["text"] == "a path is too long" && error["stopped"] == true
        };
        let saved = || fs::read(data.join(format!("bt2/{hash}.resume"))).unwrap_or_default();
        let has = |text: &str| saved().windows(text.len()).any(|at| at == text.as_bytes());
        for round in 0..3 {
            let mut bt = Bare::new(&program, &data, 27431).await;
            let added = bt.add(1, &other, &stage, json!({})).await;
            assert_eq!(added["resumed"], round > 0, "{added}");
            let added = add_link(&mut bt, 2, &hash, &tracker.url(), &data.join("stage")).await;
            assert_eq!(added["resumed"], round > 0, "{added}");
            let new = bt.until(2, "it was added", |_| true).await;
            assert_eq!(
                (&new.entry["state"], &new.entry["error"]),
                (&json!("metadata"), &json!(null))
            );
            // Nor does it go on when that is asked for
            for _ in 0..2 {
                bt.run(2).await;
                let refused = bt.until(2, "it is refused", is_refused).await;
                assert_eq!(
                    (&refused.entry["state"], &refused.entry["paused"]),
                    (&json!("metadata"), &json!(true))
                );
            }
            // Saved while it runs, and at the end
            let path = format!("/somewhere/{round}");
            let set = json!({"id": 2, "path": path});
            bt.say("set_path", set, &[]).await;
            within(SOON, "it is saved", async || has(&path)).await;
            assert!(!has("pppp"));
            let list = bt.ask("list_files", json!({"id": 2, "from": 0}), &[]).await;
            assert_eq!(list["total"], 0);
            goes_on(&mut bt, 1).await;
            bt.quit().await;
            assert!(has(&path) && !has("pppp"));
            assert_eq!(fs::read_dir(data.join("stage")).unwrap().count(), 0);
        }
    });
}

/// The same in a state, or only with the name the top folder gets.
#[test]
fn a_long_path_that_was_not_read() {
    let program = dcbt!();
    run_for(SOON * 2, async {
        let data = Scratch::new();
        let info = info_with_path(5000);
        let (_, hash) = whole(&info);
        let with_info = state(&hash, &[b"4:info", &info[..]].concat(), b"");
        leave_state(&data, &hash, &with_info);
        let mut bt = Bare::new(&program, &data, 27431).await;
        let other = torrent_with("other", &[("a", &random(9))], "", PIECE);
        let stage = folder(&data.join("stage"));
        bt.add(1, &other, &stage, json!({})).await;
        let refused = json!({"engine": "a path is too long"});
        let nobody = "http://127.0.0.1:9/";
        let added = add_link(&mut bt, 2, &hash, nobody, &data.join("two")).await;
        assert_eq!(added, refused);
        let forget = json!({"infohash": hash});
        assert_eq!(bt.ask("forget", forget, &[]).await["result"], "deleted");

        // That of another program
        let magnet = format!("magnet:?xt=urn:btih:{hash}");
        let link = json!({"id": 3, "infohash": hash, "magnet": magnet});
        bt.ask("read_link", link, &[]).await;
        let foreign = given(&with_info);
        bt.say("resume_data", json!({"id": 3}), &[foreign.as_fd()])
            .await;
        bt.say("add", to_add(3), &[stage.as_fd()]).await;
        assert_eq!(bt.answer("added", 3).await, refused);

        // As long as the system opens them, but not below a longer name
        let torrent = whole(&info_with_path(LONGEST));
        let longer = json!({"top": "mm"});
        assert_eq!(bt.add(4, &torrent, &stage, longer).await, refused);
        let added = bt.add(5, &torrent, &stage, json!({"top": "m"})).await;
        assert_eq!(added["resumed"], false, "{added}");
        assert_eq!(list_of(&mut bt, 5).await[0].1.len(), LONGEST);
        bt.run(5).await;
        let runs = |heard: &Heard| heard.entry["paused"] == false;
        let runs = bt.until(5, "it runs", runs).await;
        assert_eq!(runs.entry["error"], json!(null));
        let read = bt.read(6, &whole(&info_with_path(LONGEST + 1))).await;
        assert_eq!(read, json!({"unreadable": "a path is too long"}));

        goes_on(&mut bt, 1).await;
        bt.quit().await;
    });
}

/// Numbers of another program that nobody can go on counting with. What is heard
/// is looked at here as dcd does it.
#[test]
fn counters_of_others() {
    let program = dcbt!();
    run_for(SOON * 2, async {
        let data = Scratch::new();
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        for (id, number) in [(1, i64::MIN), (2, -1), (3, i64::MAX), (4, 77)] {
            let name = format!("t{id}");
            let torrent = torrent_with(&name, &[("a", &random(9))], "", PIECE);
            bt.read(id, &torrent).await;
            let counted = ["last_seen_complete", "total_downloaded", "total_uploaded"]
                .map(|name| format!("{}i{number}e", text_of(name)))
                .concat();
            let foreign = given(&state(&torrent.1, b"", counted.as_bytes()));
            bt.say("resume_data", json!({"id": id}), &[foreign.as_fd()])
                .await;
            bt.say("add", to_add(id), &[stage.as_fd()]).await;
            let added = bt.answer("added", id).await;
            assert_eq!(added["resumed"], true, "{added}");
            if number == 77 {
                assert_eq!(added["uploaded"], 77);
            }
            bt.until(id, "it was added", |_| true).await;
        }
        bt.quit().await;
    });
}

/// Peers call themselves what they like. A list ends before the message gets too
/// long, and what has parts goes on in the next one.
#[test]
fn lists_that_are_too_long() {
    let program = dcbt!();
    run_for(SOON * 3, async {
        const MOST: usize = 3000;
        let data = Scratch::new();
        // Six times as long when it is written down
        let mut peers = Vec::new();
        for _ in 0..20 {
            peers.push(stranger(&"\u{1}".repeat(64), Vec::new()).await);
        }
        let places: Vec<_> = (1..)
            .zip(&peers)
            .map(|(at, peer)| (Ipv4Addr::new(127, 0, 0, at), peer.port))
            .collect();
        let tracker = Tracker::with_peers(&places).await;
        let names: Vec<_> = (0..100).map(|i| format!("f{i}")).collect();
        let files: Vec<_> = names.iter().map(|name| (&name[..], &b"data"[..])).collect();
        let mut trackers: Vec<_> = (0..100)
            .map(|i| format!("http://127.0.0.1:9/{i}"))
            .collect();
        trackers.push(tracker.url());
        let torrent = with_trackers(&torrent_with("one", &files, "", PIECE), &trackers);
        let mut command = Command::new(&program);
        command.args(["--most-list", &MOST.to_string()]);
        let mut bt = Bare::by(command, &data, settings(27431)).await;
        for id in 1..=20 {
            let name = format!("n{id}");
            let more = torrent_with(&name, &[("a", &random(9))], "", PIECE);
            let stage = folder(&data.join(&name));
            bt.add(id, &more, &stage, json!({})).await;
        }
        let stage = folder(&data.join("stage"));
        bt.add(21, &torrent, &stage, json!({})).await;
        bt.run(21).await;
        let all = |heard: &Heard| heard.entry["peers"] == peers.len();
        bt.until(21, "all peers are connected", all).await;
        let length = |body: &Value| body.to_string().len();
        within(SOON, "they say who they are", async || {
            let list = bt.ask("list_peers", json!({"id": 21}), &[]).await;
            assert!(length(&list) < MOST + 1024, "{}", length(&list));
            let list = list["peers"].as_array().unwrap();
            assert!(!list.is_empty());
            let is_named = |peer: &Value| peer["client"].as_str().unwrap().len() == 64;
            list.iter().all(is_named) && list.len() < peers.len()
        })
        .await;
        for kind in ["list_files", "list_trackers"] {
            let list = bt.ask(kind, json!({"id": 21, "from": 0}), &[]).await;
            assert!(length(&list) < MOST + 1024, "{}", length(&list));
        }
        trackers.sort();
        assert_eq!(urls(&mut bt, 21).await, trackers);
        assert_eq!(list_of(&mut bt, 21).await.len(), 100);
        // How all torrents are, in parts
        bt.say("tell_all", json!({}), &[]).await;
        for id in 1..=21 {
            bt.until(id, "it is named", |_| true).await;
        }
        bt.quit().await;
    });
}
