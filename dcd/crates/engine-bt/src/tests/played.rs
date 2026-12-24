//! A session where the test plays dc-bt: what a real one does not do.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use dcd_engine::{Add, Command, Connection, Error, Global};
use dcd_sidecar::{Reader, Writer, split};
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::time::{sleep, timeout};

use super::engine::{admin, request};
use super::world::{PIECE, Scratch, random, run, torrent_with, whole};
use crate::Session;
use crate::files::Passing;
use crate::session::Around;
use crate::wire::{LARGEST, Settings, read_hello};

struct Played {
    session: Session,
    reader: Reader,
    writer: Writer,
    place: Scratch,
    torrent: (Vec<u8>, String),
    number: u64,
    /// Messages of the session, `hello` and the settings included.
    heard: u64,
}

impl Played {
    fn new() -> Played {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let place = Scratch::new();
        let hello = json!({"hello": {
            "protocol": 2, "version": "2.0", "libtorrent": "2.0.16.0", "ssl": "",
        }});
        let around = Around {
            passing: Passing::new(place.join("run")),
            torrents: place.join("torrents"),
            begin: Box::new(|_| None),
        };
        let (reader, writer) = split(ours, LARGEST);
        let about = read_hello(hello.to_string().as_bytes()).unwrap();
        let settings = Settings::new(&Global::default(), "2.0.16.0");
        let session = Session::new(reader, writer, about, settings, Arc::new(around), 2);
        let (reader, writer) = split(theirs, LARGEST);
        Played {
            session,
            reader,
            writer,
            place,
            torrent: torrent_with("one", &[("a", b"data"), ("b", b"more")], "", PIECE),
            number: 0,
            heard: 2,
        }
    }

    async fn say(&mut self, message: Value) {
        let message = message.to_string();
        self.writer.send(message.as_bytes(), &[]).await.unwrap();
    }

    /// The next message, which has to be of this kind.
    async fn next(&mut self, kind: &str) -> Value {
        let (is, body) = self.any().await;
        assert_eq!(is, kind, "{body}");
        body
    }

    /// The next message, whatever it is.
    async fn any(&mut self) -> (String, Value) {
        let message = timeout(Duration::from_secs(20), self.reader.next()).await;
        let message = message.expect("nothing is said").unwrap().unwrap();
        let message: Value = serde_json::from_slice(&message).unwrap();
        self.heard += 1;
        let (kind, body) = message.as_object().unwrap().iter().next().unwrap();
        (kind.clone(), body.clone())
    }

    async fn changes(&mut self, torrents: &[Value]) {
        self.number += 1;
        let changes = json!({
            "number": self.number, "heard": self.heard, "more": false, "torrents": torrents,
        });
        self.say(json!({"changes": changes})).await;
    }

    fn entry(id: &Value) -> Value {
        json!({
            "id": id, "state": "downloading", "paused": true, "goal_reached": false, "error": null,
            "wanted": 8, "done": 0, "uploaded": 0, "downloaded": 0, "down": 0, "up": 0, "peers": 0,
            "seeds": 0, "found": 0, "copies": null, "complete_seen": null, "dht": false,
            "dht_peers": 0, "dht_reply": null, "pieces": 0,
        })
    }

    fn summary() -> Value {
        json!({"files": 2, "size": 8, "pieces": 1, "piece_length": PIECE, "private": false})
    }

    /// Adds a torrent.
    async fn added(&mut self) -> Value {
        self.added_as(Played::summary()).await
    }

    async fn added_as(&mut self, summary: Value) -> Value {
        let add = request(&self.torrent, &self.place.join("work"));
        let session = self.session.clone();
        let adding = tokio::spawn(async move { session.add(add, admin()).await });
        let id = self.next("read_file").await["id"].clone();
        let asked = self.next("add").await;
        assert_eq!((&asked["id"], &asked["files"]), (&id, &json!("all")));
        let read = json!({"torrent": summary});
        self.say(json!({"read": {"id": id, "result": read}})).await;
        let done = json!({"resumed": false, "uploaded": 7});
        self.say(json!({"added": {"id": id, "result": done}})).await;
        let added = adding.await.unwrap().unwrap();
        assert_eq!(
            (added.reference, added.uploaded),
            (self.torrent.1.clone(), 7)
        );
        id
    }
}

