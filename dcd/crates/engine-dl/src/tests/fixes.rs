//! What 1.x did wrong, each with a server or a disk that brings it about.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use dcd_engine::{Add, Command, Error, State, code};
use serde_json::json;

use super::fake::{Door, Fake, Frame, failed, small};
use super::pki::{Node, VALID};
use super::world::{
    Answer, DATE, File, FileServer, Rig, Scratch, Server, Setup, add, admin, check, eventually,
    noise, run,
};
use crate::engine::{Patience, Step, caps};
use crate::issuers::Issuers;
use crate::plan::Pieces;

/// A server that sends no parts, and breaks off each of the first answers.
async fn breaking(data: &Arc<Vec<u8>>, cuts: Vec<usize>, no_length: bool) -> Server {
    let (data, next) = (data.clone(), AtomicUsize::new(0));
    Server::start(move |_| Answer {
        status: 200,
        data: data.clone(),
        to: data.len(),
        cut: cuts.get(next.fetch_add(1, Ordering::SeqCst)).copied(),
        no_length,
        ..Answer::default()
    })
    .await
}

/// 1.x threw away every second answer and gave up at the fourth break.
#[test]
fn broken_streams_without_ranges() {
    run(async {
        let data = noise(6 << 20, 50);
        for no_length in [false, true] {
            let cuts: Vec<_> = (1..=12).map(|n| n * 400_000).collect();
            let server = breaking(&data, cuts, no_length).await;
            let rig = Rig::start(Setup {
                patience: Some(Patience {
                    tick: Duration::from_millis(20),
                    reconnect: Duration::from_millis(20),
                    ..Patience::default()
                }),
                ..Setup::default()
            })
            .await?;
            let dir = Scratch::new();
            rig.run(add("b", server.url("/f"), &dir)).await;
            rig.complete("b").await;
            check(dir.join("f"), &data);
            assert_eq!(server.seen().len(), 13);
            // It is no other file, so nothing is said about that
            assert_eq!(rig.logs(), Vec::<String>::new());
        }
        Some(())
    });
}

