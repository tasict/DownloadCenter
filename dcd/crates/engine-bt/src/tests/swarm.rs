//! The rest of the swarm: trackers, a peer that has everything, one that asks,
//! and a proxy.

use std::collections::BTreeSet;
use std::future::Future;
use std::io;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;

use super::world::{PIECE, random};

type Work = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Something that listens, as long as this is held.
pub struct Server {
    pub port: u16,
    connections: Arc<AtomicUsize>,
    _runs: JoinSet<()>,
}

impl Server {
    pub async fn new(serve: impl Fn(TcpStream) -> Work + Send + 'static) -> Server {
        // Not only on loopback: some tests need another address of the machine
        let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let count = connections.clone();
        let mut runs = JoinSet::new();
        runs.spawn(async move {
            let mut clients = JoinSet::new();
            while let Ok((client, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::Relaxed);
                clients.spawn(serve(client));
            }
        });
        Server {
            port,
            connections,
            _runs: runs,
        }
    }

    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::Relaxed)
    }
}

/// The head of a request: its first line in parts, and the rest.
async fn head(client: &mut (impl AsyncRead + Unpin)) -> io::Result<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(client.read_u8().await?);
        if head.len() > 1 << 16 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// One announce a tracker got.
#[derive(Clone, Debug)]
pub struct Announce {
    pub torrent: String,
    pub peer_id: String,
    pub agent: String,
    /// `started`, `stopped`, nothing.
    pub event: String,
}

type Announces = Arc<Mutex<Vec<Announce>>>;

/// A tracker that gives everybody the same answer.
pub struct Tracker {
    server: Server,
    announces: Announces,
}

async fn hear(
    mut client: impl AsyncRead + AsyncWrite + Unpin,
    answer: &[u8],
    seen: &Announces,
) -> io::Result<()> {
    let head = head(&mut client).await?;
    let announce = announce(&head);
    let stopped = announce.event == "stopped";
    seen.lock().unwrap().push(announce);
    if stopped {
        // Whoever comes back at once does so before it has this answer
        sleep(Duration::from_millis(1500)).await;
    }
    respond(&mut client, answer).await
}

impl Tracker {
    pub async fn new(answer: impl Into<Vec<u8>>) -> Tracker {
        let answer = Arc::new(answer.into());
        let announces = Announces::default();
        let seen = announces.clone();
        let server = Server::new(move |client| {
            let (answer, seen) = (answer.clone(), seen.clone());
            Box::pin(async move { drop(hear(client, &answer, &seen).await) })
        });
        Tracker {
            server: server.await,
            announces,
        }
    }

    /// One with a certificate, and without peers.
    pub async fn with_certificate(config: Arc<ServerConfig>) -> Tracker {
        let announces = Announces::default();
        let (seen, acceptor) = (announces.clone(), TlsAcceptor::from(config));
        let server = Server::new(move |client| {
            let (acceptor, seen) = (acceptor.clone(), seen.clone());
            Box::pin(async move {
                if let Ok(client) = acceptor.accept(client).await {
                    let _ = hear(client, b"d8:intervali1800e5:peers0:e", &seen).await;
                }
            })
        });
        Tracker {
            server: server.await,
            announces,
        }
    }

    /// One that has these peers.
    pub async fn with_peers(peers: &[(Ipv4Addr, u16)]) -> Tracker {
        let mut answer = format!("d8:intervali1800e5:peers{}:", peers.len() * 6).into_bytes();
        for (address, port) in peers {
            answer.extend(address.octets());
            answer.extend(port.to_be_bytes());
        }
        answer.push(b'e');
        Tracker::new(answer).await
    }

    pub fn url(&self) -> String {
        self.url_at("127.0.0.1")
    }

    pub fn url_at(&self, host: &str) -> String {
        format!("http://{host}:{}/announce", self.server.port)
    }

    pub fn announces(&self) -> Vec<Announce> {
        self.announces.lock().unwrap().clone()
    }

    /// What it was told of a torrent, in order.
    pub fn events(&self, torrent: &str) -> Vec<String> {
        let announces = self.announces().into_iter();
        announces
            .filter(|announce| announce.torrent == torrent)
            .map(|announce| announce.event)
            .collect()
    }

    pub fn count(&self, torrent: &str) -> usize {
        self.announces()
            .iter()
            .filter(|announce| announce.torrent == torrent)
            .count()
    }
}

async fn respond(client: &mut (impl AsyncWrite + Unpin), body: &[u8]) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    client.write_all(head.as_bytes()).await?;
    client.write_all(body).await?;
    client.shutdown().await
}

fn announce(head: &str) -> Announce {
    let query = head
        .split(' ')
        .nth(1)
        .and_then(|target| target.split_once('?'))
        .unwrap_or_default()
        .1;
    let value = |key: &str| {
        let pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        let found = pairs.into_iter().find(|(name, _)| *name == key);
        unescaped(found.map(|(_, value)| value).unwrap_or_default())
    };
    let agent = head
        .lines()
        .find_map(|line| line.strip_prefix("User-Agent: "));
    Announce {
        torrent: value("info_hash")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        peer_id: String::from_utf8_lossy(&value("peer_id")).into_owned(),
        agent: agent.unwrap_or_default().to_owned(),
        event: String::from_utf8_lossy(&value("event")).into_owned(),
    }
}