/// How things are is not said from before a command.
#[test]
fn only_what_is_true_now() {
    run(async {
        let mut bt = Played::new();
        let id = bt.added().await;
        let hash = bt.torrent.1.clone();
        let before = bt.session.statuses(false);
        bt.changes(&[Played::entry(&id)]).await;
        assert_eq!(before.await.unwrap().len(), 1);
        assert_eq!(bt.session.command(&hash, Command::Resume).await, Ok(true));
        let mut after = bt.session.statuses(false);
        // Said before it had read it
        bt.changes(&[Played::entry(&id)]).await;
        let early = timeout(Duration::from_millis(300), &mut after).await;
        assert!(early.is_err(), "{early:?}");
        assert_eq!(bt.next("set_running").await["on"], true);
        let mut entry = Played::entry(&id);
        entry["paused"] = false.into();
        bt.changes(&[entry]).await;
        let status = after.await.unwrap()[&hash].clone();
        assert_eq!(status.state, dcd_engine::State::Active);
        // Nothing has to be said for it now
        let now = timeout(Duration::from_secs(1), bt.session.statuses(false)).await;
        assert!(Arc::ptr_eq(&now.unwrap().unwrap()[&hash], &status));
    });
}

/// One that has just become complete names its files, once, also when nobody
/// asked for them.
#[test]
fn complete_with_its_files() {
    run(async {
        let mut bt = Played::new();
        let id = bt.added().await;
        let hash = bt.torrent.1.clone();
        bt.changes(&[Played::entry(&id)]).await;
        let before = bt.session.statuses(false).await.unwrap();
        assert_eq!(before[&hash].files, None);
        bt.say(json!({"pieces": {"id": id, "have": "8"}})).await;
        bt.say(json!({"complete": {"id": id, "files": "c"}})).await;
        let mut entry = Played::entry(&id);
        entry["pieces"] = 1.into();
        entry["done"] = 8.into();
        bt.changes(&[entry]).await;
        // Until it has read that, it says what was before
        let now = loop {
            let mut now = bt.session.statuses(false);
            match timeout(Duration::from_millis(300), &mut now).await {
                Ok(before) => assert_eq!(before.unwrap()[&hash].completed, 0),
                Err(_) => break now,
            }
        };
        assert_eq!(bt.next("list_files").await["id"], id);
        let files = json!([[0, "one/a", 4, 4, false], [1, "one/b", 4, 4, false]]);
        let list = json!({"id": id, "from": 0, "total": 2, "files": files});
        bt.say(json!({"files": list})).await;
        let status = now.await.unwrap()[&hash].clone();
        assert_eq!(status.completed, 8);
        let files = status.files.clone().unwrap();
        assert!(files.iter().all(|file| file.completed == 4), "{files:?}");
        let after = timeout(Duration::from_secs(1), bt.session.statuses(false)).await;
        assert_eq!(after.unwrap().unwrap()[&hash].files, None);
    });
}

/// What it leaves out is asked for.
#[test]
fn something_left_out() {
    run(async {
        let mut bt = Played::new();
        bt.number = 1;
        bt.changes(&[]).await;
        bt.next("tell_all").await;
        bt.changes(&[]).await;
        assert!(bt.session.statuses(false).await.unwrap().is_empty());
    });
}

