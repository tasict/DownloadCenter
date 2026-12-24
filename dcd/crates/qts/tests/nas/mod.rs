//! A small NAS in a folder, for the tests of this crate and of those above it:
//! QTS's files, stand-ins for its programs, and a server that answers like
//! `authLogin.cgi`. Nothing of the real system is asked or changed.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dcd_qts::{Clock, Place, Qts};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

/// A clock that stands until it is moved.
pub struct TestClock(AtomicU64);

/// What this clock starts at.
pub const START: i64 = 1_800_000_000;

impl TestClock {
    pub fn advance(&self, by: Duration) {
        self.0.fetch_add(by.as_millis() as u64, SeqCst);
    }
}

impl Clock for TestClock {
    fn elapsed(&self) -> Duration {
        Duration::from_millis(self.0.load(SeqCst))
    }

    fn unix(&self) -> i64 {
        START + (self.0.load(SeqCst) / 1000) as i64
    }
}

/// Whose process listens on a port.
#[derive(Clone, Copy)]
pub enum Who {
    Root,
    User(u32),
    /// Root in a container that uses the network of the NAS.
    Container,
    /// A socket of root's that no process has.
    Ghost,
}

pub struct Nas {
    pub root: PathBuf,
    pub clock: Arc<TestClock>,
    listeners: Mutex<BTreeMap<u16, (Who, u32)>>,
    sockets: AtomicU32,
}

impl Default for Nas {
    fn default() -> Nas {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "dcd-nas-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, SeqCst)
        );
        let root = std::env::temp_dir().join(name);
        for folder in ["etc/config", "sbin", "state", "proc/net", "share"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let nas = Nas {
            root,
            clock: Arc::new(TestClock(AtomicU64::new(0))),
            listeners: Mutex::default(),
            sockets: AtomicU32::new(5000),
        };
        nas.program("sbin/appriv", include_str!("appriv.sh"));
        nas.program("sbin/getcfg", include_str!("getcfg.sh"));
        nas.write("state/calls", "");
        nas.write("state/allowed", "");
        nas.write("state/refused", "");
        nas.write(
            "etc/passwd",
            "admin:x:0:0:administrator:/share/homes/admin:/bin/sh\n\
             guest:x:65534:65534:guest:/tmp:/bin/sh\n\
             httpdusr:x:99:0:Apache httpd user:/tmp:/bin/sh\n\
             carol:x:1001:100:Linux User,,,:/share/homes/carol:/bin/sh\n\
             alice:x:1002:100:Linux User,,,:/share/homes/alice:/bin/sh\n\
             joe:x:1003:100:Linux User,,,:/share/homes/joe:/bin/sh\n",
        );
        nas.write(
            "etc/group",
            "administrators:x:0:admin, carol\neveryone:x:100:admin,carol,alice,joe\nfamily:x:101:\n",
        );
        nas.write("proc/sys/kernel/hostname", "NAS\n");
        nas.tables();
        nas
    }
}

impl Drop for Nas {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Nas {
    /// Where the code under test finds this NAS. The limits are short enough
    /// for a test to wait for.
    pub fn place(&self, login_port: u16) -> Place {
        Place {
            root: self.root.clone(),
            login_port,
            program_limit: Duration::from_secs(20),
            answer_limit: Duration::from_secs(20),
            clock: self.clock.clone(),
        }
    }

    pub fn qts(&self) -> Qts {
        Qts::new(self.place(1))
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub fn remove(&self, path: &str) {
        fs::remove_file(self.root.join(path)).unwrap();
    }

    /// Written by another process: a program that is open for writing here
    /// could not be started while another test starts one of its own.
    pub fn program(&self, path: &str, text: &str) {
        let mut shell = Command::new("/bin/sh")
            .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
            .arg(self.root.join(path))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        shell
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        assert!(shell.wait().unwrap().success());
    }

    /// The value getcfg has for a key.
    pub fn setting(&self, section: &str, key: &str, value: &str) {
        self.write(&format!("state/cfg.{section}.{key}"), &format!("{value}\n"));
    }

    pub fn register(&self, app: &str) {
        self.write(&format!("state/registered.{app}"), "");
    }

    /// The accounts QTS lets use Download Center.
    pub fn allow(&self, users: &[&str]) {
        self.write("state/allowed", &(users.join("\n") + "\n"));
    }

    /// The rows appriv lists for an application and a kind of account.
    pub fn rows(&self, app: &str, kind: i64, rows: &str) {
        self.write(&format!("state/rows.{app}.{kind}"), rows);
    }

    /// Every program of this NAS waits until `go`.
    pub fn wait(&self) {
        self.write("state/wait", "");
    }

    pub fn go(&self) {
        self.remove("state/wait");
    }

    /// How the programs were called since the last time.
    pub fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.root.join("state/calls")).unwrap();
        self.write("state/calls", "");
        calls.lines().map(str::to_owned).collect()
    }

    /// Lets the system's tables say that somebody listens on a port.
    pub fn listens(&self, port: u16, who: Who) {
        let socket = self.sockets.fetch_add(1, SeqCst);
        self.listeners.lock().unwrap().insert(port, (who, socket));
        self.tables();
    }

