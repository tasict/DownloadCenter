//! dc-dl itself, spoken to in its own language without the engine in between.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File as Disk};
use std::future::Future;
use std::net::UdpSocket;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use dcd_sidecar::{Family, Service, Writer, split};
use serde_json::{Value, json};
use tokio::process::Child;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, timeout};

use super::pki::{EXPIRED, Node, VALID};
use super::ssh::{Silent, Ssh, host_key};
use super::world::{
    Answer, File, FileServer, Ftp, Scratch, Server, Setup, check, eventually, http_proxy, noise,
    run, silent_server, socks_proxy,
};
use crate::answer::as_asked;
use crate::hosts::Host;

const LARGEST: usize = 1 << 20;
/// An end nobody knows.
const FAR: u64 = 1 << 44;

type Tell = mpsc::UnboundedSender<(String, Value)>;

/// A dc-dl that runs, and nothing that asks it for something.
pub struct Program {
    child: Mutex<Child>,
    pub home: Scratch,
    writer: tokio::sync::Mutex<Writer>,
    open: Arc<Mutex<HashMap<u64, Tell>>>,
    last: AtomicU64,
    /// Whether the link is closed.
    closed: watch::Receiver<bool>,
}

/// How a transfer ended, and what it left.
#[derive(Default)]
pub struct Reply {
    /// The kinds of the messages, several about progress once.
    pub kinds: Vec<String>,
    pub head: Value,
    pub data: Vec<u8>,
    pub progress: Vec<(u64, u64)>,
    pub end: Value,
}

impl Reply {
    fn result(&self) -> &Value {
        &self.end["result"]
    }

    /// The CURLcode, 0 for a good end, -1 for another one.
    fn code(&self) -> i64 {
        let result = self.result();
        let code = || result["curl"]["code"].as_i64().unwrap_or(-1);
        if result == "done" { 0 } else { code() }
    }

    fn error(&self) -> String {
        match self.result() {
            Value::String(word) if word == "done" => String::new(),
            result => match result["curl"]["text"].as_str() {
                Some(text) => text.to_owned(),
                None => result.to_string(),
            },
        }
    }

    fn text(&self) -> &str {
        str::from_utf8(&self.data).unwrap()
    }

    fn has(&self, data: &[u8]) {
        let first = self.data.iter().zip(data).position(|(a, b)| a != b);
        assert!(
            self.data == data,
            "{} bytes instead of {}, the first difference at {first:?}: {:?} {} {}",
            self.data.len(),
            data.len(),
            self.kinds,
            self.head,
            self.end
        );
    }
}

/// A transfer that was begun.
pub struct Open<'a> {
    program: &'a Program,
    id: u64,
    said: mpsc::UnboundedReceiver<(String, Value)>,
    file: PathBuf,
    reply: Reply,
}

/// The fields of a request that says nothing special.
fn usual() -> Value {
    json!({"rate": 0, "head": false, "range": null,
        "headers": ["Accept-Encoding: identity"], "ua": "test", "login": null,
        "proxy": null, "connect": "any", "guard": false, "chain": [], "skip_cert_check": false,
        "host_keys": []})
}

/// The bytes from there to before there.
fn span(from: u64, to: impl Into<Option<u64>>) -> Value {
    json!({"from": from, "to": to.into()})
}

fn to_addresses(list: &[&str]) -> Value {
    json!({"addresses": list})
}

/// One that must stay root, and says why.
async fn as_root(setup: Setup) -> Option<Program> {
    Program::begin(
        setup,
        "it runs as root without its rights: only its owner can run it",
    )
    .await
}

impl Program {
    pub async fn start(setup: Setup) -> Option<Program> {
        Program::begin(setup, "").await
    }

    async fn begin(mut setup: Setup, warnings: &str) -> Option<Program> {
        let (home, net, dcdl) = setup.lay_out()?;
        let program = dcdl.program().await.unwrap();
        let running = timeout(Duration::from_secs(20), program.start()).await;
        let running = running.unwrap().unwrap();
        assert_eq!(running.warnings.join(" "), warnings);
        let (mut reader, mut writer) = split(running.link, LARGEST);

        let list = home.join("authorities");
        fs::write(&list, net.roots().bundle().pem).unwrap();
        fs::set_permissions(&list, fs::Permissions::from_mode(0o644)).unwrap();
        let list = Disk::open(list).unwrap();
        let hello = json!({"hello": {"protocol": 2, "buffers": 32 << 20, "prefer_chacha": false}});
        let hello = hello.to_string();
        writer
            .send(hello.as_bytes(), &[list.as_fd()])
            .await
            .unwrap();
        let answer = reader.next().await.unwrap().expect("an answer");
        let answer: Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(answer["hello"]["protocol"], 2, "{answer}");

        let open = Arc::new(Mutex::new(HashMap::<u64, Tell>::new()));
        let (tell, closed) = watch::channel(false);
        let table = open.clone();
        tokio::spawn(async move {
            while let Ok(Some(message)) = reader.next().await {
                let message: Value = serde_json::from_slice(&message).unwrap();
                let (kind, value) = message.as_object().unwrap().iter().next().unwrap();
                let give = |id: &Value, value: Value| {
                    if let Some(one) = table.lock().unwrap().get(&id.as_u64().unwrap()) {
                        let _ = one.send((kind.clone(), value));
                    }
                };
                if kind == "progress" {
                    let list = value.as_array().unwrap();
                    list.iter().for_each(|one| give(&one[0], one.clone()));
                } else if kind == "pong" {
                    give(&0.into(), value["number"].clone());
                } else {
                    give(&value["id"], value.clone());
                }
            }
            table.lock().unwrap().clear();
            tell.send_replace(true);
        });
        Some(Program {
            child: Mutex::new(running.child),
            home,
            writer: tokio::sync::Mutex::new(writer),
            open,
            last: AtomicU64::new(0),
            closed,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.lock().unwrap().id().unwrap()
    }

    /// A field of `/proc/<pid>/status`, without its unit.
    pub fn status(&self, field: &str) -> usize {
        status(self.pid(), field).parse().unwrap()
    }

    pub async fn say(&self, message: &Value, file: Option<&OwnedFd>) {
        let file: Vec<_> = file.iter().map(|file| file.as_fd()).collect();
        let mut writer = self.writer.lock().await;
        // One that has ended does not hear it
        let _ = writer.send(message.to_string().as_bytes(), &file).await;
    }

    /// Begins a transfer with these fields besides the usual ones.
    pub async fn open(&self, request: Value) -> Open<'_> {
        let id = self.last.fetch_add(1, Ordering::SeqCst) + 1;
        let (tell, said) = mpsc::unbounded_channel();
        self.open.lock().unwrap().insert(id, tell);
        let mut start = usual();
        start["id"] = id.into();
        start["task"] = id.into();
        for (name, value) in request.as_object().unwrap() {
            start[name] = value.clone();
        }
        self.say(&json!({"start": start}), None).await;
        Open {
            program: self,
            id,
            said,
            file: self.home.join(format!("{id}.data")),
            reply: Reply::default(),
        }
    }

    pub async fn get(&self, request: Value) -> Reply {
        let mut open = self.open(request).await;
        if open.head().await {
            open.write(0, FAR).await;
        }
        open.finish().await
    }

    /// Returns when it answered.
    pub async fn ping(&self) {
        let (tell, mut said) = mpsc::unbounded_channel();
        self.open.lock().unwrap().insert(0, tell);
        self.say(&json!({"ping": {"number": 7}}), None).await;
        assert_eq!(said.recv().await, Some(("pong".to_owned(), 7.into())));
    }

    /// The longest time somebody else has to wait for an answer until `done`.
    async fn others_wait<T>(&self, done: impl Future<Output = T>) -> (T, Duration) {
        let mut done = std::pin::pin!(done);
        let mut longest = Duration::ZERO;
        let mut result = None;
        while result.is_none() {
            tokio::select! {
                r = &mut done => result = Some(r),
                () = sleep(Duration::from_millis(20)) => {}
            }
            let begun = Instant::now();
            self.ping().await;
            longest = longest.max(begun.elapsed());
        }
        (result.unwrap(), longest)
    }

    /// Whether it ended by itself, and what it said then.
    async fn is_over(&self) -> String {
        let mut closed = self.closed.clone();
        let over = timeout(Duration::from_secs(5), closed.wait_for(|closed| *closed)).await;
        assert!(over.is_ok(), "it goes on");
        let log = fs::read_to_string(self.home.join("logs/dc-dl.log")).unwrap();
        log.lines().last().unwrap_or_default().to_owned()
    }
}

/// A field of `/proc/<pid>/status`, the first word of it.
pub fn status(pid: u32, field: &str) -> String {
    let text = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let line = text.lines().find_map(|l| l.strip_prefix(field)).unwrap();
    let word = line.trim_start_matches(':').split_whitespace().next();
    word.unwrap().to_owned()
}

/// A file to write to, as dcd opens it.
fn writable(path: &Path) -> OwnedFd {
    let mut options = Disk::options();
    options.write(true).create(true).truncate(false).mode(0o600);
    options.open(path).unwrap().into()
}

impl Open<'_> {
    async fn next(&mut self) -> bool {
        let Some((kind, value)) = self.said.recv().await else {
            return false;
        };
        match kind.as_str() {
            "head" => self.reply.head = value,
            "end" => self.reply.end = value,
            "progress" => {
                let number = |i: usize| value[i].as_u64().unwrap();
                self.reply.progress.push((number(1), number(2)));
            }
            _ => {}
        }
        if self.reply.kinds.last() != Some(&kind) || kind != "progress" {
            self.reply.kinds.push(kind);
        }
        self.reply.end.is_null()
    }