/// One that says what cannot be is not talked to any more, and whoever waits
/// hears of it.
#[test]
fn what_cannot_be() {
    run(async {
        for bad in [
            json!({"pong": {"number": 1}}),
            json!({"removed": {"id": 9}}),
            json!({"nonsense": {}}),
            json!({"changes": {"number": 1, "heard": 99, "more": false, "torrents": []}}),
        ] {
            let mut bt = Played::new();
            bt.added().await;
            let hash = bt.torrent.1.clone();
            let asked = [
                bt.session.command(&hash, Command::RefreshPeers),
                bt.session.command(&hash, Command::RefreshPeers),
            ];
            let (peers, all) = (bt.session.peers(&hash), bt.session.statuses(true));
            bt.say(bad).await;
            let why = bt.session.broken().await;
            assert!(why.starts_with("it said what cannot be: "), "{why}");
            for answer in asked {
                assert_eq!(answer.await, Err(Error::Unreachable));
            }
            assert_eq!(peers.await.err(), Some(Error::Unreachable));
            assert_eq!(all.await.err(), Some(Error::Unreachable));
        }
    });
}

/// Together they could take any amount of memory.
#[test]
fn long_lists_are_asked_for_in_turn() {
    const FILES: u64 = 40_000;
    run(async {
        let mut bt = Played::new();
        let mut ids = Vec::new();
        let names = Vec::from_iter((0..FILES).map(|n| n.to_string()));
        let files = Vec::from_iter(names.iter().map(|name| (&**name, &b"x"[..])));
        for name in ["one", "two", "three"] {
            bt.torrent = torrent_with(name, &files, "", PIECE);
            let mut summary = Played::summary();
            summary["files"] = FILES.into();
            summary["size"] = FILES.into();
            summary["pieces"] = FILES.div_ceil(PIECE as u64).into();
            ids.push(bt.added_as(summary).await);
        }
        let all: Vec<_> = ids.iter().map(Played::entry).collect();
        bt.changes(&all).await;
        // 80 MiB each
        let long = ["x"; 1000].join("/");
        let mut told = 0;
        let mut asked = Vec::new();
        for round in 0..2 {
            let session = bt.session.clone();
            let statuses = tokio::spawn(async move { session.statuses(true).await });
            while !statuses.is_finished() {
                let next = timeout(Duration::from_millis(300), bt.any()).await;
                let Ok((kind, body)) = next else { continue };
                if kind == "ping" {
                    bt.say(json!({"pong": body})).await;
                    continue;
                }
                assert_eq!(kind, "list_files", "{body}");
                let (id, from) = (&body["id"], body["from"].as_u64().unwrap());
                if from == 0 {
                    asked.push((round, id.clone()));
                }
                let files: Vec<_> = (from..FILES.min(from + 400))
                    .map(|n| json!([n, format!("{long}/{n}"), 1, 0, false]))
                    .collect();
                let part = json!({"id": id, "from": from, "total": FILES, "files": files});
                bt.say(json!({"files": part})).await;
            }
            let now = statuses.await.unwrap().unwrap();
            assert_eq!(now.len(), 3);
            told += now.values().filter(|now| now.files.is_some()).count();
        }
        let rounds: Vec<_> = asked.iter().map(|(round, _)| *round).collect();
        assert_eq!((rounds, told), (vec![0, 0, 1], 3));
        assert!(
            ids.iter()
                .all(|id| asked.iter().any(|(_, other)| other == id))
        );
    });
}

/// The answer can be there before whoever asked has written down that it did.
/// That is a matter of luck: it takes some thousand times.
#[test]
fn it_answers_at_once() {
    run(async {
        let bt = Played::new();
        let (session, mut reader, mut writer) = (bt.session, bt.reader, bt.writer);
        tokio::spawn(async move {
            while let Ok(Some(ping)) = reader.next().await {
                let ping: Value = serde_json::from_slice(&ping).unwrap();
                let pong = json!({"pong": ping["ping"]}).to_string();
                writer.send(pong.as_bytes(), &[]).await.unwrap();
            }
        });
        // Not in a task: the thread that has it would keep the message to itself
        for _ in 0..50_000 {
            tokio::select! {
                biased;
                why = session.broken() => panic!("{why}"),
                () = session.look() => {}
            }
        }
    });
}

