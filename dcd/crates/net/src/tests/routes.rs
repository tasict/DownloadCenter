//! Nothing is reached by a way that was not checked.

use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::pki::{Authority, https_server, trusting};
use super::world::*;
use crate::policy::Reach;
use crate::proxy::{Profile, Proxies, ProxyKind, ProxyProblem};
use crate::{Caller, ErrorKind, Net, Proxy, Purpose, Request, SocksError};

/// The service that says whether a port can be reached has to see the address of
/// the NAS, not that of a proxy, and it only knows IPv4.
#[tokio::test]
async fn directly_whatever_the_settings_say() {
    let direct = Server::saying(HELLO).await;
    let proxy = Server::http_proxy(None).await;
    let net = net(&[
        ("both.example", &["::1", "127.0.0.1"]),
        ("six.example", &["::1"]),
    ]);
    net.set_proxies(all_through(profile(&proxy.url("http")).unwrap()));
    let port = direct.at.port();
    let to = |host: &str| get(format!("http://{host}:{port}/"), OPEN);
    let answer = net.send_directly(&to("both.example")).await.unwrap();
    assert_eq!(answer.status, 200);
    assert_eq!(direct.connections(), 1);
    assert_eq!(proxy.connections(), 0);

    let error = net.send_directly(&to("six.example")).await.unwrap_err();
    assert_eq!(*error.kind(), ErrorKind::NoAddress);
    // The rules hold for it too
    let strict = get_strict(format!("http://127.0.0.1:{port}/"));
    assert!(net.send_directly(&strict).await.is_err());
    assert_eq!(direct.connections(), 1);
}

