//! The record of the progress: names that are too long, records that cannot be
//! written, and what a power cut leaves.

use std::fs;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dcd_engine::{Add, code};
use serde_json::Value;

use super::world::{
    File, FileServer, Rig, Scratch, Setup, add, admin, check, eventually, noise, run,
};
use crate::control::{Folder, Record, SHORT, data_name, is_control_file};
use crate::engine::{Patience, Step};
use crate::route::Terms;

async fn slow(data: &Arc<Vec<u8>>) -> FileServer {
    FileServer::start(File {
        data: data.clone(),
        etag: "\"e\"".into(),
        ranges: true,
        delay: Duration::from_millis(15),
        ..File::default()
    })
    .await
}

/// Names for which `.<name>.dcdl.tmp` is too long. 1.x wrote no record for them
/// and said nothing. After a restart it took the size of the file, which has
/// holes, for the progress, and called it complete.
#[test]
fn long_names_are_continued() {
    run(async {
        let data = noise(12 << 20, 40);
        for length in [245, 246, 250, 255] {
            let server = slow(&data).await;
            server.change(|f| f.held = true);
            let name = "檔".repeat(length / 3) + &"x".repeat(length % 3);
            assert_eq!(name.len(), length);
            let dir = Scratch::new();
            let task = || Add {
                out: name.clone(),
                ..add("long", server.url("/f"), &dir)
            };
            let rig = Rig::start(Setup::default()).await?;
            rig.run(task()).await;
            rig.reach("long", 4 << 20).await;
            rig.engine.stop().await;
            let there = if length > 245 { SHORT } else { &name };
            assert_eq!(dir.names(), [format!(".{there}.dcdl"), there.to_owned()]);

            server.forget();
            server.change(|f| (f.delay, f.held) = (Duration::ZERO, false));
            let rig = Rig::start(Setup::default()).await?;
            rig.add(task()).await;
            let status = rig.status("long");
            assert!(
                status.completed >= 2 << 20,
                "{length}: {}",
                status.completed
            );
            // The name is the real one, the path says where the data is
            assert_eq!(status.name, name);
            assert_eq!(status.files.unwrap()[0].path, there);
            rig.resume("long").await;
            rig.complete("long").await;
            check(dir.join(there), &data);
            assert_eq!(dir.names(), [there]);
            assert!(server.only_resumed(), "{:?}", server.seen());
        }
        Some(())
    });
}

#[test]
fn names_beyond_what_a_folder_takes() {
    run(async {
        let server = slow(&noise(100, 41)).await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(Add {
            out: "x".repeat(256),
            ..add("256", server.url("/f"), &dir)
        })
        .await;
        let expected = (code::CREATE_FILE.into(), "file name too long".into());
        assert_eq!(rig.error("256").await, expected);
        assert!(dir.names().is_empty());
        Some(())
    });
}

/// A file without a record is begun again, however large it is: several
/// connections leave holes. Only what the official package wrote has none.
#[test]
fn a_file_without_a_record() {
    run(async {
        let data = noise(5 << 20, 42);
        let server = slow(&data).await;
        let mut holes = data.to_vec();
        holes[1 << 20..2 << 20].fill(0);
        let rig = Rig::start(Setup::default()).await?;
        for (id, content, imported) in [("ours", &holes, false), ("theirs", &data, true)] {
            let dir = Scratch::new();
            fs::write(dir.join("f.bin"), &content[..4 << 20]).unwrap();
            let terms = Terms {
                imported,
                ..admin()
            };
            let task = Add {
                out: "f.bin".into(),
                ..add(id, server.url("/f"), &dir)
            };
            rig.engine.add(task, terms).await.unwrap();
            rig.resume(id).await;
            rig.complete(id).await;
            check(dir.join("f.bin"), &data);
        }
        // The size of a file that was larger than the one on the server says
        // nothing
        let dir = Scratch::new();
        fs::write(dir.join("f.bin"), vec![1; 6 << 20]).unwrap();
        let terms = Terms {
            imported: true,
            ..admin()
        };
        let task = Add {
            out: "f.bin".into(),
            ..add("larger", server.url("/f"), &dir)
        };
        rig.engine.add(task, terms).await.unwrap();
        rig.resume("larger").await;
        rig.complete("larger").await;
        check(dir.join("f.bin"), &data);
        Some(())
    });
}

