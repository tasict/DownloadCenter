//! The tests of the 1.x engine, against the real dc-dl.

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use dcd_engine::{Add, State, code};

use super::world::{
    Answer, File, FileServer, Ftp, Rig, Scratch, Server, Setup, add, admin, check, eventually,
    noise, run, silent_server,
};
use crate::engine::Patience;
use crate::route::Terms;

/// aria2's record, version 1.
pub fn aria2_control(piece: u32, total: u64, bits: &[u8]) -> Vec<u8> {
    let length = u32::try_from(bits.len()).unwrap();
    let mut out = vec![0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
    out.extend(piece.to_be_bytes());
    out.extend(total.to_be_bytes());
    out.extend([0; 8]);
    out.extend(length.to_be_bytes());
    out.extend(bits);
    out.extend([0; 4]);
    out
}

fn file(data: &Arc<Vec<u8>>, etag: &str, delay: u64) -> File {
    File {
        data: data.clone(),
        etag: etag.to_owned(),
        ranges: true,
        delay: Duration::from_millis(delay),
        ..File::default()
    }
}

#[test]
fn several_connections() {
    run(async {
        let data = noise(20 << 20, 1);
        let server = FileServer::start(file(&data, "\"a\"", 1)).await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("h1", server.url("/files/big.bin"), &dir)).await;
        let status = rig.complete("h1").await;
        assert_eq!(status.name, "big.bin");
        assert_eq!((status.total, status.completed), (20 << 20, 20 << 20));
        assert_eq!(status.bitfield, "fffff0");
        check(dir.join("big.bin"), &data);
        assert!(server.most() >= 2, "{} connections", server.most());
        assert!(server.most() <= 4, "{} connections", server.most());
        assert_eq!(dir.names(), ["big.bin"]);
        // The date is that of the server
        let date = fs::metadata(dir.join("big.bin"))
            .unwrap()
            .modified()
            .unwrap();
        let date = date.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        assert_eq!(date.as_secs(), 1_136_214_245);
        Some(())
    });
}

