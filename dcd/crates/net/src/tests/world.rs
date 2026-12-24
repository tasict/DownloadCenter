//! What the tests connect to: names and addresses that exist only here, and
//! servers and proxies on the loopback network that note what they are asked.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dcd_compat::url::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::proxy::{Profile, Proxies, ProxyKind};
use crate::{Caller, ErrorKind, Net, Purpose, Request, Roots};

pub fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

/// The addresses of the NAS of the tests.
pub const OWN: [&str; 4] = ["127.0.0.1", "::1", "10.77.0.1", "fd77::1"];

/// A `Net` that knows only these names. The second value counts how often it
/// asked.
pub fn net_with(roots: Roots, names: &[(&str, &[&str])]) -> (Net, Arc<AtomicUsize>) {
    let names: HashMap<String, Vec<IpAddr>> = names
        .iter()
        .map(|(name, list)| ((*name).to_owned(), list.iter().map(|a| ip(a)).collect()))
        .collect();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let lookup = move |host: String| {
        count.fetch_add(1, Ordering::SeqCst);
        let found = names
            .get(&host)
            .cloned()
            .ok_or_else(|| io::Error::other("no such host"));
        Box::pin(std::future::ready(found)) as crate::LookupFuture
    };
    let own = || Ok(OWN.iter().map(|a| ip(a)).collect());
    (Net::with(roots, Arc::new(lookup), Arc::new(own)), asked)
}

pub fn no_roots() -> Roots {
    Roots::load(Path::new("/nonexistent"))
}

pub fn net(names: &[(&str, &[&str])]) -> Net {
    net_with(no_roots(), names).0
}

/// A profile with the id "p" for a proxy given as a URL. What such a URL can say
/// wrong ends where a setting would: there is no kind, or no host.
pub fn profile(url: &str) -> Result<Profile, ErrorKind> {
    let url = Url::parse(url).map_err(|_| ErrorKind::BadProxy)?;
    let kind = match url.scheme.as_str() {
        "http" => ProxyKind::Http,
        "socks5" => ProxyKind::Socks5,
        "socks5h" => ProxyKind::Socks5RemoteDns,
        _ => return Err(ErrorKind::BadProxy),
    };
    let user = url.user.clone().unwrap_or_default();
    Ok(Profile {
        id: "p".into(),
        name: "P".into(),
        kind,
        host: url.hostname().into_owned(),
        port: url.port().parse().unwrap_or_default(),
        user: String::from_utf8(user.name).unwrap(),
        password: String::from_utf8(user.password.unwrap_or_default()).unwrap(),
        sites: String::new(),
        no_proxy: String::new(),
        for_users: true,
    })
}

/// Everything goes through this proxy.
pub fn all_through(profile: Profile) -> Proxies {
    Proxies {
        default: profile.id.clone(),
        notifications: profile.id.clone(),
        profiles: vec![profile],
        required_for_users: false,
    }
}

pub const OPEN: Caller = Caller::Session { admin: true };
pub const GUARDED: Caller = Caller::Session { admin: false };

/// A request that ends up under the open rules or under the guard.
pub fn get(url: impl AsRef<[u8]>, caller: Caller) -> Request {
    let request = Request::get(url, caller, Purpose::Notification).unwrap();
    request.timeout(Duration::from_secs(5))
}

pub fn get_strict(url: impl AsRef<[u8]>) -> Request {
    Request::get(url, OPEN, Purpose::Plugin)
        .unwrap()
        .timeout(Duration::from_secs(5))
}

/// A server on 127.0.0.1, or a proxy, and what it was asked.
pub struct Server {
    pub at: SocketAddr,
    seen: Arc<Mutex<Vec<String>>>,
    connections: Arc<AtomicUsize>,
}

/// One connection to a [`Server`].
pub struct Visit {
    pub stream: BufReader<TcpStream>,
    seen: Arc<Mutex<Vec<String>>>,
    /// The number of this connection, from 0.
    pub number: usize,
}

impl Server {
    pub async fn start<F>(answer: impl Fn(Visit) -> F + Send + 'static) -> Server
    where
        F: Future<Output = io::Result<()>> + Send + 'static,
    {
        Server::on("127.0.0.1:0", answer).await
    }

    pub async fn on<F>(at: &str, answer: impl Fn(Visit) -> F + Send + 'static) -> Server
    where
        F: Future<Output = io::Result<()>> + Send + 'static,
    {
        let listener = TcpListener::bind(at).await.unwrap();
        let at = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::new(AtomicUsize::new(0));
        let (log, count) = (seen.clone(), connections.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let number = count.fetch_add(1, Ordering::SeqCst);
                let visit = Visit {
                    stream: BufReader::new(stream),
                    seen: log.clone(),
                    number,
                };
                tokio::spawn(answer(visit));
            }
        });
        Server {
            at,
            seen,
            connections,
        }
    }