    /// Waits for the head. Whether it can be written now.
    async fn head(&mut self) -> bool {
        while self.reply.head.is_null() && self.next().await {}
        self.reply.end.is_null() && !self.reply.head.is_null()
    }

    async fn write(&self, from: u64, to: u64) {
        self.write_to(&writable(&self.file), from, to).await;
    }

    async fn write_to(&self, file: &OwnedFd, from: u64, to: u64) {
        let message = json!({"write": {"id": self.id, "from": from, "to": to}});
        self.program.say(&message, Some(file)).await;
    }

    async fn cancel(&self) {
        let message = json!({"cancel": {"id": self.id}});
        self.program.say(&message, None).await;
    }

    /// Waits for the end.
    async fn finish(mut self) -> Reply {
        while self.reply.end.is_null() && self.next().await {}
        assert!(!self.reply.end.is_null(), "dc-dl ended");
        if let Ok(data) = fs::read(&self.file) {
            fs::remove_file(&self.file).unwrap();
            self.reply.data = data;
        }
        self.reply
    }
}

/// The only resolver of the container the tests run in: names under `.test`
/// stand for 127.0.0.1, those under `.slow.test` get no answer. `None` elsewhere.
pub struct Resolver(Mutex<BTreeMap<String, usize>>);

impl Resolver {
    pub fn get() -> Option<&'static Resolver> {
        static ONE: OnceLock<Resolver> = OnceLock::new();
        if std::env::var_os("DC_TEST_NAS").is_none() {
            println!("skipped: needs a container of its own");
            return None;
        }
        let mut socket = None;
        let one = ONE.get_or_init(|| {
            socket = Some(UdpSocket::bind("127.0.0.1:53").unwrap());
            fs::write("/etc/resolv.conf", "nameserver 127.0.0.1\n").unwrap();
            Resolver(Mutex::default())
        });
        if let Some(socket) = socket {
            std::thread::spawn(move || one.serve(&socket));
        }
        Some(one)
    }

    /// How often a name was asked for.
    pub fn asked(&self, name: &str) -> usize {
        self.0.lock().unwrap().get(name).copied().unwrap_or(0)
    }

    fn serve(&self, socket: &UdpSocket) {
        let mut buffer = [0; 512];
        while let Ok((length, from)) = socket.recv_from(&mut buffer) {
            let query = &buffer[..length];
            let (mut labels, mut at) = (Vec::new(), 12);
            while query[at] != 0 {
                let end = at + 1 + usize::from(query[at]);
                labels.push(String::from_utf8_lossy(&query[at + 1..end]).to_lowercase());
                at = end;
            }
            let name = labels.join(".");
            *self.0.lock().unwrap().entry(name.clone()).or_default() += 1;
            if name.ends_with(".slow.test") {
                continue;
            }
            let known = name.ends_with(".test");
            let address = known && query[at + 2] == 1;
            let flags = [0x81, if known { 0x80 } else { 0x83 }];
            let counts = [0, 1, 0, u8::from(address), 0, 0, 0, 0];
            let mut answer = [&query[..2], &flags, &counts, &query[12..at + 5]].concat();
            if address {
                answer.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 127, 0, 0, 1]);
            }
            let _ = socket.send_to(&answer, from);
        }
    }
}

// What a request says

/// dcd checks where a redirect leads, so it gets every one.
#[test]
fn redirects_are_left_to_dcd() {
    run(async {
        let server = Server::start(|asked| match &*asked.path {
            "/a" => Answer::redirect("/b"),
            _ => Answer::new(200, "there"),
        })
        .await;
        let program = Program::start(Setup::default()).await?;
        let reply = program.get(json!({"url": server.url("/a")})).await;
        assert_eq!((&reply.head["status"], reply.code()), (&302.into(), 0));
        let headers = reply.head["headers"].to_string();
        assert!(headers.contains("Location: /b"), "{headers}");
        assert_eq!(server.seen().len(), 1);
        Some(())
    });
}

/// A field that cannot be read may be the one that keeps a transfer away from
/// the NAS. Only that transfer ends.
#[test]
fn fields_of_another_type() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "ok")).await;
        let program = Program::start(Setup::default()).await?;
        let url = server.url("/a");
        let good = [
            ("text", json!("x")),
            ("flag", json!(true)),
            ("number", json!(1)),
            ("list", json!([])),
            ("object", json!({})),
            ("null", json!(null)),
        ];
        let odd = |name: &str| match name {
            "headers" | "chain" | "host_keys" => vec![json!([1]), json!(["x", null])],
            "range" => vec![
                json!({"from": 0}),
                json!({"from": "0", "to": null}),
                json!({"from": 5, "to": 5}),
                json!({"from": 0, "to": null, "more": 1}),
                json!({"from": 0, "to": FAR + 1}),
            ],
            "login" => vec![json!({"user": "u"}), json!({"user": 1, "password": "p"})],
            "task" | "rate" => vec![json!(-1), json!(0.5), json!(1_u64 << 53)],
            "connect" => vec![json!("all"), json!({"addresses": "127.0.0.1"})],
            "ua" => vec![json!(""), json!("a\r\nb")],
            "proxy" => vec![
                json!(""),
                json!("https://127.0.0.1:1"),
                json!("127.0.0.1:1"),
            ],
            _ => Vec::new(),
        };
        for (name, takes) in [
            ("url", ""),
            ("task", "number"),
            ("rate", "number"),
            ("head", "flag"),
            ("range", "null"),
            ("headers", "list"),
            ("ua", "text"),
            ("login", "null"),
            ("proxy", "null"),
            ("connect", ""),
            ("guard", "flag"),
            ("chain", "list"),
            ("skip_cert_check", "flag"),
            ("host_keys", "list"),
        ] {
            let others = good.iter().filter(|(kind, _)| *kind != takes);
            let others = others.map(|(_, value)| value.clone()).chain(odd(name));
            for value in others {
                let mut request = json!({"url": url});
                request[name] = value;
                let reply = program.get(request.clone()).await;
                assert_eq!(reply.result(), &json!({"field": name}), "{request}");
                assert_eq!(reply.kinds, ["end"], "{request}");
            }
        }
        // One that is not there, and one that nobody knows
        let mut start = usual();
        start["url"] = url.clone().into();
        for name in start.as_object().unwrap().keys() {
            let mut open = program.open(json!({"url": 1})).await;
            open.head().await;
            let id = program.last.fetch_add(1, Ordering::SeqCst) + 1;
            let mut start = start.clone();
            start["id"] = id.into();
            start["task"] = 1.into();
            start.as_object_mut().unwrap().remove(name);
            let (tell, said) = mpsc::unbounded_channel();
            program.open.lock().unwrap().insert(id, tell);
            program.say(&json!({"start": start}), None).await;
            open.said = said;
            open.reply = Reply::default();
            assert_eq!(open.finish().await.result(), &json!({"field": name}));
        }
        let reply = program.get(json!({"url": url, "later": 1})).await;
        assert_eq!(reply.result(), &json!({"field": "later"}));
        assert_eq!(server.connections(), 0);
        assert_eq!(program.get(json!({"url": url})).await.text(), "ok");
        Some(())
    });
}