/// One that breaks at the same place each time gets no further, and ends.
#[test]
fn streams_that_never_get_further() {
    run(async {
        let data = noise(2 << 20, 51);
        let server = breaking(&data, vec![1 << 20; 50], false).await;
        let rig = Rig::start(Setup {
            patience: Some(Patience {
                reconnect: Duration::from_millis(10),
                ..super::world::patience()
            }),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        rig.run(add("s", server.url("/f"), &dir)).await;
        assert_eq!(rig.error("s").await.0, code::NETWORK);
        assert!(
            (6..=8).contains(&server.seen().len()),
            "{}",
            server.seen().len()
        );
        Some(())
    });
}

/// When the file changes between two attempts, no mixture of both comes out.
#[test]
fn a_file_that_changes_while_streams_break() {
    run(async {
        let (old, new) = (noise(6 << 20, 52), noise(5 << 20, 53));
        let (first, second) = (old.clone(), new.clone());
        let next = AtomicUsize::new(0);
        let server = Server::start(move |_| {
            let n = next.fetch_add(1, Ordering::SeqCst);
            let data = if n < 2 { &first } else { &second };
            Answer {
                status: 200,
                data: data.clone(),
                to: data.len(),
                cut: (n < 2).then_some(3 << 20),
                ..Answer::default()
            }
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("c", server.url("/f"), &dir)).await;
        assert_eq!(rig.complete("c").await.total, 5 << 20);
        check(dir.join("f"), &new);
        assert_eq!(rig.logs().len(), 1);
        Some(())
    });
}

/// A disk that does not answer for longer than anybody waits. 1.x said that the
/// task had stopped while its file was still held, and forgot to start it again.
/// dc-dl says that a transfer is over when it does not write any more.
#[test]
fn a_disk_that_stands_still() {
    run(async {
        let doors = [Door::shut(), Door::shut()];
        let ways = doors.clone();
        let fake = Fake::start(move |number, request| {
            let data = b"0123456789";
            let from = request["range"]["from"].as_u64().unwrap();
            let from = usize::try_from(from).unwrap();
            let mut frames = vec![Frame::Head(json!({"status": 206, "length": 10 - from,
                "headers": ["HTTP/1.1 206 Partial Content", "ETag: \"d\"",
                    format!("Content-Range: bytes {from}-9/10")]}))];
            if let Some(door) = ways.get(number) {
                frames.extend([
                    Frame::Data(data[from..4].to_vec()),
                    Frame::Door(door.clone()),
                ]);
            } else {
                frames.extend([
                    Frame::Data(data[from..].to_vec()),
                    Frame::End("done".into()),
                ]);
            }
            frames
        });
        let rig = Rig::start(Setup {
            patience: Some(Patience {
                stop: Duration::from_millis(200),
                ..super::world::patience()
            }),
            fake: Some(fake),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        let task = || add("d", "http://h.example/f", &dir);
        rig.run(task()).await;
        doors[0].is_reached().await;

        // It is still stopping, and says so
        rig.pause("d").await;
        assert_eq!(rig.status("d").state, State::Active);
        // To be started again waits for the end of that
        rig.resume("d").await;
        assert_eq!(rig.status("d").state, State::Waiting);
        // Nobody may touch the folder yet
        let refused = rig
            .engine
            .command("d", Command::Remove { comes_back: false })
            .await;
        assert!(matches!(refused, Err(Error::Other(_))), "{refused:?}");
        assert_eq!(rig.engine.status("d").err(), Some(Error::NotFound));
        // Only this task is concerned: the engine is not to count as gone
        let refused = rig.engine.add(task(), admin()).await;
        assert!(matches!(refused, Err(Error::Other(_))), "{refused:?}");
        doors[0].open();
        // To be repeated until it has let go of the file
        let begun = std::time::Instant::now();
        while let Err(e) = rig
            .engine
            .command("d", Command::Remove { comes_back: false })
            .await
        {
            assert!(matches!(e, Error::Other(_)), "{e:?}");
            assert!(begun.elapsed() < Duration::from_secs(40), "{e:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Added again it goes on, and a pause that took too long is caught up
        rig.run(task()).await;
        doors[1].is_reached().await;
        rig.pause("d").await;
        rig.resume("d").await;
        assert_eq!(rig.fake.as_ref()?.requests().len(), 2);
        doors[1].open();
        rig.complete("d").await;
        check(dir.join("f"), b"0123456789");
        Some(())
    });
}

/// dc-dl was killed while the disk did not answer: the file is held until the
/// process is gone, not until the connection is closed.
#[test]
fn a_process_that_does_not_end() {
    run(async {
        let door = Door::shut();
        let way = door.clone();
        let fake = Fake::start(move |_, _| {
            vec![
                Frame::Head(json!({"status": 200, "length": 10})),
                Frame::Data(b"0123".to_vec()),
                Frame::Raw(json!({"nonsense": {}})),
                Frame::Door(way.clone()),
            ]
        });
        let rig = Rig::start(Setup {
            patience: Some(Patience {
                stop: Duration::from_millis(200),
                ..super::world::patience()
            }),
            fake: Some(fake),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        rig.run(add("k", "http://h.example/f", &dir)).await;
        door.is_reached().await;
        rig.pause("k").await;
        assert_eq!(rig.status("k").state, State::Active);
        rig.fake.as_ref()?.over.send_replace(true);
        rig.wait("k", State::Paused).await;
        Some(())
    });
}

/// Somebody can make an authority whose key has the number of a real one. It
/// signed the certificate of his server, and must not be taken for the issuer of
/// others.
#[test]
fn an_issuer_with_a_borrowed_number() {
    run(async {
        let root = Node::authority("Root", None, "");
        let real = Node::authority("Inter", Some(&root), "");
        let evil = Node::authority("Evil", None, "");
        let (at_evil, at_real) = ("http://evil.example/ca", "http://ca.example/inter");
        let bait = Node::misleading(&evil, at_evil, &real);
        let victim = Node::server(&real, at_real, None, VALID);
        let (evil_der, real_der) = (evil.der.clone(), real.der.clone());
        let issuers = Issuers::with(Arc::new(move |url, _| {
            let der = if url == at_evil { &evil_der } else { &real_der };
            Box::pin(std::future::ready(Some(der.clone())))
        }));
        assert!(
            issuers
                .complete("evil.example", &bait.missing(at_evil), None)
                .await
        );
        assert!(
            issuers
                .complete("good.example", &victim.missing(at_real), None)
                .await
        );
        use base64::Engine;
        let expected = base64::engine::general_purpose::STANDARD.encode(&real.der);
        assert_eq!(issuers.for_host("good.example"), [expected]);
        // Both stay known
        assert_eq!(issuers.counts().0, 2);
        Some(())
    });
}

/// What is remembered about issuers does not grow, and a search that was given
/// up does not keep others waiting.
#[test]
fn searches_for_issuers_end() {
    run(async {
        let root = Node::authority("Root", None, "");
        let leaf = Node::server(&root, "", None, VALID);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let issuers = Issuers::with(Arc::new(move |_, _| {
            let first = count.fetch_add(1, Ordering::SeqCst) == 0;
            Box::pin(async move {
                if first {
                    std::future::pending::<()>().await;
                }
                None
            })
        }));
        let missing = leaf.missing("http://ca.example/0");
        let search = issuers.complete("h", &missing, None);
        let given_up = tokio::time::timeout(Duration::from_millis(50), search).await;
        assert!(given_up.is_err());
        assert_eq!(issuers.counts(), (0, 0, 0));
        for i in 0..1000 {
            let missing = leaf.missing(&format!("http://ca.example/{i}"));
            assert!(!issuers.complete("h", &missing, None).await);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1001);
        assert_eq!(issuers.counts(), (0, 0, 256));
        Some(())
    });
}

/// The reason dc-dl names counts, not the words of the library, which change
/// with its versions. The messages stay the same.
#[test]
fn reasons_for_certificates() {
    run(async {
        let cannot = "The certificate of dl.example cannot be verified";
        let trust = "the server does not send its complete certificate chain, or its certificate authority is not trusted";
        let own = "it is self-signed or issued by a certificate authority the NAS does not trust";
        for (reason, words, expected) in [
            ("incomplete", "neue Worte", format!("{cannot}: {trust}")),
            ("self_signed", "neue Worte", format!("{cannot}: {own}")),
            ("expired", "self-signed", "The certificate of dl.example has expired or is not valid yet; check the NAS's date and time".into()),
            ("other_host", "has expired", "The certificate of dl.example was issued for another host name".into()),
            ("other", "SSL certificate problem: revoked", format!("{cannot} (revoked)")),
        ] {
            let fake = Fake::start(move |_, _| {
                failed(json!({"certificate": {"why": reason, "text": words, "issuer": null}}))
            });
            let rig = Rig::start(Setup { fake: Some(fake), ..Setup::default() }).await?;
            let dir = Scratch::new();
            rig.run(add("c", "https://dl.example/f", &dir)).await;
            assert_eq!(rig.error("c").await, (code::UNKNOWN.into(), expected));
        }
        Some(())
    });
}

/// The text of the pieces is only made anew when a piece came.
#[test]
fn the_text_of_the_pieces_is_kept() {
    let mut pieces = Pieces::new(20 << 20);
    let text = pieces.text().as_ptr();
    assert_eq!(pieces.text().as_ptr(), text);
    pieces.set(0);
    assert_eq!(pieces.text(), "800000");
    let text = pieces.text().as_ptr();
    pieces.set(0);
    assert_eq!(pieces.text().as_ptr(), text);
}

/// Every request says everything there is to say, so that dc-dl has nothing to
/// assume.
#[test]
fn requests_leave_nothing_out() {
    run(async {
        let fake = Fake::start(|_, _| small("data"));
        let rig = Rig::start(Setup {
            fake: Some(fake),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        for scheme in ["http", "https", "ftp", "ftps", "sftp", "scp"] {
            rig.run(add(scheme, format!("{scheme}://h.example/{scheme}"), &dir))
                .await;
            rig.complete(scheme).await;
        }
        let requests = rig.fake.as_ref()?.requests();
        assert!(requests.len() >= 6);
        for request in requests {
            let mut fields: Vec<_> = request.as_object().unwrap().keys().collect();
            fields.sort();
            let all = "chain connect guard head headers host_keys id login proxy range rate \
                skip_cert_check task ua url";
            assert_eq!(fields, all.split_whitespace().collect::<Vec<_>>());
        }
        Some(())
    });
}

/// An end before all was there is the same as a broken connection, whatever
/// the server said about the length.
#[test]
fn answers_that_are_too_short() {
    run(async {
        let fake = Fake::start(|_, _| {
            vec![
                Frame::Head(json!({"status": 200, "length": 4})),
                Frame::Data(b"da".to_vec()),
                Frame::End("done".into()),
            ]
        });
        let rig = Rig::start(Setup {
            patience: Some(Patience {
                reconnect: Duration::from_millis(5),
                tick: Duration::from_millis(10),
                ..Patience::default()
            }),
            fake: Some(fake),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        rig.run(add("f", "http://h.example/f", &dir)).await;
        let expected = (code::NETWORK.into(), "connection closed early".into());
        assert_eq!(rig.error("f").await, expected);
        Some(())
    });
}

/// Another part than the one that was asked for never gets into the file.
#[test]
fn wrong_parts() {
    run(async {
        let data = noise(12 << 20, 55);
        for wrong in 0..4 {
            let source = data.clone();
            let bad = AtomicBool::new(true);
            let server = Server::start(move |asked| {
                let file = File {
                    data: source.clone(),
                    etag: "\"w\"".into(),
                    ranges: true,
                    ..File::default()
                };
                let mut answer = file.answer(asked);
                let is_part = asked.range().is_some_and(|r| r != (0, None));
                if !is_part || !bad.swap(false, Ordering::SeqCst) {
                    return answer;
                }
                let size = source.len();
                let (from, to) = (answer.from, answer.to);
                answer.headers.retain(|(name, _)| name != "Content-Range");
                match wrong {
                    // The beginning in place of the part
                    0 => {
                        answer.to -= answer.from;
                        answer.from = 0;
                        let range = format!("bytes 0-{}/{size}", answer.to - 1);
                        answer.with("Content-Range", range)
                    }
                    1 => answer.with(
                        "Content-Range",
                        format!("bytes {from}-{}/{}", to - 1, size + 1),
                    ),
                    2 => {
                        answer.status = 200;
                        answer
                    }
                    _ => Answer::new(416, ""),
                }
            })
            .await;
            let rig = Rig::start(Setup::default()).await?;
            let dir = Scratch::new();
            rig.run(add("w", server.url("/f"), &dir)).await;
            rig.complete("w").await;
            check(dir.join("f"), &data);
            assert_eq!(rig.logs().len(), 1, "{wrong}");
        }
        // The first answer can be a wrong part as well
        let source = data.clone();
        let server = Server::start(move |_| {
            Answer {
                status: 206,
                from: 5,
                to: source.len(),
                data: source.clone(),
                ..Answer::default()
            }
            .with(
                "Content-Range",
                format!("bytes 5-{}/{}", source.len() - 1, source.len()),
            )
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("w", server.url("/f"), &dir)).await;
        assert_eq!(
            rig.error("w").await,
            (code::NO_RESUME.into(), "the file size changed".into())
        );
        Some(())
    });
}

/// A new file of the same size is noticed by its date when there is no tag.
#[test]
fn the_date_is_a_condition_too() {
    run(async {
        let data = noise(12 << 20, 56);
        let server = FileServer::start(File {
            data,
            ranges: true,
            delay: Duration::from_millis(10),
            held: true,
            ..File::default()
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        let dir = Scratch::new();
        rig.run(add("d", server.url("/f"), &dir)).await;
        rig.reach("d", 1 << 20).await;
        rig.pause("d").await;
        server.forget();
        rig.resume("d").await;
        rig.wait("d", State::Active).await;
        eventually("a request", || !server.seen().is_empty()).await;
        assert!(server.seen().iter().all(|a| a.header("If-Range") == DATE));
        Some(())
    });
}

/// A full disk, or a broken one, is what the user reads.
#[test]
fn writes_that_fail() {
    run(async {
        for (number, code, words) in [
            (28, code::DISK_FULL, "no space left on device"),
            (5, code::FILE_IO, "input/output error"),
        ] {
            let fake = Fake::start(move |_, _| {
                vec![
                    Frame::Head(json!({"status": 200, "length": 10})),
                    Frame::Data(b"0123".to_vec()),
                    Frame::End(json!({"write": number})),
                ]
            });
            let rig = Rig::start(Setup {
                fake: Some(fake),
                ..Setup::default()
            })
            .await?;
            let dir = Scratch::new();
            rig.run(add("w", "http://h.example/f", &dir)).await;
            let expected = format!("write {}/f: {words}", dir.text());
            assert_eq!(rig.error("w").await, (code.into(), expected));
        }
        Some(())
    });
}

/// A panic ends the task it happened in, and nothing else.
#[test]
fn a_panic_ends_one_task() {
    run(async {
        let server = FileServer::start(File {
            data: noise(3 << 20, 58),
            ranges: true,
            ..File::default()
        })
        .await;
        let armed = Arc::new(AtomicBool::new(true));
        let fuse = armed.clone();
        let rig = Rig::start(Setup {
            watch: Some(Arc::new(move |step| {
                assert!(
                    !matches!(step, Step::Written(_)) || !fuse.load(Ordering::SeqCst),
                    "on purpose"
                );
                Ok(())
            })),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        rig.run(add("p", server.url("/p"), &dir)).await;
        let expected = "The download stopped because of an internal error";
        assert_eq!(
            rig.error("p").await,
            (code::UNKNOWN.into(), expected.into())
        );
        armed.store(false, Ordering::SeqCst);
        rig.run(add("q", server.url("/q"), &dir)).await;
        rig.complete("q").await;
        rig.engine
            .command("p", Command::Remove { comes_back: false })
            .await
            .unwrap();
        Some(())
    });
}

/// A task is one file; what the interface says about unknown ones.
#[test]
fn the_interface() {
    run(async {
        let server = FileServer::start(File {
            data: noise(100, 59),
            ..File::default()
        })
        .await;
        let rig = Rig::start(Setup::default()).await?;
        eventually("dc-dl", || rig.engine.about().is_some()).await;
        let about = rig.engine.about()?;
        let caps = caps(&about);
        assert!(
            caps.urls && caps.ftp && caps.sftp && caps.scp && caps.http_proxy && caps.socks5_urls
        );
        assert!(!caps.torrents);
        let dir = Scratch::new();
        for (task, words) in [
            (add("", server.url("/f"), &dir), "dl: task hash required"),
            (
                Add {
                    urls: Vec::new(),
                    ..add("i", "", &dir)
                },
                "dl: URL and folder required",
            ),
            (
                Add {
                    dir: String::new(),
                    ..add("i", "http://h/", &dir)
                },
                "dl: URL and folder required",
            ),
        ] {
            let refused = rig.engine.add(task, admin()).await;
            assert_eq!(refused.err(), Some(Error::Other(words.into())));
        }
        assert_eq!(
            rig.engine.command("i", Command::Pause).await,
            Err(Error::NotFound)
        );
        assert_eq!(
            rig.engine
                .command("i", Command::Remove { comes_back: false })
                .await,
            Ok(())
        );
        rig.add(add("i", server.url("/f"), &dir)).await;
        assert_eq!(rig.status("i").state, State::Paused);
        rig.run(add("i", "http://another.example/", &dir)).await;
        rig.complete("i").await;
        assert_eq!(rig.engine.statuses().len(), 1);
        rig.engine
            .command("i", Command::Remove { comes_back: false })
            .await
            .unwrap();
        assert!(rig.engine.statuses().is_empty());
        check(dir.join("f"), &fs::read(dir.join("f")).unwrap());
        rig.engine.stop().await;
        assert_eq!(rig.engine.about(), None);
        Some(())
    });
}
