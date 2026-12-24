//! The link to dc-dl: what is said on it, and that nothing is believed that
//! cannot be. Here the test is dc-dl.

use std::fs::File;
use std::sync::Arc;
use std::time::Duration;

use dcd_engine::code;
use dcd_sidecar::{Life, Reader, Unfit, Writer, split};
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

use super::fake::about;
use super::ssh::host_key;
use super::world::run;
use crate::failure::{Failure, Remedy, Then};
use crate::session::{Session, Share, Transfer};
use crate::wire::{Ask, Connect, LARGEST, Outcome, read_hello};

const SOON: Duration = Duration::from_secs(10);

struct Other {
    reader: Reader,
    writer: Writer,
}

impl Other {
    async fn hears(&mut self) -> Value {
        let message = timeout(SOON, self.reader.next()).await.unwrap().unwrap();
        serde_json::from_slice(&message.unwrap()).unwrap()
    }

    async fn says(&mut self, message: &Value) {
        let text = message.to_string();
        let _ = self.writer.send(text.as_bytes(), &[]).await;
    }
}

struct Stage {
    session: Arc<Session>,
    other: Other,
    share: Share,
    life: Life,
    _over: watch::Sender<bool>,
}

impl Stage {
    async fn new() -> Stage {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (reader, writer) = split(theirs, LARGEST);
        let mut other = Other { reader, writer };
        let greet = Session::greet(ours, File::open("/dev/null").unwrap(), 1 << 20);
        let answer = async {
            let hello = other.hears().await;
            let expected =
                json!({"hello": {"protocol": 2, "buffers": 1 << 20, "prefer_chacha": false}});
            assert_eq!(hello, expected);
            other.says(&json!({"hello": about()})).await;
        };
        let (greeted, ()) = tokio::join!(greet, answer);
        let (_over, life) = Life::new();
        Stage {
            session: Arc::new(greeted.unwrap().0),
            other,
            share: Share::new("a", 7),
            life,
            _over,
        }
    }

    /// Asks for something, and has the request heard.
    async fn ask(&mut self, ask: Ask) -> tokio::task::JoinHandle<Result<Transfer, Failure>> {
        let session = self.session.clone();
        let (share, life) = (Share::new("b", 0), self.life.clone());
        let task = async move { session.transfer(&ask, &share, None, life, SOON).await };
        let task = tokio::spawn(task);
        assert!(self.other.hears().await["start"].is_object());
        task
    }

    /// The first transfer writes ten bytes, from the fifth on, and four are
    /// there; the second one has no answer; the third one is about a key.
    async fn busy() -> (Stage, Transfer, Vec<impl Sized>) {
        let mut stage = Stage::new().await;
        let one = stage.ask(Ask::new("http://h/1")).await;
        let two = stage.ask(Ask::new("http://h/2")).await;
        let mut keyed = Ask::new("sftp://h/3");
        keyed.host_keys = vec![host_key(3)];
        let three = stage.ask(keyed).await;
        stage.other.says(&head(1)).await;
        let one = one.await.unwrap().unwrap();
        let (held, holds) = mpsc::channel(1);
        one.write(File::open("/dev/null").unwrap().into(), 5, 15, held);
        let write = json!({"write": {"id": 1, "from": 5, "to": 15}});
        assert_eq!(stage.other.hears().await, write);
        stage.other.says(&json!({"progress": [[1, 6, 4]]})).await;
        (
            stage,
            one,
            vec![(Some(two), None), (Some(three), Some(holds))],
        )
    }

    /// Whether it still talks.
    async fn talks(&mut self) {
        let look = self.session.look();
        let answer = async {
            let number = loop {
                let heard = self.other.hears().await;
                if let Some(ping) = heard.get("ping") {
                    break ping["number"].clone();
                }
            };
            self.other.says(&json!({"pong": {"number": number}})).await;
        };
        timeout(SOON, async { tokio::join!(look, answer) })
            .await
            .unwrap();
    }
}

fn head(id: u64) -> Value {
    json!({"head": {"id": id, "status": 200, "headers": ["HTTP/1.1 200 OK"], "length": 10,
        "time": null}})
}

fn end(id: u64, received: u64, written: u64, result: impl Into<Value>) -> Value {
    json!({"end": {"id": id, "received": received, "written": written,
        "result": result.into()}})
}

fn shown(known: bool, key: &str) -> Value {
    let (kind, key) = key.split_once(' ').unwrap();
    json!({"host_key": {"known": known, "name": "h", "type": kind, "key": key}})
}