/// What would break out of its place in a request, and certificates that are
/// none.
#[test]
fn fields_that_cannot_be_meant() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "ok")).await;
        let program = Program::start(Setup::default()).await?;
        let url = server.url("/a");
        for (name, value) in [
            ("headers", json!(["X: 1\r\nX-Injected: 1"])),
            ("headers", json!(["X: 1\nX-Injected: 1"])),
            ("headers", json!(["X: \0"])),
            ("headers", json!(vec!["X: 1"; 1001])),
            ("url", json!("http://h/\0")),
            ("url", json!("")),
            ("url", json!("http://[::1/")),
            ("login", json!({"user": "u\0", "password": ""})),
            ("chain", json!(["@@@@"])),
            ("chain", json!([""])),
            ("chain", json!(["AAAA"])),
            ("chain", json!(vec![""; 9])),
            ("host_keys", json!(["ssh-ed25519"])),
            ("host_keys", json!(["ssh-ed25519 @@@@"])),
        ] {
            let mut request = json!({"url": url});
            request[name] = value;
            let reply = program.get(request.clone()).await;
            assert_eq!(reply.result(), &json!({"field": name}), "{request}");
        }
        assert_eq!(server.connections(), 0);
        for scheme in ["file", "gopher", "smb", "dict", "telnet"] {
            let url = format!("{scheme}://127.0.0.1/etc/passwd");
            let reply = program.get(json!({"url": url})).await;
            assert_eq!(reply.result(), &json!({"field": "url"}), "{scheme}");
        }
        Some(())
    });
}

#[test]
fn addresses_that_cannot_be_read() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "ok")).await;
        let program = Program::start(Setup::default()).await?;
        let url = server.url("/a");
        let http = json!("http://127.0.0.1:1");
        let socks = json!("socks5://127.0.0.1:1");
        let none = json!(null);
        let tunnel = |to: &str| json!({"tunnel": to});
        for (connect, proxy) in [
            (json!({"addresses": []}), &none),
            (to_addresses(&["localhost"]), &none),
            (to_addresses(&[""]), &none),
            (to_addresses(&["127.1"]), &none),
            (to_addresses(&["[::1]"]), &none),
            (to_addresses(&["127.0.0.1", "127.0.0.1,127.0.0.2"]), &none),
            (to_addresses(&["fe80::1%lo"]), &none),
            (to_addresses(&["127.0.0.1"; 257]), &none),
            (
                json!({"addresses": ["127.0.0.1"], "tunnel": "127.0.0.1:80"}),
                &none,
            ),
            // An HTTP proxy could not be told
            (to_addresses(&["127.0.0.1"]), &http),
            (tunnel("127.0.0.1:80"), &none),
            (tunnel("127.0.0.1:80"), &socks),
            (tunnel(""), &http),
            (tunnel("127.0.0.1"), &http),
            (tunnel("127.0.0.1:"), &http),
            (tunnel("127.0.0.1:0"), &http),
            (tunnel("127.0.0.1:65536"), &http),
            (tunnel("127.0.0.1:+80"), &http),
            (tunnel("localhost:80"), &http),
            (tunnel("::1:80"), &http),
            (tunnel("[127.0.0.1]:80"), &http),
            (tunnel("[::1]"), &http),
        ] {
            let request = json!({"url": url, "connect": connect, "proxy": proxy});
            let reply = program.get(request.clone()).await;
            assert_eq!(reply.result(), &json!({"field": "connect"}), "{request}");
        }
        assert_eq!(server.connections(), 0);
        Some(())
    });
}

// Where a transfer goes

/// A name nobody can resolve, and everything but the address stays its own.
#[test]
fn an_address_in_place_of_a_name() {
    run(async {
        let site = Server::start(|a| Answer::new(200, format!("for {}", a.header("Host")))).await;
        let program = Program::start(Setup::default()).await?;
        let port = site.at.port();
        let url = format!("http://name.invalid:{port}/f");
        let expected = format!("for name.invalid:{port}");
        // The first one that answers is taken
        for addresses in [&["127.0.0.1"][..], &["127.0.0.3", "127.0.0.1"]] {
            let reply = program
                .get(json!({"url": url, "connect": to_addresses(addresses)}))
                .await;
            assert_eq!((&*reply.error(), reply.text()), ("", &*expected));
        }
        // The words are those for a transfer without addresses
        let nobody = json!({"url": url, "connect": to_addresses(&["127.0.0.3"])});
        let pinned = program.get(nobody).await;
        let nobody = json!({"url": format!("http://127.0.0.3:{port}/f")});
        let plain = program.get(nobody).await;
        assert_eq!((pinned.code(), plain.code()), (7, 7));
        let words = |reply: &Reply| {
            let error = reply.error().replace("127.0.0.3", "name.invalid");
            error.replace(|c: char| c.is_ascii_digit(), "")
        };
        assert_eq!(words(&pinned), words(&plain));
        // The guard still looks
        let own = json!({"url": url, "connect": to_addresses(&["127.0.0.1"]), "guard": true});
        assert_eq!(program.get(own).await.result(), "blocked");
        Some(())
    });
}

/// No name is looked up for a transfer with addresses, whatever the way.
#[test]
fn a_name_that_was_checked_is_not_looked_up() {
    run(async {
        let resolver = Resolver::get()?;
        let site = Server::start(|a| Answer::new(200, format!("for {}", a.header("Host")))).await;
        let ftp = Ftp::start(Arc::new(b"by ftp".to_vec()), "u", "p").await;
        let program = Program::start(Setup::default()).await?;
        let (port, ftp_port) = (site.at.port(), ftp.at.port());
        let (socks, to_socks) = socks_proxy(site.at).await;
        let (http, to_http) = http_proxy(Some(site.at)).await;
        let pin = to_addresses(&["127.0.0.1"]);
        let cases = [
            ("direct", json!({"connect": pin})),
            (
                "socks",
                json!({"connect": pin, "proxy": format!("socks5://{socks}")}),
            ),
            (
                "socksh",
                json!({"connect": pin, "proxy": format!("socks5h://{socks}")}),
            ),
            (
                "http",
                json!({"connect": {"tunnel": "127.0.0.1:80"}, "proxy": format!("http://{http}")}),
            ),
        ];
        for (way, mut request) in cases {
            let name = format!("{way}.a.test");
            request["url"] = format!("http://{name}:{port}/f").into();
            let reply = program.get(request).await;
            let expected = format!("for {name}:{port}");
            assert_eq!((&*reply.error(), reply.text()), ("", &*expected));
            assert_eq!(resolver.asked(&name), 0, "{way}");
        }
        assert_eq!(
            *to_socks.lock().unwrap(),
            vec![format!("127.0.0.1:{port}"); 2]
        );
        assert_eq!(
            *to_http.lock().unwrap(),
            ["CONNECT 127.0.0.1:80 127.0.0.1:80"]
        );
        for name in ["ftp.a.test", "FTP.b.test", "ftp.c.test."] {
            let url = format!("ftp://u:p@{name}:{ftp_port}/file.bin");
            let reply = program.get(json!({"url": url, "connect": pin})).await;
            assert_eq!((&*reply.error(), reply.text()), ("", "by ftp"), "{name}");
            let name = name.trim_end_matches('.').to_lowercase();
            assert_eq!(resolver.asked(&name), 0, "{name}");
        }
        // And without them it is
        let url = format!("http://plain.a.test:{port}/f");
        assert_eq!(program.get(json!({"url": url})).await.code(), 0);
        assert!(resolver.asked("plain.a.test") > 0);
        Some(())
    });
}