/// The end of the connection, in the middle of everything.
#[test]
fn it_is_gone() {
    run(async {
        let mut bt = Played::new();
        bt.added().await;
        let other = torrent_with("two", &[("a", b"data")], "", PIECE);
        let add = request(&other, &bt.place.join("two"));
        let adding = bt.session.add(add.clone(), admin());
        bt.next("read_file").await;
        let place = bt.place;
        drop((bt.reader, bt.writer));
        assert_eq!(adding.await, Err(Error::Unreachable));
        assert_eq!(bt.session.broken().await, "it closed the connection");
        assert_eq!(bt.session.add(add, admin()).await, Err(Error::Unreachable));
        let probe = bt.session.probe(
            "magnet:?xt=urn:btih:00000000000000000000000000000000000000aa",
            place.to_str().unwrap(),
            true,
        );
        assert_eq!(probe.await, Err(Error::Unreachable));
        bt.session.look().await;
    });
}

/// It read another torrent than this side: that one never runs.
#[test]
fn another_torrent() {
    run(async {
        let more = |key: &str, value: Value| {
            let mut summary = Played::summary();
            summary[key] = value;
            json!({"torrent": summary})
        };
        for result in [
            more("files", 3.into()),
            more("size", 9.into()),
            more("pieces", 2.into()),
            json!({"other": "00000000000000000000000000000000000000aa"}),
        ] {
            let mut bt = Played::new();
            let add = request(&bt.torrent, &bt.place.join("work"));
            let adding = bt.session.add(add, admin());
            let id = bt.next("read_file").await["id"].clone();
            let was_read = result["other"].is_null();
            bt.say(json!({"read": {"id": id, "result": result}})).await;
            if was_read {
                let done = json!({"resumed": false, "uploaded": 0});
                bt.say(json!({"added": {"id": id, "result": done}})).await;
                bt.next("add").await;
                assert_eq!(
                    bt.next("remove").await,
                    json!({"id": id, "keep_state": true})
                );
                bt.say(json!({"removed": {"id": id}})).await;
            }
            let why = adding.await.unwrap_err().to_string();
            assert_eq!(why, "dc-bt: the engine read another info hash");
            assert!(bt.session.statuses(false).await.unwrap().is_empty());
        }
    });
}

/// Requests that nobody waits for are carried out as well.
#[test]
fn an_answer_nobody_waits_for() {
    run(async {
        let mut bt = Played::new();
        let id = bt.added().await;
        let hash = bt.torrent.1.clone();
        drop(
            bt.session
                .command(&hash, Command::Remove { comes_back: false }),
        );
        assert_eq!(
            bt.next("remove").await,
            json!({"id": id, "keep_state": false})
        );
        // It is on its way out
        let resume = bt.session.command(&hash, Command::Resume).await;
        assert_eq!(resume, Err(Error::NotFound));
        assert!(bt.session.statuses(false).await.unwrap().is_empty());
        let again = bt
            .session
            .command(&hash, Command::Remove { comes_back: false });
        bt.say(json!({"removed": {"id": id}})).await;
        // The first one may have kept what was saved
        let forget = bt.next("forget").await;
        assert_eq!(forget["infohash"], hash);
        bt.say(json!({"forgotten": {"infohash": hash, "result": "none"}}))
            .await;
        assert_eq!(again.await, Err(Error::NotFound));
    });
}

const DELETED: Command = Command::Remove { comes_back: false };

/// Trackers dc-bt would leave out are not sent.
#[test]
fn trackers_that_are_too_long() {
    run(async {
        let mut bt = Played::new();
        let long = format!("http://a.example/{}", "x".repeat(4080));
        let longest = long[..4096].to_owned();
        let all = || vec![long.clone(), longest.clone(), String::new()];
        let add = Add {
            trackers: all(),
            ..request(&bt.torrent, &bt.place.join("work"))
        };
        let adding = bt.session.add(add, admin());
        let id = bt.next("read_file").await["id"].clone();
        assert_eq!(bt.next("add").await["trackers"], json!([longest]));
        let read = json!({"torrent": Played::summary()});
        bt.say(json!({"read": {"id": id, "result": read}})).await;
        let done = json!({"resumed": false, "uploaded": 0});
        bt.say(json!({"added": {"id": id, "result": done}})).await;
        adding.await.unwrap();
        let hash = bt.torrent.1.clone();
        let set = bt.session.command(&hash, Command::SetTrackers(all()));
        set.await.unwrap();
        assert_eq!(bt.next("set_trackers").await["trackers"], json!([longest]));
        let more = Command::AddTrackers {
            trackers: vec![long],
            guard: true,
        };
        bt.session.command(&hash, more).await.unwrap();
        bt.session.command(&hash, Command::Resume).await.unwrap();
        bt.next("set_running").await;
    });
}

