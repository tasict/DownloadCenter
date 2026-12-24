//! What is sent, what comes back, and what is never told to anyone.

use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use http::Method;
use std::io::Write;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::world::*;
use crate::{Caller, ErrorKind, Net, Proxies, Purpose, Request};

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = GzEncoder::new(Vec::new(), Compression::best());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// A server that answers every request with these bytes.
pub async fn sending(answer: Vec<u8>) -> Server {
    let answer = std::sync::Arc::new(answer);
    Server::start(move |mut visit| {
        let answer = answer.clone();
        async move {
            while visit.request().await? {
                visit.stream.write_all(&answer).await?;
            }
            Ok(())
        }
    })
    .await
}

#[tokio::test]
async fn what_servers_see() {
    let server = Server::saying(HELLO).await;
    let net = net(&[]);
    let at = server.at;
    let send = async |request: Request| {
        net.send(&request).await.unwrap().bytes().await.unwrap();
        server.seen().remove(0)
    };
    // As every version so far, down to the order
    assert_eq!(
        send(get(format!("http://{at}"), OPEN)).await,
        format!(
            "GET / HTTP/1.1\r\nHost: {at}\r\nUser-Agent: Go-http-client/1.1\r\nAccept-Encoding: gzip"
        )
    );
    let request = Request::new(
        Method::POST,
        format!("http://me:s%40x@{at}/a?b=c"),
        OPEN,
        Purpose::Notification,
    )
    .unwrap()
    .body("application/json", "{\"a\":1}")
    .and_then(|r| r.header("X-DC-Event", "task.done"))
    .and_then(|r| r.header("user-agent", "DownloadCenter/1.0"))
    .and_then(|r| r.header("Accept", "*/*"))
    // Not for the caller to say
    .and_then(|r| r.header("Host", "other"))
    .and_then(|r| r.header("Content-Length", "0"))
    .and_then(|r| r.header("Transfer-Encoding", "chunked"))
    .and_then(|r| r.header("Proxy-Authorization", "x"))
    .and_then(|r| r.header("Connection", "x-dc-event"))
    .unwrap();
    assert_eq!(
        send(request).await,
        format!(
            "POST /a?b=c HTTP/1.1\r\nHost: {at}\r\nUser-Agent: DownloadCenter/1.0\r\nContent-Length: 7\r\n\
             Authorization: Basic bWU6c0B4\r\nAccept: */*\r\nContent-Type: application/json\r\n\
             X-Dc-Event: task.done\r\nAccept-Encoding: gzip\r\n\r\n{{\"a\":1}}"
        )
    );
    let empty = Request::new(
        Method::POST,
        format!("http://{at}/"),
        OPEN,
        Purpose::Notification,
    );
    assert!(
        send(empty.unwrap())
            .await
            .contains("\r\nContent-Length: 0\r\n")
    );
    let range = get(format!("http://{at}/"), OPEN)
        .header("Range", "bytes=0-1")
        .unwrap();
    assert!(!send(range).await.contains("Accept-Encoding"));
    // One connection for all of them
    assert_eq!(server.connections(), 1);
    // A search does not come back
    let search = Request::get("http://lan.example/", OPEN, Purpose::Search).unwrap();
    assert_eq!(
        search.message(None).unwrap().headers()["connection"],
        "close"
    );
}

#[tokio::test]
async fn packed_answers() {
    let net = net(&[]);
    let text = b"a line of text\n".repeat(100);
    let two = [gzip(&text), gzip(b"and another part")].concat();
    let head = |body: &[u8], more: &str| {
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{more}\r\n",
            body.len()
        );
        [head.as_bytes(), body].concat()
    };
    let server = sending(head(&two, "Content-Encoding: GZIP\r\n")).await;
    let answer = net.send(&get(server.url("http"), OPEN)).await.unwrap();
    assert!(answer.length.is_none() && !answer.headers.contains_key("content-encoding"));
    let body = answer.bytes().await.unwrap();
    assert_eq!(body, [&text[..], b"and another part"].concat());
    // Whoever asks for packed data gets it as it is
    let request = get(server.url("http"), OPEN)
        .header("Accept-Encoding", "gzip")
        .unwrap();
    let answer = net.send(&request).await.unwrap();
    assert_eq!(answer.length, Some(two.len() as u64));
    assert_eq!(answer.bytes().await.unwrap(), two);

    // Broken, and cut off
    for body in [b"no gzip at all".to_vec(), two[..two.len() / 2].to_vec()] {
        let server = sending(head(&body, "Content-Encoding: gzip\r\n")).await;
        let e = net
            .send(&get(server.url("http"), OPEN))
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap_err();
        assert_eq!(*e.kind(), ErrorKind::BadEncoding);
    }
    let server = sending(head(b"", "Content-Encoding: gzip\r\n")).await;
    let answer = net.send(&get(server.url("http"), OPEN)).await.unwrap();
    assert_eq!(answer.bytes().await.unwrap(), b"");
}