/// A record that cannot be written is an error of the task: without one its
/// progress would be lost with the next restart, and nobody would know why.
#[test]
fn a_record_that_cannot_be_written() {
    run(async {
        let data = noise(6 << 20, 43);
        let server = slow(&data).await;
        // At the start
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        fs::create_dir(dir.join(".f.dcdl.tmp")).unwrap();
        rig.run(add("start", server.url("/f"), &dir)).await;
        assert_eq!(
            rig.error("start").await,
            (code::FILE_IO.into(), "is a directory".into())
        );

        // While it runs, and when it is paused: a full disk
        server.change(|f| f.held = true);
        for (every, pause) in [(300, false), (60_000, true)] {
            let records = Arc::new(Mutex::new(0));
            let rig = Rig::start(Setup {
                patience: Some(Patience {
                    record: Duration::from_millis(every),
                    ..super::world::patience()
                }),
                watch: Some(Arc::new(move |step| {
                    let mut records = records.lock().unwrap();
                    *records += u32::from(step == Step::Record);
                    if step == Step::Record && *records > 1 {
                        return Err(io::Error::from_raw_os_error(28));
                    }
                    Ok(())
                })),
                ..Setup::default()
            })
            .await?;
            let dir = Scratch::new();
            rig.run(add("full", server.url("/f"), &dir)).await;
            if pause {
                rig.reach("full", 2 << 20).await;
                rig.pause("full").await;
            }
            let expected = (code::DISK_FULL.into(), "no space left on device".into());
            assert_eq!(rig.error("full").await, expected);
        }
        Some(())
    });
}

/// Whether the pieces a record claims are in this data.
pub fn claims(record: &str, there: &[u8], data: &[u8]) -> usize {
    let record: Value = serde_json::from_str(record).unwrap();
    let piece = usize::try_from(record["piece"].as_u64().unwrap()).unwrap();
    let bits = record["bits"].as_str().unwrap().as_bytes().to_vec();
    let has = |i: usize| {
        let digit = char::from(bits[i / 4]).to_digit(16).unwrap();
        digit & (8 >> (i % 4)) != 0
    };
    let pieces = (0..data.len().div_ceil(piece)).filter(|i| has(*i));
    pieces
        .inspect(|i| {
            let part = i * piece..((i + 1) * piece).min(data.len());
            assert!(there.get(part.clone()) == Some(&data[part]), "piece {i}");
        })
        .count()
}

/// Whenever the power fails, the record on the disk does not know of more than
/// the data on the disk. Of the data only what had been written when it was
/// last written out is sure to be there.
#[test]
fn a_record_never_gets_ahead_of_the_data() {
    run(async {
        let data = noise(24 << 20, 44);
        let server = slow(&data).await;
        let dir = Scratch::new();
        let (file, control) = (dir.join("f"), dir.join(".f.dcdl"));
        // What a power cut would leave, at each moment
        let left = Arc::new(Mutex::new(Vec::<(Vec<u8>, String)>::new()));
        let disk = Arc::new(Mutex::new(Vec::new()));
        let log = left.clone();
        let rig = Rig::start(Setup {
            patience: Some(Patience {
                record: Duration::from_millis(100),
                ..super::world::patience()
            }),
            watch: Some(Arc::new(move |step| {
                match step {
                    Step::Sync => {
                        let mut disk = disk.lock().unwrap();
                        // The record from before this moment is there by now
                        if let Ok(record) = fs::read_to_string(&control) {
                            log.lock().unwrap().push((disk.clone(), record));
                        }
                        *disk = fs::read(&file).unwrap();
                    }
                    // Time for the connections to get further
                    Step::Record => std::thread::sleep(Duration::from_millis(60)),
                    Step::Written(_) => {}
                }
                Ok(())
            })),
            ..Setup::default()
        })
        .await?;
        // Slow enough for many records on any machine
        rig.run(Add {
            max_down: 8 << 20,
            ..add("cut", server.url("/f"), &dir)
        })
        .await;
        rig.complete("cut").await;
        check(dir.join("f"), &data);
        let left = left.lock().unwrap();
        let claimed: Vec<_> = left
            .iter()
            .map(|(there, record)| claims(record, there, &data))
            .collect();
        assert!(
            claimed.len() > 2 && claimed.iter().any(|n| *n > 4),
            "{claimed:?}"
        );
        Some(())
    });
}

/// Data that is shorter than what a record claims is not the data it was
/// written for.
#[test]
fn data_that_was_cut_off() {
    run(async {
        let data = noise(6 << 20, 45);
        let server = slow(&data).await;
        server.change(|f| f.held = true);
        let dir = Scratch::new();
        let rig = Rig::start(Setup::default()).await?;
        rig.run(add("cut", server.url("/f"), &dir)).await;
        rig.reach("cut", 3 << 20).await;
        rig.engine.stop().await;
        let file = fs::OpenOptions::new()
            .write(true)
            .open(dir.join("f"))
            .unwrap();
        file.set_len(1000).unwrap();
        server.change(|f| f.held = false);
        let rig = Rig::start(Setup::default()).await?;
        rig.run(add("cut", server.url("/f"), &dir)).await;
        rig.complete("cut").await;
        check(dir.join("f"), &data);
        Some(())
    });
}