    fn tables(&self) {
        let mut table = String::from("  sl  local_address rem_address   st\n");
        for (port, (who, socket)) in &*self.listeners.lock().unwrap() {
            let (uid, inside) = match who {
                Who::Root | Who::Ghost => (0, ""),
                Who::User(uid) => (*uid, ""),
                Who::Container => (0, "\t12"),
            };
            let here = u32::from_ne_bytes([127, 0, 0, 1]);
            writeln!(
                table,
                "   0: {here:08X}:{port:04X} 00000000:0000 0A 00000000:00000000 00:00000000 00000000 {uid:5} 0 {socket} 1"
            )
            .unwrap();
            if matches!(who, Who::Ghost) {
                continue;
            }
            // The socket's number does for the process too
            let process = format!("proc/{socket}");
            self.write(
                &format!("{process}/status"),
                &format!("Name:\tx\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nNSpid:\t{socket}{inside}\n"),
            );
            fs::create_dir_all(self.root.join(&process).join("fd")).unwrap();
            let _ = symlink(
                format!("socket:[{socket}]"),
                self.root.join(&process).join("fd/3"),
            );
        }
        self.write("proc/net/tcp", &table);
    }

    pub fn path(&self, path: &str) -> PathBuf {
        self.root.join(Path::new(path))
    }
}

/// A question the server got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub line: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

impl Asked {
    /// The session id in the body.
    pub fn sid(&self) -> &str {
        let part = self
            .body
            .split('&')
            .find_map(|part| part.strip_prefix("sid="));
        part.unwrap_or_default()
    }
}

/// Answers over HTTP on a port of its own.
#[derive(Clone)]
pub struct Server {
    pub port: u16,
    asked: Arc<Mutex<Vec<Asked>>>,
    open: watch::Sender<bool>,
    waiting: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
}

/// What a connection is wrapped in, such as TLS.
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

impl Server {
    /// `answer` makes all of the answer, its head included.
    pub async fn start(answer: impl Fn(&Asked) -> Vec<u8> + Send + Sync + 'static) -> Server {
        Server::wrapped(answer, |stream| async {
            Some(Box::new(stream) as Box<dyn Stream>)
        })
        .await
    }

    pub async fn wrapped<F>(
        answer: impl Fn(&Asked) -> Vec<u8> + Send + Sync + 'static,
        wrap: impl Fn(tokio::net::TcpStream) -> F + Send + Sync + 'static,
    ) -> Server
    where
        F: Future<Output = Option<Box<dyn Stream>>> + Send,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Server {
            port: listener.local_addr().unwrap().port(),
            asked: Arc::default(),
            open: watch::Sender::new(true),
            waiting: Arc::default(),
            most: Arc::default(),
        };
        let (this, both) = (server.clone(), Arc::new((answer, wrap)));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (this, both) = (this.clone(), both.clone());
                tokio::spawn(async move {
                    let Some(mut stream) = both.1(stream).await else {
                        return;
                    };
                    let Some(asked) = receive(&mut stream).await else {
                        return;
                    };
                    let answer = both.0(&asked);
                    this.asked.lock().unwrap().push(asked);
                    let waiting = this.waiting.fetch_add(1, SeqCst) + 1;
                    this.most.fetch_max(waiting, SeqCst);
                    let mut open = this.open.subscribe();
                    // The other side going away ends the wait too
                    tokio::select! {
                        _ = open.wait_for(|open| *open) => {}
                        _ = stream.read_u8() => {}
                    }
                    this.waiting.fetch_sub(1, SeqCst);
                    let _ = stream.write_all(&answer).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        server
    }

    /// From now on answers wait until `go`.
    pub fn wait(&self) {
        self.open.send_replace(false);
    }

    pub fn go(&self) {
        self.open.send_replace(true);
    }

    /// The questions since the last time.
    pub fn asked(&self) -> Vec<Asked> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    /// How many questions wait for their answer.
    pub fn waiting(&self) -> usize {
        self.waiting.load(SeqCst)
    }

    /// How many waited at the same time at most.
    pub fn most(&self) -> usize {
        self.most.load(SeqCst)
    }
}

async fn receive(stream: &mut Box<dyn Stream>) -> Option<Asked> {
    let mut read = Vec::new();
    loop {
        if let Some(end) = read.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8(read[..end].to_vec()).unwrap();
            let mut lines = head.lines();
            let line = lines.next().unwrap().to_owned();
            let headers: BTreeMap<String, String> = lines
                .map(|line| line.split_once(": ").unwrap())
                .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
                .collect();
            let length = headers
                .get("content-length")
                .map_or(0, |n| n.parse().unwrap());
            if read.len() >= end + 4 + length {
                let body = String::from_utf8(read[end + 4..].to_vec()).unwrap();
                return Some(Asked {
                    line,
                    headers,
                    body,
                });
            }
        }
        if stream.read_buf(&mut read).await.ok()? == 0 {
            return None;
        }
    }
}

/// An answer with a length, as QTS's server sends it.
pub fn http(status: &str, body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/xml\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    [head.as_bytes(), body].concat()
}

/// The answer of authLogin.cgi for a session; `None` for one that is over.
pub fn login(user: Option<(&str, bool)>) -> Vec<u8> {
    let body = match user {
        Some((name, admin)) => format!(
            "<authPassed><![CDATA[1]]></authPassed><username><![CDATA[{name}]]></username><isAdmin><![CDATA[{}]]></isAdmin>",
            u8::from(admin)
        ),
        None => "<authPassed><![CDATA[0]]></authPassed>".to_owned(),
    };
    let text = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<QDocRoot version=\"1.0\">\n{body}\n</QDocRoot>"
    );
    http("200 OK", text.as_bytes())
}

/// authLogin.cgi for sessions named "<user>-<anything>": those of carol, who
/// is an administrator, alice and joe exist.
pub fn sign_in(asked: &Asked) -> Vec<u8> {
    let user = asked.sid().split('-').next().unwrap_or_default();
    login(match user {
        "carol" => Some((user, true)),
        "alice" | "joe" => Some((user, false)),
        _ => None,
    })
}

/// Waits until something is so, for what other threads do.
pub async fn until(what: impl Fn() -> bool) {
    for _ in 0..4000 {
        if what() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("it did not happen");
}
