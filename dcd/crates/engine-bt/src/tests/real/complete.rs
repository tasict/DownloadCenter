//! When files are said to be complete.

use std::fs;
use std::os::unix::fs::{MetadataExt, chown};
use std::path::Path;

use serde_json::{Value, json};

use super::super::swarm::Seeder;
use super::super::world::{PIECE, Scratch, random, run, run_for, torrent_with};
use super::{Bare, SOON, a_while, append, dcbt, folder, is_written, needs};

type Files = Vec<(&'static str, Vec<u8>)>;

/// Files, a torrent of them, and somebody who has them.
async fn swarm(files: Files) -> (Files, (Vec<u8>, String), Seeder) {
    let all: Vec<u8> = files.iter().flat_map(|(_, data)| data.clone()).collect();
    let seeder = Seeder::new(all).await;
    let list: Vec<_> = files.iter().map(|(n, d)| (*n, &d[..])).collect();
    let torrent = torrent_with("t", &list, &seeder.url(), PIECE);
    (files, torrent, seeder)
}

/// Three files that share their pieces, and one without contents.
async fn shared() -> (Files, (Vec<u8>, String), Seeder) {
    swarm(vec![
        ("a", random(PIECE + 100)),
        ("b", random(PIECE * 2)),
        ("c", random(PIECE * 2)),
        ("empty", Vec::new()),
    ])
    .await
}

fn same(folder: &Path, files: &Files, which: &[usize]) {
    for (at, (name, content)) in files.iter().enumerate() {
        let read = fs::read(folder.join("t").join(name));
        if which.contains(&at) {
            assert!(read.unwrap() == *content, "{name}");
        } else {
            assert!(read.is_err(), "{name} is there");
        }
    }
}

#[test]
fn only_what_is_wanted() {
    let program = dcbt!();
    run(async {
        let data = Scratch::new();
        let (files, torrent, seeder) = shared().await;
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, json!({"files": "0400"})).await;
        bt.run(1).await;
        let done = bt.until(1, "it is complete", is_written).await;
        assert_eq!(done.entry["state"], "finished");
        // The pieces 1 to 3 have a part of it
        assert_eq!(
            (&done.have[..], done.complete.as_deref()),
            ("70", Some("4"))
        );
        assert_eq!(done.entry["wanted"], done.entry["done"]);
        assert_eq!(done.entry["wanted"], PIECE * 3);
        assert_eq!(seeder.given(), [1, 2, 3]);
        same(&data.join("stage"), &files, &[1]);

        // More of it: the first one is not touched again
        let path = data.join("stage/t/b");
        let before = fs::metadata(&path).unwrap();
        a_while().await;
        let files_wanted = json!({"id": 1, "files": "4404"});
        bt.say("set_files", files_wanted, &[]).await;
        // It hung up, and waits a minute before it calls again
        bt.ask("refresh_peers", json!({"id": 1}), &[]).await;
        let is = |heard: &super::Heard| is_written(heard) && heard.complete.as_deref() == Some("d");
        bt.until(1, "the next one is complete", is).await;
        same(&data.join("stage"), &files, &[0, 1, 3]);
        let after = fs::metadata(&path).unwrap();
        assert_eq!((before.mtime(), before.ino()), (after.mtime(), after.ino()));
        bt.quit().await;

        // Both are complete from the beginning
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, json!({"files": "4404"})).await;
        let done = bt.until(1, "it is complete", is_written).await;
        assert_eq!(done.complete.as_deref(), Some("d"));
        assert_eq!(done.entry["state"], "finished");
        bt.quit().await;
    });
}

/// Files that dcd gave to the user while they are seeded.
#[test]
fn a_file_of_the_user_is_left_alone() {
    let program = dcbt!();
    run(async {
        let data = Scratch::new();
        let (files, torrent, _seeder) = shared().await;
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, json!({"files": "4000"})).await;
        bt.run(1).await;
        bt.until(1, "it is complete", is_written).await;
        let path = data.join("stage/t/a");
        fs::hard_link(&path, data.join("a")).unwrap();
        chown(&path, Some(54321), Some(54321)).unwrap();
        append(&data.join("a"), b"more");

        // Left out, chosen again, and with the ones beside it
        for wanted in ["0400", "4400", "4440"] {
            bt.say("set_files", json!({"id": 1, "files": wanted}), &[])
                .await;
            bt.ask("refresh_peers", json!({"id": 1}), &[]).await;
            let done = bt.until(1, "it is complete", is_written).await;
            assert_eq!(done.entry["error"], Value::Null, "{wanted}");
            // What was complete stays so
            let complete = u8::from_str_radix(&done.complete.unwrap(), 16).unwrap();
            assert_eq!(complete & 8, 8, "{wanted}");
        }
        let now = fs::read(data.join("a")).unwrap();
        assert!(now == [&files[0].1[..], b"more"].concat());
        assert_eq!(fs::metadata(data.join("a")).unwrap().uid(), 54321);
        bt.quit().await;
    });
}

