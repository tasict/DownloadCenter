//! The data of a torrent comes, and its files do not get it at once, or not at
//! all. `$DC_STRACE` is the strace that holds the writes back, or makes them
//! fail.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use tokio::process::Command;
use tokio::time::{Instant, timeout};

use super::super::swarm::Seeder;
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with};
use super::{Bare, Heard, dcbt, folder, is_written, needs, settings};

const FILES: usize = 4;
/// Small enough for libtorrent to write them with a system call, and not by way
/// of memory. The pieces have parts of two files.
const SIZE: usize = 30000;
const PIECES: usize = (FILES * SIZE).div_ceil(PIECE);

struct Late {
    content: Vec<u8>,
    data: Scratch,
}

impl Late {
    /// The pieces that are in the files.
    fn written(&self) -> Vec<bool> {
        let mut all = Vec::new();
        for i in 0..FILES {
            let file = fs::read(self.data.join(format!("stage/t/f{i}")));
            let mut file = file.unwrap_or_default();
            file.resize(SIZE, 0);
            all.extend(file);
        }
        let pieces = all.chunks(PIECE).zip(self.content.chunks(PIECE));
        pieces.map(|(is, wanted)| is == wanted).collect()
    }

    /// The pieces a state would have libtorrent go on with.
    fn saved(&self, torrent: &str) -> Vec<bool> {
        let state = fs::read(self.data.join(format!("bt2/{torrent}.resume")));
        let state = state.unwrap_or_default();
        let key = b"6:pieces";
        let Some(at) = state.windows(key.len()).rposition(|part| part == key) else {
            return vec![false; PIECES];
        };
        let length = format!("{PIECES}:");
        // Without any piece the last ones are the hashes, in the metadata
        match state[at + key.len()..].strip_prefix(length.as_bytes()) {
            Some(rest) => rest[..PIECES].iter().map(|piece| piece & 1 == 1).collect(),
            None => vec![false; PIECES],
        }
    }
}

fn of(bits: &str, count: usize) -> Vec<bool> {
    let digits: Vec<_> = bits.chars().map(|c| c.to_digit(16).unwrap()).collect();
    let is = |at: usize| digits.get(at / 4).is_some_and(|d| d & (8 >> (at % 4)) != 0);
    (0..count).map(is).collect()
}

/// Every one of the first is also one of the second.
fn within(some: &[bool], all: &[bool]) -> bool {
    some.iter().zip(all).all(|(some, all)| !some || *all)
}

/// A dc-bt whose writes to files of torrents go like this, or only those to this
/// one. It is killed itself, not strace: that is a process of its own.
fn traced(strace: &Path, program: &Path, how: &str, only: Option<PathBuf>) -> Command {
    let calls = "pwrite64,pwritev,pwritev2";
    let mut command = Command::new(strace);
    command
        .args(["-D", "-f", "-qq", "-o", "/dev/null", "-e"])
        .args([&format!("trace={calls}"), "-e"])
        .arg(format!("inject={calls}:{how}"));
    if let Some(file) = only {
        command.arg("-P").arg(file);
    }
    command.arg(program);
    command
}