/// FTP makes a second connection, which goes to the same address: through a
/// SOCKS proxy as well.
#[test]
fn both_connections_of_ftp() {
    run(async {
        let data = noise(300_000, 7);
        let ftp = Ftp::start(data.clone(), "u", "p").await;
        let program = Program::start(Setup::default()).await?;
        let url = format!("ftp://u:p@name.invalid:{}/file.bin", ftp.at.port());
        let pins = to_addresses(&["127.0.0.3", "127.0.0.1"]);
        let direct = json!({"url": url, "connect": pins});
        for _ in 0..2 {
            let reply = program.get(direct.clone()).await;
            assert_eq!(reply.error(), "");
            assert!(reply.data == *data);
        }
        for kind in ["socks5", "socks5h"] {
            let (proxy, seen) = socks_proxy(ftp.at).await;
            let proxy = format!("{kind}://{proxy}");
            let pins = to_addresses(&["203.0.113.7"]);
            let request = json!({"url": url, "connect": pins, "proxy": proxy});
            // The proxy leads both to the port of the first one
            let _ = timeout(Duration::from_secs(2), program.get(request)).await;
            let seen = seen.lock().unwrap().clone();
            assert_eq!(seen.len(), 2, "{seen:?}");
            assert_eq!(seen[0], format!("203.0.113.7:{}", ftp.at.port()));
            assert!(seen[1].starts_with("203.0.113.7:"), "{seen:?}");
        }
        Some(())
    });
}

/// A connection that was made without addresses, or with other ones, is not
/// used again for a transfer that has some, and neither is what libcurl
/// remembers of a name.
#[test]
fn addresses_and_kept_connections() {
    run(async {
        let one = Server::start(|_| Answer::new(200, "one")).await;
        let port = one.at.port();
        let two = Server::at(&format!("127.0.0.2:{port}"), |_| Answer::new(200, "two")).await;
        let program = Program::start(Setup::default()).await?;
        // Every container knows this name
        let url = format!("http://localhost:{port}/f");
        let mut expected = (0, 0);
        for (addresses, says, new) in [
            (&[][..], "one", true),
            (&[], "one", false),
            (&["127.0.0.2"], "two", true),
            (&["127.0.0.1"], "one", true),
            (&["127.0.0.1"], "one", false),
            (&["127.0.0.2"], "two", false),
            (&[], "one", false),
            (&["127.0.0.2", "127.0.0.1"], "two", true),
            // The same ones
            (
                &["127.0.0.1", "127.0.0.2", "::ffff:127.0.0.1"],
                "two",
                false,
            ),
        ] {
            let mut request = json!({"url": url});
            if !addresses.is_empty() {
                request["connect"] = to_addresses(addresses);
            }
            let reply = program.get(request).await;
            assert_eq!((&*reply.error(), reply.text()), ("", says), "{addresses:?}");
            if new && says == "one" {
                expected.0 += 1;
            } else if new {
                expected.1 += 1;
            }
            let connections = (one.connections(), two.connections());
            assert_eq!(connections, expected, "{addresses:?}");
        }
        Some(())
    });
}

/// The same with a tunnel through an HTTP proxy.
#[test]
fn addresses_and_kept_tunnels() {
    run(async {
        let site = Server::start(|_| Answer::new(200, "ok")).await;
        let program = Program::start(Setup::default()).await?;
        let (proxy, seen) = http_proxy(Some(site.at)).await;
        let proxy = format!("http://{proxy}");
        for to in [
            "203.0.113.1:80",
            "203.0.113.2:80",
            "203.0.113.1:80",
            "[2001:db8::1]:80",
        ] {
            let request =
                json!({"url": "http://name.invalid/f", "proxy": proxy, "connect": {"tunnel": to}});
            let reply = program.get(request).await;
            assert_eq!((&*reply.error(), reply.text()), ("", "ok"));
        }
        // Nothing is asked for a tunnel that is there
        let to = |at: &str| format!("CONNECT {at} {at}");
        let expected = [
            to("203.0.113.1:80"),
            to("203.0.113.2:80"),
            to("[2001:db8::1]:80"),
        ];
        assert_eq!(*seen.lock().unwrap(), expected);
        Some(())
    });
}

#[test]
fn a_proxy_that_refuses_a_tunnel() {
    run(async {
        let program = Program::start(Setup::default()).await?;
        let (proxy, _) = http_proxy(None).await;
        let proxy = format!("http://{proxy}");
        let tunnel = |to: &str| json!({"tunnel": to});
        for (url, connect) in [
            ("http://name.invalid/f", tunnel("203.0.113.1:80")),
            ("https://name.invalid/f", tunnel("203.0.113.1:443")),
            ("https://name.invalid/f", json!("any")),
        ] {
            let request = json!({"url": url, "proxy": proxy, "connect": connect});
            let reply = program.get(request).await;
            assert_eq!(reply.result()["curl"]["connect_status"], 403, "{url}");
            assert_eq!(reply.error(), "CONNECT tunnel failed, response 403");
        }
        // One that is not there says nothing
        let proxy = "http://127.0.0.3:1";
        let request = json!({"url": "https://name.invalid/f", "proxy": proxy});
        let reply = program.get(request).await;
        assert_eq!(reply.result()["curl"]["connect_status"], 0);
        Some(())
    });
}

#[test]
fn the_guard_knows_every_spelling_of_an_address() {
    run(async {
        let program = Program::start(Setup::default()).await?;
        for address in [
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "0.0.0.0",
            "169.254.1.1",
        ] {
            let connect = to_addresses(&[address]);
            let request = json!({"url": "http://name.invalid/", "connect": connect, "guard": true});
            let reply = program.get(request).await;
            assert_eq!(reply.result(), "blocked", "{address}");
        }
        Some(())
    });
}

/// A connection libcurl kept from a transfer without the guard is not used for
/// one with it.
#[test]
fn guard_and_kept_connections() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "secret")).await;
        let program = Program::start(Setup::default()).await?;
        for (path, guard) in [("/1", true), ("/2", false), ("/3", true)] {
            let reply = program
                .get(json!({"url": server.url(path), "guard": guard}))
                .await;
            assert_eq!(reply.result() == "blocked", guard, "{path}");
        }
        assert_eq!(server.seen().len(), 1);
        Some(())
    });
}

/// When the kernel does not say what the addresses of the NAS are, nobody can
/// be kept from them but by refusing everything.
#[test]
fn the_guard_without_the_addresses_of_the_nas() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "open")).await;
        let program = Program::start(Setup {
            start: Some(Box::new(|dcdl| dcdl.without(Family::Netlink))),
            ..Setup::default()
        })
        .await?;
        let public = to_addresses(&["203.0.113.1"]);
        for _ in 0..3 {
            let request = json!({"url": "http://name.invalid/", "connect": public, "guard": true});
            assert_eq!(program.get(request).await.result(), "blocked");
        }
        let reply = program.get(json!({"url": server.url("/f")})).await;
        assert_eq!(reply.text(), "open");
        let log = fs::read_to_string(program.home.join("logs/dc-dl.log")).unwrap();
        let lines = log.lines().filter(|line| line.contains("cannot learn"));
        assert_eq!(lines.count(), 1, "{log}");
        Some(())
    });
}