/// Whatever is wrong with the proxy, the server is not asked directly.
#[tokio::test]
async fn a_dead_proxy_never_means_a_direct_connection() {
    let direct = Server::saying(HELLO).await;
    let closed = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let hangs_up = Server::start(|_| async { Ok(()) }).await;
    let garbage = Server::start(|mut visit| async move {
        let _ = visit.stream.read_u8().await;
        visit.say("SSH-2.0-OpenSSH\r\n\r\n").await
    })
    .await;
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let refuses = Server::start(|mut visit| async move {
        visit.request().await?;
        visit
            .say("HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
    })
    .await;
    let port = direct.at.port();
    // Allowed under every rule, and leads to the server when somebody connects
    // to it. The strict rules allow no other port than these two
    let net = net(&[
        ("direct.example", &["127.0.0.1"]),
        ("lan.example", &["192.168.1.20"]),
    ]);
    let mut tried = 0;
    for scheme in ["http", "socks5", "socks5h"] {
        for at in [
            closed,
            hangs_up.at,
            garbage.at,
            silent.local_addr().unwrap(),
            refuses.at,
        ] {
            net.set_proxies(all_through(profile(&format!("{scheme}://{at}")).unwrap()));
            for request in [
                get(format!("http://direct.example:{port}/"), OPEN),
                get(format!("https://direct.example:{port}/"), OPEN),
                get(format!("http://lan.example:{port}/"), GUARDED),
                get(format!("https://lan.example:{port}/"), GUARDED),
                get_strict("http://8.8.8.8/"),
            ] {
                let request = request.timeout(Duration::from_millis(400));
                let sent = net.send(&request).await;
                let http_open = scheme == "http" && at == refuses.at && !request.to.https;
                match sent {
                    // What the proxy itself says to a request it reads
                    Ok(answer) => assert!(http_open && answer.status == 502, "{scheme} {at}"),
                    Err(e) => assert!(
                        matches!(
                            e.kind(),
                            ErrorKind::ProxyUnreachable
                                | ErrorKind::Socks(_)
                                | ErrorKind::TimedOut
                                | ErrorKind::TunnelRefused { .. }
                                | ErrorKind::Interrupted
                                | ErrorKind::BadAnswer
                        ),
                        "{scheme} {at}: {e}"
                    ),
                }
                tried += 1;
            }
        }
    }
    assert_eq!((tried, direct.connections()), (75, 0));

    // TestBadProxyFails: a setting that cannot be used
    let good = profile("http://proxy.example:3128").unwrap();
    for (host, port) in [
        ("", 3128),
        ("[::1", 3128),
        ("a b", 3128),
        ("proxy.example", 0),
        ("a/b", 1),
    ] {
        for kind in [
            ProxyKind::Http,
            ProxyKind::Socks5,
            ProxyKind::Socks5RemoteDns,
        ] {
            net.set_proxies(all_through(Profile {
                kind,
                host: host.into(),
                port,
                ..good.clone()
            }));
            for caller in [OPEN, GUARDED] {
                let e = net
                    .send(&get(direct.url("http"), caller))
                    .await
                    .unwrap_err();
                assert_eq!(*e.kind(), ErrorKind::BadProxy, "{host:?}:{port}");
            }
        }
    }
    // A proxy whose name nobody knows
    net.set_proxies(all_through(good.clone()));
    let e = net.send(&get(direct.url("http"), OPEN)).await.unwrap_err();
    assert_eq!(*e.kind(), ErrorKind::ProxyUnreachable);

    // A proxy that is gone, not allowed, or required and not there
    let download = |proxy: &str, caller| {
        let purpose = Purpose::Download {
            proxy: proxy.into(),
        };
        Request::get(direct.url("http"), caller, purpose).unwrap()
    };
    let user = Caller::Program { admin: false };
    let admins_only = Profile {
        for_users: false,
        ..good
    };
    net.set_proxies(Proxies {
        profiles: vec![admins_only],
        required_for_users: true,
        ..Proxies::default()
    });
    for (choice, caller, problem) in [
        ("gone", OPEN, ProxyProblem::Gone),
        ("gone", user, ProxyProblem::Gone),
        ("p", user, ProxyProblem::NotAllowed),
        ("", user, ProxyProblem::Required),
        ("none", user, ProxyProblem::Required),
    ] {
        let e = net.send(&download(choice, caller)).await.unwrap_err();
        assert_eq!(*e.kind(), ErrorKind::Proxy(problem), "{choice}");
    }
    assert_eq!(direct.connections(), 0);
    // And without any proxy it is reached, so the test looks at the right door
    net.set_proxies(Proxies::default());
    assert!(net.send(&get(direct.url("http"), OPEN)).await.is_ok());
    assert_eq!(direct.connections(), 1);
}

/// The connection an administrator's request left open is not one a guarded
/// request can use.
#[tokio::test]
async fn pooled_connections_keep_to_their_rules() {
    let server = Server::saying(HELLO).await;
    let url = format!("http://nas.example:{}/", server.at.port());
    let net = net(&[("nas.example", &["127.0.0.1"])]);
    let ask = async |caller| match net.send(&get(&url, caller)).await {
        Ok(answer) => answer.bytes().await.map(|_| ()),
        Err(e) => Err(e),
    };
    ask(OPEN).await.unwrap();
    assert_eq!((net.idle_connections(), server.connections()), (1, 1));
    let e = ask(GUARDED).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "nas.example: address 127.0.0.1 is not allowed"
    );
    assert_eq!((server.seen().len(), server.connections()), (1, 1));
    // The same rules use it again
    ask(OPEN).await.unwrap();
    assert_eq!((net.idle_connections(), server.connections()), (1, 1));

    // Neither is one that went another way
    let proxy = Server::http_proxy(None).await;
    net.set_proxies(all_through(profile(&proxy.url("http")).unwrap()));
    assert_eq!(net.idle_connections(), 0);
    ask(OPEN).await.unwrap();
    assert_eq!((proxy.connections(), server.connections()), (1, 1));
    // The same proxy with another login is another way
    let with_login = format!("http://u:p@{}", proxy.at);
    let mut both = all_through(profile(&proxy.url("http")).unwrap());
    both.profiles.push(Profile {
        id: "q".into(),
        ..profile(&with_login).unwrap()
    });
    net.set_proxies(both);
    for choice in ["p", "q", "p", "q"] {
        let purpose = Purpose::Download {
            proxy: choice.into(),
        };
        let answer = net
            .send(&Request::get(&url, OPEN, purpose).unwrap())
            .await
            .unwrap();
        answer.bytes().await.unwrap();
    }
    assert_eq!((proxy.connections(), net.idle_connections()), (3, 2));
    let logins = proxy
        .seen()
        .iter()
        .filter(|s| s.contains("Proxy-Authorization"))
        .count();
    assert_eq!(logins, 2);
}