fn unescaped(text: &str) -> Vec<u8> {
    let (mut out, mut rest) = (Vec::new(), text.as_bytes());
    while let [first, tail @ ..] = rest {
        rest = tail;
        if *first == b'%' && tail.len() >= 2 {
            let digits = std::str::from_utf8(&tail[..2]).unwrap();
            out.push(u8::from_str_radix(digits, 16).unwrap());
            rest = &tail[2..];
        } else {
            out.push(*first);
        }
    }
    out
}

/// A proxy that does what it is asked for.
pub async fn proxy() -> Server {
    Server::new(|mut client| {
        Box::pin(async move {
            let Ok(head) = head(&mut client).await else {
                return;
            };
            let target = head.split(' ').nth(1).unwrap_or_default();
            let Some((host, path)) = target
                .strip_prefix("http://")
                .and_then(|t| t.split_once('/'))
            else {
                return;
            };
            let Ok(mut server) = TcpStream::connect(host).await else {
                return;
            };
            let request = head.replacen(target, &format!("/{path}"), 1);
            if server.write_all(request.as_bytes()).await.is_ok() {
                let _ = tokio::io::copy(&mut server, &mut client).await;
            }
        })
    })
    .await
}

const PROTOCOL: &[u8] = b"\x13BitTorrent protocol\0\0\0\0\0\0\0\0";

async fn send(peer: &mut TcpStream, kind: u8, payload: &[u8]) -> io::Result<()> {
    let length = u32::try_from(payload.len() + 1).unwrap().to_be_bytes();
    peer.write_all(&[&length, &[kind][..], payload].concat())
        .await
}

async fn receive(peer: &mut TcpStream) -> io::Result<Vec<u8>> {
    loop {
        let length = peer.read_u32().await? as usize;
        if length > 0 {
            let mut message = vec![0; length];
            peer.read_exact(&mut message).await?;
            return Ok(message);
        }
    }
}

/// A peer that has all of the data, and the tracker that says where it is.
pub struct Seeder {
    peer: Server,
    tracker: Tracker,
    given: Given,
}

/// The pieces somebody asked for.
type Given = Arc<Mutex<BTreeSet<usize>>>;

impl Seeder {
    pub async fn new(data: Vec<u8>) -> Seeder {
        let (data, given) = (Arc::new(data), Given::default());
        let count = given.clone();
        let peer = Server::new(move |client| {
            let (data, count) = (data.clone(), count.clone());
            Box::pin(async move { drop(give(client, &data, &count).await) })
        });
        let peer = peer.await;
        let tracker = Tracker::with_peers(&[(Ipv4Addr::LOCALHOST, peer.port)]).await;
        Seeder {
            peer,
            tracker,
            given,
        }
    }

    pub fn url(&self) -> String {
        self.tracker.url()
    }

    pub fn connections(&self) -> usize {
        self.peer.connections()
    }

    pub fn forget(&self) {
        self.given.lock().unwrap().clear();
    }

    pub fn given(&self) -> Vec<usize> {
        self.given.lock().unwrap().iter().copied().collect()
    }
}

async fn give(mut peer: TcpStream, data: &[u8], given: &Given) -> io::Result<()> {
    let mut hello = [0; 68];
    peer.read_exact(&mut hello).await?;
    peer.write_all(&[PROTOCOL, &hello[28..48], b"-UT0002-abcdefghijkl"].concat())
        .await?;
    let mut pieces = vec![0u8; data.len().div_ceil(PIECE).div_ceil(8)];
    for piece in 0..data.len().div_ceil(PIECE) {
        pieces[piece / 8] |= 0x80 >> (piece % 8);
    }
    send(&mut peer, 5, &pieces).await?;
    loop {
        let message = receive(&mut peer).await?;
        match message[..] {
            [2, ..] => send(&mut peer, 1, &[]).await?,
            [6, a, b, c, d, e, f, g, h, i, j, k, l] => {
                let number = |bytes| u32::from_be_bytes(bytes) as usize;
                let from = number([a, b, c, d]) * PIECE + number([e, f, g, h]);
                given.lock().unwrap().insert(number([a, b, c, d]));
                let Some(block) = data.get(from..from + number([i, j, k, l])) else {
                    return Ok(());
                };
                send(&mut peer, 7, &[&message[1..9], block].concat()).await?;
            }
            _ => {}
        }
    }
}

