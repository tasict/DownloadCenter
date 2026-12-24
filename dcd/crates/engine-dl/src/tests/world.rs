//! Servers that do what a test wants, and an engine that downloads from them.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::ops::Deref;
use std::os::unix::fs::PermissionsExt;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::{fs, io};

use dcd_engine::{Add, Command, State, Status};
use dcd_net::{Caller, Lookup, Net, Proxies, Roots};
use rustls::ServerConfig;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};
use tokio_rustls::TlsAcceptor;

use super::fake::Fake;
use crate::engine::{Desk, Patience, Tools, Watch};
use crate::hosts::KnownHosts;
use crate::issuers::{Fetch, Issuers};
use crate::route::{Router, Terms};
use crate::sidecar::{DcDl, Sidecar};

/// Bytes that look random and are the same in every run.
pub fn noise(length: usize, seed: u64) -> Arc<Vec<u8>> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let words = std::iter::from_fn(|| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        Some(x.wrapping_mul(0x2545_f491_4f6c_dd1d).to_le_bytes())
    });
    Arc::new(words.flatten().take(length).collect())
}

/// A folder that goes away with the test.
pub struct Scratch(PathBuf, bool);

impl Scratch {
    pub fn new() -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("dl{}-{n}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Scratch(path, true)
    }

    /// The same one, which stays with somebody else.
    pub fn at(path: impl Into<PathBuf>) -> Scratch {
        Scratch(path.into(), false)
    }

    pub fn text(&self) -> String {
        self.0.to_str().unwrap().to_owned()
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if self.1 {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

// Servers

#[derive(Clone, Debug)]
pub struct Asked {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
}

impl Asked {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map_or("", |(_, v)| v)
    }

    /// The first and the last byte of the range that is asked for.
    pub fn range(&self) -> Option<(usize, Option<usize>)> {
        let (from, to) = self
            .header("Range")
            .strip_prefix("bytes=")?
            .split_once('-')?;
        Some((from.parse().ok()?, to.parse().ok()))
    }
}

/// What a server does with a request.
#[derive(Clone, Default)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub data: Arc<Vec<u8>>,
    /// The part of `data` that is sent.
    pub from: usize,
    pub to: usize,
    /// Says nothing about the length.
    pub no_length: bool,
    /// After each 64 KiB.
    pub delay: Duration,
    /// Closes the connection after so many bytes.
    pub cut: Option<usize>,
    /// Sends nothing more after so many bytes, and keeps the connection.
    pub stall: Option<usize>,
}

impl Answer {
    pub fn new(status: u16, data: impl Into<Vec<u8>>) -> Answer {
        let data = Arc::new(data.into());
        Answer {
            status,
            to: data.len(),
            data,
            ..Answer::default()
        }
    }

    pub fn with(mut self, name: &str, value: impl Into<String>) -> Answer {
        self.headers.push((name.to_owned(), value.into()));
        self
    }

    pub fn redirect(to: impl Into<String>) -> Answer {
        Answer::new(302, "").with("Location", to)
    }
}

type Handler = Arc<dyn Fn(&Asked) -> Answer + Send + Sync>;

#[derive(Default)]
struct Counts {
    seen: Mutex<Vec<Asked>>,
    active: AtomicUsize,
    most: AtomicUsize,
    connections: AtomicUsize,
}

pub struct Server {
    pub at: SocketAddr,
    scheme: &'static str,
    counts: Arc<Counts>,
    /// Ends the server and its connections when it goes away.
    _running: JoinSet<()>,
}

impl Server {
    pub async fn start(handler: impl Fn(&Asked) -> Answer + Send + Sync + 'static) -> Server {
        Server::with("127.0.0.1:0", None, Arc::new(handler)).await
    }

    pub async fn https(
        config: Arc<ServerConfig>,
        handler: impl Fn(&Asked) -> Answer + Send + Sync + 'static,
    ) -> Server {
        Server::with("127.0.0.1:0", Some(config), Arc::new(handler)).await
    }

