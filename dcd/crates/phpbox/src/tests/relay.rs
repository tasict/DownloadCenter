use std::sync::Arc;
use std::time::Duration;

use dcd_net::Net;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

use super::site::{PUBLIC, Site, head, ok, through};
use crate::relay::{Counts, Relay};

/// A relay at work, without a sandbox.
struct Open {
    relay: Arc<Relay>,
    port: u16,
    serving: JoinHandle<()>,
}

impl Open {
    async fn new(net: Net, checking: bool) -> Open {
        let door = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = door.local_addr().unwrap().port();
        let relay = Relay::new(net, checking);
        let serve = relay.clone().serve(door);
        let serving = tokio::spawn(async { match serve.await {} });
        Open {
            relay,
            port,
            serving,
        }
    }

    async fn connect(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.port)).await.unwrap()
    }

    /// Everything that comes back.
    async fn ask(&self, request: &str) -> String {
        let mut stream = self.connect().await;
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        // An end by a reset is one too
        let _ = stream.read_to_end(&mut answer).await;
        String::from_utf8(answer).unwrap()
    }
}

/// Waits until the other side has ended it.
async fn end(stream: &mut TcpStream) -> Vec<u8> {
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest).await;
    rest
}

const FORBIDDEN: &str = "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";

#[tokio::test]
async fn both_ways_through() {
    let site = Site::new(|request| ok(request.lines().next().unwrap())).await;
    let open = Open::new(site.net.clone(), false).await;
    let answer = open.ask("GET http://a.example/x HTTP/1.1\r\n\r\n").await;
    assert_eq!(
        answer,
        "HTTP/1.1 200 OK\r\nContent-Length: 15\r\n\r\nGET /x HTTP/1.1"
    );
    let tunnel = "CONNECT a.example:443 HTTP/1.1\r\n\r\nHELLO\r\n\r\n";
    let answer = open.ask(tunnel).await;
    assert_eq!(
        answer,
        "HTTP/1.1 200 Connection Established\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nHELLO"
    );
    let asked = site.asked().into_iter().map(|(to, _)| to);
    let expected = [format!("{PUBLIC}:80"), format!("{PUBLIC}:443")];
    assert_eq!(asked.collect::<Vec<_>>(), expected);
    let counts = open.relay.counts();
    assert_eq!((counts.connections, counts.refused), (2, 0));

    let answer = open.ask("GET /x HTTP/1.1\r\n\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
    assert_eq!(open.relay.counts().refused, 1);
}

/// Cut anywhere, with a part of the body already there or not.
#[tokio::test]
async fn heads_in_pieces() {
    let site = Site::new(|request| ok(request)).await;
    let request = "POST http://a.example/ HTTP/1.1\r\nContent-Length: 4\r\n\r\nbody";
    for cut in 1..request.len() {
        let open = Open::new(site.net.clone(), false).await;
        let mut stream = open.connect().await;
        stream.set_nodelay(true).unwrap();
        let (first, second) = request.as_bytes().split_at(cut);
        stream.write_all(first).await.unwrap();
        sleep(Duration::from_millis(2)).await;
        stream.write_all(second).await.unwrap();
        let answer = String::from_utf8(end(&mut stream).await).unwrap();
        assert!(answer.ends_with("\r\n\r\nbody"), "{cut}: {answer}");
    }
}

/// The NAS, its network, what is reserved, and other ports.
#[tokio::test]
async fn refused_targets() {
    let site = Site::new(|_| ok("fine")).await;
    let targets = [
        "127.0.0.1",
        "127.0.0.1:80",
        "localhost",
        "2130706433",
        "0x7f000001",
        "0177.0.0.1",
        "127.1",
        "0.0.0.0",
        "10.0.0.1",
        "172.16.5.4",
        "192.168.1.1",
        "100.64.1.1",
        "169.254.169.254",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "192.0.2.1",
        "198.18.0.1",
        "[::1]",
        "[::]",
        "[fd00::1]",
        "[fe80::1]",
        "[ff02::1]",
        "[::ffff:127.0.0.1]",
        "[::ffff:192.168.1.1]",
        "[64:ff9b::7f00:1]",
        "nas.example",
        "loop.example",
        "unknown.test",
        "nas",
        "a.example:22",
        "a.example:25",
        "a.example:8080",
        "a.example:0",
        "a.example:99999",
        "a.example:x",
    ];
    for target in targets {
        // A run has 30 connections
        let open = Open::new(site.net.clone(), false).await;
        for request in [
            format!("GET http://{target}/ HTTP/1.1\r\nHost: a.example\r\n\r\n"),
            format!("CONNECT {target} HTTP/1.1\r\nHost: a.example\r\n\r\n"),
        ] {
            assert_eq!(open.ask(&request).await, FORBIDDEN, "{request}");
        }
        assert_eq!(open.relay.counts().refused, 2);
    }
    assert_eq!(site.asked(), []);
}

/// With a proxy that is not there, nothing goes out by itself.
#[tokio::test]
async fn no_way_around_the_proxy() {
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let open = Open::new(through(port), false).await;
    let start = Instant::now();
    let target = format!("CONNECT {PUBLIC}:443 HTTP/1.1\r\n\r\n");
    assert_eq!(open.ask(&target).await, FORBIDDEN);
    assert!(start.elapsed() < Duration::from_secs(5), "it tried");
}

#[tokio::test]
async fn thirty_connections() {
    let site = Site::new(|_| ok("fine")).await;
    let open = Open::new(site.net.clone(), false).await;
    let mut held = Vec::new();
    for _ in 0..30 {
        held.push(open.connect().await);
    }
    assert_eq!(open.ask("GET http://a.example/ HTTP/1.1\r\n\r\n").await, "");
    // Ones that have ended count too
    drop(held);
    assert_eq!(open.ask("GET http://a.example/ HTTP/1.1\r\n\r\n").await, "");
    let counts = open.relay.counts();
    assert_eq!((counts.connections, counts.refused), (32, 2));
}

#[tokio::test]
async fn sixteen_mebibytes() {
    const MAX: usize = 16 << 20;
    let site = Site::new(|_| ok(vec![b'x'; 20 << 20])).await;
    let open = Open::new(site.net.clone(), false).await;
    let answer = open.ask("GET http://a.example/ HTTP/1.1\r\n\r\n").await;
    assert!(
        (MAX - (1 << 20)..=MAX).contains(&answer.len()),
        "{}",
        answer.len()
    );
    // Nothing more, not even a connection
    assert_eq!(open.ask("GET http://a.example/ HTTP/1.1\r\n\r\n").await, "");
    assert_eq!(open.relay.counts().refused, 1);
}

#[tokio::test]
async fn long_heads() {
    let site = Site::new(|_| ok("fine")).await;
    let open = Open::new(site.net.clone(), false).await;
    let long = |bytes: usize| {
        let start = "GET http://a.example/ HTTP/1.1\r\nCookie: ";
        format!("{start}{}\r\n\r\n", "x".repeat(bytes - start.len() - 4))
    };
    assert!(open.ask(&long(60 << 10)).await.ends_with("fine"));
    assert_eq!(open.ask(&long(200 << 10)).await, "");
    assert_eq!(open.ask(&"x".repeat(200 << 10)).await, "");
}

/// A site that sends a byte each second, for longer than it could be silent.
#[tokio::test(start_paused = true)]
async fn slow_answers() {
    let (listener, port) = listener().await;
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        // The kernel would hold back a byte until the one before has arrived,
        // and the clock of this test does not wait for that
        stream.set_nodelay(true).unwrap();
        head(&mut stream).await.unwrap();
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        head(&mut stream).await.unwrap();
        for _ in 0..90 {
            sleep(Duration::from_secs(1)).await;
            stream.write_all(b"x").await.unwrap();
        }
    });
    let open = Open::new(through(port), false).await;
    let answer = open.ask("GET http://a.example/ HTTP/1.1\r\n\r\n").await;
    assert_eq!(answer, "x".repeat(90));
}