/// Why a certificate is not accepted, in one word that stays when the libraries
/// change theirs.
#[test]
fn reasons_of_certificates() {
    run(async {
        let root = Node::authority("Root", None, "");
        let inter = Node::authority("Inter", Some(&root), "");
        let unknown = Node::authority("Unknown", None, "");
        let name = Some("name.test");
        let program = Program::start(Setup {
            authorities: Some(root.pem()),
            ..Setup::default()
        })
        .await?;
        for (node, expected) in [
            (Node::server(&root, "", name, VALID), ""),
            (Node::server(&root, "", None, VALID), "other_host"),
            // The other words, in a name
            (
                Node::server(&root, "", Some("has-expired.self-signed.test"), VALID),
                "other_host",
            ),
            (Node::server(&inter, "", name, VALID), "incomplete"),
            (Node::server(&unknown, "", name, VALID), "incomplete"),
            (Node::authority("Self", None, ""), "self_signed"),
            (Node::server(&root, "", name, EXPIRED), "expired"),
        ] {
            let server = FileServer::https(node.alone(), File::default()).await;
            let url = format!("https://name.test:{}/f", server.at.port());
            let request = json!({"url": url, "connect": to_addresses(&["127.0.0.1"])});
            let result = program.get(request).await.result().clone();
            if expected.is_empty() {
                assert_eq!(result, "done");
            } else {
                assert_eq!(result["certificate"]["why"], expected, "{result}");
            }
        }
        Some(())
    });
}

// What it writes

fn server_of(data: &Arc<Vec<u8>>, delay: u64) -> File {
    File {
        data: data.clone(),
        ranges: true,
        delay: Duration::from_millis(delay),
        ..File::default()
    }
}

/// The bytes go where they belong and nowhere else, however the end is found.
#[test]
fn ranges_of_a_file() {
    run(async {
        let data = noise(3 << 20, 31);
        let server = FileServer::start(server_of(&data, 0)).await;
        let program = Program::start(Setup::default()).await?;
        let length = data.len() as u64;
        let limits = [0, 1, 4095, 262_143, 262_144, 262_145, 1 << 20, 2_000_001];
        for from in limits {
            for to in [from + 1, from + 262_144, from + 700_000, length, FAR] {
                // More than dcd wants, which the server sends all the same
                let asked = span(from, None);
                let request = json!({"url": server.url("/f"), "range": asked});
                let mut open = program.open(request).await;
                assert!(open.head().await);
                fs::write(&open.file, [0xaa; 10]).unwrap();
                open.write(from, to).await;
                let reply = open.finish().await;
                assert_eq!(reply.error(), "", "{from} {to}");
                let end = to.min(length);
                let numbers = (&reply.end["received"], &reply.end["written"]);
                let expected = (&(end - from).into(), &(end - from).into());
                assert_eq!(numbers, expected, "{from} {to}");
                assert_eq!(reply.data.len(), (end as usize).max(10), "{from} {to}");
                let (from, end) = (from as usize, end as usize);
                assert!(reply.data[from..end] == data[from..end], "{from} {to}");
                let before = &reply.data[..from];
                assert!(before.iter().take(10).all(|b| *b == 0xaa));
                assert!(before.iter().skip(10).all(|b| *b == 0));
            }
        }
        Some(())
    });
}

/// Progress only grows, the last one says it all, and nothing is told that is
/// not so.
#[test]
fn progress_while_it_writes() {
    run(async {
        let data = noise(6 << 20, 32);
        let server = FileServer::start(server_of(&data, 20)).await;
        let program = Program::start(Setup::default()).await?;
        let mut open = program.open(json!({"url": server.url("/f")})).await;
        assert!(open.head().await);
        open.write(0, FAR).await;
        let begun = Instant::now();
        let mut there = 0;
        while open.next().await {
            let Some((received, written)) = open.reply.progress.last().copied() else {
                continue;
            };
            assert!(there <= written && written <= received);
            there = written;
            let file = fs::read(&open.file).unwrap();
            let there = usize::try_from(there).unwrap();
            assert!(file[..there] == data[..there], "{there}");
        }
        let count = open.reply.progress.len() as u128;
        let most = begun.elapsed().as_millis() / 200 + 1;
        assert!((3..=most).contains(&count), "{count} of {most}");
        assert_eq!(open.finish().await.end["written"], data.len());
        Some(())
    });
}

/// A range that is shortened ends there, and one that is further already stays
/// as it was. Nobody else may write there before the answer.
#[test]
fn shorter_ranges() {
    run(async {
        let data = noise(8 << 20, 33);
        let server = FileServer::start(server_of(&data, 10)).await;
        let program = Program::start(Setup::default()).await?;
        let length = data.len() as u64;
        for (to, early) in [(5 << 20, true), (1 << 20, false)] {
            let mut open = program.open(json!({"url": server.url("/f")})).await;
            assert!(open.head().await);
            open.write(0, length).await;
            while open.reply.progress.last().is_none_or(|p| p.0 < 3 << 19) {
                assert!(open.next().await);
            }
            let ask = json!({"shorten": {"id": open.id, "to": to}});
            program.say(&ask, None).await;
            let id = open.id;
            let mut answer = None;
            while let Some((kind, value)) = open.said.recv().await {
                match kind.as_str() {
                    "shortened" => answer = Some(value),
                    "end" => {
                        open.reply.end = value;
                        break;
                    }
                    _ => {}
                }
            }
            let end = if early { to } else { length };
            assert_eq!(answer.unwrap(), json!({"id": id, "to": end}));
            let reply = open.finish().await;
            assert_eq!(
                (reply.result(), &reply.end["written"]),
                (&"done".into(), &end.into())
            );
            assert!(reply.data == data[..end as usize]);
        }
        Some(())
    });
}

/// It writes into nothing but a file, and only at the place it was told.
#[test]
fn files_it_does_not_take() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "data")).await;
        let program = Program::start(Setup::default()).await?;
        let path = program.home.join("one");
        fs::write(&path, "before").unwrap();
        let open = |change: fn(&mut fs::OpenOptions) -> &mut fs::OpenOptions| {
            let file = change(&mut Disk::options()).open(&path).unwrap();
            OwnedFd::from(file)
        };
        let (_reader, pipe) = std::io::pipe().unwrap();
        for (file, error) in [
            (open(|o| o.read(true)), 9),
            (open(|o| o.append(true)), 9),
            (pipe.into(), 22),
            (
                Disk::options()
                    .write(true)
                    .open("/dev/null")
                    .unwrap()
                    .into(),
                22,
            ),
        ] {
            let mut transfer = program.open(json!({"url": server.url("/f")})).await;
            assert!(transfer.head().await);
            transfer.write_to(&file, 0, 4).await;
            assert_eq!(transfer.finish().await.result(), &json!({"write": error}));
        }
        check(&path, b"before");
        Some(())
    });
}

/// A disk without room, which the container has.
#[test]
fn a_full_disk() {
    run(async {
        let small = std::env::var_os("DC_SMALL").map(PathBuf::from)?;
        let server = FileServer::start(server_of(&noise(4 << 20, 34), 0)).await;
        let program = Program::start(Setup::default()).await?;
        let mut open = program.open(json!({"url": server.url("/f")})).await;
        assert!(open.head().await);
        let path = small.join("full");
        open.write_to(&writable(&path), 0, 4 << 20).await;
        let reply = open.finish().await;
        let there = fs::metadata(&path).unwrap().len();
        fs::remove_file(&path).unwrap();
        assert_eq!(reply.result(), &json!({"write": 28}));
        assert!(reply.end["written"].as_u64().unwrap() <= there);
        Some(())
    });
}