/// The limit counts what arrives and what it unpacks to.
#[tokio::test]
async fn limits() {
    let net = net(&[]);
    let plain = |n: usize| {
        [
            format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\n\r\n").into_bytes(),
            vec![b'x'; n],
        ]
        .concat()
    };
    let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nxxxxxx\r\n5\r\nxxxxx\r\n0\r\n\r\n";
    for (answer, size) in [(plain(10), 10), (plain(11), 11), (chunked.to_vec(), 11)] {
        let server = sending(answer).await;
        let ask = async || {
            net.send(&get(server.url("http"), OPEN).limit(10))
                .await
                .unwrap()
        };
        match ask().await.bytes().await {
            Ok(body) => assert_eq!((body.len(), size), (10, 10)),
            Err(e) => assert_eq!((e.kind(), size), (&ErrorKind::TooLarge, 11)),
        }
        assert_eq!(ask().await.beginning().await.unwrap(), b"xxxxxxxxxx");
        let mut answer = ask().await;
        let mut got = 0;
        let end = loop {
            match answer.chunk().await {
                Ok(Some(piece)) => got += piece.len(),
                Ok(None) => break true,
                Err(e) => {
                    assert_eq!(*e.kind(), ErrorKind::TooLarge);
                    break false;
                }
            }
        };
        assert_eq!((got, end), (10, size == 10));
    }

    // 64 MiB of nothing in 64 KiB
    let net = self::net(&[]);
    let mut bomb = GzEncoder::new(Vec::new(), Compression::best());
    for _ in 0..64 {
        bomb.write_all(&[0; 1 << 20]).unwrap();
    }
    let bomb = bomb.finish().unwrap();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
        bomb.len()
    );
    let server = sending([head.as_bytes(), &bomb].concat()).await;
    let ask = async || {
        net.send(&get(server.url("http"), OPEN).limit(2 << 20))
            .await
            .unwrap()
    };
    let mut answer = ask().await;
    let (mut largest, mut total) = (0, 0);
    let e = loop {
        match answer.chunk().await {
            Ok(piece) => {
                largest = largest.max(piece.as_ref().unwrap().len());
                total += piece.unwrap().len();
            }
            Err(e) => break e,
        }
    };
    assert_eq!((e.kind(), total), (&ErrorKind::TooLarge, 2 << 20));
    assert!(largest < 1 << 20, "{largest} bytes at once");
    assert_eq!(
        ask().await.bytes().await.unwrap_err().kind(),
        &ErrorKind::TooLarge
    );
    assert_eq!(net.idle_connections(), 0);
}

/// Whoever stops waiting closes the connection, whether the answer has begun or
/// not.
#[tokio::test]
async fn cancelling_closes_the_connection() {
    let (closed, mut wait) = tokio::sync::mpsc::unbounded_channel();
    let server = Server::start(move |mut visit| {
        let closed = closed.clone();
        async move {
            visit.request().await?;
            if visit.number == 1 {
                visit
                    .say("HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\nbeginning")
                    .await?;
            }
            let mut rest = Vec::new();
            let _ = visit.stream.read_to_end(&mut rest).await;
            closed.send(visit.number).unwrap();
            Ok(())
        }
    })
    .await;
    let net = net(&[]);
    let request = get(server.url("http"), OPEN);
    let waiting = tokio::time::timeout(Duration::from_millis(100), net.send(&request)).await;
    assert!(waiting.is_err());
    let soon = Duration::from_secs(2);
    assert_eq!(tokio::time::timeout(soon, wait.recv()).await, Ok(Some(0)));
    let mut answer = net.send(&request).await.unwrap();
    assert_eq!(
        answer.chunk().await.unwrap().unwrap().as_ref(),
        b"beginning"
    );
    drop(answer);
    assert_eq!(tokio::time::timeout(soon, wait.recv()).await, Ok(Some(1)));
    assert_eq!(net.idle_connections(), 0);
}