    /// Another one at this address.
    pub async fn at(
        at: &str,
        handler: impl Fn(&Asked) -> Answer + Send + Sync + 'static,
    ) -> Server {
        Server::with(at, None, Arc::new(handler)).await
    }

    async fn with(at: &str, tls: Option<Arc<ServerConfig>>, handler: Handler) -> Server {
        let listener = TcpListener::bind(at).await.unwrap();
        let at = listener.local_addr().unwrap();
        let counts = Arc::new(Counts::default());
        let scheme = if tls.is_some() { "https" } else { "http" };
        let shared = counts.clone();
        let mut running = JoinSet::new();
        running.spawn(async move {
            let mut connections = JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                while connections.try_join_next().is_some() {}
                shared.connections.fetch_add(1, Ordering::SeqCst);
                let (tls, handler, counts) = (tls.clone(), handler.clone(), shared.clone());
                connections.spawn(async move {
                    match tls {
                        None => converse(stream, handler, &counts).await,
                        Some(config) => {
                            let stream = TlsAcceptor::from(config).accept(stream).await?;
                            converse(stream, handler, &counts).await
                        }
                    }
                });
            }
        });
        Server {
            at,
            scheme,
            counts,
            _running: running,
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}://{}{path}", self.scheme, self.at)
    }

    /// The requests so far.
    pub fn seen(&self) -> Vec<Asked> {
        self.counts.seen.lock().unwrap().clone()
    }

    pub fn forget(&self) {
        self.counts.seen.lock().unwrap().clear();
    }

    /// The ranges asked for so far, without those for the whole file.
    pub fn ranges(&self) -> Vec<String> {
        let all = self
            .seen()
            .into_iter()
            .map(|a| a.header("Range").to_owned());
        all.filter(|r| !r.is_empty() && r != "bytes=0-").collect()
    }

    /// Whether something was asked for, and never the first byte.
    pub fn only_resumed(&self) -> bool {
        let seen = self.seen();
        let later = |a: &Asked| a.range().is_some_and(|(from, _)| from > 0);
        !seen.is_empty() && seen.iter().all(later)
    }

    /// The connections so far.
    pub fn connections(&self) -> usize {
        self.counts.connections.load(Ordering::SeqCst)
    }

    /// The most answers it was giving at the same time.
    pub fn most(&self) -> usize {
        self.counts.most.load(Ordering::SeqCst)
    }
}

async fn converse(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    handler: Handler,
    counts: &Counts,
) -> io::Result<()> {
    let mut stream = BufReader::new(stream);
    while let Some(asked) = read_request(&mut stream).await? {
        counts.seen.lock().unwrap().push(asked.clone());
        let active = counts.active.fetch_add(1, Ordering::SeqCst) + 1;
        counts.most.fetch_max(active, Ordering::SeqCst);
        let result = say(&mut stream, &asked, handler(&asked)).await;
        counts.active.fetch_sub(1, Ordering::SeqCst);
        if !result? || asked.header("Connection") == "close" {
            break;
        }
    }
    stream.shutdown().await
}

pub async fn read_request(
    stream: &mut (impl AsyncBufReadExt + Unpin),
) -> io::Result<Option<Asked>> {
    let mut line = String::new();
    if stream.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    let mut words = line.split_whitespace().map(str::to_owned);
    let mut asked = Asked {
        method: words.next().unwrap_or_default(),
        path: words.next().unwrap_or_default(),
        headers: Vec::new(),
    };
    loop {
        line.clear();
        stream.read_line(&mut line).await?;
        match line.trim_end().split_once(':') {
            Some((name, value)) => asked
                .headers
                .push((name.to_owned(), value.trim().to_owned())),
            None => return Ok(Some(asked)),
        }
    }
}