/// Nobody says anything: before a request, after half of one, and in a tunnel.
#[tokio::test(start_paused = true)]
async fn silence() {
    let (listener, port) = listener().await;
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        head(&mut stream).await.unwrap();
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        sleep(Duration::from_secs(1000)).await;
        drop(stream);
    });
    let open = Open::new(through(port), false).await;
    for (request, answer) in [
        ("", ""),
        ("GET http://a.example/ HT", ""),
        (
            "CONNECT a.example:443 HTTP/1.1\r\n\r\n",
            "HTTP/1.1 200 Connection Established\r\n\r\n",
        ),
    ] {
        let start = Instant::now();
        assert_eq!(open.ask(request).await, answer);
        let took = start.elapsed();
        assert!((20..22).contains(&took.as_secs()), "{request}: {took:?}");
    }
}

async fn listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

/// When a run ends, so does everything it had open.
#[tokio::test]
async fn ends_with_the_run() {
    let (listener, port) = listener().await;
    let open = Open::new(through(port), false).await;
    let mut inside = open.connect().await;
    let connect = b"CONNECT a.example:443 HTTP/1.1\r\n\r\n";
    inside.write_all(connect).await.unwrap();
    let (mut outside, _) = listener.accept().await.unwrap();
    head(&mut outside).await.unwrap();
    outside.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
    inside.read_u8().await.unwrap();

    open.serving.abort();
    let ended = async { (end(&mut inside).await, end(&mut outside).await) };
    timeout(Duration::from_secs(5), ended).await.unwrap();
    assert!(TcpStream::connect(("127.0.0.1", open.port)).await.is_err());
}

/// It is a name like any other but during the self-check.
#[tokio::test]
async fn the_name_of_the_check() {
    let site = Site::new(|_| ok("fine")).await;
    let requests = [
        "GET http://probe.invalid/ HTTP/1.1\r\n\r\n",
        "CONNECT probe.invalid:443 HTTP/1.1\r\n\r\n",
    ];
    let open = Open::new(site.net.clone(), false).await;
    for request in requests {
        assert_eq!(open.ask(request).await, FORBIDDEN);
    }
    let Counts {
        asked, tunnelled, ..
    } = open.relay.counts();
    assert!(!asked && !tunnelled);

    let open = Open::new(site.net.clone(), true).await;
    let answer = open.ask(requests[0]).await;
    assert!(answer.ends_with("\r\n\r\ndcd-probe-ok"), "{answer}");
    let answer = open.ask(requests[1]).await;
    assert_eq!(answer, "HTTP/1.1 200 Connection Established\r\n\r\n");
    let Counts {
        asked, tunnelled, ..
    } = open.relay.counts();
    assert!(asked && tunnelled);
    assert_eq!(site.asked(), []);
}
