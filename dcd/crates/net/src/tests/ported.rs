//! The tests of the Go package `netutil`, by their old names.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use tokio::net::{TcpListener, TcpSocket, TcpStream};

use super::pki::{Authority, https_server, trusting};
use super::world::*;
use crate::address::interleave;
use crate::dial::{CONNECT_STAGGER, HANDSHAKE_STAGGER, dial, dial_tls};
use crate::policy::Reach;
use crate::{ErrorKind, SocksError, host_ip};

/// TestHostIP
#[test]
fn host_ips() {
    for (host, want) in [
        ("127.0.0.1", "127.0.0.1"),
        ("2130706433", "127.0.0.1"),
        ("0x7f000001", "127.0.0.1"),
        ("0x7f.1", "127.0.0.1"),
        ("127.1", "127.0.0.1"),
        ("127.0.1", "127.0.0.1"),
        ("0177.0.0.1", "127.0.0.1"),
        ("127.000.000.001", "127.0.0.1"),
        ("10.1.0xb01", "10.1.11.1"),
        ("::1", "::1"),
        ("::ffff:127.0.0.1", "127.0.0.1"),
        ("example.org", ""),
        ("1.2.3.4.5", ""),
        ("256.0.0.1", ""),
        ("1.0x1000000", ""),
        ("0x", ""),
        ("08.1.1.1", ""),
        ("1e3", ""),
        ("", ""),
    ] {
        assert_eq!(
            host_ip(host).map(|ip| ip.to_string()).unwrap_or_default(),
            want,
            "{host}"
        );
    }
    let net = net(&[]);
    for host in ["2130706433", "0x7f.1", "127.1", "a.localhost", "LOCALHOST."] {
        assert!(
            net.rules().literal(Reach::Guard, host, "80").is_err(),
            "{host}"
        );
    }
}

/// TestStrict, TestStrictTranslated
#[test]
fn strict_addresses() {
    let net = net(&[]);
    let strict = |a: &str| !net.rules().allows(Reach::Strict, ip(a));
    for refused in [
        "127.0.0.1",
        "127.8.9.10",
        "0.0.0.0",
        "0.1.2.3",
        "169.254.169.254",
        "10.0.0.1",
        "10.255.255.255",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.1",
        "100.64.0.1",
        "100.127.255.254",
        "192.0.0.8",
        "192.0.2.1",
        "198.18.0.1",
        "198.51.100.7",
        "203.0.113.5",
        "224.0.0.1",
        "239.255.255.250",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::127.0.0.1",
        "::ffff:127.0.0.1",
        "::ffff:192.168.1.1",
        "::ffff:100.64.0.1",
        "64:ff9b::7f00:1",
        "64:ff9b:1::a00:1",
        "2002:c0a8:101::1",
        "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        "2001:db8::1",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1",
        "fec0::1",
        "ff02::1",
        "100::1",
        "::ffff:0:a00:1",
        "::ffff:0:808:808",
        "::ffff:0:0:0",
    ] {
        assert!(strict(refused), "{refused}");
    }
    for allowed in [
        "1.1.1.1",
        "93.184.216.34",
        "100.63.255.255",
        "100.128.0.0",
        "172.32.0.1",
        "192.169.0.1",
        "2606:4700:4700::1111",
        "2a00:1450:4001:80b::200e",
        "::ffff:8.8.8.8",
    ] {
        assert!(!strict(allowed), "{allowed}");
    }
    // The addresses this machine really has
    let real = crate::Net::new(no_roots());
    for own in dcd_sys::interface_addresses().unwrap() {
        assert!(!real.rules().allows(Reach::Guard, own), "{own}");
        assert!(!real.rules().allows(Reach::Strict, own), "{own}");
    }
    for port in ["80", "443"] {
        assert!(
            net.rules().literal(Reach::Strict, "8.8.8.8", port).is_ok(),
            "{port}"
        );
    }
    for port in ["22", "8080", "0", "", "0080", "443 ", "65536", "-80"] {
        assert!(
            net.rules().literal(Reach::Strict, "8.8.8.8", port).is_err(),
            "{port}"
        );
    }
}

