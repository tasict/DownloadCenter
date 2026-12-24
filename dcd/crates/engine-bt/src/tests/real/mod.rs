//! What dc-bt does with each message, without the engine around it: the dc-bt
//! in `$DC_BT`, on loopback, as root.

mod adding;
mod complete;
mod emulated;
mod guard;
mod late;
mod links;
mod lists;
mod numbers;
mod odd;
mod sources;
mod state;
mod strangers;

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, chown};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use dcd_sidecar::{Program, Reader, Running, Writer, split};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::time::{Instant, sleep, timeout};

use super::world::Scratch;
use crate::program::USER;
use crate::wire::{Said, read, stays_below};

const MOST: usize = 1 << 20;
const SOON: Duration = Duration::from_secs(30);

/// What a test needs, from a variable of the environment, or its end.
macro_rules! needs {
    ($name:literal) => {
        match std::env::var_os($name) {
            Some(value) => value,
            None => {
                eprintln!("${} is missing: NOTHING WAS TESTED", $name);
                return;
            }
        }
    };
}
pub(crate) use needs;

/// The dc-bt to test.
macro_rules! dcbt {
    () => {
        std::path::PathBuf::from($crate::tests::real::needs!("DC_BT"))
    };
}
pub(crate) use dcbt;

/// A folder as the core makes them: of root, and the group of dc-bt. Tests
/// that play dc-bt themselves run as anybody.
pub fn folder(path: &Path) -> OwnedFd {
    fs::create_dir_all(path).unwrap();
    if dcd_sys::is_root() {
        chown(path, Some(0), Some(USER)).unwrap();
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o770)).unwrap();
    opened(path)
}

pub fn opened(path: &Path) -> OwnedFd {
    File::open(path).unwrap().into()
}

/// A file that is only known by its descriptor from now on.
pub fn given(content: &[u8]) -> OwnedFd {
    let base = Scratch::new();
    let path = base.join("given");
    fs::write(&path, content).unwrap();
    opened(&path)
}

/// Settings that stay away from the network.
pub fn settings(port: u16) -> Value {
    json!({
        // Another test may have the first one
        "listen_from": port, "listen_to": port.max(27439), "dht": false, "lsd": false, "pex": false,
        "upnp": false, "encrypt": false, "connections": 200, "down": 0, "up": 0, "peer_id": "",
        "user_agent": "test", "memory": "normal", "proxy": null, "dht_nodes": [],
    })
}

/// What is in an `add` of a new torrent.
pub fn to_add(id: i64) -> Value {
    json!({
        "id": id, "resume": "saved", "top": null, "files": "all", "trackers": [], "guard": false,
        "sequential": false, "down": 0, "up": 0, "peers": 0, "goal": {"ratio": 0, "minutes": 0},
        "path": "/nowhere",
    })
}