#[test]
fn no_ranges() {
    run(async {
        let data = noise(10 << 20, 2);
        let server = FileServer::start(File {
            data: data.clone(),
            ..File::default()
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(Add {
            out: "renamed.iso".into(),
            ..add("h2", server.url("/a.iso"), &dir)
        })
        .await;
        rig.complete("h2").await;
        check(dir.join("renamed.iso"), &data);
        assert_eq!(server.most(), 1);
        Some(())
    });
}

#[test]
fn unknown_length() {
    run(async {
        let data = noise(3 << 20, 3);
        let server = FileServer::start(File {
            data: data.clone(),
            no_length: true,
            ..File::default()
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("h3", server.url("/stream"), &dir)).await;
        assert_eq!(rig.complete("h3").await.total, 3 << 20);
        check(dir.join("stream"), &data);
        Some(())
    });
}

#[test]
fn name_from_the_answer() {
    run(async {
        let server = Server::start(|_| {
            Answer::new(200, "hello").with(
                "Content-Disposition",
                "attachment; filename*=UTF-8''%E4%B8%AD%E6%96%87.txt; filename=\"x.txt\"",
            )
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("h4", server.url("/download?id=1"), &dir)).await;
        assert_eq!(rig.complete("h4").await.name, "中文.txt");
        check(dir.join("中文.txt"), b"hello");
        Some(())
    });
}

#[test]
fn pause_and_resume_across_engines() {
    run(async {
        let data = noise(12 << 20, 5);
        let server = FileServer::start(file(&data, "\"v1\"", 15)).await;
        server.change(|f| f.held = true);
        let dir = Scratch::new();
        let task = || add("h5", server.url("/r.bin"), &dir);
        let rig = Rig::start(Setup::default()).await?;
        rig.run(task()).await;
        rig.reach("h5", 3 << 20).await;
        rig.pause("h5").await;
        let before = rig.status("h5");
        assert_eq!(before.state, State::Paused);
        rig.engine.stop().await;
        assert_eq!(dir.names(), [".r.bin.dcdl", "r.bin"]);

        server.forget();
        server.change(|f| (f.delay, f.held) = (Duration::ZERO, false));
        // dcd has been restarted
        let rig = Rig::start(Setup::default()).await?;
        rig.add(task()).await;
        let status = rig.status("h5");
        assert!(status.completed > 0 && status.completed <= before.completed);
        assert_eq!(status.bitfield, before.bitfield);
        rig.resume("h5").await;
        rig.complete("h5").await;
        check(dir.join("r.bin"), &data);
        assert!(server.only_resumed(), "{:?}", server.seen());
        assert_eq!(rig.logs(), Vec::<String>::new());
        Some(())
    });
}

#[test]
fn changed_on_the_server() {
    run(async {
        // One of another size, and one that only its tag tells apart
        for size in [5 << 20, 6 << 20] {
            let server = FileServer::start(file(&noise(6 << 20, 6), "\"old\"", 15)).await;
            server.change(|f| f.held = true);
            let dir = Scratch::new();
            let rig = Rig::start(Setup::default()).await?;
            rig.run(add("h6", server.url("/c.bin"), &dir)).await;
            rig.reach("h6", 1 << 20).await;
            rig.engine.stop().await;
            let data = noise(size, 7);
            server.change(|f| *f = file(&data, "\"new\"", 0));
            let rig = Rig::start(Setup::default()).await?;
            rig.run(add("h6", server.url("/c.bin"), &dir)).await;
            rig.complete("h6").await;
            check(dir.join("c.bin"), &data);
            assert_eq!(
                rig.logs(),
                [
                    "The file on the server changed or cannot be resumed; downloading again from the start"
                ]
            );
        }
        Some(())
    });
}

#[test]
fn a_page_in_place_of_the_file() {
    run(async {
        let server = FileServer::start(File {
            page: true,
            ..File::default()
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        let strict = |add: Add| Add {
            no_pages: true,
            ..add
        };
        rig.run(strict(add("p1", server.url("/p.bin"), &dir))).await;
        let page = "the server sent a web page instead of the file";
        assert_eq!(
            rig.error("p1").await,
            (code::BAD_RESPONSE.into(), page.into())
        );
        assert!(dir.names().is_empty());
        // Where pages are allowed one is a file like any other
        rig.run(add("p2", server.url("/p2.html"), &dir)).await;
        rig.complete("p2").await;

        // While resuming: an error, and what is there stays
        let data = noise(6 << 20, 8);
        let server = FileServer::start(file(&data, "\"a\"", 15)).await;
        server.change(|f| f.held = true);
        let dir = Scratch::new();
        rig.run(strict(add("p3", server.url("/q.bin"), &dir))).await;
        rig.reach("p3", 1 << 20).await;
        rig.engine.stop().await;
        server.change(|f| f.page = true);
        let rig = Rig::start(Setup::default()).await?;
        rig.run(strict(add("p3", server.url("/q.bin"), &dir))).await;
        assert_eq!(rig.error("p3").await.0, code::BAD_RESPONSE);
        assert!(rig.logs().is_empty());
        let there = fs::read(dir.join("q.bin")).unwrap();
        assert!(there.len() > 64 << 10 && there[..64 << 10] == data[..64 << 10]);
        assert_eq!(dir.names(), [".q.bin.dcdl", "q.bin"]);
        Some(())
    });
}

#[test]
fn statuses_become_errors() {
    run(async {
        let rig = Rig::start(Setup::default()).await?;
        for (status, code) in [
            (404, code::NOT_FOUND),
            (401, code::LOGIN),
            (403, code::LOGIN),
            (418, code::BAD_RESPONSE),
        ] {
            let server = Server::start(move |_| Answer::new(status, "")).await;
            let (id, dir) = (format!("e{status}"), Scratch::new());
            rig.run(add(&id, server.url("/x"), &dir)).await;
            let expected = (code.to_owned(), format!("status={status}"));
            assert_eq!(rig.error(&id).await, expected);
            assert!(dir.names().is_empty());
        }
        Some(())
    });
}

#[test]
fn guarded_tasks_do_not_reach_the_nas() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "x")).await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(Add {
            guard: true,
            ..add("g", server.url("/x"), &dir)
        })
        .await;
        let expected = (code::UNKNOWN.into(), "address is not allowed".into());
        assert_eq!(rig.error("g").await, expected);
        // Who added the task counts too, whatever `guard` says
        for (id, caller) in [
            ("g1", dcd_net::Caller::Session { admin: false }),
            ("g2", dcd_net::Caller::Program { admin: true }),
        ] {
            let terms = Terms { caller, ..admin() };
            let task = add(id, server.url("/x"), &dir);
            rig.engine.add(task, terms).await.unwrap();
            rig.resume(id).await;
            assert_eq!(rig.error(id).await, expected);
        }
        assert!(server.seen().is_empty());
        Some(())
    });
}

#[test]
fn rate_limit() {
    run(async {
        let data = noise(600 << 10, 9);
        let server = FileServer::start(file(&data, "", 0)).await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        let begun = Instant::now();
        rig.run(Add {
            max_down: 300 << 10,
            ..add("rl", server.url("/s"), &dir)
        })
        .await;
        rig.complete("rl").await;
        let took = begun.elapsed();
        assert!(took >= Duration::from_millis(1500), "{took:?}");
        assert!(took <= Duration::from_millis(3500), "{took:?}");
        check(dir.join("s"), &data);
        Some(())
    });
}

#[test]
fn progress_of_aria2() {
    run(async {
        let data = noise(8 << 20, 10);
        let server = FileServer::start(file(&data, "", 0)).await;
        let dir = Scratch::new();
        // aria2 had the first four of eight pieces
        let mut part = data[..4 << 20].to_vec();
        part.resize(8 << 20, 0);
        fs::write(dir.join("old.bin"), part).unwrap();
        let control = aria2_control(1 << 20, 8 << 20, &[0xf0]);
        fs::write(dir.join("old.bin.aria2"), control).unwrap();
        let rig = Rig::start(Setup::default()).await?;
        rig.add(add("ad", server.url("/other-name"), &dir)).await;
        let status = rig.status("ad");
        assert_eq!(
            (status.name.as_str(), status.completed),
            ("old.bin", 4 << 20)
        );
        rig.resume("ad").await;
        rig.complete("ad").await;
        check(dir.join("old.bin"), &data);
        assert_eq!(dir.names(), ["old.bin"]);
        assert_eq!(rig.logs(), ["Continuing from the progress aria2 had saved"]);
        assert!(server.only_resumed(), "{:?}", server.seen());
        Some(())
    });
}

#[test]
fn imported_file() {
    run(async {
        let data = noise(5 << 20, 11);
        let server = FileServer::start(file(&data, "", 0)).await;
        let dir = Scratch::new();
        fs::write(dir.join("imp.bin"), &data[..5 << 19]).unwrap();
        let rig = Rig::start(Setup::default()).await?;
        let task = Add {
            out: "imp.bin".into(),
            ..add("ct", server.url("/imp.bin"), &dir)
        };
        let terms = Terms {
            imported: true,
            ..admin()
        };
        rig.engine.add(task, terms).await.unwrap();
        rig.resume("ct").await;
        rig.complete("ct").await;
        check(dir.join("imp.bin"), &data);
        let ranges = server.ranges();
        assert!(!ranges.is_empty());
        let there = ["bytes=0-", "bytes=1048576-"];
        assert!(
            ranges
                .iter()
                .all(|r| !there.iter().any(|t| r.starts_with(t))),
            "{ranges:?}"
        );
        assert_eq!(rig.logs(), Vec::<String>::new());
        Some(())
    });
}

#[test]
fn ftp() {
    run(async {
        let rig = Rig::start(Setup::default()).await?;
        eventually("dc-dl", || rig.engine.about().is_some()).await;
        let data = noise(3 << 20, 12);
        let password = "p\"a\\ss";
        let server = Ftp::start(data.clone(), "bob", password).await;
        let task = |id: &str, dir: &Scratch, password: &str| Add {
            user: "bob".into(),
            password: password.into(),
            ..add(id, format!("ftp://{}/file.bin", server.at), dir)
        };
        let dir = Scratch::new();
        rig.run(task("f1", &dir, password)).await;
        assert_eq!(rig.complete("f1").await.total, 3 << 20);
        check(dir.join("file.bin"), &data);
        // libcurl tells size and date where the data would be
        let date = fs::metadata(dir.join("file.bin"))
            .unwrap()
            .modified()
            .unwrap();
        let date = date.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        assert_eq!(date.as_secs(), 1_577_934_245);

        // The first two of three pieces are there
        let dir = Scratch::new();
        let mut part = data[..2 << 20].to_vec();
        part.resize(3 << 20, 0);
        fs::write(dir.join("file.bin"), part).unwrap();
        let control = aria2_control(1 << 20, 3 << 20, &[0xc0]);
        fs::write(dir.join("file.bin.aria2"), control).unwrap();
        rig.run(task("f2", &dir, password)).await;
        rig.complete("f2").await;
        check(dir.join("file.bin"), &data);
        assert_eq!(server.rests.lock().unwrap().last(), Some(&(2 << 20)));

        let dir = Scratch::new();
        rig.run(task("f3", &dir, "nope")).await;
        assert_eq!(rig.error("f3").await.0, code::LOGIN);
        Some(())
    });
}

#[test]
fn dcdl_crashes() {
    run(async {
        let data = noise(8 << 20, 13);
        let server = FileServer::start(file(&data, "\"c\"", 10)).await;
        server.change(|f| f.held = true);
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("sc", server.url("/k.bin"), &dir)).await;
        rig.reach("sc", 1 << 20).await;
        let pid = fs::read_to_string(rig.home.join("run/dc-dl.pid")).unwrap();
        let pid = rustix::process::Pid::from_raw(pid.parse().unwrap()).unwrap();
        server.change(|f| (f.delay, f.held) = (Duration::ZERO, false));
        rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
        // The task core starts it again
        rig.wait("sc", State::Paused).await;
        rig.resume("sc").await;
        rig.complete("sc").await;
        check(dir.join("k.bin"), &data);
        Some(())
    });
}

#[test]
fn no_answer() {
    run(async {
        let at = silent_server().await;
        let rig = Rig::start(Setup {
            patience: Some(Patience {
                answer: Duration::from_secs(1),
                ..super::world::patience()
            }),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        rig.run(add("na", format!("http://{at}/x"), &dir)).await;
        let expected = (code::TIMEOUT.into(), "no answer from the server".into());
        assert_eq!(rig.error("na").await, expected);
        Some(())
    });
}