/// TestResolveChecked
#[tokio::test]
async fn resolve_checked() {
    let (net, asked) = net_with(
        no_roots(),
        &[
            (
                "public.example",
                &["93.184.216.34", "2606:2800:220:1:248:1893:25c8:1946"],
            ),
            ("mixed.example", &["93.184.216.34", "192.168.1.1"]),
            ("rebind.example", &["10.0.0.5"]),
            ("mapped.example", &["::ffff:127.0.0.1"]),
            ("cgnat.example", &["100.64.3.4"]),
            ("nothing.example", &[]),
        ],
    );
    let strict = |host: &'static str| net.rules().resolve(Reach::Strict, host, "80");
    assert_eq!(strict("public.example").await.unwrap().len(), 2);
    for host in [
        "mixed.example",
        "rebind.example",
        "mapped.example",
        "cgnat.example",
    ] {
        let e = strict(host).await.unwrap_err();
        assert!(matches!(e, ErrorKind::AddressNotAllowed(_)), "{host}: {e}");
    }
    assert_eq!(strict("nothing.example").await, Err(ErrorKind::NoAddress));
    assert_eq!(strict("8.8.8.8").await, Ok(vec![ip("8.8.8.8")]));
    // No resolver is asked for these
    asked.store(0, Ordering::SeqCst);
    for host in [
        "127.0.0.1",
        "2130706433",
        "0x7f.1",
        "0177.0.0.1",
        "127.1",
        "10.1.0xb01",
        "::1",
        "localhost",
        "LOCALHOST.",
        "a.localhost",
        "192.168.1.1",
        "0xa9.254.169.254",
        "",
    ] {
        assert!(strict(host).await.is_err(), "{host}");
    }
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    // With brackets it is no address, and no name either
    assert_eq!(strict("[::1]").await, Err(ErrorKind::NotResolved));
}

/// TestRule: strict rules for some hosts, the usual guard for the others
#[tokio::test]
async fn rules_by_host() {
    let net = net(&[
        ("public.example", &["93.184.216.34"]),
        ("mixed.example", &["93.184.216.34", "192.168.1.1"]),
        ("lan.example", &["192.168.1.20"]),
        ("loop.example", &["127.0.0.1", "192.168.1.20"]),
    ]);
    for (trusted, url, allowed) in [
        ("lan.example", "https://public.example/", true),
        ("lan.example", "http://public.example:8080/", false),
        ("lan.example", "https://mixed.example/", false),
        ("lan.example", "http://10.0.0.1/", false),
        ("lan.example", "http://100.64.0.1/", false),
        ("lan.example", "http://[::ffff:0:a00:1]/", false),
        ("lan.example", "http://8.8.8.8/", true),
        ("lan.example", "http://localhost/", false),
        ("lan.example", "http://lan.example:9117/", true),
        ("192.168.1.20", "http://192.168.1.20:9117/", true),
        ("lan.example", "http://192.168.1.20:9117/", false),
        ("lan.example", "http://loop.example/", false),
        ("loop.example", "http://loop.example:22/", true),
    ] {
        let purpose = crate::Purpose::SearchTorrent {
            trusted_host: Some(trusted.into()),
        };
        let target = net.target(OPEN, &purpose, url).await;
        assert_eq!(target.is_ok(), allowed, "{url}: {target:?}");
    }
    // The guard leaves out the refused addresses and keeps the others
    let found = net
        .rules()
        .resolve(Reach::Guard, "loop.example", "80")
        .await;
    assert_eq!(found, Ok(vec![ip("192.168.1.20")]));
}

/// TestDialStrict: nothing is sent to a refused address
#[tokio::test]
async fn dial_strict() {
    let server = Server::on("0.0.0.0:0", |mut visit| async move {
        visit.request().await?;
        visit.say(HELLO).await
    })
    .await;
    let port = server.at.port();
    let net = net(&[
        ("own.example", &["10.77.0.1"]),
        ("loop.example", &["127.0.0.1"]),
    ]);
    for host in [
        "127.0.0.1",
        "2130706433",
        "localhost",
        "0.0.0.0",
        "loop.example",
        "[::1]",
    ] {
        for request in [
            get_strict(format!("http://{host}:{port}/")),
            get_strict(format!("http://{host}/")),
        ] {
            let e = net.send(&request).await.unwrap_err();
            assert!(e.to_string().ends_with("is not allowed"), "{e}");
        }
        let e = net
            .send(&get(format!("http://{host}:{port}/"), GUARDED))
            .await
            .unwrap_err();
        assert!(matches!(e.kind(), ErrorKind::AddressNotAllowed(_)), "{e}");
        let connect = net
            .connect(OPEN, &crate::Purpose::Plugin, format!("http://{host}/"))
            .await;
        assert!(matches!(
            connect.unwrap_err().kind(),
            ErrorKind::AddressNotAllowed(_)
        ));
    }
    assert_eq!(server.connections(), 0);
    // An administrator's own request reaches it
    let answer = net
        .send(&get(format!("http://loop.example:{port}/"), OPEN))
        .await
        .unwrap();
    assert_eq!(
        (
            answer.bytes().await.unwrap().as_slice(),
            server.connections()
        ),
        (&b"hello"[..], 1)
    );
}