/// A peer that has none of the data: only a name, and the metadata when there is
/// some.
pub async fn stranger(name: &str, info: Vec<u8>) -> Server {
    let length = match info.len() {
        0 => String::new(),
        length => format!("13:metadata_sizei{length}e"),
    };
    let hello = format!("d1:md11:ut_metadatai1ee{length}1:v{}:{name}e", name.len());
    let both = Arc::new((hello.into_bytes(), info));
    Server::new(move |client| {
        let both = both.clone();
        Box::pin(async move { drop(tell(client, &both.0, &both.1).await) })
    })
    .await
}

/// The number after this, in what a peer says about extensions.
fn number(message: &[u8], name: &str) -> Option<usize> {
    let mut places = message.windows(name.len());
    let at = places.position(|part| part == name.as_bytes())?;
    let digits = message[at + name.len()..]
        .split(|byte| *byte == b'e')
        .next()?;
    str::from_utf8(digits).ok()?.parse().ok()
}

async fn tell(mut peer: TcpStream, hello: &[u8], info: &[u8]) -> io::Result<()> {
    const EXTENDED: u8 = 20;
    let mut theirs = [0; 68];
    peer.read_exact(&mut theirs).await?;
    let mut protocol = PROTOCOL.to_vec();
    protocol[25] = 0x10; // it has extensions
    let name = [&b"-UT0003-"[..], &random(12)].concat();
    peer.write_all(&[&protocol, &theirs[28..48], &name].concat())
        .await?;
    send(&mut peer, EXTENDED, &[&[0], hello].concat()).await?;
    let mut answers = 0;
    loop {
        let message = receive(&mut peer).await?;
        match message[..] {
            [EXTENDED, 0, ref rest @ ..] => {
                answers = number(rest, "11:ut_metadatai").unwrap_or_default() as u8;
            }
            [EXTENDED, 1, ref rest @ ..] if number(rest, "8:msg_typei") == Some(0) => {
                let piece = number(rest, "5:piecei").unwrap_or_default();
                let part = info.chunks(PIECE).nth(piece).unwrap_or_default();
                let length = info.len();
                let head = format!("d8:msg_typei1e5:piecei{piece}e10:total_sizei{length}ee");
                let answer = [&[answers], head.as_bytes(), part].concat();
                send(&mut peer, EXTENDED, &answer).await?;
            }
            _ => {}
        }
    }
}

/// The first block of a piece, as anybody in the swarm gets it from dc-bt.
pub async fn block(torrent: &str, piece: usize) -> Vec<u8> {
    let begun = Instant::now();
    loop {
        let mut last = None;
        for port in 27430..=27449 {
            match ask_block(port, torrent, piece).await {
                Ok(block) => return block,
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {}
                Err(e) => last = Some(e),
            }
        }
        assert!(
            begun.elapsed() < Duration::from_secs(20),
            "no block: {last:?}"
        );
        sleep(Duration::from_millis(500)).await;
    }
}

/// Somebody who takes one block after the other.
pub struct Taker {
    peer: TcpStream,
    may_ask: bool,
}

impl Taker {
    pub async fn new(port: u16, torrent: &str) -> io::Result<Taker> {
        let mut peer = TcpStream::connect(("127.0.0.1", port)).await?;
        let hash: Vec<u8> = (0..20)
            .map(|i| u8::from_str_radix(&torrent[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        // Another one each time
        peer.write_all(&[PROTOCOL, &hash, b"-UT0001-", &random(12)].concat())
            .await?;
        let mut hello = [0; 68];
        peer.read_exact(&mut hello).await?;
        if hello[28..48] != hash {
            return Err(io::Error::other("another torrent"));
        }
        let may_ask = false;
        Ok(Taker { peer, may_ask })
    }

    /// Of whoever has it.
    pub async fn of_any(torrent: &str) -> Taker {
        for port in 27430..=27449 {
            if let Ok(taker) = Taker::new(port, torrent).await {
                return taker;
            }
        }
        panic!("nobody has it");
    }

    /// The first block of a piece.
    pub async fn take(&mut self, piece: usize) -> io::Result<Vec<u8>> {
        if !self.may_ask {
            send(&mut self.peer, 2, &[]).await?;
            while receive(&mut self.peer).await?[0] != 1 {}
            self.may_ask = true;
        }
        let block = [piece as u32, 0, PIECE as u32].map(u32::to_be_bytes);
        send(&mut self.peer, 6, &block.concat()).await?;
        loop {
            let message = receive(&mut self.peer).await?;
            if message[0] == 7 {
                return Ok(message[9..].to_vec());
            }
        }
    }
}

/// Asks whoever listens there.
pub async fn ask_block(port: u16, torrent: &str, piece: usize) -> io::Result<Vec<u8>> {
    let asked = timeout(Duration::from_secs(30), async {
        Taker::new(port, torrent).await?.take(piece).await
    });
    asked.await.unwrap_or(Err(io::ErrorKind::TimedOut.into()))
}

/// The same from whoever answers first, for as long as it takes.
pub async fn ask_any(torrent: &str, piece: usize) -> Vec<u8> {
    loop {
        for port in 27430..=27449 {
            if let Ok(block) = ask_block(port, torrent, piece).await {
                return block;
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
}