/// Whether the connection can go on.
async fn say(
    stream: &mut (impl AsyncWrite + Unpin),
    asked: &Asked,
    answer: Answer,
) -> io::Result<bool> {
    let mut head = format!("HTTP/1.1 {} Whatever\r\n", answer.status);
    for (name, value) in &answer.headers {
        head += &format!("{name}: {value}\r\n");
    }
    let given = |name: &str| {
        answer
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case(name))
    };
    if answer.no_length {
        head += "Transfer-Encoding: chunked\r\n";
    } else if !given("Content-Length") {
        head += &format!("Content-Length: {}\r\n", answer.to - answer.from);
    }
    stream.write_all((head + "\r\n").as_bytes()).await?;
    if asked.method == "HEAD" {
        return Ok(true);
    }
    let body = &answer.data[answer.from..answer.to];
    let end = answer
        .cut
        .or(answer.stall)
        .unwrap_or(body.len())
        .min(body.len());
    for part in body[..end].chunks(64 << 10) {
        if answer.no_length {
            stream
                .write_all(format!("{:x}\r\n", part.len()).as_bytes())
                .await?;
        }
        stream.write_all(part).await?;
        if answer.no_length {
            stream.write_all(b"\r\n").await?;
        }
        stream.flush().await?;
        if !answer.delay.is_zero() {
            sleep(answer.delay).await;
        }
    }
    if answer.cut.is_some() {
        return Ok(false);
    }
    if answer.stall.is_some() {
        std::future::pending::<()>().await;
    }
    if answer.no_length {
        stream.write_all(b"0\r\n\r\n").await?;
    }
    stream.flush().await?;
    Ok(true)
}

/// A file on a server, with or without parts.
#[derive(Clone, Default)]
pub struct File {
    pub data: Arc<Vec<u8>>,
    pub etag: String,
    pub ranges: bool,
    pub no_length: bool,
    /// Answers everything with this status.
    pub status: u16,
    /// Answers everything with a web page.
    pub page: bool,
    pub delay: Duration,
    /// Holds back the last MiB. A download that is to be stopped in the middle
    /// could be complete before the test gets to that.
    pub held: bool,
}

pub const DATE: &str = "Mon, 02 Jan 2006 15:04:05 GMT";

impl File {
    pub fn answer(&self, asked: &Asked) -> Answer {
        if self.status != 0 {
            return Answer::new(self.status, "");
        }
        if self.page {
            return Answer::new(200, "<html><title>Quota exceeded</title></html>")
                .with("Content-Type", "text/html; charset=utf-8");
        }
        if asked.header("Accept-Encoding") != "identity" {
            return Answer::new(400, "expected identity encoding");
        }
        let mut answer = Answer {
            status: 200,
            data: self.data.clone(),
            to: self.data.len(),
            no_length: self.no_length,
            delay: self.delay,
            ..Answer::default()
        }
        .with("Last-Modified", DATE);
        if !self.etag.is_empty() {
            answer = answer.with("ETag", &self.etag);
        }
        if !self.ranges {
            return self.hold(answer);
        }
        answer = answer.with("Accept-Ranges", "bytes");
        let condition = asked.header("If-Range");
        let tag = if self.etag.is_empty() {
            DATE
        } else {
            &self.etag
        };
        let answer = match asked.range() {
            Some((from, to)) if condition.is_empty() || condition == tag => {
                let size = self.data.len();
                answer.status = 206;
                answer.from = from.min(size);
                answer.to = to.map_or(size, |to| (to + 1).min(size));
                let range = format!("bytes {from}-{}/{size}", answer.to.max(1) - 1);
                answer.with("Content-Range", range)
            }
            _ => answer,
        };
        self.hold(answer)
    }

    fn hold(&self, mut answer: Answer) -> Answer {
        let end = self.data.len().saturating_sub(1 << 20);
        if self.held && answer.to > end {
            answer.stall = Some(end.saturating_sub(answer.from));
        }
        answer
    }
}

/// A server with one file, which can change.
pub struct FileServer {
    server: Server,
    file: Arc<Mutex<File>>,
}

impl FileServer {
    pub async fn start(file: File) -> FileServer {
        FileServer::with(None, file).await
    }

