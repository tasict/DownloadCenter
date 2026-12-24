//! Servers and proxies that mean harm.

use std::io;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::world::*;
use crate::tunnel::{http_connect, socks_address, socks_connect, socks_udp};
use crate::{Error, ErrorKind, Net, Proxy, ProxyKind, SocksError};

/// Sends the same bytes for ever, as fast as they are taken.
async fn endless(start: &'static str, more: &'static str) -> Server {
    let more = more.repeat(1 + 4096 / more.len());
    Server::start(move |mut visit| {
        let more = more.clone();
        async move {
            visit.request().await?;
            visit.say(start).await?;
            loop {
                visit.say(&more).await?;
            }
        }
    })
    .await
}

async fn ask(net: &Net, server: &Server, time: Duration) -> (Result<usize, Error>, Duration) {
    let start = Instant::now();
    let request = get(server.url("http"), OPEN).timeout(time).limit(20_000);
    let result = match net.send(&request).await {
        Ok(answer) => answer.bytes().await.map(|b| b.len()),
        Err(e) => Err(e),
    };
    (result, start.elapsed())
}

#[tokio::test]
async fn endless_answers() {
    let net = net(&[]);
    let long = Duration::from_secs(10);
    const CHUNKED: &str = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    for (what, start, more, want) in [
        (
            "headers",
            "HTTP/1.1 200 OK\r\n",
            "X-A: b\r\n",
            ErrorKind::HeadTooLarge,
        ),
        (
            "one header",
            "HTTP/1.1 200 OK\r\nX: ",
            "a",
            ErrorKind::HeadTooLarge,
        ),
        (
            "status line",
            "HTTP/1.1 200 ",
            "OK",
            ErrorKind::HeadTooLarge,
        ),
        (
            "body",
            "HTTP/1.1 200 OK\r\n\r\n",
            "body",
            ErrorKind::TooLarge,
        ),
        ("chunks", CHUNKED, "4\r\nbody\r\n", ErrorKind::TooLarge),
        ("small chunks", CHUNKED, "1\r\nx\r\n", ErrorKind::TooLarge),
        (
            "chunk extension",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1;",
            "a",
            ErrorKind::Interrupted,
        ),
        (
            "trailers",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n",
            "X-A: b\r\n",
            ErrorKind::Interrupted,
        ),
        ("nonsense", "", "\u{1}\u{2}\u{3}", ErrorKind::BadAnswer),
    ] {
        let server = endless(start, more).await;
        let (result, took) = ask(&net, &server, long).await;
        let kind = result.expect_err(what).kind().clone();
        println!("{what}: {kind:?} after {took:?}");
        // What hyper calls some of these does not matter, that it stops does
        let stopped = matches!(kind, ErrorKind::BadAnswer | ErrorKind::Interrupted);
        assert!(
            kind == want || stopped && want != ErrorKind::TooLarge,
            "{what}: {kind:?}"
        );
        assert!(took < Duration::from_secs(5), "{what}: {took:?}");
    }
    // These can go on for ever without anything to count: the time ends them
    for (start, more) in [
        ("", "HTTP/1.1 103 Early Hints\r\nLink: <a>\r\n\r\n"),
        (CHUNKED, "0"),
    ] {
        let server = endless(start, more).await;
        let (result, took) = ask(&net, &server, Duration::from_millis(500)).await;
        println!("{more:?}: {result:?} after {took:?}");
        assert!(result.is_err() && took < Duration::from_secs(2), "{took:?}");
    }
    assert_eq!(net.idle_connections(), 0);
}

