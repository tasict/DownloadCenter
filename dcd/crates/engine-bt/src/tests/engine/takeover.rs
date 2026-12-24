//! What 1.5.1 left when it was stopped in the middle of its work
//! (`tests/fixtures/data/data-1.5.1.tar.gz`, unpacked at the root of a
//! container) goes on: no torrent is checked again, and no file changes but
//! those that are not finished. `$TAKEOVER` is the folder with the data of the
//! daemon.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dcd_engine::{Add, Command, Connection, State};
use dcd_store::{Store, TaskRow};
use serde_json::Value;

use super::super::real::{a_while, dcbt, needs};
use super::super::swarm::Seeder;
use super::super::world::{PIECE, run_for, sha1};
use super::back::{give, lend};
use super::{Bt, request};
use crate::USER;

/// The files with their number, names, size and time, and what is in them.
type Files = BTreeMap<PathBuf, ([u64; 3], [i64; 2], Vec<u8>)>;

fn files(folder: &Path, all: &mut Files) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() && !path.ends_with(".qpkg") {
            files(&path, all);
        } else if meta.is_file() {
            let content = sha1(&fs::read(&path).unwrap());
            let numbers = [meta.ino(), meta.nlink(), meta.size()];
            all.insert(path, (numbers, [meta.mtime(), meta.mtime_nsec()], content));
        }
    }
}

fn snapshot() -> Files {
    let mut all = BTreeMap::new();
    for volume in ["/share/CACHEDEV1_DATA", "/share/CACHEDEV2_DATA"] {
        files(Path::new(volume), &mut all);
    }
    all
}

/// The folder the data of a torrent is in.
fn folder_of(task: &TaskRow) -> PathBuf {
    let seed = PathBuf::from(format!("{}.seed", task.work_dir));
    if seed.exists() {
        seed
    } else {
        PathBuf::from(&task.work_dir)
    }
}

/// As the core adds a torrent it had before.
fn add_of(task: &TaskRow, data: &Path) -> Add {
    let options: Value = serde_json::from_str(&task.options).unwrap();
    let torrent = fs::read(data.join(format!("torrents/{}.torrent", task.hash)));
    let magnet = options["magnet"].as_str().unwrap_or_default().to_owned();
    let torrent = (torrent.unwrap_or_default(), task.hash.clone());
    Add {
        magnet,
        select: serde_json::from_value(options["select"].clone()).unwrap(),
        guard: task.owner != "admin",
        ..request(&torrent, &folder_of(task))
    }
}

/// The files of the user among those of a torrent that is not complete: a piece
/// can end in one of them that begins in a file that is missing. So the core
/// copies them.
fn copy_theirs(folder: &Path) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            copy_theirs(&path);
        } else if meta.nlink() > 1 {
            let copy = path.with_extension("copy");
            fs::copy(&path, &copy).unwrap();
            fs::rename(copy, path).unwrap();
        }
    }
}

/// The files of the fixture say what and where they are.
fn text(name: &str, size: usize) -> Vec<u8> {
    let mut text = vec![b'.'; size];
    for from in (0..size).step_by(4096) {
        let line = format!("{name} {from}\n");
        text[from..from + line.len()].copy_from_slice(line.as_bytes());
    }
    text
}

#[test]
fn state_of_1_5_1() {
    let program = dcbt!();
    let data = PathBuf::from(needs!("TAKEOVER"));
    // On a busy machine it takes minutes; every wait has its own, shorter end
    run_for(Duration::from_secs(400), async {
        let store = Store::open(&data.join("dc.db")).unwrap();
        let mut tasks = store.read(|db| db.tasks()).await.unwrap();
        tasks.retain(|task| task.kind == "bt" && !task.engine_ref.is_empty());
        assert!(tasks.len() > 15);
        for task in &tasks {
            let folder = folder_of(task);
            fs::create_dir_all(&folder).unwrap();
            if task.done_bytes < task.size {
                copy_theirs(&folder);
            }
            give(&folder, USER);
            lend(&folder, USER);
        }
        let before = snapshot();

        // Twice: with the state of 1.5.1, and with its own
        for round in 0..2 {
            let bt = Bt::new(&program, &data).await;
            for task in &tasks {
                let added = bt.add(add_of(task, &data)).await.unwrap();
                assert_eq!(added.reference, task.engine_ref);
            }
            for running in [false, true] {
                if running {
                    for task in tasks.iter().filter(|task| !task.user_paused) {
                        bt.ask(&task.engine_ref, Command::Resume).await;
                    }
                }
                a_while().await;
                let statuses = bt.session.statuses(true).await.unwrap();
                assert_eq!(statuses.len(), tasks.len());
                for task in &tasks {
                    let status = &statuses[&task.engine_ref];
                    let what = format!("round {round}, {running}, {}: {status:?}", task.name);
                    assert!(
                        !status.verifying && status.error_message.is_empty(),
                        "{what}"
                    );
                    let numbers = (status.completed, status.uploaded);
                    assert_eq!(numbers, (task.done_bytes, 0), "{what}");
                    assert_eq!(status.is_metadata, task.size == 0, "{what}");
                    if task.size > 0 {
                        assert_eq!(status.total, task.size, "{what}");
                        assert_eq!(status.written, task.done_bytes == task.size, "{what}");
                    }
                    let paused = !running || task.user_paused;
                    assert_eq!(status.state == State::Paused, paused, "{what}");
                }
            }
            bt.stop().await;
        }
        let after = snapshot();
        for (path, file) in &before {
            let now = after.get(path);
            assert!(now == Some(file), "{path:?} was {file:?} and is {now:?}");
        }
        assert_eq!(after.len(), before.len());
        println!(
            "{} torrents, {} files, the same twice",
            tasks.len(),
            after.len()
        );

        // Those that were half done get what is missing, and nothing they have
        let bt = Bt::new(&program, &data).await;
        for task in tasks
            .iter()
            .filter(|task| task.finished_at == 0 && task.size > 0)
        {
            if task.owner != "admin" {
                continue; // It is guarded, and a peer on this machine is out of reach
            }
            let torrent = &task.engine_ref;
            bt.add(add_of(task, &data)).await.unwrap();
            let had = bt
                .until(torrent, "it was looked at", |s| !s.verifying)
                .await;
            let files = bt.session.statuses(true).await.unwrap()[torrent]
                .files
                .clone();
            let files = files.unwrap();
            let all = files.iter().flat_map(|f| text(&f.path, f.size as usize));
            let content: Vec<u8> = all.collect();
            let seeder = Seeder::new(content.clone()).await;
            bt.ask(torrent, Command::SetTrackers(vec![seeder.url()]))
                .await;
            bt.ask(torrent, Command::Resume).await;
            let status = bt.written(torrent).await;
            assert_eq!(status.completed, task.size);
            let digits = had.bitfield.chars().map(|c| c.to_digit(16).unwrap());
            let bits: Vec<_> = digits.collect();
            let missing: Vec<_> = (0..content.len().div_ceil(PIECE))
                .filter(|piece| bits[piece / 4] & (8 >> (piece % 4)) == 0)
                .collect();
            let given = seeder.given();
            println!("{}: had {:?}, got {given:?}", task.name, had.bitfield);
            if files.iter().all(|file| file.selected) {
                assert_eq!(given, missing, "{}", task.name);
            }
            assert!(
                given.iter().all(|piece| missing.contains(piece)),
                "{}",
                task.name
            );
        }
        bt.stop().await;
    });
}