/// Whatever cannot follow what was said before ends the link, and with it
/// everything that was asked on it. The tasks are not to blame.
#[test]
fn what_cannot_be() {
    run(async {
        let curl = |code: Value| json!({"curl": {"code": code, "text": "", "connect_status": 0}});
        let certificate =
            |why: &str| json!({"certificate": {"why": why, "text": "", "issuer": null}});
        let mut long = head(2);
        long["head"]["headers"] = json!(["x".repeat(4097)]);
        let mut many = head(2);
        many["head"]["headers"] = json!(vec!["x"; 201]);
        let mut much = head(2);
        much["head"]["headers"] = json!(vec!["x".repeat(4000); 17]);
        let mut status = head(2);
        status["head"]["status"] = 1000.into();
        let mut huge = head(2);
        huge["head"]["length"] = (1_u64 << 53).into();
        let mut less = head(2);
        less["head"].as_object_mut().unwrap().remove("time");
        let mut more = head(2);
        more["head"]["url"] = "http://h/".into();
        let cases = [
            ("a number nobody gave", head(4)),
            ("a second head", head(1)),
            ("a line that is too long", long),
            ("too many lines", many),
            ("too much in all lines", much),
            ("an impossible status", status),
            ("an impossible length", huge),
            ("a field too few", less),
            ("a field too much", more),
            ("progress without a file", json!({"progress": [[2, 1, 1]]})),
            ("less received", json!({"progress": [[1, 5, 4]]})),
            ("less written", json!({"progress": [[1, 6, 3]]})),
            (
                "more written than received",
                json!({"progress": [[1, 6, 7]]}),
            ),
            ("more than there is", json!({"progress": [[1, 11, 7]]})),
            ("half a number", json!({"progress": [[1, 7.5, 7]]})),
            ("less than nothing", json!({"progress": [[1, -7, -7]]})),
            (
                "an answer to nothing",
                json!({"shortened": {"id": 1, "to": 12}}),
            ),
            ("another answer to nothing", json!({"pong": {"number": 1}})),
            ("an end that takes back", end(1, 6, 3, "done")),
            ("an end with too much", end(1, 11, 11, "done")),
            ("an end before the head", end(2, 0, 0, "done")),
            ("bytes without a file", end(2, 1, 1, curl(7.into()))),
            ("cancelled by itself", end(1, 6, 4, "cancelled")),
            ("an unknown end", end(1, 6, 4, "perhaps")),
            ("a good end with a member", end(1, 6, 4, json!({"done": 1}))),
            ("a file that it has not", end(2, 0, 0, json!({"write": 28}))),
            ("no error of a file", end(1, 6, 4, json!({"write": 0}))),
            ("a code that is none", end(1, 6, 4, curl(0.into()))),
            ("a code in words", end(1, 6, 4, curl("7".into()))),
            ("an unknown reason", end(1, 6, 4, certificate("bad luck"))),
            (
                "a key without a host",
                end(1, 6, 4, shown(false, &host_key(4))),
            ),
            (
                "a key that it was sent",
                end(3, 0, 0, shown(false, &host_key(3))),
            ),
            ("no key", end(3, 0, 0, shown(false, "ssh-ed25519 AAAA"))),
            (
                "a key that is a line",
                end(3, 0, 0, shown(false, &format!("{}\nx", host_key(4)))),
            ),
            (
                "a key with another type in it",
                end(
                    3,
                    0,
                    0,
                    shown(false, &host_key(4).replace("ed25519", "ed25518")),
                ),
            ),
            ("a second hello", json!({"hello": about()})),
            ("an unknown kind", json!({"redirect": {}})),
            ("two kinds", json!({"pong": {"number": 1}, "progress": []})),
            ("no kind", json!([])),
        ];
        for (what, message) in cases {
            let (mut stage, mut one, others) = Stage::busy().await;
            stage.talks().await;
            assert_eq!((one.progress().received, one.progress().written), (6, 4));
            stage.other.says(&message).await;
            let why = timeout(SOON, stage.session.broken()).await;
            println!(
                "{what}: {}",
                why.unwrap_or_else(|_| panic!("{what}: it goes on"))
            );
            assert_eq!(one.changed().await.unwrap_err().then, Then::Wait, "{what}");
            // What was written before is there
            assert_eq!(one.progress().written, 4, "{what}");
            assert_eq!(one.progress().result, None, "{what}");
            let none = stage
                .session
                .transfer(
                    &Ask::new("http://h/"),
                    &stage.share,
                    None,
                    stage.life.clone(),
                    SOON,
                )
                .await;
            assert_eq!(none.err().unwrap().then, Then::Wait);
            drop(others);
        }
        Some(())
    });
}

