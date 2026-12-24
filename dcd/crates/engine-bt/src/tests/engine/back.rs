//! Back to version 1.5.1 of the package, and forward again. `$DC_BT_OLD` is the
//! dc-bt of that version, 1.8. It runs as root, and finds files that belong to
//! the account of this one.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dcd_engine::{Add, Command, State};
use dcd_torrent::Torrent;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::time::{sleep, timeout};

use super::super::real::{a_while, dcbt, folder, needs};
use super::super::swarm::{Seeder, block};
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, within};
use super::{Bt, SOON, data, put, request};

/// The account of the user who has the finished files.
const THEIR: u32 = 500;

/// The dc-bt of 1.5.1, as root, and the end of its socket.
pub struct Old {
    child: Child,
    link: BufReader<UnixStream>,
    count: i64,
}

impl Old {
    pub async fn new(program: &Path, data: &Path) -> Old {
        let settings = json!({
            "listen_from": 27430, "listen_to": 27439, "dht": false, "lsd": false, "pex": false,
            "upnp": false, "connections_limit": 200,
        });
        fs::write(data.join("bt.settings"), settings.to_string()).unwrap();
        let socket = data.join("run/old.sock");
        let _ = fs::remove_file(&socket);
        let log = fs::File::create(data.join("logs/old.log")).unwrap();
        let child = tokio::process::Command::new(program)
            .arg("--socket")
            .arg(&socket)
            .arg("--state")
            .arg(data.join("bt"))
            .arg("--torrents")
            .arg(data.join("torrents"))
            .arg("--settings")
            .arg(data.join("bt.settings"))
            .stdin(Stdio::null())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        within(SOON, "its socket", async || socket.exists()).await;
        let link = BufReader::new(UnixStream::connect(&socket).await.unwrap());
        let count = 0;
        Old { child, link, count }
    }

    pub async fn ask(&mut self, command: &str, torrent: &str) -> Value {
        self.send(json!({"cmd": command, "infohash": torrent}))
            .await
    }

    async fn send(&mut self, mut request: Value) -> Value {
        self.count += 1;
        request["id"] = self.count.into();
        let line = format!("{request}\n");
        self.link.write_all(line.as_bytes()).await.unwrap();
        loop {
            let mut line = String::new();
            let read = timeout(SOON, self.link.read_line(&mut line)).await;
            assert!(read.unwrap().unwrap() > 0, "it is gone");
            let answer: Value = serde_json::from_str(&line).unwrap();
            if answer["id"] == self.count {
                assert_eq!(answer["ok"], true, "{request}: {answer}");
                return answer["result"].clone();
            }
        }
    }

    /// Adds a torrent as the daemon of 1.5.1 does, which makes its folder
    /// private before that.
    pub async fn add(&mut self, torrent: &(Vec<u8>, String), dir: &Path, more: Value) -> Value {
        lend(dir, 0);
        let mut request = json!({
            "cmd": "add", "torrent_b64": STANDARD.encode(&torrent.0), "save_path": dir,
            "untrusted_dir": true, "guard": false, "paused": true, "owner_uid": THEIR,
            "owner_gid": THEIR,
        });
        for (key, value) in more.as_object().unwrap() {
            request[key] = value.clone();
        }
        loop {
            let added = self.send(request.clone()).await;
            if added["adopting"] != true {
                return added;
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    pub fn pid(&self) -> i32 {
        self.child.id().unwrap().cast_signed()
    }

    /// Ended as 1.5.1 does it.
    pub async fn stop(mut self) {
        let pid = rustix::process::Pid::from_raw(self.pid()).unwrap();
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
        let ended = timeout(SOON, self.child.wait()).await;
        assert!(ended.unwrap().unwrap().success());
    }
}

/// A file for the tree of a torrent of version 2, no longer than one block.
fn leaf(name: &str, content: &[u8]) -> Vec<u8> {
    let size = content.len();
    let start = format!("{}:{name}d0:d6:lengthi{size}e11:pieces root32:", name.len());
    [start.as_bytes(), digest(&SHA256, content).as_ref(), b"ee"].concat()
}

/// What the core does with the folders of all torrents at a clean stop, and
/// what it does before the first add.
pub fn lend(folder: &Path, account: u32) {
    let mode = if account == 0 { 0o700 } else { 0o770 };
    chown(folder, Some(0), Some(account)).unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
}

/// Files of root go to the account of dc-bt, but not those of the user.
pub fn give(folder: &Path, account: u32) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            give(&path, account);
            lend(&path, account);
        } else if meta.nlink() == 1 && meta.uid() == 0 {
            chown(&path, Some(account), Some(account)).unwrap();
        }
    }
}