/// The rate is that of the task, whatever number of transfers it has, and it
/// can be changed.
#[test]
fn rates() {
    const MIB: u64 = 1 << 20;
    run(async {
        let data = noise(4 << 20, 35);
        let server = FileServer::start(server_of(&data, 0)).await;
        let program = Program::start(Setup::default()).await?;
        let fetch = async |task: u64, rate: u64, from: u64, to: u64| {
            let request = json!({"url": server.url("/f"), "task": task, "rate": rate,
                "range": span(from, to)});
            let mut open = program.open(request).await;
            assert!(open.head().await);
            open.write(from, to).await;
            let reply = open.finish().await;
            let part = from as usize..to as usize;
            assert!(reply.data[part.clone()] == data[part], "{from} {to}");
        };
        let begun = Instant::now();
        fetch(1000, 2 * MIB, 0, 4 * MIB).await;
        let one = begun.elapsed().as_secs_f64();
        let begun = Instant::now();
        tokio::join!(
            fetch(1001, 2 * MIB, 0, MIB),
            fetch(1001, 2 * MIB, MIB, 2 * MIB),
            fetch(1001, 2 * MIB, 2 * MIB, 3 * MIB),
            fetch(1001, 2 * MIB, 3 * MIB, 4 * MIB),
        );
        let four = begun.elapsed().as_secs_f64();
        // Far less than a block for each share of time
        let begun = Instant::now();
        fetch(1002, 20_000, 0, 60_000).await;
        let slow = begun.elapsed().as_secs_f64();
        let begun = Instant::now();
        let change = async {
            sleep(Duration::from_millis(500)).await;
            let rate = json!({"rate": {"task": 1003, "rate": 0}});
            program.say(&rate, None).await;
        };
        tokio::join!(fetch(1003, 100_000, 0, 4 * MIB), change);
        let changed = begun.elapsed().as_secs_f64();
        println!("one {one:.2} s, four {four:.2} s, slow {slow:.2} s, changed {changed:.2} s");
        for (took, exact) in [(one, 2.0), (four, 2.0), (slow, 3.0)] {
            // Never faster, but for the share of the first moment
            assert!(
                (exact - 0.25..exact + 1.0).contains(&took),
                "{took} {exact}"
            );
        }
        assert!((0.5..2.0).contains(&changed), "{changed}");
        Some(())
    });
}

// What it costs

/// Whatever the servers send, what is kept of it has a limit.
#[test]
fn memory_of_many_transfers() {
    const TRANSFERS: usize = 32;
    run(async {
        let data = noise(24 << 20, 12);
        let server = FileServer::start(server_of(&data, 0)).await;
        let program = Program::start(Setup::default()).await?;
        let before = program.status("RssAnon");
        let settled = async || {
            let mut last = 0;
            loop {
                sleep(Duration::from_millis(700)).await;
                let now = program.status("RssAnon");
                if now.abs_diff(last) < 64 {
                    break now - before;
                }
                last = now;
            }
        };
        let mut open = Vec::new();
        for _ in 0..TRANSFERS {
            let request = json!({"url": server.url("/f"), "rate": 100_000});
            let mut one = program.open(request).await;
            assert!(one.head().await);
            open.push(one);
        }
        let waiting = settled().await / TRANSFERS;
        for one in &open {
            one.write(0, FAR).await;
        }
        let writing = settled().await;
        println!("KiB: {waiting} for each that waits, {writing} for all that write");
        assert!(waiting <= 200, "{waiting}");
        assert!(writing <= (32 << 10) + TRANSFERS * 200, "{writing}");
        for one in &open {
            one.cancel().await;
        }
        for one in open {
            assert_eq!(one.finish().await.result(), "cancelled");
        }
        Some(())
    });
}

/// As many as there may be at once.
#[test]
fn as_many_as_there_may_be() {
    run(async {
        let server = Server::start(|asked| Answer::new(200, asked.path.clone())).await;
        let program = Program::start(Setup::default()).await?;
        let get = async |n: usize| {
            let path = format!("/{n}");
            let reply = program.get(json!({"url": server.url(&path)})).await;
            assert_eq!((&*reply.error(), reply.text()), ("", &*path));
        };
        let get = &get;
        let mut all: Vec<std::pin::Pin<Box<dyn Future<Output = ()>>>> = Vec::new();
        for n in 0..256 {
            all.push(Box::pin(get(n)));
        }
        while !all.is_empty() {
            std::future::poll_fn(|cx| {
                let before = all.len();
                all.retain_mut(|one| one.as_mut().poll(cx).is_pending());
                if all.len() < before || all.is_empty() {
                    std::task::Poll::Ready(())
                } else {
                    std::task::Poll::Pending
                }
            })
            .await;
        }
        Some(())
    });
}

fn switches(pid: u32) -> usize {
    let threads = fs::read_dir(format!("/proc/{pid}/task")).unwrap();
    let count = |thread: fs::DirEntry| {
        let text = fs::read_to_string(thread.path().join("status")).unwrap_or_default();
        let mut lines = text.lines();
        let count = lines.find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"));
        count.map_or(0, |n| n.trim().parse().unwrap())
    };
    threads.map(|thread| count(thread.unwrap())).sum()
}

/// A NAS that has nothing to do is left asleep.
#[test]
fn nothing_happens_without_a_transfer() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "ok")).await;
        let program = Program::start(Setup::default()).await?;
        let reply = program.get(json!({"url": server.url("/f")})).await;
        assert_eq!(reply.code(), 0);
        // The connection to the server is kept all the while
        sleep(Duration::from_secs(1)).await;
        let before = switches(program.pid());
        sleep(Duration::from_secs(10)).await;
        let woken = switches(program.pid()) - before;
        assert!(woken <= 1, "{woken} times in 10 seconds");
        // And it is there at once
        let begun = Instant::now();
        let reply = program.get(json!({"url": server.url("/g")})).await;
        assert_eq!(reply.code(), 0);
        assert!(begun.elapsed() < Duration::from_millis(500));
        Some(())
    });
}

/// The tables of function pointers cannot be written once the program runs.
#[cfg(target_pointer_width = "64")]
#[test]
fn relocated_data_is_read_only() {
    run(async {
        let file = fs::read(super::world::dcdl()?).unwrap();
        // As root, or nobody here could look at its memory
        let folder = Scratch::new();
        let binary = folder.join("dc-dl");
        fs::write(&binary, &file).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let program = Setup {
            binary: Some(binary),
            ..Setup::default()
        };
        let program = as_root(program).await?;
        let number = |at: usize, bytes: usize| {
            let part = &file[at..at + bytes];
            part.iter().rev().fold(0, |n, b| n << 8 | usize::from(*b))
        };
        let (headers, size, count) = (number(32, 8), number(54, 2), number(56, 2));
        let relro = (0..count)
            .map(|i| headers + i * size)
            .find(|at| number(*at, 4) == 0x6474_e552)
            .unwrap();
        let (start, length) = (number(relro + 16, 8), number(relro + 40, 8));
        let maps = fs::read_to_string(format!("/proc/{}/maps", program.pid())).unwrap();
        // The heap can come before the program
        let maps: Vec<(usize, usize, &str)> = maps
            .lines()
            .skip_while(|line| !line.contains('/'))
            .map(|line| {
                let (from, rest) = line.split_once('-').unwrap();
                let (to, rest) = rest.split_once(' ').unwrap();
                let hex = |text| usize::from_str_radix(text, 16).unwrap();
                (hex(from), hex(to), &rest[..4])
            })
            .collect();
        let base = maps[0].0;
        let (from, to) = (base + start, base + start + length);
        let page = 4096;
        let (from, to) = (from - from % page, to - to % page);
        assert!(from < to);
        let parts: Vec<_> = maps.iter().filter(|m| m.0 < to && from < m.1).collect();
        println!("{from:x}-{to:x}: {parts:x?}");
        assert!(!parts.is_empty() && parts.iter().all(|m| m.2 == "r--p"));
        Some(())
    });
}