/// The same for bytes that are no message at all.
#[test]
fn what_is_no_message() {
    run(async {
        for bytes in [
            &b"{"[..],
            b"\xff",
            b"",
            b"null",
            b"{\"pong\":{\"number\":1}",
        ] {
            let (mut stage, _one, _others) = Stage::busy().await;
            stage.other.writer.send(bytes, &[]).await.unwrap();
            timeout(SOON, stage.session.broken()).await.unwrap();
        }
        // And for its end
        let (stage, _one, _others) = Stage::busy().await;
        let Stage { session, other, .. } = stage;
        drop(other);
        let why = timeout(SOON, session.broken()).await.unwrap();
        assert_eq!(why, "it closed the connection");
        Some(())
    });
}

/// What it may say, up to the last byte.
#[test]
fn what_can_be() {
    run(async {
        let (mut stage, mut one, _others) = Stage::busy().await;
        stage.other.says(&json!({"progress": []})).await;
        stage.other.says(&json!({"progress": [[1, 6, 4]]})).await;
        // Shorter than it can be any more: the old end
        one.shorten(12);
        let shorten = json!({"shorten": {"id": 1, "to": 12}});
        assert_eq!(stage.other.hears().await, shorten);
        // One question at a time
        one.shorten(11);
        stage.other.says(&json!({"progress": [[1, 9, 4]]})).await;
        stage
            .other
            .says(&json!({"shortened": {"id": 1, "to": 15}}))
            .await;
        stage.talks().await;
        assert_eq!(one.progress().shortened, Some(15));
        one.shorten(14);
        stage.other.hears().await;
        stage
            .other
            .says(&json!({"shortened": {"id": 1, "to": 14}}))
            .await;
        stage.other.says(&end(1, 9, 9, "done")).await;
        while one.progress().result.is_none() {
            one.changed().await.unwrap();
        }
        assert_eq!(
            (one.progress().written, one.progress().shortened),
            (9, Some(14))
        );
        // Nothing is said about one that has ended
        one.shorten(13);
        one.cancel();
        drop(one);
        stage.talks().await;
        Some(())
    });
}

#[test]
fn ends_that_say_why() {
    run(async {
        let mut stage = Stage::new().await;
        let mut id = 0;
        let mut ask = async |ask: Ask, result: Value| {
            id += 1;
            let transfer = stage.ask(ask).await;
            stage.other.says(&end(id, 0, 0, result)).await;
            transfer.await.unwrap().err().unwrap()
        };
        let http = || Ask::new("http://h/");
        let failure = ask(http(), "blocked".into()).await;
        assert_eq!(failure.message, "address is not allowed");
        // The words of 1.x for the fields that have another name now
        let mut pinned = http();
        pinned.connect = Connect::Addresses(vec!["203.0.113.1".into()]);
        let mut tunnel = http();
        tunnel.connect = Connect::Tunnel("203.0.113.1:80".into());
        for (request, field, words) in [
            (http(), "url", "bad url"),
            (pinned, "connect", "bad resolve"),
            (tunnel, "connect", "bad connect_to"),
            (http(), "login", "bad user"),
        ] {
            let failure = ask(request, json!({"field": field})).await;
            assert_eq!((failure.code, &*failure.message), (code::UNKNOWN, words));
        }
        let mut keyed = Ask::new("sftp://h/");
        keyed.host_keys = vec![host_key(3)];
        for known in [false, true] {
            let failure = ask(keyed.clone(), shown(known, &host_key(4))).await;
            assert_eq!(failure.code, code::HOST_KEY);
            assert_eq!(failure.message, "the server's host key changed");
            let has_key = matches!(failure.remedy.as_deref(), Some(Remedy::Key(_)));
            assert_eq!(has_key, !known);
        }
        Some(())
    });
}

