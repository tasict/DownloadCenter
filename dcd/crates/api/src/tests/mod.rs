//! The server as its callers see it: bytes in, bytes out, on a NAS of its own.

#[path = "../../../qts/tests/nas/mod.rs"]
mod nas;

mod accounts;
mod checks;
mod limits;
mod noise;
mod table;
mod uploads;

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dcd_auth::{Auth, Kind, Principal, ProxySecret, Token};
use dcd_core::{MemoryProfile, Settings, Snapshot};
use dcd_qts::Qts;
use dcd_store::Store;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::connection::Limits;
use crate::{Activity, Api, Engine, EngineKind, Setup, server};
use nas::{Nas, Server, Who};

const SECRET: &str = "0123456789abcdef0123456789abcdef";
const API: &str = "/DownloadCenter/api/v1";
/// A session, as the page has it.
const CAROL: &str = "Cookie: NAS_SID=carol-1\r\nX-Requested-With: XMLHttpRequest\r\n";
const ALICE: &str = "Cookie: NAS_SID=alice-1\r\nX-Requested-With: XMLHttpRequest\r\n";

/// Carol is an administrator, alice may use Download Center, joe may not.
struct World {
    port: u16,
    auth: Auth,
    desk: Arc<Desk>,
    counted: Arc<Mutex<BTreeMap<String, usize>>>,
    stop: Option<oneshot::Sender<()>>,
    run: JoinHandle<io::Result<()>>,
    server: Server,
    nas: Nas,
}

/// Stands in for the task core.
#[derive(Default)]
struct Desk {
    engines: Mutex<Vec<Engine>>,
    hangs: AtomicBool,
    events: Mutex<Vec<(&'static str, Value)>>,
}

impl World {
    async fn new() -> World {
        World::with(|_| {}, Limits::default(), Duration::from_secs(5)).await
    }

    async fn attached(attach: impl FnOnce(&mut Api)) -> World {
        World::with(attach, Limits::default(), Duration::from_secs(5)).await
    }

    async fn with(attach: impl FnOnce(&mut Api), limits: Limits, patience: Duration) -> World {
        let nas = Nas::default();
        let server = Server::start(nas::sign_in).await;
        nas.listens(server.port, Who::Root);
        nas.register("DownloadCenter");
        nas.allow(&["alice"]);
        nas.write("proxy_auth", SECRET);
        nas.write("web/index.html", "<p>the page</p>");
        nas.write("web/js/app.js", "app();");
        std::fs::create_dir(nas.path("uploads")).unwrap();
        let store = Store::open(&nas.path("dc.db")).unwrap();
        let qts = Qts::new(nas.place(server.port));
        let secret = ProxySecret::load(&nas.root).unwrap();
        let auth = Auth::new(store, qts.clone(), secret, None);
        let desk = Arc::new(Desk::default());
        let counted = Arc::<Mutex<BTreeMap<String, usize>>>::default();
        let counter = counted.clone();
        let setup = Setup {
            auth: auth.clone(),
            qts,
            daemon: desk.clone(),
            version: "1.2.3",
            web: nas.path("web"),
            uploads: nas.path("uploads"),
            count: Some(Arc::new(move |name| {
                *counter.lock().unwrap().entry(name.to_owned()).or_default() += 1;
            })),
        };
        let api = Api::with(setup, attach);
        let listener = server::listen(0).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stop, stopped) = oneshot::channel();
        let stopped = async { drop(stopped.await) };
        let run = tokio::spawn(server::run_with(listener, api, stopped, patience, limits));
        World {
            port,
            auth,
            desk,
            counted,
            stop: Some(stop),
            run,
            server,
            nas,
        }
    }