/// TestInterleave
#[tokio::test]
async fn families_take_turns() {
    let list = |l: &[&str]| l.iter().map(|a| ip(a)).collect::<Vec<_>>();
    let (a4, b4, a6, b6) = ("192.0.2.1", "192.0.2.2", "2001:db8::1", "2001:db8::2");
    for (from, want) in [
        (vec![a4, a6], vec![a4, a6]),
        (vec![a6, a4], vec![a6, a4]),
        (vec![a4, b4, a6, b6], vec![a4, a6, b4, b6]),
        (vec![a6, b6, a4], vec![a6, a4, b6]),
        (vec![], vec![]),
    ] {
        assert_eq!(interleave(&list(&from)), list(&want));
    }
    assert_eq!(dial(&[], 443).await.unwrap_err(), ErrorKind::NoAddress);
    // Every address fails: the last error comes back
    let port = closed_port().await;
    let two = [ip("127.0.0.2"), ip("127.0.0.1")];
    assert_eq!(dial(&two, port).await.unwrap_err(), ErrorKind::Refused);
}

async fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// TestDialRace: the first address refuses, the next one answers
#[tokio::test]
async fn a_refusal_does_not_cost_time() {
    let server = Server::saying(HELLO).await;
    let start = Instant::now();
    let stream = dial(&[ip("127.0.0.2"), ip("127.0.0.1")], server.at.port())
        .await
        .unwrap();
    assert_eq!(stream.peer_addr().unwrap(), server.at);
    assert!(start.elapsed() < CONNECT_STAGGER, "{:?}", start.elapsed());
}

fn tls_config(ca: &Authority) -> Arc<rustls::ClientConfig> {
    #[expect(deprecated, reason = "as in the client")]
    let provider = rustls::crypto::ring::default_provider();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(trusting(ca).store())
        .with_no_client_auth();
    Arc::new(config)
}

const VALID: (&str, &str) = ("20200101000000Z", "20990101000000Z");

/// TestTLSRaceHandshakeStalls: the first address takes the connection and never
/// answers the handshake
#[tokio::test]
async fn a_silent_address_does_not_hold_up() {
    let ca = Authority::new("ca");
    let good = https_server("127.0.0.1:0", ca.server(&["example.com"], VALID)).await;
    let silent = TcpListener::bind(("127.0.0.2", good.port())).await.unwrap();
    let start = Instant::now();
    let name = ServerName::try_from("example.com").unwrap();
    let both = [ip("127.0.0.2"), ip("127.0.0.1")];
    let stream = dial_tls(&both, good.port(), &tls_config(&ca), &name)
        .await
        .unwrap();
    let took = start.elapsed();
    assert_eq!(stream.get_ref().0.peer_addr().unwrap(), good);
    assert!(
        took >= HANDSHAKE_STAGGER && took < 2 * HANDSHAKE_STAGGER,
        "{took:?}"
    );
    // The one that lost is closed, not left behind
    let (mut left, _) = silent.accept().await.unwrap();
    let mut rest = Vec::new();
    let read = tokio::io::AsyncReadExt::read_to_end(&mut left, &mut rest);
    let _ = tokio::time::timeout(Duration::from_secs(2), read)
        .await
        .expect("still open");
}

/// Makes connections to 127.0.0.2 hang: a listener whose queue is full drops
/// the next ones.
async fn hanging(port: u16) -> impl Sized {
    let socket = TcpSocket::new_v4().unwrap();
    socket
        .bind(format!("127.0.0.2:{port}").parse().unwrap())
        .unwrap();
    let listener = socket.listen(0).unwrap();
    let mut open = Vec::new();
    loop {
        let connect = TcpStream::connect(("127.0.0.2", port));
        match tokio::time::timeout(Duration::from_millis(300), connect).await {
            Ok(stream) => open.push(stream.unwrap()),
            Err(_) => return (listener, open),
        }
        assert!(open.len() < 20, "connections do not hang here");
    }
}