/// The server closes the connection between two requests.
#[tokio::test]
async fn connections_that_went_away() {
    let server = Server::start(|mut visit| async move {
        visit.request().await?;
        visit.say(HELLO).await?;
        // The second request on the first connection gets no answer
        visit.request().await?;
        Ok(())
    })
    .await;
    let net = net(&[]);
    let ask = async |method| {
        let request = Request::new(method, server.url("http"), OPEN, Purpose::Notification);
        net.send(&request.unwrap()).await?.bytes().await
    };
    ask(Method::GET).await.unwrap();
    assert_eq!(net.idle_connections(), 1);
    // Harmless twice, so it is sent again
    assert_eq!(ask(Method::GET).await.unwrap(), b"hello");
    assert_eq!(server.connections(), 2);
    // A message would arrive twice
    let e = ask(Method::POST).await.unwrap_err();
    assert_eq!(*e.kind(), ErrorKind::Interrupted);
    assert_eq!(server.connections(), 2);
    // Closed while it was idle: noticed before anything is sent
    let server = Server::start(|mut visit| async move {
        visit.request().await?;
        visit.say(HELLO).await
    })
    .await;
    let post = Request::new(
        Method::POST,
        server.url("http"),
        OPEN,
        Purpose::Notification,
    )
    .unwrap();
    for _ in 0..3 {
        net.send(&post).await.unwrap().bytes().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!((server.connections(), server.seen().len()), (3, 3));
}

/// After a minute nobody keeps a connection open any more.
#[tokio::test]
async fn idle_connections_are_closed() {
    let server = Server::saying(HELLO).await;
    let net = net(&[]);
    for _ in 0..2 {
        net.send(&get(server.url("http"), OPEN))
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
    }
    assert_eq!((net.idle_connections(), server.connections()), (1, 1));
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(61)).await;
    tokio::time::resume();
    assert_eq!(net.idle_connections(), 0);
    net.send(&get(server.url("http"), OPEN))
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!((net.idle_connections(), server.connections()), (1, 2));
}

/// No error and nothing that can be logged has a password, a key, a header or a
/// path in it.
#[tokio::test]
async fn secrets_stay_out_of_messages() {
    const SECRET: &str = "s3cr3t";
    let proxied = Server::http_proxy(None).await;
    let refusing = Server::socks_proxy(None).await;
    let odd = sending(b"HTTP/1.1 s3cr3t\r\n\r\n".to_vec()).await;
    let cut = Server::start(|mut visit| async move {
        visit.request().await?;
        visit
            .say("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\ns3cr3t")
            .await
    })
    .await;
    let net = net(&[
        ("inside.example", &["127.0.0.1"]),
        ("h.example", &["192.168.1.9"]),
    ]);
    let mut texts = Vec::new();
    let mut check = |what: &dyn std::fmt::Debug, shown: String| {
        texts.push(format!("{what:?} {shown}"));
    };
    let tail = format!("/{SECRET}/x?apikey={SECRET}&password={SECRET}#{SECRET}");
    for proxy in [
        "",
        &proxied.url(&format!("http://{SECRET}:{SECRET}@").replace("://", "|")),
        "x",
    ] {
        // The proxies' logins are secrets too
        let proxies = match proxy {
            "" => Proxies::default(),
            "x" => all_through(
                profile(&format!("socks5://{SECRET}:{SECRET}@{}", refusing.at)).unwrap(),
            ),
            _ => all_through(profile(&format!("http://{SECRET}:{SECRET}@{}", proxied.at)).unwrap()),
        };
        check(&proxies, String::new());
        net.set_proxies(proxies);
        for host in [
            "inside.example",
            "h.example",
            "unknown.example",
            "127.0.0.1:1",
            &odd.at.to_string(),
            &cut.at.to_string(),
        ] {
            for caller in [OPEN, GUARDED] {
                let url = format!("http://user:{SECRET}@{host}{tail}");
                let request = get(url, caller).header("X-Key", SECRET).unwrap();
                let request = request.timeout(Duration::from_millis(500));
                check(&request, String::new());
                match net.send(&request).await {
                    Err(e) => check(&e, e.to_string()),
                    Ok(answer) => {
                        check(&answer, String::new());
                        if let Err(e) = answer.bytes().await {
                            check(&e, e.to_string());
                        }
                    }
                }
                let target = net
                    .target(
                        caller,
                        &Purpose::Page,
                        format!("ftp://u:{SECRET}@{host}{tail}"),
                    )
                    .await;
                check(&target, String::new());
            }
        }
    }
    for url in [
        format!("nonsense {SECRET}"),
        format!("http://{SECRET}:x@[::1/"),
        format!("http://h:{SECRET}/"),
    ] {
        let e = Request::get(&url, OPEN, Purpose::Page).unwrap_err();
        check(&e, e.to_string());
    }
    let e = get("http://h.example/", OPEN)
        .header("X-Key", format!("{SECRET}\n"))
        .unwrap_err();
    check(&e, e.to_string());
    check(&net, String::new());
    assert!(texts.len() > 100);
    for text in &texts {
        assert!(!text.contains(SECRET), "{text}");
    }
}

/// `Net` is shared by everything in dcd.
#[test]
fn can_be_shared() {
    fn check<T: Send + Sync + Clone + 'static>() {}
    check::<Net>();
    fn sendable<T: Send>(_: T) {}
    let net = net(&[]);
    let request = Request::get("http://h.example/", Caller::System, Purpose::Project).unwrap();
    sendable(async move { net.send(&request).await?.bytes().await });
}