/// The guard's own connections are used again for the guard, and a tunnel stays
/// with the host it was made for.
#[tokio::test]
async fn tunnels_are_not_shared_between_hosts() {
    let origin = Server::saying(HELLO).await;
    let proxy = Server::http_proxy(Some(origin.at)).await;
    let net = net(&[("a.example", &["8.8.8.8"]), ("b.example", &["8.8.8.8"])]);
    net.set_proxies(all_through(profile(&proxy.url("http")).unwrap()));
    for url in [
        "http://a.example/",
        "http://a.example/2",
        "http://b.example/",
        "http://A.example/3",
    ] {
        let answer = net.send(&get(url, GUARDED)).await;
        if let Ok(answer) = answer {
            answer.bytes().await.unwrap();
        }
    }
    assert_eq!(firsts(&proxy.seen()), ["CONNECT 8.8.8.8:80 HTTP/1.1"; 2]);
    let hosts: Vec<_> = origin
        .seen()
        .iter()
        .map(|s| s.lines().nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(
        hosts,
        [
            "Host: a.example",
            "Host: a.example",
            "Host: b.example",
            "Host: A.example"
        ]
    );
}

/// The name is resolved once: the answer that is checked is the one connected
/// to, whatever the next answer would be.
#[tokio::test]
async fn no_second_answer() {
    let inside = Server::saying(HELLO).await;
    let answers = Arc::new(Mutex::new(Vec::new()));
    let next = answers.clone();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let lookup = move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        let mut next: std::sync::MutexGuard<'_, Vec<IpAddr>> = next.lock().unwrap();
        let answer = if next.len() > 1 {
            next.remove(0)
        } else {
            next[0]
        };
        Box::pin(std::future::ready(Ok(vec![answer]))) as crate::LookupFuture
    };
    let own = || Ok(OWN.iter().map(|a| ip(a)).collect());
    let net = Net::with(no_roots(), Arc::new(lookup), Arc::new(own));
    let port = inside.at.port();
    let proxy = Server::http_proxy(None).await;
    let socks = Server::socks_proxy(None).await;
    for through in [None, Some(proxy.url("http")), Some(socks.url("socks5"))] {
        net.set_proxies(through.map_or(Proxies::default(), |p| all_through(profile(&p).unwrap())));
        for scheme in ["http", "https"] {
            // First an address where nobody is, then this machine
            *answers.lock().unwrap() = vec![ip("192.0.2.1"), ip("127.0.0.1")];
            asked.store(0, Ordering::SeqCst);
            let request = get(format!("{scheme}://rebind.example:{port}/"), GUARDED);
            let _ = net
                .send(&request.timeout(Duration::from_millis(700)))
                .await
                .unwrap_err();
            assert_eq!(asked.load(Ordering::SeqCst), 1);
            // Now the second answer is there, and is refused
            let e = net
                .send(&get(format!("{scheme}://rebind.example:{port}/"), GUARDED))
                .await;
            assert!(matches!(
                e.unwrap_err().kind(),
                ErrorKind::AddressNotAllowed(_)
            ));
        }
    }
    assert_eq!(inside.connections(), 0);
    let connect = format!("CONNECT 192.0.2.1:{port} HTTP/1.1");
    assert_eq!(firsts(&proxy.seen()), [connect.as_str(); 2]);
    let target = format!("192.0.2.1:{port}");
    assert_eq!(firsts(&socks.seen()), [target.as_str(); 2]);
}