/// Data of the user is linked into the folder and checked: what is wrong is
/// never written to.
#[test]
fn data_that_is_there_is_checked() {
    let program = dcbt!();
    run(async {
        let data = Scratch::new();
        let (files, torrent, seeder) = shared().await;
        let stage = folder(&data.join("stage"));
        fs::create_dir(data.join("stage/t")).unwrap();
        let theirs = |name: &str, content: &[u8]| {
            fs::write(data.join(name), content).unwrap();
            chown(data.join(name), Some(54321), Some(54321)).unwrap();
            fs::hard_link(data.join(name), data.join("stage/t").join(name)).unwrap();
        };
        for (name, content) in &files[..3] {
            theirs(name, content);
        }
        let check = json!({"resume": "check", "files": "4440"});
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, check.clone()).await;
        let new = bt.until(1, "it was added", |_| true).await;
        assert_eq!((&new.entry["done"], &new.complete), (&json!(0), &None));
        bt.run(1).await;
        let done = bt.until(1, "it is checked", is_written).await;
        assert_eq!(done.complete.as_deref(), Some("e"));
        assert_eq!(done.entry["downloaded"], 0);
        assert!(seeder.given().is_empty());
        bt.remove(1, false).await;

        // One is changed: an error, and the file is as it was
        let mut other = files[1].1.clone();
        other[PIECE] ^= 1;
        fs::write(data.join("b"), &other).unwrap();
        bt.add(2, &torrent, &stage, check).await;
        bt.run(2).await;
        let is = |heard: &super::Heard| !heard.entry["error"].is_null();
        let failed = bt.until(2, "it cannot be written", is).await;
        assert_eq!(failed.complete, None);
        let error = &failed.entry["error"];
        assert_eq!(
            (&error["errno"], &error["access"]),
            (&json!(13), &json!("read"))
        );
        assert_eq!(
            (&error["file"], &error["text"]),
            (&json!(1), &json!("Permission denied"))
        );
        assert!(fs::read(data.join("b")).unwrap() == other);
        bt.quit().await;
    });
}

/// The disk is full, with pieces that are written at once and with those that
/// go through a mapping.
#[test]
fn a_full_disk() {
    let program = dcbt!();
    let _small_volumes = needs!("DC_TEST_NAS");
    run_for(SOON * 6, async {
        for sizes in [[600 << 10; 5], [3 << 20, 1, 1, 1, 1]] {
            let data = Scratch::new();
            let names = ["a", "b", "c", "d", "e"];
            let files = names.into_iter().zip(sizes.map(random)).collect();
            let (files, torrent, _seeder) = swarm(files).await;
            let small = Path::new("/share/T0S_DATA").join(&torrent.1);
            let stage = folder(&small);
            let mut bt = Bare::new(&program, &data, 27431).await;
            bt.add(1, &torrent, &stage, json!({})).await;
            bt.run(1).await;
            let is = |heard: &super::Heard| heard.entry["error"]["errno"] == 28;
            let failed = bt.until(1, "the disk is full", is).await;
            assert_eq!(failed.complete, None);
            a_while().await;
            // What it says it has is there
            let failed = bt.until(1, "the disk is full", is).await;
            let mut all = Vec::new();
            for (name, content) in &files {
                let mut read = fs::read(small.join("t").join(name)).unwrap_or_default();
                read.resize(content.len(), 0);
                all.extend(read);
            }
            let expected: Vec<u8> = files.iter().flat_map(|f| f.1.clone()).collect();
            let mut has = 0;
            for (at, digit) in failed.have.chars().enumerate() {
                for bit in 0..4 {
                    if digit.to_digit(16).unwrap() & (8 >> bit) != 0 {
                        let from = (at * 4 + bit) * PIECE;
                        let to = (from + PIECE).min(all.len());
                        assert!(all[from..to] == expected[from..to], "{at} {bit}");
                        has += 1;
                    }
                }
            }
            assert!(has > 20, "{has}");
            bt.kill().await;

            // On a disk with room it goes on
            let stage = folder(&data.join("stage"));
            // Not with `cp`: where the kernel copies, it wants room on the full
            // volume for the holes of what it reads
            let kept = |from: &Path, to: &Path| {
                let owner = fs::metadata(from).unwrap();
                chown(to, Some(owner.uid()), Some(owner.gid())).unwrap();
            };
            let (from, to) = (small.join("t"), data.join("stage/t"));
            fs::create_dir(&to).unwrap();
            kept(&from, &to);
            for (name, _) in &files {
                if let Ok(read) = fs::read(from.join(name)) {
                    fs::write(to.join(name), read).unwrap();
                    kept(&from.join(name), &to.join(name));
                }
            }
            fs::remove_dir_all(&small).unwrap();
            let mut bt = Bare::new(&program, &data, 27431).await;
            bt.add(1, &torrent, &stage, json!({"resume": "check"}))
                .await;
            bt.run(1).await;
            bt.until(1, "it is complete", is_written).await;
            for (name, content) in &files {
                assert!(fs::read(data.join("stage/t").join(name)).unwrap() == *content);
            }
            bt.quit().await;
        }
    });
}

/// Complete, and then the program is killed: what it said is so.
#[test]
fn killed_after_the_last_word() {
    let program = dcbt!();
    run_for(SOON * 4, async {
        let data = Scratch::new();
        let mut files = Vec::new();
        for name in ["a", "b", "c"] {
            files.push((name, random(1 << 20)));
        }
        let (files, torrent, seeder) = swarm(files).await;
        let stage = folder(&data.join("stage"));
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, json!({})).await;
        bt.run(1).await;
        bt.until(1, "it is complete", is_written).await;
        bt.kill().await;
        same(&data.join("stage"), &files, &[0, 1, 2]);
        let asked = seeder.given().len();
        let mut bt = Bare::new(&program, &data, 27431).await;
        bt.add(1, &torrent, &stage, json!({})).await;
        bt.run(1).await;
        // The state can be from before the end, never from after it
        bt.until(1, "it is complete", is_written).await;
        assert!(seeder.given().len() >= asked);
        same(&data.join("stage"), &files, &[0, 1, 2]);
        bt.quit().await;
    });
}