/// TestRaceConnectHangs: the first address never connects
#[tokio::test]
async fn a_hanging_address_does_not_hold_up() {
    let ca = Authority::new("ca");
    let good = https_server("127.0.0.1:0", ca.server(&["example.com"], VALID)).await;
    let _hanging = hanging(good.port()).await;
    let name = ServerName::try_from("example.com").unwrap();
    let both = [ip("127.0.0.2"), ip("127.0.0.1")];
    let start = Instant::now();
    let stream = dial_tls(&both, good.port(), &tls_config(&ca), &name)
        .await
        .unwrap();
    assert_eq!(stream.get_ref().0.peer_addr().unwrap(), good);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    let start = Instant::now();
    let stream = dial(&both, good.port()).await.unwrap();
    assert_eq!(stream.peer_addr().unwrap(), good);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
}

/// TestGuardPinsHTTPProxy: the proxy gets the address that was checked, not a
/// name it would resolve again
#[tokio::test]
async fn http_proxy_gets_the_checked_address() {
    let origin = Server::saying("HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\norigin").await;
    let proxy = Server::http_proxy(Some(origin.at)).await;
    let names: &[(&str, &[&str])] = &[
        ("public.example", &["93.184.216.34"]),
        ("inside.example", &["127.0.0.1"]),
    ];
    let net = net(names);
    net.set_proxies(all_through(profile(&proxy.url("http")).unwrap()));
    let answer = net
        .send(&get("http://public.example/file?x=1", GUARDED))
        .await
        .unwrap();
    assert_eq!(answer.bytes().await.unwrap(), b"origin");
    let asked = origin.seen();
    assert!(
        asked[0].starts_with("GET /file?x=1 HTTP/1.1\r\nHost: public.example\r\n"),
        "{asked:?}"
    );
    let e = net
        .send(&get("http://inside.example/", GUARDED))
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ErrorKind::AddressNotAllowed(_)), "{e}");
    // This backend waits for a request it can read
    let https = get("https://public.example/file", GUARDED).timeout(Duration::from_millis(300));
    assert_eq!(
        *net.send(&https).await.unwrap_err().kind(),
        ErrorKind::TimedOut
    );
    let connects = [
        "CONNECT 93.184.216.34:80 HTTP/1.1",
        "CONNECT 93.184.216.34:443 HTTP/1.1",
    ];
    assert_eq!(firsts(&proxy.seen()), connects);

    // A proxy that opens no tunnel to port 80: the request fails, and the proxy
    // never gets the name
    let proxy = Server::http_proxy(None).await;
    net.set_proxies(all_through(profile(&proxy.url("http")).unwrap()));
    for request in [
        get("http://public.example/", GUARDED),
        get_strict("http://public.example/"),
    ] {
        for _ in 0..2 {
            let e = net.send(&request).await.unwrap_err();
            assert_eq!(
                *e.kind(),
                ErrorKind::TunnelRefused {
                    port: 80,
                    status: 403
                }
            );
        }
        assert_eq!(firsts(&proxy.seen()), [connects[0]; 2]);
    }

    // Without the guard the proxy gets the name, as before
    let answer = net
        .send(&get("http://inside.example/file", OPEN))
        .await
        .unwrap();
    assert_eq!(answer.bytes().await.unwrap(), b"proxied");
    assert_eq!(
        firsts(&proxy.seen()),
        ["GET http://inside.example/file HTTP/1.1"]
    );
}

/// TestGuardPinsSOCKS5: a socks5 proxy gets the checked address; with remote
/// DNS only addresses can be judged
#[tokio::test]
async fn socks_proxy_gets_the_checked_address() {
    let proxy = Server::socks_proxy(None).await;
    let (net, asked) = net_with(no_roots(), &[("public.example", &["93.184.216.34"])]);
    for (scheme, want, lookups) in [
        ("socks5", "93.184.216.34:8080", 1),
        ("socks5h", "name:public.example:8080", 0),
    ] {
        net.set_proxies(all_through(profile(&proxy.url(scheme)).unwrap()));
        asked.store(0, Ordering::SeqCst);
        let e = net
            .send(&get("http://public.example:8080/", GUARDED))
            .await
            .unwrap_err();
        assert_eq!(*e.kind(), ErrorKind::Socks(SocksError::Reply(2)));
        assert_eq!(firsts(&proxy.seen()), [want]);
        assert_eq!(asked.load(Ordering::SeqCst), lookups, "{scheme}");
        for local in [
            "127.1",
            "localhost",
            "a.localhost",
            "0x7f000001",
            "[::1]",
            "10.77.0.1",
        ] {
            let e = net
                .send(&get(format!("http://{local}:8080/"), GUARDED))
                .await
                .unwrap_err();
            assert!(
                matches!(e.kind(), ErrorKind::AddressNotAllowed(_)),
                "{scheme} {local}: {e}"
            );
        }
        assert_eq!(proxy.seen(), [""; 0]);
    }
}