    async fn connect(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.port)).await.unwrap()
    }

    /// Sends this, and takes what comes until the other side closes.
    async fn raw(&self, bytes: impl AsRef<[u8]>) -> Vec<u8> {
        let mut stream = self.connect().await;
        // An answer can come before everything is sent
        let _ = stream.write_all(bytes.as_ref()).await;
        rest(&mut stream).await
    }

    /// One request. `headers` are whole lines.
    async fn call(&self, who: &str, line: &str, body: &str) -> Reply {
        let (method, path) = line.split_once(' ').unwrap();
        let path = match path.strip_prefix('=') {
            Some(whole) => whole.to_owned(),
            None => format!("{API}{path}"),
        };
        let raw = self.raw(format!(
            "{method} {path} HTTP/1.1\r\nHost: nas\r\n{who}Content-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        ));
        Reply::read(&raw.await)
    }

    /// The headers of a program with a new token of this account.
    async fn token(&self, owner: &str, change: impl FnOnce(&mut Token)) -> String {
        let owner = Principal::pretend(owner, owner == "carol", Kind::Person);
        let made = self.auth.create_token(owner.session().unwrap(), |token| {
            token.name = "my secret bot".into();
            token.scopes = vec!["tasks:read".into()];
            change(token);
        });
        format!("Authorization: Bearer {}\r\n", made.await.unwrap().1)
    }

    /// What was counted since the last time: `name=1 other=2`.
    fn counted(&self) -> String {
        let counted = std::mem::take(&mut *self.counted.lock().unwrap());
        let list = counted.iter().map(|(name, n)| format!("{name}={n}"));
        list.collect::<Vec<_>>().join(" ")
    }

    fn events(&self) -> Vec<(&'static str, Value)> {
        std::mem::take(&mut self.desk.events.lock().unwrap())
    }
}

async fn rest(stream: &mut TcpStream) -> Vec<u8> {
    let mut read = Vec::new();
    let all = timeout(Duration::from_secs(30), stream.read_to_end(&mut read));
    // It may be cut off, but not left open
    let _ = all.await.expect("the connection stays open");
    read
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    /// The last one, without those that only say to go on.
    fn read(raw: &[u8]) -> Reply {
        let text = String::from_utf8_lossy(raw);
        let (head, body) = text
            .split_once("\r\n\r\n")
            .unwrap_or_else(|| panic!("no answer: {text:?}"));
        if head.starts_with("HTTP/1.1 100") {
            return Reply::read(body.as_bytes());
        }
        Reply {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            head: head.to_owned(),
            body: body.to_owned(),
        }
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("{}: {}", self.head, self.body))
    }

    /// `403 csrf`, or the status alone.
    fn short(&self) -> String {
        let code = serde_json::from_str::<Value>(&self.body).ok();
        let code = code.and_then(|body| body["error"]["code"].as_str().map(str::to_owned));
        match code {
            Some(code) => format!("{} {code}", self.status),
            None => self.status.to_string(),
        }
    }

    fn header(&self, name: &str) -> Option<&str> {
        let mut lines = self.head.lines().filter_map(|line| line.split_once(": "));
        let found = lines.find(|(found, _)| found.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value)
    }
}

impl crate::Daemon for Desk {
    fn is_alive(&self) -> bool {
        !self.hangs.load(Ordering::Relaxed)
    }

    fn engines(&self) -> Vec<Engine> {
        self.engines.lock().unwrap().clone()
    }

    fn settings(&self) -> Arc<Settings> {
        let mut settings = Settings::new(MemoryProfile::Normal, "/share/Download");
        settings.move_dir = "/share/Media".into();
        Arc::new(settings)
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        Arc::default()
    }

    fn activity(&self, sees: &dyn Fn(&str) -> bool) -> Activity {
        // carol downloads with 10, alice with 1
        let of = |owner, rate| if sees(owner) { rate } else { 0 };
        Activity {
            down: of("carol", 10) + of("alice", 1),
            up: 0,
            downloading: ["carol", "alice"]
                .iter()
                .filter(|owner| sees(owner))
                .count(),
        }
    }

    fn shown_folder(&self, _: &str, folder: &Path) -> String {
        let folder = folder.to_string_lossy();
        folder.strip_prefix("/share/").unwrap_or(&folder).to_owned()
    }

    fn find_folder(&self, _: &str, shown: &str) -> Option<PathBuf> {
        ["Download", "Media"]
            .contains(&shown)
            .then(|| Path::new("/share").join(shown))
    }

    fn download_folder(&self, account: &str) -> PathBuf {
        Path::new("/share/homes").join(account).join("Download")
    }

    fn emit(&self, kind: &'static str, _: &str, data: Value) {
        self.events.lock().unwrap().push((kind, data));
    }
}

fn an_engine(name: &'static str, kind: EngineKind, up: bool) -> Engine {
    Engine {
        name,
        kind,
        up,
        caps: Default::default(),
    }
}