/// A name that stands for a public and for a private address.
#[tokio::test]
async fn mixed_names() {
    let net = net(&[
        ("mixed.example", &["93.184.216.34", "192.168.1.1"]),
        (
            "own.example",
            &[
                "93.184.216.34",
                "10.77.0.1",
                "fd77::1",
                "::ffff:127.0.0.1",
                "fe80::1",
            ],
        ),
    ]);
    let target = async |caller, purpose: Purpose, host: &str| {
        net.target(caller, &purpose, format!("https://{host}/"))
            .await
            .map(|t| t.addresses)
    };
    let refused = |what: &str| Err(ErrorKind::AddressNotAllowed(what.into()));
    let kind = |r: Result<Vec<IpAddr>, crate::Error>| r.map_err(|e| e.kind().clone());
    // The strict rules refuse the name as a whole
    let strict = target(OPEN, Purpose::Plugin, "mixed.example").await;
    assert_eq!(kind(strict), refused("192.168.1.1"));
    let strict = target(OPEN, Purpose::Plugin, "own.example").await;
    assert_eq!(kind(strict), refused("10.77.0.1"));
    // The guard protects this NAS, not the LAN: its own addresses are left out
    let guarded = target(GUARDED, Purpose::Page, "mixed.example").await;
    assert_eq!(
        kind(guarded),
        Ok(vec![ip("93.184.216.34"), ip("192.168.1.1")])
    );
    let guarded = target(GUARDED, Purpose::Page, "own.example").await;
    assert_eq!(kind(guarded), Ok(vec![ip("93.184.216.34")]));
}

/// The addresses of this NAS are read again after a minute, and while they are
/// not known every address could be one.
#[tokio::test(start_paused = true)]
async fn own_addresses_change() {
    let list = Arc::new(Mutex::new(Err(io::ErrorKind::Other)));
    let (now, reads) = (list.clone(), Arc::new(AtomicUsize::new(0)));
    let count = reads.clone();
    let own = move || {
        count.fetch_add(1, Ordering::SeqCst);
        let now: Result<Vec<IpAddr>, io::ErrorKind> = now.lock().unwrap().clone();
        now.map_err(io::Error::from)
    };
    let lookup = |_| Box::pin(std::future::ready(Ok(vec![]))) as crate::LookupFuture;
    let net = Net::with(no_roots(), Arc::new(lookup), Arc::new(own));
    let allowed = |a: &str| net.rules().allows(Reach::Guard, ip(a));
    assert!(!allowed("192.168.1.5") && !allowed("8.8.8.8"));
    assert!(net.rules().allows(Reach::Open, ip("8.8.8.8")));
    *list.lock().unwrap() = Ok(vec![ip("192.168.1.5"), ip("::ffff:192.168.1.6")]);
    assert!(!allowed("192.168.1.5") && !allowed("192.168.1.6") && allowed("192.168.1.7"));
    let before = reads.load(Ordering::SeqCst);
    *list.lock().unwrap() = Ok(vec![ip("192.168.1.7")]);
    tokio::time::advance(Duration::from_secs(59)).await;
    assert!(allowed("192.168.1.7"));
    assert_eq!(reads.load(Ordering::SeqCst), before);
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(!allowed("192.168.1.7") && allowed("192.168.1.5"));
    // The last list that could be read stays
    *list.lock().unwrap() = Err(io::ErrorKind::Other);
    tokio::time::advance(Duration::from_secs(120)).await;
    assert!(!allowed("192.168.1.7") && allowed("192.168.1.5"));
}