    /// Answers every request on a connection with this text.
    pub async fn saying(answer: &'static str) -> Server {
        Server::start(move |mut visit| async move {
            while visit.request().await? {
                visit.say(answer).await?;
            }
            Ok(())
        })
        .await
    }

    /// An HTTP proxy that opens tunnels to `backend`, whatever the target, or
    /// refuses them. Requests it reads itself get the answer "proxied".
    pub async fn http_proxy(backend: Option<SocketAddr>) -> Server {
        Server::start(move |mut visit| async move {
            while visit.request().await? {
                let asked = visit.last();
                match backend {
                    _ if !asked.starts_with("CONNECT ") => visit.say(PROXIED).await?,
                    None => {
                        visit
                            .say("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                            .await?
                    }
                    Some(backend) => {
                        let mut to = TcpStream::connect(backend).await?;
                        visit
                            .say("HTTP/1.1 200 Connection established\r\n\r\n")
                            .await?;
                        let _ = tokio::io::copy_bidirectional(&mut visit.stream, &mut to).await;
                        return Ok(());
                    }
                }
            }
            Ok(())
        })
        .await
    }

    /// A SOCKS5 proxy that notes the target and connects to `backend`, or
    /// refuses with reply 2.
    pub async fn socks_proxy(backend: Option<SocketAddr>) -> Server {
        Server::start(move |mut visit| async move {
            visit.socks_target().await?;
            let Some(backend) = backend else {
                return visit
                    .stream
                    .write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0])
                    .await;
            };
            let mut to = TcpStream::connect(backend).await?;
            visit
                .stream
                .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
                .await?;
            let _ = tokio::io::copy_bidirectional(&mut visit.stream, &mut to).await;
            Ok(())
        })
        .await
    }

    pub fn url(&self, scheme: &str) -> String {
        format!("{scheme}://{}", self.at)
    }

    /// The first lines and hosts of the requests so far, and forgets them.
    pub fn seen(&self) -> Vec<String> {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }

    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

pub const PROXIED: &str = "HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nproxied";
pub const HELLO: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";

impl Visit {
    pub fn note(&self, what: impl Into<String>) {
        self.seen.lock().unwrap().push(what.into());
    }

    fn last(&self) -> String {
        self.seen
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }

    pub async fn say(&mut self, text: &str) -> io::Result<()> {
        self.stream.write_all(text.as_bytes()).await
    }

    /// Reads a request and notes it as one text with its lines; false at the end
    /// of the connection.
    pub async fn request(&mut self) -> io::Result<bool> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            match self.stream.read_u8().await {
                Ok(c) => head.push(c),
                Err(_) => return Ok(false),
            }
        }
        let head = String::from_utf8_lossy(&head).trim_end().to_owned();
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "));
        let mut body = vec![0; length.map_or(0, |n| n.parse().unwrap())];
        self.stream.read_exact(&mut body).await?;
        let body = String::from_utf8_lossy(&body).into_owned();
        self.note(if body.is_empty() {
            head
        } else {
            format!("{head}\r\n\r\n{body}")
        });
        Ok(true)
    }

    async fn bytes(&mut self, n: usize) -> io::Result<Vec<u8>> {
        let mut out = vec![0; n];
        self.stream.read_exact(&mut out).await?;
        Ok(out)
    }

    /// Goes through the greeting, asks for a login when one is offered, and
    /// notes each message in hexadecimal and the target.
    pub async fn socks_target(&mut self) -> io::Result<()> {
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let mut hello = self.bytes(2).await?;
        hello.extend(self.bytes(hello[1].into()).await?);
        let mut got = vec![hex(&hello)];
        if hello.len() > 3 {
            self.stream.write_all(&[5, 2]).await?;
            let mut login = self.bytes(2).await?;
            login.extend(self.bytes(login[1].into()).await?);
            let password = self.stream.read_u8().await?;
            login.push(password);
            login.extend(self.bytes(password.into()).await?);
            got.push(hex(&login));
            self.stream.write_all(&[1, 0]).await?;
        } else {
            self.stream.write_all(&[5, 0]).await?;
        }
        let mut target = self.bytes(4).await?;
        let len = match target[3] {
            1 => 4,
            4 => 16,
            _ => {
                let len = self.stream.read_u8().await?;
                target.push(len);
                len.into()
            }
        };
        let from = target.len();
        target.extend(self.bytes(len + 2).await?);
        let port = u16::from_be_bytes([target[from + len], target[from + len + 1]]);
        let host = &target[from..from + len];
        let host = match target[3] {
            1 => IpAddr::from(<[u8; 4]>::try_from(host).unwrap()).to_string(),
            4 => IpAddr::from(<[u8; 16]>::try_from(host).unwrap()).to_string(),
            _ => format!("name:{}", String::from_utf8_lossy(host)),
        };
        got.push(hex(&target));
        self.note(format!("{host}:{port}\n{}", got.join("\n")));
        Ok(())
    }
}

/// The first line of each request.
pub fn firsts(seen: &[String]) -> Vec<&str> {
    seen.iter().filter_map(|s| s.lines().next()).collect()
}
