//! What the tests connect to: a proxy on the loopback network that plays every
//! site itself. The names lead to addresses that are public, and that nothing
//! ever connects to.

use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dcd_net::{LookupFuture, Net, Profile, Proxies, ProxyKind, Roots};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use super::pki::{Authority, VALID, trusting};

/// What the servers of the other test helpers say.
pub const HELLO: &str = "";

/// The sites with a certificate. Every other name can be found too, except
/// under `.invalid`.
const SITES: [&str; 4] = [
    "*.example.org",
    "*.example.net",
    "archive.org",
    "torrent.fedoraproject.org",
];

/// A request as it arrived.
#[derive(Clone, Debug, Default)]
pub struct Asked {
    pub https: bool,
    /// Where the proxy was told to connect to.
    pub to: String,
    pub host: String,
    pub target: String,
    /// The names in lower case.
    pub headers: Vec<(String, String)>,
}

impl Asked {
    pub fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(known, _)| known == name);
        found.map(|(_, value)| value.as_str())
    }

    pub fn url(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        format!("{scheme}://{}{}", self.host, self.target)
    }
}

/// What is sent back, and after how long.
#[derive(Clone, Debug)]
pub struct Answer {
    text: Vec<u8>,
    after: Duration,
}

impl Answer {
    pub fn new(status: u16, headers: &[(&str, &str)], body: impl AsRef<[u8]>) -> Answer {
        let body = body.as_ref();
        let mut text = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\n", body.len());
        for (name, value) in headers {
            text += &format!("{name}: {value}\r\n");
        }
        text += "\r\n";
        Answer {
            text: [text.as_bytes(), body].concat(),
            after: Duration::ZERO,
        }
    }

    pub fn ok(body: impl AsRef<[u8]>) -> Answer {
        Answer::new(200, &[], body)
    }

    pub fn redirect(to: &str) -> Answer {
        Answer::new(302, &[("Location", to)], "")
    }

    pub fn after(self, after: Duration) -> Answer {
        Answer { after, ..self }
    }
}

/// See the top of this file. It ends with the runtime of the test.
pub struct World {
    pub net: Net,
    shared: Arc<Shared<dyn Site>>,
}

struct Shared<S: ?Sized> {
    tls: TlsAcceptor,
    asked: Mutex<Vec<Asked>>,
    given_up: AtomicUsize,
    site: S,
}

trait Site: Fn(&Asked) -> Answer + Send + Sync {}

impl<S: Fn(&Asked) -> Answer + Send + Sync> Site for S {}

impl World {
    pub async fn new(site: impl Fn(&Asked) -> Answer + Send + Sync + 'static) -> World {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let authority = Authority::new("Tests");
        let shared: Arc<Shared<dyn Site>> = Arc::new(Shared {
            tls: TlsAcceptor::from(authority.server(&SITES, VALID)),
            asked: Mutex::default(),
            given_up: AtomicUsize::new(0),
            site,
        });
        let world = shared.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(visit(stream, world.clone()));
            }
        });
        let net = net(trusting(&authority));
        net.set_proxies(through(port));
        World { net, shared }
    }

    pub fn asked(&self) -> Vec<Asked> {
        self.shared.asked.lock().unwrap().clone()
    }

    pub fn count(&self) -> usize {
        self.shared.asked.lock().unwrap().len()
    }

    /// The requests whose answers nobody waited for.
    pub fn given_up(&self) -> usize {
        self.shared.given_up.load(Ordering::SeqCst)
    }
}

/// Everybody's requests go through the proxy at this port.
pub fn through(port: u16) -> Proxies {
    let profile = Profile {
        id: "p".to_owned(),
        name: "P".to_owned(),
        kind: ProxyKind::Http,
        host: "127.0.0.1".to_owned(),
        port,
        user: String::new(),
        password: String::new(),
        sites: String::new(),
        no_proxy: String::new(),
        for_users: true,
    };
    Proxies {
        default: profile.id.clone(),
        notifications: String::new(),
        profiles: vec![profile],
        required_for_users: true,
    }
}

/// The address of this NAS in the LAN.
pub const OWN: &str = "192.168.1.5";

pub fn net(roots: Roots) -> Net {
    let lookup = |host: String| {
        let address = match host.as_str() {
            "nas.example.org" => Ok("127.0.0.1"),
            "lan.example.org" => Ok("192.168.1.20"),
            host if host.ends_with(".invalid") => Err(io::Error::other("no such host")),
            _ => Ok("93.184.215.14"),
        };
        let address = address.map(|ip| vec![ip.parse::<IpAddr>().unwrap()]);
        Box::pin(std::future::ready(address)) as LookupFuture
    };
    let own = || {
        let own = ["127.0.0.1", "::1", OWN];
        Ok(own.iter().map(|ip| ip.parse().unwrap()).collect())
    };
    Net::with(roots, Arc::new(lookup), Arc::new(own))
}

/// One without any proxy, for what must not be connected to.
pub fn lonely_net() -> Net {
    net(trusting(&Authority::new("Nobody")))
}

async fn visit(stream: TcpStream, world: Arc<Shared<dyn Site>>) -> Option<()> {
    let mut stream = BufReader::new(stream);
    let to = read(&mut stream).await?.target;
    stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.ok()?;
    if to.ends_with(":443") {
        let stream = world.tls.accept(stream).await.ok()?;
        answer(stream, to, true, &world).await
    } else {
        answer(stream, to, false, &world).await
    }
}

async fn answer(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    to: String,
    https: bool,
    world: &Shared<dyn Site>,
) -> Option<()> {
    let mut stream = BufReader::new(stream);
    while let Some(mut asked) = read(&mut stream).await {
        asked.host = asked.header("host")?.to_owned();
        asked.to = to.clone();
        asked.https = https;
        world.asked.lock().unwrap().push(asked.clone());
        let answer = (world.site)(&asked);
        tokio::select! {
            () = tokio::time::sleep(answer.after) => {}
            // Nobody sends more before the answer
            _ = stream.fill_buf() => {
                world.given_up.fetch_add(1, Ordering::SeqCst);
                return None;
            }
        }
        stream.write_all(&answer.text).await.ok()?;
        stream.flush().await.ok()?;
    }
    stream.shutdown().await.ok()
}

async fn read(stream: &mut (impl AsyncBufReadExt + Unpin)) -> Option<Asked> {
    let mut asked = Asked::default();
    let mut line = String::new();
    stream.read_line(&mut line).await.ok()?;
    asked.target = line.split_whitespace().nth(1)?.to_owned();
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).await.ok()?;
        let Some((name, value)) = line.trim_end().split_once(':') else {
            return Some(asked);
        };
        let header = (name.to_ascii_lowercase(), value.trim().to_owned());
        asked.headers.push(header);
    }
}

/// Bytes that do not get smaller when they are packed.
pub fn noise(length: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 32) as u8
    };
    (0..length).map(|_| next()).collect()
}