/// A server behind a proxy cannot make the NAS show its own address by leading
/// it to one without a rule.
#[tokio::test]
async fn redirects_stay_with_their_proxy() {
    let there = Server::saying(HELLO).await;
    let elsewhere = "http://second.example/";
    let leads_there =
        "HTTP/1.1 302 X\r\nLocation: http://second.example/\r\nContent-Length: 0\r\n\r\n";
    let from = Server::saying(leads_there).await;
    let proxy = Server::http_proxy(Some(from.at)).await;
    let other = Server::http_proxy(Some(there.at)).await;
    let net = net(&[
        ("first.example", &["203.0.113.1"]),
        ("second.example", &["203.0.113.2"]),
    ]);
    let for_first = Profile {
        sites: "first.example".into(),
        ..profile(&proxy.url("http")).unwrap()
    };
    let for_second = Profile {
        id: "q".into(),
        sites: "second.example".into(),
        ..profile(&other.url("http")).unwrap()
    };
    let first = |admin| {
        let purpose = Purpose::Download {
            proxy: String::new(),
        };
        let caller = Caller::Program { admin };
        Request::get("http://first.example/", caller, purpose).unwrap()
    };
    for (admin, required) in [(true, false), (false, true)] {
        net.set_proxies(Proxies {
            profiles: vec![for_first.clone()],
            required_for_users: required,
            ..Proxies::default()
        });
        let first = first(admin);
        let answer = net.send(&first).await.unwrap();
        let next = first.redirect(&answer, 5).unwrap().unwrap();
        proxy.seen();
        net.send(&next).await.unwrap();
        assert!(proxy.seen()[0].starts_with("CONNECT 203.0.113.2:80 "));
        // By itself it would go there directly, or not at all
        let alone = net.target(first.caller, &first.purpose, elsewhere).await;
        assert_eq!(alone.is_err(), required);
        assert!(alone.is_err() || alone.unwrap().proxy.is_none());
    }
    // A rule of its own counts
    net.set_proxies(Proxies {
        profiles: vec![for_first, for_second],
        ..Proxies::default()
    });
    let first = first(true);
    let answer = net.send(&first).await.unwrap();
    let next = first.redirect(&answer, 5).unwrap().unwrap();
    proxy.seen();
    net.send(&next).await.unwrap();
    assert_eq!((proxy.seen().len(), there.connections()), (0, 1));
}

/// Each step of a redirect is decided again, and what is meant for one server
/// does not reach another.
#[tokio::test]
async fn redirects() {
    let inside = Server::saying(HELLO).await;
    let to = Arc::new(Mutex::new(String::new()));
    let location = to.clone();
    let from = Server::start(move |mut visit| {
        let location = location.clone();
        async move {
            while visit.request().await? {
                let answer = location.lock().unwrap().clone();
                visit.say(&answer).await?;
            }
            Ok(())
        }
    })
    .await;
    let set = |status: u16, location: &str| {
        *to.lock().unwrap() =
            format!("HTTP/1.1 {status} X\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n");
    };
    // To the guard the first server is somewhere in the LAN
    let proxy = Server::http_proxy(Some(from.at)).await;
    let net = net(&[
        ("first.example", &["192.168.1.20"]),
        ("inside.example", &["127.0.0.1"]),
    ]);
    net.set_proxies(all_through(profile(&proxy.url("http")).unwrap()));
    let first = get("http://first.example/a/b?key=1", GUARDED)
        .header("Cookie", "session=1")
        .and_then(|r| r.header("Accept-Language", "de"))
        .unwrap();
    let follow = async |request: &Request, status, location: &str| {
        set(status, location);
        let answer = net.send(request).await.unwrap();
        request.redirect(&answer, 5)
    };
    for location in [
        format!("http://inside.example:{}/", inside.at.port()),
        format!("http://127.1:{}/", inside.at.port()),
        format!("//localhost:{}/", inside.at.port()),
    ] {
        let next = follow(&first, 302, &location).await.unwrap().unwrap();
        let e = net.send(&next).await.unwrap_err();
        assert!(
            matches!(e.kind(), ErrorKind::AddressNotAllowed(_)),
            "{location}: {e}"
        );
    }
    for bad in [
        "file:///etc/passwd",
        "gopher://h/",
        "http://",
        "http://a b/",
        "magnet:?xt=1",
    ] {
        let next = follow(&first, 302, bad).await.unwrap();
        assert_eq!(*next.unwrap_err().kind(), ErrorKind::BadUrl, "{bad}");
    }
    assert!(follow(&first, 200, "/x").await.is_none() && follow(&first, 304, "/x").await.is_none());

    // The same server keeps the headers, another one gets the harmless ones
    from.seen();
    let same = follow(&first, 301, "../c?d").await.unwrap().unwrap();
    assert_eq!(same.url().to_string(), "http://first.example/c?d");
    net.send(&same).await.unwrap();
    assert!(from.seen()[1].contains("\r\nCookie: session=1"));
    for other in [
        "http://first.example:81/",
        "https://first.example/",
        "http://sub.first.example/",
        "http://admin:admin@192.168.1.1/",
    ] {
        let next = follow(&first, 307, other).await.unwrap().unwrap();
        let sent = next.message(None).unwrap();
        assert!(sent.headers().get("cookie").is_none(), "{other}");
        assert!(sent.headers().get("authorization").is_none(), "{other}");
        assert_eq!(sent.headers()["accept-language"], "de");
    }

    // A body is sent again only where that is what the answer means
    let post = Request::new(
        http::Method::POST,
        "http://first.example/",
        GUARDED,
        Purpose::Notification,
    );
    let post = post.unwrap().body("application/json", "{}").unwrap();
    let get = follow(&post, 303, "/y")
        .await
        .unwrap()
        .unwrap()
        .message(None)
        .unwrap();
    assert_eq!(
        (get.method().as_str(), get.headers().get("content-type")),
        ("GET", None)
    );
    let again = follow(&post, 308, "/y")
        .await
        .unwrap()
        .unwrap()
        .message(None)
        .unwrap();
    assert_eq!(
        (again.method().as_str(), &again.headers()["content-type"]),
        ("POST", &"application/json".parse().unwrap())
    );

    // And there is an end to it
    let mut next = first.clone();
    for _ in 0..5 {
        next = follow(&next, 302, "/loop").await.unwrap().unwrap();
    }
    let e = follow(&next, 302, "/loop").await.unwrap().unwrap_err();
    assert_eq!(*e.kind(), ErrorKind::TooManyRedirects);
    assert_eq!(inside.connections(), 0);
}