/// Of a torrent that was not added yet, dc-bt deletes no state: it is asked to
/// once more.
#[test]
fn a_torrent_that_is_deleted_while_it_is_added() {
    run(async {
        // Its names are still compared
        let mut bt = Played::new();
        let mut add = request(&bt.torrent, &bt.place.join("work"));
        add.folder.as_mut().unwrap().has_theirs = true;
        // The id of the task is another one
        add.hash = "00000000000000000000000000000000000000aa".to_owned();
        let task = add.hash.clone();
        let adding = bt.session.add(add, admin());
        let id = bt.next("read_file").await["id"].clone();
        let read = json!({"torrent": Played::summary()});
        bt.say(json!({"read": {"id": id, "result": read}})).await;
        bt.next("list_files").await;
        let deleted = bt.session.command(&task, DELETED);
        let remove = json!({"id": id, "keep_state": false});
        assert_eq!(bt.next("remove").await, remove);
        bt.say(json!({"removed": {"id": id}})).await;
        let hash = bt.torrent.1.clone();
        let forget = json!({"infohash": hash});
        assert_eq!(bt.next("forget").await, forget);
        bt.say(json!({"forgotten": {"infohash": hash, "result": "none"}}))
            .await;
        assert_eq!(deleted.await, Ok(true));
        assert_eq!(adding.await, Err(Error::NotFound));

        // It could not be added, which was said at the same time
        for (result, answer) in [("deleted", Ok(true)), ("none", Ok(true))] {
            let mut bt = Played::new();
            let add = request(&bt.torrent, &bt.place.join("work"));
            let adding = bt.session.add(add, admin());
            let id = bt.next("read_file").await["id"].clone();
            bt.next("add").await;
            let deleted = bt.session.command(&hash, DELETED);
            assert_eq!(bt.next("remove").await["id"], id);
            let hash = bt.torrent.1.clone();
            let read = json!({"torrent": Played::summary()});
            bt.say(json!({"read": {"id": id, "result": read}})).await;
            bt.say(json!({"added": {"id": id, "result": {"engine": "no"}}}))
                .await;
            assert_eq!(bt.next("forget").await, forget);
            bt.say(json!({"forgotten": {"infohash": hash, "result": result}}))
                .await;
            assert_eq!(deleted.await, answer);
            assert!(adding.await.is_err());
        }
    });
}

/// To forget a torrent that is there is the end of dc-bt. Whoever deletes one
/// that is leaving, and whoever adds it again, wait for the same moment.
#[test]
fn deleted_and_added_at_once() {
    run(async {
        for round in 0..400 {
            let mut bt = Played::new();
            let id = bt.added().await;
            let hash = bt.torrent.1.clone();
            let kept = Command::Remove { comes_back: true };
            drop(bt.session.command(&hash, kept));
            bt.next("remove").await;
            let _deleted = bt.session.command(&hash, DELETED);
            let add = request(&bt.torrent, &bt.place.join("work"));
            let _adding = bt.session.add(add, admin());
            sleep(Duration::from_millis(8)).await;
            bt.say(json!({"removed": {"id": id}})).await;
            let mut said = Vec::new();
            while said.last().is_none_or(|kind| kind != "add") {
                said.push(bt.any().await.0);
            }
            let session = bt.session.clone();
            tokio::spawn(async move { session.look().await });
            while said.last().is_none_or(|kind| kind != "ping") {
                said.push(bt.any().await.0);
            }
            let forget = said.iter().position(|kind| kind == "forget");
            assert!(forget.is_none_or(|at| at == 0), "{round}: {said:?}");
        }
    });
}