/// Nothing is said to be there before it is, however long that takes or whether
/// it ever happens; and whatever has become of it, the next dc-bt goes on well.
#[test]
fn what_is_not_written() {
    let program = dcbt!();
    let strace = needs!("DC_STRACE");
    for (how, only) in [
        ("delay_enter=1500000", None),
        ("error=ENOSPC", None),
        ("error=ENOSPC", Some(0)),
        ("error=ENOSPC", Some(FILES - 1)),
        ("error=ENOSPC:delay_enter=700000", Some(FILES - 1)),
        ("error=EIO", Some(2)),
    ] {
        let fails = how.contains("error");
        eprintln!("{how}, {only:?}");
        run_for(Duration::from_secs(150), async {
            let one = Late {
                content: random(FILES * SIZE),
                data: Scratch::new(),
            };
            let seeder = Seeder::new(one.content.clone()).await;
            let names: Vec<_> = (0..FILES).map(|i| format!("f{i}")).collect();
            let names = names.iter().map(|name| &name[..]);
            let files: Vec<_> = names.zip(one.content.chunks(SIZE)).collect();
            let torrent = torrent_with("t", &files, &seeder.url(), PIECE);
            let stage = folder(&one.data.join("stage"));
            let only = only.map(|at| one.data.join(format!("stage/t/f{at}")));
            let command = traced(strace.as_ref(), &program, how, only);
            let mut bt = Bare::by(command, &one.data, settings(27431)).await;
            bt.add(1, &torrent, &stage, json!({})).await;
            bt.run(1).await;

            let (begun, mut ahead, mut most, mut last) =
                (Instant::now(), false, 0, Heard::default());
            let is_told = loop {
                // What was heard before the files are looked at, not after
                let _ = timeout(Duration::from_millis(20), bt.hear()).await;
                last = bt.torrents.get(&1).cloned().unwrap_or(last);
                let saved = one.saved(&torrent.1);
                let written = one.written();
                let have = of(&last.have, PIECES);
                assert!(within(&have, &written), "{have:?} said, {written:?} there");
                assert!(
                    within(&saved, &written),
                    "{saved:?} saved, {written:?} there"
                );
                let all = written.iter().all(|piece| *piece);
                assert!(last.complete.is_none() || all, "{last:?}, {written:?}");
                most = most.max(saved.iter().filter(|piece| **piece).count());
                ahead = ahead || (seeder.given().len() == PIECES && !all);
                if fails && !last.entry["error"].is_null() {
                    break true;
                }
                if is_written(&last) && saved.iter().all(|piece| *piece) {
                    break false;
                }
                assert!(
                    begun.elapsed() < Duration::from_secs(60),
                    "{last:?} {}",
                    bt.log()
                );
            };
            // An error can be told before all of it was asked for
            assert!(ahead || is_told, "every write was in time");
            eprintln!(
                "after {:?}, {most} pieces saved: {}",
                begun.elapsed(),
                last.entry
            );
            if is_told {
                let error = &last.entry["error"];
                let number = if how.contains("EIO") { 5 } else { 28 };
                assert_eq!(error["errno"], number, "{error}");
                assert_eq!(last.complete, None);
            } else {
                assert!(!fails, "{how}: no error");
            }
            bt.kill().await;
            let (saved, written) = (one.saved(&torrent.1), one.written());
            assert!(
                within(&saved, &written),
                "{saved:?} saved, {written:?} there"
            );

            // Room was made meanwhile
            for folder in ["stage", "bt2"] {
                super::take(&one.data.join(folder));
            }
            let mut bt = Bare::new(&program, &one.data, 27431).await;
            bt.add(1, &torrent, &stage, json!({})).await;
            bt.run(1).await;
            bt.until(1, "it is complete", is_written).await;
            assert!(one.written().iter().all(|piece| *piece));
            bt.quit().await;
            assert!(one.saved(&torrent.1).iter().all(|piece| *piece));
        });
    }
}

/// Killed while the last blocks wait to be written: what the next one has is
/// what is there.
#[test]
fn killed_with_writes_to_do() {
    let program = dcbt!();
    let strace = needs!("DC_STRACE");
    run_for(Duration::from_secs(150), async {
        let one = Late {
            content: random(FILES * SIZE),
            data: Scratch::new(),
        };
        let seeder = Seeder::new(one.content.clone()).await;
        let names: Vec<_> = (0..FILES).map(|i| format!("f{i}")).collect();
        let names = names.iter().map(|name| &name[..]);
        let files: Vec<_> = names.zip(one.content.chunks(SIZE)).collect();
        let torrent = torrent_with("t", &files, &seeder.url(), PIECE);
        let stage = folder(&one.data.join("stage"));
        for round in 0..6u64 {
            let _ = fs::remove_dir_all(one.data.join("stage/t"));
            let _ = fs::remove_file(one.data.join(format!("bt2/{}.resume", torrent.1)));
            let command = traced(strace.as_ref(), &program, "delay_enter=600000", None);
            let mut bt = Bare::by(command, &one.data, settings(27431)).await;
            bt.add(1, &torrent, &stage, json!({})).await;
            bt.run(1).await;
            let begun = Instant::now();
            while begun.elapsed() < Duration::from_millis(1200 + 700 * round) {
                let _ = timeout(Duration::from_millis(20), bt.hear()).await;
            }
            bt.kill().await;
            let (saved, written) = (one.saved(&torrent.1), one.written());
            eprintln!("{saved:?} saved, {written:?} there");
            assert!(within(&saved, &written));
            for folder in ["stage", "bt2"] {
                super::take(&one.data.join(folder));
            }
            let mut bt = Bare::new(&program, &one.data, 27431).await;
            bt.add(1, &torrent, &stage, json!({})).await;
            bt.run(1).await;
            bt.until(1, "it is complete", is_written).await;
            assert!(one.written().iter().all(|piece| *piece));
            bt.quit().await;
        }
    });
}