/// A connection for somebody whose bytes are passed on.
#[tokio::test]
async fn raw_connections() {
    let origin = Server::saying(HELLO).await;
    let talk = async |net: &Net, url: &str| {
        let mut stream = net.connect(Caller::System, &Purpose::Plugin, url).await?;
        stream.write_all(b"GET /x HTTP/1.1\r\n\r\n").await.unwrap();
        let mut answer = vec![0; HELLO.len()];
        stream.read_exact(&mut answer).await.unwrap();
        assert_eq!(answer, HELLO.as_bytes());
        Ok::<(), crate::Error>(())
    };
    let net = net(&[
        ("public.example", &["93.184.216.34"]),
        ("lan.example", &["192.168.1.1"]),
    ]);
    let http = Server::http_proxy(Some(origin.at)).await;
    let socks = Server::socks_proxy(Some(origin.at)).await;
    for (proxy, scheme, want) in [
        (&http, "http", "CONNECT 93.184.216.34:443 HTTP/1.1"),
        (&socks, "socks5", "93.184.216.34:443"),
        (&socks, "socks5h", "name:public.example:443"),
    ] {
        net.set_proxies(all_through(profile(&proxy.url(scheme)).unwrap()));
        talk(&net, "https://public.example:443").await.unwrap();
        assert_eq!(firsts(&proxy.seen()), [want]);
        for bad in [
            "https://public.example:8443",
            "http://127.1:80",
            "https://localhost",
        ] {
            assert!(talk(&net, bad).await.is_err(), "{bad}");
        }
        assert!(scheme == "socks5h" || talk(&net, "http://lan.example").await.is_err());
    }
}