/// One byte at a time: no pause is long, all of them together are.
#[tokio::test]
async fn slow_answers() {
    let net = net(&[]);
    for whole in [
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX-Padding: aaaaaaaaaaaaaaaaaaaaaaaa\r\n\r\nhello",
        "HTTP/1.1 200 OK\r\n\r\nhellohellohellohellohellohellohellohellohellohellohellohello",
    ] {
        let server = Server::start(move |mut visit| async move {
            visit.request().await?;
            for c in whole.as_bytes() {
                visit.stream.write_all(&[*c]).await?;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok(())
        })
        .await;
        let (result, took) = ask(&net, &server, Duration::from_millis(600)).await;
        assert_eq!(*result.unwrap_err().kind(), ErrorKind::TimedOut);
        assert!(took < Duration::from_millis(1200), "{took:?}");
    }
    // The same is fine when there is enough time
    let server = Server::start(move |mut visit| async move {
        visit.request().await?;
        for c in HELLO.as_bytes() {
            visit.stream.write_all(&[*c]).await?;
        }
        Ok(())
    })
    .await;
    assert_eq!(
        ask(&net, &server, Duration::from_secs(5)).await.0.unwrap(),
        5
    );
}

/// An answer that ends too early is an error, not a short answer.
#[tokio::test]
async fn answers_cut_short() {
    let net = net(&[]);
    for (start, want) in [
        ("", ErrorKind::Interrupted),
        ("HTTP/1.1 200 OK\r\nContent-Le", ErrorKind::Interrupted),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhello",
            ErrorKind::Interrupted,
        ),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n",
            ErrorKind::Interrupted,
        ),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
            ErrorKind::Interrupted,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
            ErrorKind::BadAnswer,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\nab",
            ErrorKind::BadAnswer,
        ),
    ] {
        let server = Server::start(move |mut visit| async move {
            visit.request().await?;
            visit.say(start).await
        })
        .await;
        let (result, _) = ask(&net, &server, Duration::from_secs(5)).await;
        let kind = result.expect_err(start).kind().clone();
        let broken = [ErrorKind::BadAnswer, ErrorKind::Interrupted];
        assert!(
            broken.contains(&kind) && broken.contains(&want),
            "{start:?}: {kind:?}"
        );
    }
    assert_eq!(net.idle_connections(), 0);
}