    pub async fn https(config: Arc<ServerConfig>, file: File) -> FileServer {
        FileServer::with(Some(config), file).await
    }

    async fn with(tls: Option<Arc<ServerConfig>>, file: File) -> FileServer {
        let file = Arc::new(Mutex::new(file));
        let shared = file.clone();
        let handler: Handler = Arc::new(move |asked: &Asked| shared.lock().unwrap().answer(asked));
        FileServer {
            server: Server::with("127.0.0.1:0", tls, handler).await,
            file,
        }
    }

    pub fn change(&self, change: impl FnOnce(&mut File)) {
        change(&mut self.file.lock().unwrap());
    }
}

impl Deref for FileServer {
    type Target = Server;
    fn deref(&self) -> &Server {
        &self.server
    }
}

/// An HTTP proxy that fetches what it is asked for from wherever it says.
/// Without `tunnels` it refuses `CONNECT`, else it leads every tunnel to that
/// address.
pub async fn http_proxy(tunnels: Option<SocketAddr>) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    http_proxy_with(tunnels, None).await
}

/// One that opens tunnels to port 443 only, like many, and leads them to
/// `https`. The rest it fetches from `http`, whatever the address.
pub async fn strict_http_proxy(
    https: SocketAddr,
    http: SocketAddr,
) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    http_proxy_with(Some(https), Some(http)).await
}

async fn http_proxy_with(
    tunnels: Option<SocketAddr>,
    plain: Option<SocketAddr>,
) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                while let Some(asked) = read_request(&mut stream).await? {
                    let host = asked.header("Host");
                    log.lock()
                        .unwrap()
                        .push(format!("{} {} {host}", asked.method, asked.path));
                    if asked.method == "CONNECT" {
                        let open = plain.is_none() || asked.path.ends_with(":443");
                        let Some(to) = tunnels.filter(|_| open) else {
                            let no = "HTTP/1.1 403 No\r\nContent-Length: 0\r\n\r\n";
                            stream.write_all(no.as_bytes()).await?;
                            continue;
                        };
                        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
                        let mut to = TcpStream::connect(to).await?;
                        tokio::io::copy_bidirectional(&mut stream, &mut to).await?;
                        return Ok(());
                    }
                    relay(&mut stream, &asked, plain).await?;
                }
                io::Result::Ok(())
            });
        }
    });
    (at, seen)
}

/// A SOCKS5 proxy that notes the targets and leads them all to one address.
pub async fn socks_proxy(to: SocketAddr) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                stream.read_exact(&mut [0; 3]).await?;
                stream.write_all(&[5, 0]).await?;
                let mut head = [0; 4];
                stream.read_exact(&mut head).await?;
                let host = if head[3] == 1 {
                    std::net::Ipv4Addr::from(stream.read_u32().await?).to_string()
                } else {
                    let mut name = vec![0; stream.read_u8().await?.into()];
                    stream.read_exact(&mut name).await?;
                    String::from_utf8(name).unwrap()
                };
                let port = stream.read_u16().await?;
                log.lock().unwrap().push(format!("{host}:{port}"));
                stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                let mut to = TcpStream::connect(to).await?;
                tokio::io::copy_bidirectional(&mut stream, &mut to).await
            });
        }
    });
    (at, seen)
}

async fn relay(
    stream: &mut (impl AsyncWrite + Unpin),
    asked: &Asked,
    to: Option<SocketAddr>,
) -> io::Result<()> {
    let next = asked.header("X-Next");
    if !next.is_empty() && !asked.path.contains("127.0.0.1") {
        let answer = Answer::redirect(next);
        say(stream, asked, answer).await?;
        return Ok(());
    }
    let rest = asked.path.strip_prefix("http://").unwrap_or_default();
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut to = match to {
        Some(to) => TcpStream::connect(to).await?,
        None => TcpStream::connect(host).await?,
    };
    let mut head = format!("{} /{path} HTTP/1.1\r\nConnection: close\r\n", asked.method);
    for (name, value) in &asked.headers {
        head += &format!("{name}: {value}\r\n");
    }
    to.write_all((head + "\r\n").as_bytes()).await?;
    tokio::io::copy(&mut to, stream).await?;
    Err(io::ErrorKind::ConnectionAborted.into())
}