#[test]
fn back_to_1_5_1() {
    let program = dcbt!();
    let old = PathBuf::from(needs!("DC_BT_OLD"));
    run_for(Duration::from_secs(240), async {
        let (data, place) = (data(), Scratch::new());
        fs::set_permissions(&*place, fs::Permissions::from_mode(0o755)).unwrap();
        let stage = place.join("stage");
        drop(folder(&stage));
        lend(&stage, 0);
        let downloads = place.join("Download");
        fs::create_dir(&downloads).unwrap();
        let bt = Bt::new(&program, &data).await;
        let save = |torrent: &(Vec<u8>, String)| {
            fs::write(
                data.join(format!("torrents/{}.torrent", torrent.1)),
                &torrent.0,
            )
            .unwrap();
        };

        // One that was handed over, under another name, and seeds
        let content = random(PIECE * 5 + 11);
        let seeder = Seeder::new(content.clone()).await;
        let done = torrent_with("Done", &[("d/a", &content)], &seeder.url(), PIECE);
        save(&done);
        let work = stage.join(&done.1);
        let hash = bt.run(request(&done, &work)).await;
        bt.written(&hash).await;
        let theirs = downloads.join("Done (1)/d/a");
        fs::create_dir_all(theirs.parent().unwrap()).unwrap();
        fs::hard_link(work.join("Done/d/a"), &theirs).unwrap();
        chown(&theirs, Some(THEIR), Some(THEIR)).unwrap();
        fs::set_permissions(&theirs, fs::Permissions::from_mode(0o664)).unwrap();
        let seed = stage.join(format!("{hash}.seed"));
        fs::rename(&work, &seed).unwrap();
        let seed_folder = seed.to_str().unwrap().to_owned();
        bt.ask(&hash, Command::SetPath(seed_folder.clone())).await;
        assert!(block(&hash, 4).await == content[4 * PIECE..5 * PIECE]);

        // One that has a part of its data, and is paused
        let content = random(PIECE * 64);
        let giver = Seeder::new(content.clone()).await;
        let part = torrent_with(
            "Part",
            &[
                ("a", &content[..PIECE * 9 + 5]),
                ("b", &content[PIECE * 9 + 5..]),
            ],
            &giver.url(),
            PIECE,
        );
        save(&part);
        let work = stage.join(&part.1);
        let limited = Add {
            max_down: 100 << 10,
            ..request(&part, &work)
        };
        bt.run(limited).await;
        bt.until(&part.1, "a part of it", |s| s.completed > 10 * PIECE as i64)
            .await;
        bt.ask(&part.1, Command::Pause).await;
        // What it has asked for still comes, as slowly as before
        bt.until(&part.1, "nothing comes", |s| s.connections == 0)
            .await;
        a_while().await;
        let had = bt.status(&part.1).await;
        assert!(had.completed < had.total && !had.written);

        // One of version 2 of which two files are wanted, and it has seeded enough
        let files = [random(1), random(PIECE), random(5), random(7)];
        let mut tree = Vec::new();
        for (name, content) in ["a", "b", "c", "d"].iter().zip(&files) {
            tree.extend(leaf(name, content));
        }
        let chosen = [
            &b"d4:infod9:file treed"[..],
            &tree,
            b"e12:meta versioni2e4:name3:Two12:piece lengthi16384eee",
        ]
        .concat();
        let parsed = Torrent::parse(chosen.clone()).unwrap();
        let chosen = (chosen, parsed.info_hash().to_owned());
        save(&chosen);
        let work = stage.join(&chosen.1);
        let add = Add {
            select: Some(vec![1, 2]),
            priorities: [(1, 7), (2, 1)].into(),
            check: true,
            ..request(&chosen, &work)
        };
        put(&work.join("Two/b"), &files[1]);
        put(&work.join("Two/c"), &files[2]);
        bt.run(add.clone()).await;
        let status = bt.written(&chosen.1).await;
        assert_eq!(
            (status.total, &status.bitfield[..]),
            (PIECE as i64 + 5, "6")
        );
        bt.stop().await;

        let ours = |path: &Path| fs::metadata(path).unwrap().uid();
        assert_eq!(ours(&stage.join(&part.1).join("Part/b")), crate::USER);

        // It starts none by itself, and goes on with each that its daemon adds
        let before = fs::metadata(&theirs).unwrap();
        let mut bt = Old::new(&old, &data).await;
        let log = || fs::read_to_string(data.join("logs/old.log")).unwrap();
        let all = bt.send(json!({"cmd": "status_all"})).await;
        assert_eq!(all["torrents"], json!([]), "{}", log());
        let again = stage.join(&done.1);
        fs::create_dir(&again).unwrap();
        let from = json!({
            "adopt_from": downloads, "adopt_root": "Done (1)", "adopt_required": true,
        });
        let added = bt.add(&done, &again, from).await;
        assert_eq!(added["adopted"], 1, "{added} {}", log());
        bt.ask("resume", &done.1).await;
        let mut status = Value::Null;
        within(SOON, "it seeds", async || {
            status = bt.ask("status", &done.1).await;
            status["state"] == "seeding"
        })
        .await;
        assert_eq!(status["total_wanted_done"], PIECE * 5 + 11);
        assert_eq!(status["error"], "");
        assert!(block(&done.1, 1).await.len() == PIECE);

        // It finds nothing that this dc-bt has saved, and reads what is there
        // Of a torrent of version 2 it counts the padding as well
        let two = json!({"select": [2, 3]});
        for (torrent, more) in [(&part, json!({})), (&chosen, two)] {
            let added = bt.add(torrent, &stage.join(&torrent.1), more).await;
            assert_eq!(added["resumed"], false, "{added} {}", log());
        }
        bt.ask("resume", &chosen.1).await;
        within(SOON, "it has read them", async || {
            status = bt.ask("status", &chosen.1).await;
            status["total_wanted_done"] == PIECE + 5
        })
        .await;
        assert_eq!(status["error"], "");
        assert_eq!(status["total_wanted"], PIECE + 5, "{status}");
        let files = status["files"].as_array().unwrap().iter();
        let wanted = files.filter(|file| file["priority"] != 0 && file["pad"] != true);
        let wanted: Vec<_> = wanted.map(|file| &file["path"]).collect();
        assert_eq!(wanted, ["Two/b", "Two/c"], "{status}");

        // It goes on with files that belong to somebody else than itself
        giver.forget();
        bt.ask("resume", &part.1).await;
        let mut last = Value::Null;
        within(SOON * 3, "all of it", async || {
            last = bt.ask("status", &part.1).await;
            last["total_wanted_done"] == PIECE * 64 && last["state"] == "seeding"
        })
        .await;
        assert_eq!(last["error"], "");
        // Only what was missing
        let came = giver.given().len();
        assert_eq!(came, 64 - had.completed as usize / PIECE);
        bt.ask("save_state", &part.1).await;
        bt.stop().await;
        let whole = |name: &str| fs::read(stage.join(&part.1).join("Part").join(name)).unwrap();
        assert!([whole("a"), whole("b")].concat() == content);
        let after = fs::metadata(&theirs).unwrap();
        // The folder it seeded from before stays, so there are three names now
        assert_eq!(
            (before.ino(), before.nlink() + 1, before.uid()),
            (after.ino(), after.nlink(), after.uid())
        );
        assert_eq!(before.mtime(), after.mtime());

        // And forward again
        for folder in fs::read_dir(&stage).unwrap() {
            let folder = folder.unwrap().path();
            give(&folder, crate::USER);
            lend(&folder, crate::USER);
        }
        let asked = giver.given().len();
        let bt = Bt::new(&program, &data).await;
        let notes = fs::read_dir(data.join("bt")).unwrap();
        let notes = notes.filter(|name| {
            let name = name.as_ref().unwrap().file_name();
            name.to_str().unwrap().ends_with(".json")
        });
        assert_eq!(notes.count(), 0);
        for (torrent, dir) in [(&done, &again), (&part, &stage.join(&part.1))] {
            let added = bt.add(request(torrent, dir)).await.unwrap();
            assert_eq!(added.reference, torrent.1);
            let status = bt.written(&torrent.1).await;
            assert_eq!(
                (status.state, status.completed),
                (State::Paused, status.total)
            );
        }
        let again = Add {
            check: false,
            folder: request(&chosen, &work).folder,
            ..add
        };
        bt.add(again).await.unwrap();
        assert_eq!(bt.written(&chosen.1).await.bitfield, "6");
        assert_eq!(giver.given().len(), asked);
        bt.stop().await;
    });
}