/// A server that sends a second answer nobody asked for: it does not become the
/// answer to the next request.
#[tokio::test]
async fn answers_nobody_asked_for() {
    let net = net(&[]);
    let server = Server::start(|mut visit| async move {
        while visit.request().await? {
            let text = if visit.number == 0 {
                [HELLO, "HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nforged"].concat()
            } else {
                HELLO.to_owned()
            };
            visit.say(&text).await?;
        }
        Ok(())
    })
    .await;
    for _ in 0..3 {
        let answer = net.send(&get(server.url("http"), OPEN)).await.unwrap();
        assert_eq!(answer.bytes().await.unwrap(), b"hello");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(server.connections(), 2);
}

/// Runs one side of a conversation with a proxy that sends these bytes,
/// whatever it is told, and then closes the connection or stays silent.
async fn talk<T>(
    says: &[u8],
    closes: bool,
    f: impl AsyncFnOnce(&mut tokio::io::DuplexStream) -> Result<T, ErrorKind>,
) -> (Result<T, ErrorKind>, Vec<u8>) {
    let (mut ours, mut theirs) = tokio::io::duplex(1 << 16);
    theirs.write_all(says).await.unwrap();
    if closes {
        theirs.shutdown().await.unwrap();
    }
    let result = f(&mut ours).await;
    drop(ours);
    let mut heard = Vec::new();
    let _: io::Result<usize> = theirs.read_to_end(&mut heard).await;
    (result, heard)
}

#[tokio::test(start_paused = true)]
async fn socks_proxies_that_lie() {
    use SocksError as S;
    let plain = Proxy::new(ProxyKind::Socks5, "proxy", 1080, "", "").unwrap();
    let login = Proxy::new(ProxyKind::Socks5, "proxy", 1080, "user", "pw").unwrap();
    let ok: &[u8] = &[5, 0, 5, 0, 0, 1, 1, 2, 3, 4, 0, 80];
    let cases: &[(&Proxy, &[u8], Result<(), S>)] = &[
        (&plain, ok, Ok(())),
        (&plain, &[5, 0, 5, 0, 0, 3, 0, 0, 80], Ok(())),
        (&plain, &[5, 0, 5, 0, 0, 3, 2, b'h', b'i', 0, 80], Ok(())),
        (&login, &[5, 2, 1, 0, 5, 0, 0, 1, 1, 2, 3, 4, 0, 80], Ok(())),
        (&login, ok, Ok(())),
        (&plain, b"HTTP/1.1 400 Bad Request\r\n\r\n", Err(S::Version)),
        (&plain, &[4, 0], Err(S::Version)),
        (&plain, &[5, 1], Err(S::Method)),
        (&login, &[5, 0xff], Err(S::Method)),
        (&login, &[5, 3], Err(S::Method)),
        // It wants a login that it was not offered
        (&plain, &[5, 2], Err(S::LoginNeeded)),
        (&plain, &[5, 0xff], Err(S::LoginNeeded)),
        (&login, &[5, 2, 1, 1], Err(S::LoginFailed)),
        (&login, &[5, 2, 5, 0], Err(S::LoginVersion)),
        (
            &plain,
            &[5, 0, 4, 0, 0, 1, 1, 2, 3, 4, 0, 80],
            Err(S::Version),
        ),
        (
            &plain,
            &[5, 0, 5, 5, 0, 1, 1, 2, 3, 4, 0, 80],
            Err(S::Reply(5)),
        ),
        (
            &plain,
            &[5, 0, 5, 0, 0, 2, 1, 2, 3, 4, 0, 80],
            Err(S::Failed),
        ),
        // The end is missing: 1.5.1 took this for a connection
        (&plain, &ok[..11], Err(S::Failed)),
        (&plain, &ok[..6], Err(S::Failed)),
        (&plain, &[5, 0, 5, 0, 0, 3], Err(S::Failed)),
        (&plain, &[5, 0, 5, 0, 0, 3, 255, 1], Err(S::Failed)),
        (&plain, &[5, 0], Err(S::Failed)),
        (&plain, &[5], Err(S::Failed)),
        (&plain, &[], Err(S::Failed)),
    ];
    for (proxy, says, want) in cases {
        let connect =
            async |s: &mut tokio::io::DuplexStream| socks_connect(s, proxy, "h.example", 80).await;
        let (got, _) = talk(says, true, connect).await;
        assert_eq!(got, want.map_err(ErrorKind::Socks), "{says:?}");
        // The same without an end: it does not wait for ever
        let (got, _) = talk(says, false, connect).await;
        let want = match want {
            Err(S::Failed) if says.get(5) != Some(&2) => Err(S::TimedOut),
            want => *want,
        };
        assert_eq!(got, want.map_err(ErrorKind::Socks), "{says:?}, silent");
    }
    // Not one byte more is read than the proxy's answer has
    let (mut ours, mut theirs) = tokio::io::duplex(100);
    theirs
        .write_all(&[ok, b"from the target"].concat())
        .await
        .unwrap();
    theirs.shutdown().await.unwrap();
    socks_connect(&mut ours, &plain, "h.example", 80)
        .await
        .unwrap();
    let mut rest = String::new();
    ours.read_to_string(&mut rest).await.unwrap();
    assert_eq!(rest, "from the target");
    // UDP
    for (says, want) in [(ok, true), (&[5, 0, 5, 0, 0, 1, 1, 2, 3, 4, 0, 0], false)] {
        let (got, _) = talk(says, true, async |s| socks_udp(s, &plain).await).await;
        assert_eq!(got, Ok(want));
    }
}

/// A name of 256 bytes and more was cut to its length modulo 256, and the rest
/// was read as something else.
#[tokio::test]
async fn long_names_and_passwords() {
    let name = |n: usize| "a".repeat(n);
    assert_eq!(socks_address(&name(255), 80).unwrap()[..2], [3, 255]);
    for n in [256, 257, 300, 512, 1 << 16] {
        assert_eq!(socks_address(&name(n), 80), Err(SocksError::TooLong), "{n}");
    }
    let accepts: &[u8] = &[5, 2, 1, 0, 5, 0, 0, 1, 1, 2, 3, 4, 0, 80];
    for (user, password, good) in [(255, 255, true), (256, 1, false), (1, 256, false)] {
        let proxy = Proxy::new(
            ProxyKind::Socks5,
            "proxy",
            1080,
            &name(user),
            &name(password),
        )
        .unwrap();
        let connect =
            async |s: &mut tokio::io::DuplexStream| socks_connect(s, &proxy, "h", 80).await;
        let (got, heard) = talk(accepts, true, connect).await;
        if good {
            assert_eq!(got, Ok(()));
        } else {
            assert_eq!(got, Err(ErrorKind::Socks(SocksError::TooLong)));
            assert_eq!(heard, [5, 2, 0, 2], "nothing of the login was sent");
        }
    }
    // A target that cannot be written down: the proxy is not even greeted
    let proxy = Proxy::new(ProxyKind::Socks5, "proxy", 1080, "u", "p").unwrap();
    let connect =
        async |s: &mut tokio::io::DuplexStream| socks_connect(s, &proxy, &name(256), 80).await;
    let (got, heard) = talk(accepts, true, connect).await;
    assert_eq!(
        (got, heard.len()),
        (Err(ErrorKind::Socks(SocksError::TooLong)), 0)
    );
}

#[tokio::test(start_paused = true)]
async fn http_proxies_that_lie() {
    let proxy = Proxy::new(ProxyKind::Http, "proxy", 3128, "", "").unwrap();
    let refused = |status| Err(ErrorKind::TunnelRefused { port: 443, status });
    let long = [&b"HTTP/1.1 200 OK\r\n"[..], &b"X: y\r\n".repeat(10_000)].concat();
    let cases: &[(&[u8], Result<(), ErrorKind>)] = &[
        (b"HTTP/1.1 200 OK\r\n\r\n", Ok(())),
        (
            b"HTTP/1.0 200 Connection established\r\nVia: x\r\n\r\n",
            Ok(()),
        ),
        (b"HTTP/1.1 200\r\n\r\n", Ok(())),
        (b"HTTP/1.1 200 OK\nVia: x\n\n", Ok(())),
        (
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n",
            refused(403),
        ),
        (
            b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n",
            refused(407),
        ),
        (b"HTTP/1.1 204 No Content\r\n\r\n", refused(204)),
        (b"HTTP/1.1 101 Switching Protocols\r\n\r\n", refused(101)),
        // It speaks for the server before the server was asked
        (
            b"HTTP/1.1 200 OK\r\n\r\nHTTP/1.1 200 OK\r\n\r\nforged",
            Err(ErrorKind::ProxySpokeFirst),
        ),
        (
            b"HTTP/1.1 200 OK\r\n\r\n\x16\x03\x03",
            Err(ErrorKind::ProxySpokeFirst),
        ),
        (
            b"HTTP/1.1 2000 OK\r\n\r\n",
            Err(ErrorKind::ProxyUnreachable),
        ),
        (b"HTTP/2 200 OK\r\n\r\n", Err(ErrorKind::ProxyUnreachable)),
        (b"SSH-2.0-OpenSSH\r\n\r\n", Err(ErrorKind::ProxyUnreachable)),
        (b"\r\n\r\n", Err(ErrorKind::ProxyUnreachable)),
        (b"HTTP/1.1 200 OK\r\n", Err(ErrorKind::ProxyUnreachable)),
        (b"", Err(ErrorKind::ProxyUnreachable)),
        (&long, Err(ErrorKind::HeadTooLarge)),
    ];
    for (says, want) in cases {
        let connect = async |s: &mut tokio::io::DuplexStream| {
            http_connect(s, &proxy, "1.2.3.4", 443, None).await
        };
        let (got, heard) = talk(says, true, connect).await;
        let says = String::from_utf8_lossy(&says[..says.len().min(40)]).into_owned();
        assert_eq!(got, *want, "{says:?}");
        assert_eq!(
            heard,
            b"CONNECT 1.2.3.4:443 HTTP/1.1\r\nHost: 1.2.3.4:443\r\n\r\n"
        );
    }
    let connect =
        async |s: &mut tokio::io::DuplexStream| http_connect(s, &proxy, "1.2.3.4", 443, None).await;
    assert_eq!(
        talk(b"HTTP/1.1 200 OK\r\n", false, connect).await.0,
        Err(ErrorKind::TimedOut)
    );
}

/// A host in a URL cannot become more than a host on the way to a proxy.
#[tokio::test]
async fn nothing_slips_into_a_request() {
    let proxy = Server::http_proxy(None).await;
    let net = net(&[]);
    net.set_proxies(all_through(profile(&proxy.url("http")).unwrap()));
    for url in [
        "http://a.example%0d%0aX-Evil:%201/",
        "http://a.example%20evil/",
        "http://a.example\\@b.example/",
        "http://[::1]%0d%0a/",
        "http://a.example:80%0d/",
        "http://a.example;b/",
        "http://a.example,b/",
        "http://a\u{0}b/",
        "http://%5b::1%5d/",
    ] {
        let e = crate::Request::get(url, OPEN, crate::Purpose::Notification).unwrap_err();
        assert_eq!(*e.kind(), ErrorKind::BadUrl, "{url}");
    }
    // In the path and the query it stays data
    let odd = "http://a.example/%0d%0aX-Evil:%201?q=\u{2028} HTTP/1.1%0d%0aX-Evil: 1";
    net.send(&get(odd, OPEN)).await.unwrap();
    let seen = proxy.seen().remove(0);
    assert_eq!(seen.lines().count(), 4, "{seen}");
    assert!(!seen.contains("\nX-Evil"), "{seen}");
}