impl Played {
    /// Writes the metadata to where dcd asks for it, and says so. The descriptor
    /// is taken from the session, which is in the same process.
    async fn gives(&mut self, id: &Value, info: &[u8]) {
        assert_eq!(self.next("info").await["id"], *id);
        let run = self.place.join("run");
        let mut all = fs::read_dir("/proc/self/fd").unwrap();
        let fd = all.find_map(|fd| {
            let path = fd.unwrap().path();
            let to = fs::read_link(&path).ok()?;
            to.starts_with(&run).then_some(path)
        });
        let file = fs::File::options().write(true).open(fd.unwrap());
        file.unwrap().write_all(info).unwrap();
        let length = json!({"length": info.len()});
        self.say(json!({"info": {"id": id, "result": length}}))
            .await;
    }
}

fn names(folder: &Path) -> Vec<String> {
    let all = fs::read_dir(folder).into_iter().flatten();
    let mut all: Vec<_> = all
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    all.sort();
    all
}

/// When a probe has ended, or a torrent is gone, nothing of it is written any
/// more, also when that was under way.
#[test]
fn a_file_that_is_being_written() {
    run(async {
        // So large that writing it takes a while
        const PIECES: usize = 1_300_000;
        let size = PIECES * PIECE;
        let head = format!(
            "d6:lengthi{size}e4:name1:a12:piece lengthi{PIECE}e6:pieces{}:",
            PIECES * 20
        );
        let info = [head.as_bytes(), &random(PIECES * 20), b"e"].concat();
        let (_, hash) = whole(&info);
        let magnet = format!("magnet:?xt=urn:btih:{hash}");
        let summary = json!({
            "files": 1, "size": size, "pieces": PIECES, "piece_length": PIECE, "private": false,
        });
        for is_probe in [true, false, true, false] {
            let mut bt = Played::new();
            let folder = bt.place.join(if is_probe { "probe" } else { "torrents" });
            let adding = if is_probe {
                let probe = bt.session.probe(&magnet, folder.to_str().unwrap(), true);
                assert_eq!(probe.await, Ok(true));
                None
            } else {
                let torrent = (Vec::new(), hash.clone());
                let add = Add {
                    magnet: magnet.clone(),
                    ..request(&torrent, &bt.place.join("work"))
                };
                Some(bt.session.add(add, admin()))
            };
            let id = bt.next("read_link").await["id"].clone();
            bt.any().await;
            bt.say(json!({"read": {"id": id, "result": "magnet"}}))
                .await;
            let done = json!({"resumed": false, "uploaded": 0});
            bt.say(json!({"added": {"id": id, "result": done}})).await;
            if let Some(adding) = adding {
                adding.await.unwrap();
            }
            bt.say(json!({"metadata": {"id": id, "torrent": summary}}))
                .await;
            bt.gives(&id, &info).await;
            let part = folder.join(format!("{hash}.torrent.tmp"));
            // A fast disk may have all of it before this looks
            let written = folder.join(format!("{hash}.torrent"));
            while !part.exists() && !written.exists() {
                sleep(Duration::from_millis(1)).await;
            }
            let session = bt.session.clone();
            let name = hash.clone();
            let ended = tokio::spawn(async move {
                match is_probe {
                    true => session.end_probe(&name).await,
                    false => session.command(&name, DELETED).await.map(|_| ()),
                }
            });
            assert_eq!(bt.next("remove").await["id"], id);
            bt.say(json!({"removed": {"id": id}})).await;
            assert_eq!(ended.await.unwrap(), Ok(()));
            let then = names(&folder);
            assert!(!part.exists(), "{then:?}");
            sleep(Duration::from_millis(1500)).await;
            assert_eq!(names(&folder), then);
        }
    });
}