/// A record that is left when the data is emptied would speak of the new data,
/// about which nothing is recorded when its server sends no parts.
#[test]
fn a_record_goes_with_its_data() {
    run(async {
        let server = slow(&noise(6 << 20, 46)).await;
        server.change(|f| f.held = true);
        let dir = Scratch::new();
        let rig = Rig::start(Setup::default()).await?;
        rig.run(add("g", server.url("/f"), &dir)).await;
        rig.reach("g", 2 << 20).await;
        rig.pause("g").await;
        assert_eq!(dir.names(), [".f.dcdl", "f"]);
        let data = noise(6 << 20, 47);
        server.change(|f| {
            f.data = data.clone();
            f.etag = "\"other\"".into();
            f.ranges = false;
        });
        rig.resume("g").await;
        eventually("a new start", || dir.names() == ["f"]).await;
        rig.reach("g", 1 << 20).await;
        rig.pause("g").await;
        assert_eq!(dir.names(), ["f"]);
        server.change(|f| f.held = false);
        rig.resume("g").await;
        rig.complete("g").await;
        check(dir.join("f"), &data);
        Some(())
    });
}

/// While the task runs a record is written from time to time, and nothing is
/// when there is nothing new.
#[test]
fn records_are_written_while_it_runs() {
    run(async {
        let data = noise(6 << 20, 46);
        let server = slow(&data).await;
        server.change(|f| {
            f.delay = Duration::from_millis(30);
            f.held = true;
        });
        let records = Arc::new(Mutex::new(Vec::new()));
        let log = records.clone();
        let rig = Rig::start(Setup {
            patience: Some(Patience {
                record: Duration::from_millis(200),
                ..super::world::patience()
            }),
            watch: Some(Arc::new(move |step| {
                if !matches!(step, Step::Written(_)) {
                    log.lock().unwrap().push(step);
                }
                Ok(())
            })),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        rig.run(add("r", server.url("/f"), &dir)).await;
        rig.reach("r", 3 << 20).await;
        rig.pause("r").await;
        let steps = records.lock().unwrap().clone();
        assert!(steps.len() >= 4, "{steps:?}");
        assert!(
            steps.chunks(2).all(|s| s == [Step::Sync, Step::Record]),
            "{steps:?}"
        );
        // Nothing has changed, so nothing is written
        rig.pause("r").await;
        assert_eq!(records.lock().unwrap().len(), steps.len());
        Some(())
    });
}

#[test]
fn records_look_like_those_of_1_x() {
    let record = Record {
        v: 1,
        reference: "0123".into(),
        url: "http://h/<a>&b".into(),
        name: "f\u{2028}.bin".into(),
        size: 5,
        piece: 1 << 20,
        bits: "80".into(),
        etag: String::new(),
        modified: "x".into(),
    };
    let dir = Scratch::new();
    let folder = Folder::open(&dir.text()).unwrap();
    folder.save(&record).unwrap();
    let text = fs::read_to_string(dir.join(".f\u{2028}.bin.dcdl")).unwrap();
    // As Go writes JSON
    assert_eq!(
        text,
        r#"{"v":1,"ref":"0123","url":"http://h/\u003ca\u003e\u0026b","name":"f\u2028.bin","size":5,"piece":1048576,"bits":"80","modified":"x"}"#
    );
    fs::write(dir.join("f\u{2028}.bin"), "12345").unwrap();
    let saved = folder.load("0123").unwrap();
    assert_eq!((saved.name, saved.modified), (record.name, record.modified));
    assert!(folder.load("0124").is_none());
}

#[test]
fn names() {
    assert_eq!(data_name("a"), "a");
    assert_eq!(data_name(&"x".repeat(245)), "x".repeat(245));
    assert_eq!(data_name(&"x".repeat(246)), SHORT);
    assert!(is_control_file(".a.dcdl") && is_control_file("a.aria2"));
    assert!(!is_control_file("a.dcdl") && !is_control_file(".a.dcdl.tmp"));
    assert!(!is_control_file(SHORT) && is_control_file(&format!(".{SHORT}.dcdl")));
}

/// The space of a record is limited, and what is behind it is not read.
#[test]
fn an_endless_record() {
    let dir = Scratch::new();
    fs::write(dir.join("f"), "x").unwrap();
    let file = fs::File::create(dir.join(".f.dcdl")).unwrap();
    file.write_all_at(b"{", 3 << 30).unwrap();
    let file = fs::File::create(dir.join("f.aria2")).unwrap();
    file.write_all_at(b"{", 3 << 30).unwrap();
    assert!(Folder::open(&dir.text()).unwrap().load("r").is_none());
}