/// An FTP server with `file.bin` for one account.
pub struct Ftp {
    pub at: SocketAddr,
    /// Where the transfers began.
    pub rests: Arc<Mutex<Vec<usize>>>,
}

impl Ftp {
    pub async fn start(data: Arc<Vec<u8>>, user: &'static str, password: &'static str) -> Ftp {
        Ftp::with(data, user, password, true).await
    }

    /// One that sends the file and then never says that this was all.
    pub async fn unfinished(data: Arc<Vec<u8>>) -> Ftp {
        Ftp::with(data, "u", "p", false).await
    }

    async fn with(
        data: Arc<Vec<u8>>,
        user: &'static str,
        password: &'static str,
        finishes: bool,
    ) -> Ftp {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let rests = Arc::new(Mutex::new(Vec::new()));
        let log = rests.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (data, log) = (data.clone(), log.clone());
                tokio::spawn(ftp(stream, data, user, password, finishes, log));
            }
        });
        Ftp { at, rests }
    }
}

async fn ftp(
    stream: TcpStream,
    data: Arc<Vec<u8>>,
    user: &str,
    password: &str,
    finishes: bool,
    rests: Arc<Mutex<Vec<usize>>>,
) -> io::Result<()> {
    let mut stream = BufReader::new(stream);
    stream.write_all(b"220 test\r\n").await?;
    let (mut name, mut known, mut rest) = (String::new(), false, 0);
    let mut passive = None;
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let (command, argument) = line
            .trim_end()
            .split_once(' ')
            .unwrap_or((line.trim_end(), ""));
        let reply = match command.to_uppercase().as_str() {
            "USER" => {
                argument.clone_into(&mut name);
                "331 password".to_owned()
            }
            "PASS" => {
                known = name == user && argument == password;
                (if known {
                    "230 ok"
                } else {
                    "530 login incorrect"
                })
                .to_owned()
            }
            "PWD" => "257 \"/\"".to_owned(),
            "CWD" => "250 ok".to_owned(),
            "TYPE" => "200 ok".to_owned(),
            "SIZE" if known && argument == "file.bin" => format!("213 {}", data.len()),
            "MDTM" => "213 20200102030405".to_owned(),
            "REST" => {
                rest = argument.parse().unwrap();
                rests.lock().unwrap().push(rest);
                "350 ok".to_owned()
            }
            "EPSV" => {
                let listener = TcpListener::bind("127.0.0.1:0").await?;
                let port = listener.local_addr()?.port();
                passive = Some(listener);
                format!("229 Entering Extended Passive Mode (|||{port}|)")
            }
            "RETR" if known && argument == "file.bin" => {
                stream.write_all(b"150 sending\r\n").await?;
                let (mut to, _) = passive.take().unwrap().accept().await?;
                let _ = to.write_all(&data[rest..]).await;
                rest = 0;
                drop(to);
                if !finishes {
                    stream.read_to_end(&mut Vec::new()).await?;
                    return Ok(());
                }
                "226 done".to_owned()
            }
            "SIZE" | "RETR" => "550 no".to_owned(),
            "QUIT" => "221 bye".to_owned(),
            _ => "502 not implemented".to_owned(),
        };
        stream.write_all(format!("{reply}\r\n").as_bytes()).await?;
    }
}

/// Reads all a client sends and never answers.
pub async fn silent_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move { stream.read_to_end(&mut Vec::new()).await });
        }
    });
    at
}

// The engine

/// The dc-dl of the tests, `None` when there is none.
pub fn dcdl() -> Option<PathBuf> {
    let path = std::env::var_os("DC_DL").map(PathBuf::from);
    if path.is_none() {
        eprintln!("skipped: DC_DL is not set");
    }
    path
}