/// The same with some things different.
pub fn with(mut body: Value, more: Value) -> Value {
    for (key, value) in more.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

/// What was heard of a torrent.
#[derive(Clone, Debug, Default)]
pub struct Heard {
    /// The last entry of `changes`.
    pub entry: Value,
    /// `heard` of the message it came in.
    pub at: i64,
    pub have: String,
    pub complete: Option<String>,
}

pub struct Bare {
    reader: Reader,
    writer: Writer,
    pub child: Child,
    /// Said by dc-bt, and not looked at by the test yet. The changes are in
    /// `torrents`.
    kept: VecDeque<(String, Value)>,
    pub torrents: BTreeMap<i64, Heard>,
    number: i64,
    /// Messages to dc-bt.
    pub sent: i64,
    last: String,
    pub log: PathBuf,
}

impl Bare {
    /// Started as dcd does, with the settings applied.
    pub async fn new(program: &Path, data: &Path, port: u16) -> Bare {
        let mut bare = Bare::greeted(program, data).await;
        let answer = bare.ask("settings", settings(port), &[]).await;
        assert_eq!(answer["result"], "done");
        bare
    }

    pub async fn greeted(program: &Path, data: &Path) -> Bare {
        Bare::start(Bare::usual(program, data), data).await
    }

    /// What dcd starts it with.
    pub fn usual(program: &Path, data: &Path) -> Program {
        let user = dcd_sidecar::account(program, USER);
        let mut program = crate::program::program(program, data, user, false);
        program.log = data.join("dc-bt.log");
        program
    }

    pub async fn start(program: Program, data: &Path) -> Bare {
        let log = program.log.clone();
        let running = program.start().await;
        let Running {
            child,
            link,
            warnings,
            ..
        } = running.unwrap();
        // Not every container lets one have another root
        let is_known = |line: &String| line.contains("not kept from the files of this NAS");
        assert!(warnings.iter().all(is_known), "{warnings:?}");
        Bare::on(child, link, log).greet(data).await
    }

    /// Started by this command, as root and without a filter.
    pub async fn by(mut command: tokio::process::Command, data: &Path, settings: Value) -> Bare {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        let log = data.join("dc-bt.log");
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&log)
            .unwrap();
        let child = command
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stderr(file)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut link = UnixStream::from_std(ours).unwrap();
        link.write_all(&[0; 4]).await.unwrap();
        assert_eq!(link.read_u32().await.unwrap(), 0);
        let mut bare = Bare::on(child, link, log).greet(data).await;
        assert_eq!(bare.ask("settings", settings, &[]).await["result"], "done");
        bare
    }

    fn on(child: Child, link: UnixStream, log: PathBuf) -> Bare {
        let (reader, writer) = split(link, MOST);
        Bare {
            reader,
            writer,
            child,
            kept: VecDeque::new(),
            torrents: BTreeMap::new(),
            number: 0,
            sent: 0,
            last: String::new(),
            log,
        }
    }

    async fn greet(mut self, data: &Path) -> Bare {
        let state = folder(&data.join("bt2"));
        let authorities = given(b"");
        let hello = json!({"protocol": 2});
        let answer = self
            .ask("hello", hello, &[state.as_fd(), authorities.as_fd()])
            .await;
        assert_eq!(answer["protocol"], 2);
        self
    }

    /// Says something, and what its place among the messages is.
    pub async fn say(&mut self, kind: &str, body: Value, descriptors: &[BorrowedFd<'_>]) -> i64 {
        let message = json!({kind: body}).to_string();
        self.writer
            .send(message.as_bytes(), descriptors)
            .await
            .unwrap();
        self.sent += 1;
        self.last = message;
        self.sent
    }

    /// Says something, and waits for the answer.
    pub async fn ask(&mut self, kind: &str, body: Value, descriptors: &[BorrowedFd<'_>]) -> Value {
        self.say(kind, body, descriptors).await;
        self.next(match kind {
            "remove" => "removed",
            "forget" => "forgotten",
            "refresh_peers" => "refreshed",
            "ping" => "pong",
            "read_link" | "read_file" => "read",
            kind => kind.strip_prefix("list_").unwrap_or(kind),
        })
        .await
    }

    /// The next message, unless the link was closed.
    async fn hear(&mut self) -> Option<(String, Value)> {
        let message = self.reader.next().await.ok()??;
        if self.sent > 1 {
            // Whatever comes, dcd has to be able to go on after it
            let text = String::from_utf8_lossy(&message);
            let said = read(&message).unwrap_or_else(|why| panic!("{why}: {text}"));
            if let Said::Files(list) = said {
                let all = list.files.iter().all(|file| stays_below(&file.1));
                assert!(all, "{text}");
            }
        }
        let message: Value = serde_json::from_slice(&message).unwrap();
        let (kind, body) = message.as_object().unwrap().iter().next().unwrap();
        let id = body["id"].as_i64().unwrap_or_default();
        match &kind[..] {
            "pieces" => {
                self.torrents.entry(id).or_default().have =
                    body["have"].as_str().unwrap().to_owned();
            }
            "complete" => {
                self.torrents.entry(id).or_default().complete =
                    Some(body["files"].as_str().unwrap().to_owned());
            }
            "changes" => {
                self.number += 1;
                assert_eq!(body["number"], self.number);
                let at = body["heard"].as_i64().unwrap();
                assert!(at <= self.sent, "{at} heard, {} sent", self.sent);
                for entry in body["torrents"].as_array().unwrap() {
                    let heard = self.torrents.entry(entry["id"].as_i64().unwrap());
                    let heard = heard.or_default();
                    assert!(heard.at <= at);
                    heard.at = at;
                    heard.entry = entry.clone();
                }
            }
            _ => {}
        }
        Some((kind.clone(), body.clone()))
    }

    /// The next message of a kind.
    pub async fn next(&mut self, kind: &str) -> Value {
        if let Some(at) = self.kept.iter().position(|(k, _)| k == kind) {
            return self.kept.remove(at).unwrap().1;
        }
        let begun = Instant::now();
        loop {
            let heard = timeout(SOON, self.hear()).await;
            let Ok(Some((k, body))) = heard else {
                panic!("no {kind} after {}: {}", self.last, self.log());
            };
            if k == kind {
                return body;
            }
            if !matches!(&k[..], "pieces" | "complete" | "changes") {
                self.kept.push_back((k, body));
            }
            assert!(begun.elapsed() < SOON, "not in time: {kind}");
        }
    }

    /// Waits until dc-bt ends, and says how.
    pub async fn end(&mut self) -> std::process::ExitStatus {
        while let Ok(Some(_)) = timeout(SOON, self.hear()).await {}
        let ended = timeout(SOON, self.child.wait()).await;
        ended
            .unwrap_or_else(|_| panic!("it goes on after {}", self.last))
            .unwrap()
    }

    pub async fn quit(mut self) {
        self.say("quit", json!({}), &[]).await;
        assert_eq!(self.end().await.code(), Some(0));
    }

    /// Kills it, as when the power goes.
    pub async fn kill(mut self) {
        self.child.start_kill().unwrap();
        self.child.wait().await.unwrap();
    }

    /// Waits until something heard after the last message is true of a torrent.
    pub async fn until(&mut self, id: i64, what: &str, is: impl Fn(&Heard) -> bool) -> Heard {
        let (begun, sent) = (Instant::now(), self.sent);
        loop {
            if let Some(heard) = self.torrents.get(&id)
                && heard.at >= sent
                && is(heard)
            {
                return heard.clone();
            }
            if begun.elapsed() > SOON {
                let log = fs::read_to_string(&self.log).unwrap_or_default();
                panic!("not in time: {what}: {:?}\n{log}", self.torrents.get(&id));
            }
            let (kind, body) = match timeout(Duration::from_millis(500), self.hear()).await {
                Ok(message) => message.expect("dc-bt is gone"),
                Err(_) => continue,
            };
            if !matches!(&kind[..], "pieces" | "complete" | "changes") {
                self.kept.push_back((kind, body));
            }
        }
    }

    pub async fn run(&mut self, id: i64) {
        self.say("set_running", json!({"id": id, "on": true}), &[])
            .await;
    }

    pub async fn read(&mut self, id: i64, torrent: &(Vec<u8>, String)) -> Value {
        let file = given(&torrent.0);
        let body = json!({"id": id, "infohash": torrent.1});
        self.say("read_file", body, &[file.as_fd()]).await;
        self.answer("read", id).await
    }

    async fn answer(&mut self, kind: &str, id: i64) -> Value {
        let answer = self.next(kind).await;
        assert_eq!(answer["id"], id);
        answer["result"].clone()
    }

    /// Reads and adds a torrent, with those things different.
    pub async fn add(
        &mut self,
        id: i64,
        torrent: &(Vec<u8>, String),
        folder: &OwnedFd,
        more: Value,
    ) -> Value {
        let read = self.read(id, torrent).await;
        assert!(read["torrent"].is_object(), "{read}");
        let body = with(to_add(id), more);
        self.say("add", body, &[folder.as_fd()]).await;
        self.answer("added", id).await
    }

    pub async fn remove(&mut self, id: i64, keep_state: bool) {
        let body = json!({"id": id, "keep_state": keep_state});
        assert_eq!(self.ask("remove", body, &[]).await["id"], id);
    }

    pub fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}

/// Everything that is wanted is there, for good.
pub fn is_written(heard: &Heard) -> bool {
    heard.complete.is_some()
        && matches!(heard.entry["state"].as_str(), Some("finished" | "seeding"))
}

/// Gives everything in a folder to the account of dc-bt.
pub fn take(folder: &Path) {
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        chown(entry.path(), Some(USER), Some(USER)).unwrap();
        if entry.file_type().unwrap().is_dir() {
            take(&entry.path());
        }
    }
}

/// Something is written to a file by somebody else.
pub fn append(path: &Path, bytes: &[u8]) {
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(bytes).unwrap();
}

/// A test sleeps where it would have to wait for nothing to happen.
pub async fn a_while() {
    sleep(Duration::from_millis(1500)).await;
}