/// What an engine is told to connect to.
#[tokio::test]
async fn targets_for_engines() {
    let net = net(&[
        ("public.example", &["93.184.216.34", "2606::1"]),
        ("own.example", &["::1"]),
    ]);
    let target = async |caller, url: &str| {
        net.target(
            caller,
            &Purpose::Download {
                proxy: String::new(),
            },
            url,
        )
        .await
    };
    let checked = vec![ip("93.184.216.34"), ip("2606::1")];
    for url in [
        "http://public.example/x",
        "ftp://public.example/x",
        "sftp://u:p@public.example:22/x",
    ] {
        let found = target(GUARDED, url).await.unwrap();
        assert_eq!(
            (found.reach, &found.addresses),
            (Reach::Guard, &checked),
            "{url}"
        );
        let e = target(GUARDED, &url.replace("public", "own"))
            .await
            .unwrap_err();
        assert_eq!(*e.kind(), ErrorKind::AddressNotAllowed("::1".into()));
    }
    for (scheme, addresses) in [
        ("http", &checked[..]),
        ("socks5", &checked[..]),
        ("socks5h", &[]),
    ] {
        net.set_proxies(all_through(
            profile(&format!("{scheme}://10.0.0.9:3128")).unwrap(),
        ));
        let found = target(GUARDED, "http://public.example/x").await.unwrap();
        assert_eq!(found.addresses, addresses, "{scheme}");
        assert_eq!(
            found.proxy.unwrap().url(),
            format!("{scheme}://10.0.0.9:3128")
        );
        assert!(target(GUARDED, "http://127.1/").await.is_err());
        let open = target(OPEN, "http://127.1/").await.unwrap();
        assert_eq!((open.reach, open.addresses.len()), (Reach::Open, 0));
    }
}

#[tokio::test]
async fn proxy_test() {
    let ca = Authority::new("ca");
    let valid = ("20200101000000Z", "20990101000000Z");
    let service = https_server("127.0.0.1:0", ca.server(&["echo.example"], valid)).await;
    let (net, _) = net_with(trusting(&ca), &[]);
    let plain = Server::saying("HTTP/1.1 200 OK\r\nContent-Length: 13\r\n\r\n93.184.216.34").await;
    let proxy =
        |server: &Server, kind| Proxy::new(kind, "127.0.0.1", server.at.port(), "u", "p").unwrap();

    // The service is reached through the proxy, encrypted for its own name
    let http = Server::http_proxy(Some(service)).await;
    let found = net
        .test_proxy_with(&proxy(&http, ProxyKind::Http), "https://echo.example")
        .await;
    let found = found.unwrap();
    assert_eq!((found.address, found.udp), (None, None)); // it only says hello
    assert!(http.seen()[0].starts_with("CONNECT echo.example:443 HTTP/1.1\r\n"));

    // A SOCKS5 proxy that relays UDP too, and one that does not
    for (udp, port) in [(true, 4000_u16), (false, 0)] {
        let backend = plain.at;
        let socks = Server::start(move |mut visit| async move {
            visit.socks_target().await?;
            if visit.number == 1 {
                let port = port.to_be_bytes();
                return visit
                    .stream
                    .write_all(&[5, 0, 0, 1, 1, 2, 3, 4, port[0], port[1]])
                    .await;
            }
            visit
                .stream
                .write_all(&[5, 0, 0, 3, 2, b'h', b'i', 0, 1])
                .await?;
            let mut to = tokio::net::TcpStream::connect(backend).await?;
            let _ = tokio::io::copy_bidirectional(&mut visit.stream, &mut to).await;
            Ok(())
        })
        .await;
        let found = net
            .test_proxy_with(&proxy(&socks, ProxyKind::Socks5), "http://echo.example")
            .await;
        let found = found.unwrap();
        assert_eq!(
            (found.address, found.udp),
            (Some(ip("93.184.216.34")), Some(udp))
        );
        let seen = socks.seen();
        assert!(seen[0].starts_with("name:echo.example:80\n"), "{seen:?}");
        assert!(seen[1].ends_with("\n05030001000000000000"), "{seen:?}");
    }
    let dead = Proxy::new(ProxyKind::Socks5, "127.0.0.1", 1, "", "").unwrap();
    let e = net.test_proxy(&dead).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "api.ipify.org: socks5: server connection failed"
    );
    assert_eq!(*e.kind(), ErrorKind::Socks(SocksError::Failed));
}