// What it may

/// On a NAS where its number is taken it stays root, but may do no more than
/// anybody else.
#[test]
fn with_and_without_a_user() {
    run(async {
        let data = noise(700_000, 36);
        let server = FileServer::start(server_of(&data, 0)).await;
        let ssh = Ssh::start(data.clone(), Silent::Never).await;
        for root in [false, true] {
            let program = if root {
                as_root(Setup {
                    binary: Some(owners_only(&super::world::dcdl()?)),
                    ..Setup::default()
                })
                .await?
            } else {
                Program::start(Setup::default()).await?
            };
            let pid = program.pid();
            assert_eq!(status(pid, "Uid"), if root { "0" } else { "59993" });
            for (field, value) in [
                ("Name", "dc-dl"),
                ("CapEff", "0000000000000000"),
                ("CapPrm", "0000000000000000"),
                ("CapBnd", "0000000000000000"),
                ("NoNewPrivs", "1"),
                ("Seccomp", "2"),
            ] {
                assert_eq!(status(pid, field), value, "{field} {root}");
            }
            let login = json!({"user": "u", "password": "p"});
            for request in [
                json!({"url": server.url("/f")}),
                json!({"url": ssh.url("sftp"), "login": login, "host_keys": [host_key(3)]}),
            ] {
                let reply = program.get(request.clone()).await;
                assert_eq!(reply.error(), "", "{request} {root}");
                reply.has(&data);
            }
        }
        Some(())
    });
}

/// A copy that nobody else may run. It stays until the machine is thrown away.
fn owners_only(binary: &Path) -> PathBuf {
    let folder = Scratch::new();
    let copy = folder.join("dc-dl");
    std::mem::forget(folder);
    fs::copy(binary, &copy).unwrap();
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o700)).unwrap();
    copy
}

/// Ends when dcd breaks a rule, since it cannot know what was meant, and says
/// which.
#[test]
fn rules_that_dcd_breaks() {
    run(async {
        let server = FileServer::start(server_of(&noise(4 << 20, 37), 50)).await;
        let start = |id: u64| {
            let mut start = usual();
            start["id"] = id.into();
            start["task"] = 1.into();
            start["url"] = server.url("/f").into();
            json!({"start": start})
        };
        let write = |id: u64| json!({"write": {"id": id, "from": 0, "to": 4}});
        for (what, message, with_file) in [
            ("a number never given", json!({"cancel": {"id": 9}}), false),
            ("the same number", start(1), false),
            ("a second hello", json!({"hello": {}}), false),
            ("an unknown kind", json!({"stop": {}}), false),
            (
                "two members",
                json!({"ping": {"number": 1}, "stop": {}}),
                false,
            ),
            ("no object", json!([1]), false),
            (
                "a field too much",
                json!({"ping": {"number": 1, "x": 1}}),
                false,
            ),
            ("no file", write(1), false),
            ("a file too much", json!({"ping": {"number": 1}}), true),
            ("a second write", write(2), true),
            (
                "an empty range",
                json!({"write": {"id": 1, "from": 4, "to": 4}}),
                true,
            ),
            (
                "a longer end",
                json!({"shorten": {"id": 2, "to": FAR}}),
                false,
            ),
            (
                "shorter without a file",
                json!({"shorten": {"id": 1, "to": 1}}),
                false,
            ),
            (
                "a rate below nothing",
                json!({"rate": {"task": 1, "rate": -1}}),
                false,
            ),
        ] {
            let program = Program::start(Setup::default()).await?;
            let mut one = program.open(json!({"url": server.url("/f")})).await;
            assert!(one.head().await);
            let mut two = program.open(json!({"url": server.url("/f")})).await;
            assert!(two.head().await);
            two.write(0, 4 << 20).await;
            program.ping().await;
            let file = writable(&program.home.join("f"));
            program.say(&message, with_file.then_some(&file)).await;
            println!("{what}: {}", program.is_over().await);
        }
        let program = Program::start(Setup::default()).await?;
        for _ in 0..257 {
            program.open(json!({"url": server.url("/f")})).await;
        }
        println!("too many: {}", program.is_over().await);
        Some(())
    });
}

/// Messages that cross each other break no rule.
#[test]
fn messages_that_cross() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "data")).await;
        let program = Program::start(Setup::default()).await?;
        let mut open = program.open(json!({"url": server.url("/f")})).await;
        assert!(open.head().await);
        open.cancel().await;
        // It had been said before that was heard
        open.write(0, 4).await;
        open.cancel().await;
        let id = open.id;
        assert_eq!(open.finish().await.result(), "cancelled");
        for message in [
            json!({"cancel": {"id": id}}),
            json!({"shorten": {"id": id, "to": 1}}),
        ] {
            program.say(&message, None).await;
        }
        let file = writable(&program.home.join("late"));
        let write = json!({"write": {"id": id, "from": 0, "to": 4}});
        program.say(&write, Some(&file)).await;
        program
            .say(&json!({"rate": {"task": 77, "rate": 1}}), None)
            .await;
        assert_eq!(
            program.get(json!({"url": server.url("/f")})).await.text(),
            "data"
        );
        assert_eq!(fs::read(program.home.join("late")).unwrap(), b"");
        Some(())
    });
}

// Keys of hosts

fn ssh_request(ssh: &Ssh, scheme: &str, keys: &[String]) -> Value {
    json!({"url": ssh.url(scheme), "login": {"user": "u", "password": "p"}, "host_keys": keys})
}

#[test]
fn keys_of_hosts() {
    run(async {
        let data = noise(1000, 38);
        let program = Program::start(Setup::default()).await?;
        let (right, wrong) = (host_key(3), host_key(4));
        let foreign = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAAQM=".to_owned();
        let shown = |known: bool| {
            let key = right.split(' ').nth(1).unwrap();
            json!({"host_key": {"known": known, "name": "127.0.0.1", "type": "ssh-ed25519",
                "key": key}})
        };
        for scheme in ["sftp", "scp"] {
            for (keys, expected) in [
                (vec![], shown(false)),
                (vec![wrong.clone()], shown(true)),
                (vec![right.clone()], json!("done")),
                (vec![right.clone(), wrong.clone()], json!("done")),
                (vec![wrong.clone(), right.clone()], json!("done")),
            ] {
                // Another one each time: libcurl keeps a connection whose key it
                // accepted
                let ssh = Ssh::start(data.clone(), Silent::Never).await;
                let reply = program.get(ssh_request(&ssh, scheme, &keys)).await;
                assert_eq!(reply.result(), &expected, "{scheme} {keys:?}");
                assert_eq!(reply.data.is_empty(), expected != "done");
            }
        }
        // It is asked for a key of the type that is known, and has none
        let ssh = Ssh::start(data, Silent::Never).await;
        let reply = program.get(ssh_request(&ssh, "sftp", &[foreign])).await;
        assert_eq!(reply.code(), 2, "{}", reply.error());
        Some(())
    });
}