/// The addresses of the NAS of the tests.
const OWN: [&str; 2] = ["127.0.0.1", "10.77.0.1"];

/// Knows these names only.
fn knowing(names: &[(&str, &[&str])]) -> Lookup {
    let ip = |a: &&str| a.parse::<IpAddr>().unwrap();
    let names: HashMap<String, Vec<IpAddr>> = names
        .iter()
        .map(|(name, list)| ((*name).to_owned(), list.iter().map(ip).collect()))
        .collect();
    Arc::new(move |host| {
        let found = names.get(&host).cloned();
        let found = found.ok_or_else(|| io::Error::other("no such host"));
        Box::pin(std::future::ready(found))
    })
}

fn net_with(lookup: Lookup, authorities: &Path) -> Net {
    let own = || Ok(OWN.iter().map(|a| a.parse().unwrap()).collect());
    Net::with(Roots::load(authorities), lookup, Arc::new(own))
}

pub fn net(names: &[(&str, &[&str])]) -> Net {
    net_with(knowing(names), Path::new("/nonexistent"))
}

/// How the engine of a test differs from the real one.
#[derive(Default)]
pub struct Setup {
    pub patience: Option<Patience>,
    /// The package's list of authorities.
    pub authorities: Option<String>,
    pub names: Vec<(&'static str, &'static [&'static str])>,
    /// In place of `names`.
    pub lookup: Option<Lookup>,
    pub proxies: Option<Proxies>,
    pub issuers: Option<Fetch>,
    pub watch: Option<Watch>,
    /// Plays dc-dl.
    pub fake: Option<Fake>,
    /// What dc-dl is started as, when not as `$DC_DL` in every way.
    pub start: Option<Box<dyn FnOnce(DcDl) -> DcDl + Send>>,
    /// In place of `$DC_DL`.
    pub binary: Option<PathBuf>,
    /// The data folder, to begin where another one ended.
    pub home: Option<Scratch>,
}

pub struct Rig {
    pub engine: Arc<Desk>,
    pub home: Scratch,
    pub logs: Arc<Mutex<Vec<String>>>,
    pub fake: Option<Fake>,
}

/// The one a test gets when it does not say more. A connection is tried again
/// sooner than in real life.
pub fn patience() -> Patience {
    Patience {
        reconnect: Duration::from_millis(100),
        tick: Duration::from_millis(100),
        ..Patience::default()
    }
}

impl Setup {
    /// The data folder of a package, and dc-dl for it.
    pub fn lay_out(&mut self) -> Option<(Scratch, Net, DcDl)> {
        let home = self.home.take().unwrap_or_else(Scratch::new);
        fs::create_dir_all(home.join("logs")).unwrap();
        let list = home.join("cacert.pem");
        if let Some(authorities) = self.authorities.take() {
            fs::write(&list, authorities).unwrap();
        }
        let lookup = self.lookup.take().unwrap_or_else(|| knowing(&self.names));
        let net = net_with(lookup, &list);
        let binary = match (&self.fake, self.binary.take()) {
            (Some(_), _) => PathBuf::new(),
            (None, Some(binary)) => binary,
            (None, None) => dcdl()?,
        };
        let dcdl = DcDl::new(&binary, &home, net.clone(), false, true);
        let dcdl = match self.start.take() {
            Some(change) => change(dcdl),
            None => dcdl,
        };
        Some((home, net, dcdl))
    }
}

impl Rig {
    /// With the real dc-dl; `None` when there is none.
    pub async fn start(mut setup: Setup) -> Option<Rig> {
        let (home, net, dcdl) = setup.lay_out()?;
        if let Some(proxies) = setup.proxies {
            net.set_proxies(proxies);
        }
        let patience = setup.patience.unwrap_or_else(patience);
        let logs = Arc::new(Mutex::new(Vec::new()));
        let log = logs.clone();
        let sidecar = match &setup.fake {
            Some(fake) => Sidecar::attached(fake.health(), patience.answer),
            None => Sidecar::start(dcdl, patience.runs, patience.program, patience.answer),
        };
        let issuers = setup
            .issuers
            .map_or_else(|| Issuers::new(net.clone()), Issuers::with);
        let engine = Desk::new(Tools {
            sidecar,
            router: Router(net.clone()),
            issuers,
            hosts: KnownHosts::new(home.join("ssh_known_hosts")),
            patience,
            connections: 4,
            task_log: Arc::new(move |_, line| log.lock().unwrap().push(line.to_owned())),
            watch: setup.watch,
        });
        Some(Rig {
            engine: Arc::new(engine),
            home,
            logs,
            fake: setup.fake,
        })
    }

    /// The number of the process of dc-dl.
    pub fn pid(&self) -> u32 {
        let file = self.home.join("run/dc-dl.pid");
        fs::read_to_string(file).unwrap().trim().parse().unwrap()
    }

    pub fn logs(&self) -> Vec<String> {
        self.logs.lock().unwrap().clone()
    }

    pub async fn add(&self, add: Add) {
        self.engine.add(add, admin()).await.unwrap();
    }

    /// Adds a task and starts it.
    pub async fn run(&self, add: Add) {
        let id = add.hash.clone();
        self.add(add).await;
        self.resume(&id).await;
    }

    pub async fn resume(&self, id: &str) {
        self.engine.command(id, Command::Resume).await.unwrap();
    }

    pub async fn pause(&self, id: &str) {
        self.engine.command(id, Command::Pause).await.unwrap();
    }

    pub fn status(&self, id: &str) -> Status {
        Arc::unwrap_or_clone(self.engine.status(id).unwrap())
    }

    /// Waits until a task is in this state.
    pub async fn wait(&self, id: &str, state: State) -> Status {
        let begun = Instant::now();
        loop {
            let status = self.status(id);
            if status.state == state {
                return status;
            }
            let failed = status.state == State::Error;
            assert!(!failed, "{} {}", status.error_code, status.error_message);
            let late = begun.elapsed() > Duration::from_secs(40);
            assert!(!late, "waiting for {state:?}: {status:?}");
            sleep(Duration::from_millis(10)).await;
        }
    }

    pub async fn complete(&self, id: &str) -> Status {
        self.wait(id, State::Complete).await
    }

    pub async fn error(&self, id: &str) -> (String, String) {
        let status = self.wait(id, State::Error).await;
        (status.error_code, status.error_message)
    }

    /// Waits until this many bytes are there.
    pub async fn reach(&self, id: &str, bytes: i64) {
        eventually("progress", || {
            let status = self.status(id);
            assert_ne!(status.state, State::Error, "{}", status.error_message);
            status.completed > bytes
        })
        .await;
    }
}

pub async fn eventually(what: &str, mut is_so: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !is_so() {
        let late = begun.elapsed() > Duration::from_secs(40);
        assert!(!late, "waited too long for: {what}");
        sleep(Duration::from_millis(10)).await;
    }
}

pub fn admin() -> Terms {
    Terms {
        caller: Caller::Session { admin: true },
        proxy: String::new(),
        imported: false,
    }
}

pub fn add(id: &str, url: impl Into<String>, dir: &Scratch) -> Add {
    Add {
        hash: id.to_owned(),
        urls: vec![url.into()],
        dir: dir.text(),
        ..Add::default()
    }
}

pub fn check(path: impl AsRef<Path>, data: &[u8]) {
    let path = path.as_ref();
    let got = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let first = got.iter().zip(data).position(|(a, b)| a != b);
    assert!(
        got == data,
        "{}: {} bytes instead of {}, the first difference at {first:?}",
        path.display(),
        got.len(),
        data.len()
    );
}

/// Runs a test that uses several threads, like the daemon.
pub fn run(test: impl Future<Output = Option<()>>) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let test = AssertUnwindSafe(|| runtime.block_on(test));
    let result = std::panic::catch_unwind(test);
    // A test that failed can have left a write that never ends
    runtime.shutdown_timeout(Duration::from_secs(10));
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