/// An error counts more than the head that came before it, and an answer that
/// never comes ends the transfer.
#[test]
fn answers_of_servers() {
    run(async {
        let mut stage = Stage::new().await;
        // Only the head: the end says that it is all of it
        let mut only = Ask::new("ftp://h/");
        only.head = true;
        let transfer = stage.ask(only.clone()).await;
        stage.other.says(&head(1)).await;
        stage
            .other
            .says(&end(
                1,
                0,
                0,
                json!({"curl": {"code": 28, "text": "late", "connect_status": 0}}),
            ))
            .await;
        assert_eq!(transfer.await.unwrap().err().unwrap().code, code::TIMEOUT);
        let transfer = stage.ask(only).await;
        stage.other.says(&head(2)).await;
        stage.other.says(&end(2, 0, 0, "done")).await;
        let mut transfer = transfer.await.unwrap().unwrap();
        assert_eq!(transfer.head.length, Some(10));
        assert_eq!(transfer.progress().result, Some(Outcome::Done));

        let (share, life) = (Share::new("c", 0), stage.life.clone());
        let ask = Ask::new("http://h/");
        let short = Duration::from_millis(50);
        let late = stage.session.transfer(&ask, &share, None, life, short);
        let failure = late.await.err().unwrap();
        assert_eq!(failure.message, "no answer from the server");
        assert!(stage.other.hears().await["start"].is_object());
        assert_eq!(stage.other.hears().await, json!({"cancel": {"id": 3}}));
        stage.other.says(&end(3, 0, 0, "cancelled")).await;
        stage.talks().await;
        Some(())
    });
}

/// More than dc-dl takes wait until there is room, and what is too large never
/// gets there.
#[test]
fn limits_of_what_is_asked() {
    run(async {
        let mut stage = Stage::new().await;
        let mut all = Vec::new();
        for _ in 0..256 {
            all.push(stage.ask(Ask::new("http://h/")).await);
        }
        let session = stage.session.clone();
        let (share, life) = (Share::new("d", 0), stage.life.clone());
        let last = tokio::spawn(async move {
            let ask = Ask::new("http://h/last");
            session.transfer(&ask, &share, None, life, SOON).await
        });
        stage.talks().await;
        stage.other.says(&end(9, 0, 0, "blocked")).await;
        assert_eq!(stage.other.hears().await["start"]["url"], "http://h/last");
        drop((all, last));

        let mut stage = Stage::new().await;
        let share = Share::new("e", 0);
        let mut large = Ask::new("http://h/");
        large.headers = vec!["x".repeat(LARGEST)];
        let mut lines = Ask::new("http://h/");
        lines.headers = vec!["a\r\nb".into()];
        for (ask, words) in [(large, "bad request"), (lines, "bad headers")] {
            let life = stage.life.clone();
            let failure = stage.session.transfer(&ask, &share, None, life, SOON).await;
            assert_eq!(failure.err().unwrap().message, words);
        }
        stage.talks().await;
        Some(())
    });
}

/// The rate goes along with each transfer, and by itself when it changes while
/// there are some.
#[test]
fn rates_of_tasks() {
    run(async {
        let mut stage = Stage::new().await;
        stage.share.set_rate(8);
        stage.session.tell_rate(&stage.share);
        let (session, life) = (stage.session.clone(), stage.life.clone());
        let ask = Ask::new("http://h/");
        let transfer = async {
            let transfer = session.transfer(&ask, &stage.share, None, life, SOON);
            transfer.await.unwrap()
        };
        let answer = async {
            let start = stage.other.hears().await["start"].clone();
            stage.other.says(&head(1)).await;
            start
        };
        let (_transfer, start) = tokio::join!(transfer, answer);
        assert_eq!(start["rate"], 8);
        stage.share.set_rate(-1);
        stage.session.tell_rate(&stage.share);
        let rate = json!({"rate": {"task": start["task"], "rate": 0}});
        assert_eq!(stage.other.hears().await, rate);
        Some(())
    });
}

#[test]
fn first_answers() {
    let read = |change: &dyn Fn(&mut Value)| {
        let mut about = about();
        change(&mut about);
        read_hello(json!({"hello": about}).to_string().as_bytes())
    };
    assert_eq!(read(&|_| ()).unwrap().version, "2.0");
    // The protocol counts before anything else can look odd
    let other = read(&|about| {
        *about = json!({"protocol": 3, "version": "3.1", "news": []});
    });
    assert!(matches!(other, Err(Unfit::Version(version)) if version == "3.1"));
    let changes: [&dyn Fn(&mut Value); 5] = [
        &|about| about["protocol"] = "2".into(),
        &|about| about["more"] = 1.into(),
        &|about| drop(about.as_object_mut().unwrap().remove("ssl")),
        &|about| about["curl"] = "8".repeat(65).into(),
        &|about| about["protocols"] = json!(vec!["http"; 33]),
    ];
    for change in changes {
        assert!(matches!(read(change), Err(Unfit::Answer(_))));
    }
}