/// A file without another name is called like the last part of the path, and that
/// is the path the server was asked for.
#[test]
fn paths_are_resolved_as_libcurl_does() {
    run(async {
        let server = Server::start(|_| Answer::new(200, "path")).await;
        let program = Program::start(Setup::default()).await?;
        for path in [
            "/",
            "/.",
            "/..",
            "/./",
            "/../",
            "/a",
            "/a/",
            "/a/.",
            "/a/..",
            "/a/../",
            "/a/./b",
            "/a/../b",
            "/a/b/..",
            "/a/b/../..",
            "/a/b/../../..",
            "/../../a",
            "/a//b",
            "/a//..",
            "/a//../b",
            "//",
            "//..",
            "//a",
            "/a/%2e",
            "/a/%2E%2e",
            "/a/%2e./b",
            "/a/.%2E/b",
            "/%2e%2e/a",
            "/a/x/%2e%2e",
            "/...",
            "/a/...",
            "/.a",
            "/a./b",
            "/a/..b",
            "/a/b..",
            "/a/%2e%2e%2e",
            "/a/%2e%2eb",
            "/a/%2",
            "/a/%",
            "/a/%2f..",
            "/a%2f..%2fb",
            "/a/..?b/..",
            "/a/b?../c",
            "/a/b?",
            "?a/..",
            "",
        ] {
            let url = server.url(path);
            let reply = program.get(json!({"url": url})).await;
            assert_eq!(reply.error(), "", "{path}");
            let ours = as_asked(&url);
            let ours = ours.strip_prefix(&server.url("")).unwrap();
            let ours = if ours.starts_with('/') {
                ours.to_owned()
            } else {
                format!("/{ours}")
            };
            // It writes `%2E` where the address has `%2e`, which is the same name
            let theirs = server.seen().last().unwrap().path.clone();
            assert_eq!(theirs.to_uppercase(), ours.to_uppercase(), "{path}");
        }
        Some(())
    });
}

/// dcd writes a key down under the name that libcurl looks for, or it would not
/// be found by an older version, nor what that one wrote by this one.
#[test]
fn hosts_are_spelled_as_libcurl_does() {
    run(async {
        let ssh = Ssh::start(noise(10, 39), Silent::Never).await;
        let program = Program::start(Setup::default()).await?;
        let port = ssh.at.port();
        let mut same = 0;
        for host in [
            "NAS.Example",
            "nas.example.",
            "a_b.example",
            "127.1",
            "0x7f.1",
            "0177.0.0.1",
            "2130706433",
            "1.2.3",
            "1.2.3.4.",
            "256.1.1.1",
            "1.2.3.4.5",
            "08.1.1.1",
            "[::1]",
            "[0:0:0:0:0:0:0:1]",
            "[::FFFF:1.2.3.4]",
            "[::ffff:0:0]",
            "[::1.2.3.4]",
            "[::1:2]",
            "[2001:DB8:0:0:1:0:0:1]",
            "[2001:db8:0:1:1:1:1:1]",
            "[fe80::1%251]",
            "[fe80::1%25lo]",
            "b\u{fc}cher.example",
            "b%C3%BCcher.example",
            "%6eas.example",
            "xn--bcher-kva.example",
            "u:p@nas.example",
        ] {
            let url = format!("sftp://{host}:{port}/f");
            let connect = to_addresses(&["127.0.0.1"]);
            let reply = program.get(json!({"url": url, "connect": connect})).await;
            let ours = Host::of(&url).map(|host| host.name);
            let theirs = reply.result()["host_key"]["name"].as_str();
            println!("{host}: {ours:?} {theirs:?} {}", reply.error());
            if let (Some(ours), Some(theirs)) = (&ours, theirs) {
                assert_eq!(ours, theirs, "{host}");
                same += 1;
            }
        }
        assert!(same >= 22, "{same}");
        Some(())
    });
}

// One server does not stop the others

const AT_ONCE: Duration = Duration::from_millis(1500);

#[test]
fn files_over_ssh() {
    run(async {
        let data = noise(700_000, 21);
        let ssh = Ssh::start(data.clone(), Silent::Never).await;
        let program = Program::start(Setup::default()).await?;
        for (scheme, range, expected) in [
            ("sftp", json!(null), &data[..]),
            ("sftp", span(1000, None), &data[1000..]),
            ("sftp", span(5, 100_000), &data[5..100_000]),
            ("scp", json!(null), &data[..]),
        ] {
            let mut request = ssh_request(&ssh, scheme, &[host_key(3)]);
            request["range"] = range.clone();
            let reply = program.get(request).await;
            assert_eq!(reply.error(), "", "{scheme} {range}");
            assert_eq!(reply.head["length"], expected.len());
            assert!(reply.data == expected, "{scheme} {range}");
        }
        Some(())
    });
}

/// A server that has sent all of the file, and then does not say so.
#[test]
fn a_server_that_does_not_finish() {
    run(async {
        let data = noise(200_000, 22);
        let ssh = Ssh::start(data.clone(), Silent::AtClose).await;
        let ftp = Ftp::unfinished(data.clone()).await;
        let ftp = format!("ftp://{}/file.bin", ftp.at);
        let program = Program::start(Setup::default()).await?;
        for (url, range) in [
            (ssh.url("scp"), json!(null)),
            (ssh.url("sftp"), json!(null)),
            (ssh.url("sftp"), span(0, 1000)),
            (ftp.clone(), json!(null)),
            (ftp, span(0, 1000)),
        ] {
            let mut request = ssh_request(&ssh, "", &[host_key(3)]);
            request["url"] = url.clone().into();
            request["range"] = range.clone();
            let begun = Instant::now();
            let (reply, waited) = program.others_wait(program.get(request)).await;
            let took = begun.elapsed();
            println!("{url} {range}: {took:?}, others waited {waited:?}");
            assert_eq!(reply.error(), "", "{url} {range}");
            let length = if range.is_null() { data.len() } else { 1000 };
            assert!(reply.data == data[..length], "{url} {range}");
            assert!(waited < AT_ONCE, "{url} {range}: {waited:?}");
            assert!(took < Duration::from_secs(5), "{url} {range}: {took:?}");
        }
        Some(())
    });
}

/// dcd gives up a transfer that stands still.
#[test]
fn giving_up_a_server_that_fell_silent() {
    run(async {
        let ssh = Ssh::start(noise(400_000, 23), Silent::After(100_000)).await;
        let silent = silent_server().await;
        let program = Program::start(Setup::default()).await?;
        for url in [
            ssh.url("scp"),
            ssh.url("sftp"),
            format!("ftp://{silent}/f"),
            format!("sftp://{silent}/f"),
            format!("https://{silent}/f"),
        ] {
            let mut request = ssh_request(&ssh, "", &[host_key(3)]);
            request["url"] = url.clone().into();
            let mut open = program.open(request).await;
            if url.contains("file.bin") {
                assert!(open.head().await, "{url}");
                open.write(0, FAR).await;
                while open.reply.progress.last().is_none_or(|p| p.1 < 90_000) {
                    assert!(open.next().await);
                }
            }
            sleep(Duration::from_millis(300)).await;
            open.cancel().await;
            let begun = Instant::now();
            assert_eq!(open.finish().await.result(), "cancelled", "{url}");
            assert!(begun.elapsed() < AT_ONCE, "{url}: {:?}", begun.elapsed());
            let ((), waited) = program.others_wait(sleep(Duration::from_secs(2))).await;
            assert!(waited < AT_ONCE, "{url}: {waited:?}");
        }
        Some(())
    });
}

/// The same while a name is being looked up.
#[test]
fn giving_up_a_slow_resolver() {
    run(async {
        let resolver = Resolver::get()?;
        let program = Program::start(Setup::default()).await?;
        for n in 0..3 {
            let name = format!("n{n}.slow.test");
            let open = program
                .open(json!({"url": format!("http://{name}/")}))
                .await;
            eventually("a query", || resolver.asked(&name) > 0).await;
            open.cancel().await;
            let (reply, waited) = program.others_wait(open.finish()).await;
            assert_eq!(reply.result(), "cancelled");
            assert!(waited < AT_ONCE, "{waited:?}");
        }
        Some(())
    });
}
