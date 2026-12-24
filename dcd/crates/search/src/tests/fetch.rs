use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::tests::bench::HASH;
use crate::tests::world::{self, OWN, World, lonely_net, net, through};

/// A request like that of a plugin.
fn ask<'a>(url: &'a str, headers: &'a [(String, String)]) -> Ask<'a> {
    Ask {
        url,
        headers,
        accept: "application/json",
        limit: ANSWER,
        known: None,
        purpose: Purpose::Search,
    }
}

fn key() -> Vec<(String, String)> {
    vec![("X-Api-Key".to_owned(), "SECRET".to_owned())]
}

async fn text(fetcher: &Fetcher, ask: Ask<'_>) -> Result<String, Reason> {
    match fetcher.get(ask).await {
        Ok(Got::Answer(answer)) => Ok(String::from_utf8(answer.body).unwrap()),
        Ok(Got::Magnet(link)) => Ok(link),
        Err(failure) => Err(failure.reason),
    }
}

fn hops(asked: &world::Asked) -> world::Answer {
    let left = asked
        .target
        .strip_prefix("/hop")
        .and_then(|n| n.parse::<u32>().ok());
    match (asked.host.as_str(), asked.target.as_str(), left) {
        (_, "/ok", _) | (_, _, Some(0)) => {
            world::Answer::new(200, &[("Set-Cookie", "track=1")], "hello")
        }
        (_, _, Some(left)) => {
            let to = format!("https://src.example.org/hop{}", left - 1);
            world::Answer::new(302, &[("Location", &to), ("Set-Cookie", "track=1")], "")
        }
        (_, "/big", _) => world::Answer::ok(vec![b' '; ANSWER as usize + 1]),
        (_, "/largest", _) => world::Answer::ok(vec![b' '; ANSWER as usize]),
        (_, "/magnet", _) => world::Answer::redirect(&format!("Magnet:?xt=urn:btih:{HASH}&dn=x")),
        (_, "/ftp", _) => world::Answer::redirect("ftp://src.example.org/x"),
        (_, "/nowhere", _) => world::Answer::new(302, &[], ""),
        (_, "/away", _) => world::Answer::redirect("https://other.example.org/ok"),
        (_, "/port", _) => world::Answer::redirect("https://src.example.org:8443/ok"),
        ("src.example.org", "/plain", _) if asked.https => {
            world::Answer::redirect("http://src.example.org/plain")
        }
        (_, "/plain", _) => world::Answer::ok("plain"),
        _ => world::Answer::new(404, &[], ""),
    }
}

#[tokio::test]
async fn requests() {
    let world = World::new(hops).await;
    let fetcher = Fetcher::new(world.net.clone(), "9.9.9");
    let key = key();
    let got = text(&fetcher, ask("https://src.example.org/ok", &key)).await;
    assert_eq!(got.as_deref(), Ok("hello"));
    let asked = &world.asked()[0];
    assert_eq!(asked.to, "93.184.215.14:443");
    assert_eq!(asked.header("accept"), Some("application/json"));
    assert_eq!(asked.header("x-api-key"), Some("SECRET"));
    assert_eq!(
        asked.header("user-agent"),
        Some("DownloadCenter/9.9.9 (+https://github.com/tasict/DownloadCenter)")
    );

    for (path, result) in [
        ("largest", Ok(ANSWER as usize)),
        ("big", Err(Reason::TooLarge)),
        ("hop3", Ok(5)),
        ("hop4", Err(Reason::NotConnected)),
        ("ftp", Err(Reason::NotConnected)),
        ("nowhere", Err(Reason::NotConnected)),
        (
            "magnet",
            Ok(format!("Magnet:?xt=urn:btih:{HASH}&dn=x").len()),
        ),
    ] {
        let url = format!("https://src.example.org/{path}");
        let got = text(&fetcher, ask(&url, &key)).await;
        assert_eq!(got.map(|text| text.len()), result, "{path}");
    }
    let got = text(&fetcher, ask("https://src.invalid/", &key)).await;
    assert_eq!(got, Err(Reason::NotConnected));
    for asked in world.asked() {
        assert_eq!(asked.header("cookie"), None);
        assert_eq!(asked.header("referer"), None);
    }
}

/// The key of a plugin is only for the server that it names.
#[tokio::test]
async fn keys_stay_at_their_server() {
    let world = World::new(hops).await;
    let fetcher = Fetcher::new(world.net.clone(), "9.9.9");
    let key = key();
    for (path, count, last) in [
        ("hop3", 4, Some("SECRET")),
        ("away", 2, None),
        ("port", 2, None),
        ("plain", 2, None),
    ] {
        let before = world.count();
        // No certificate is for that port, but it is tried
        let url = format!("https://src.example.org/{path}");
        let _ = text(&fetcher, ask(&url, &key)).await;
        let asked = &world.asked()[before..];
        if path == "port" {
            assert!(
                asked
                    .iter()
                    .skip(1)
                    .all(|asked| asked.header("x-api-key").is_none())
            );
            continue;
        }
        assert_eq!(asked.len(), count, "{path}");
        assert_eq!(asked[0].header("x-api-key"), Some("SECRET"), "{path}");
        assert_eq!(asked[count - 1].header("x-api-key"), last, "{path}");
        assert!(asked[count - 1].header("user-agent").is_some(), "{path}");
    }
}

/// Nothing on this NAS can be reached, however it is named and whoever leads
/// there.
#[tokio::test]
async fn guard() {
    let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = local.local_addr().unwrap().port();
    let reached = Arc::new(AtomicBool::new(false));
    let seen = reached.clone();
    tokio::spawn(async move {
        while local.accept().await.is_ok() {
            seen.store(true, Ordering::Relaxed);
        }
    });
    let targets = [
        format!("http://127.0.0.1:{port}/"),
        format!("http://localhost:{port}/"),
        format!("http://[::1]:{port}/"),
        format!("http://[::ffff:127.0.0.1]:{port}/"),
        format!("http://2130706433:{port}/"),
        format!("http://0.0.0.0:{port}/"),
        format!("http://{OWN}:{port}/"),
        format!("http://nas.example.org:{port}/"),
        "http://169.254.169.254/latest/meta-data/".to_owned(),
    ];
    let list = targets.clone();
    let world = World::new(move |asked| {
        let number: usize = asked.target.trim_start_matches('/').parse().unwrap();
        world::Answer::redirect(&list[number])
    })
    .await;
    // With and without a proxy
    let direct = Fetcher::new(lonely_net(), "9.9.9");
    let fetcher = Fetcher::new(world.net.clone(), "9.9.9");
    for (number, target) in targets.iter().enumerate() {
        for fetcher in [&direct, &fetcher] {
            assert_eq!(
                text(fetcher, ask(target, &[])).await,
                Err(Reason::NotAllowed),
                "{target}"
            );
        }
        let url = format!("https://src.example.org/{number}");
        let got = text(&fetcher, ask(&url, &[])).await;
        assert_eq!(got, Err(Reason::NotAllowed), "redirected to {target}");
    }
    assert_eq!(world.count(), targets.len());
    assert!(!reached.load(Ordering::Relaxed));
}

/// A proxy that cannot be used is the end of it: nothing goes out directly.
#[tokio::test]
async fn proxies() {
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let net = || {
        net(crate::tests::pki::trusting(
            &crate::tests::pki::Authority::new("Nobody"),
        ))
    };
    let url = "http://203.0.113.10/api?t=search";

    let unreachable = net();
    unreachable.set_proxies(through(port));
    let fetcher = Fetcher::new(unreachable, "9.9.9");
    assert_eq!(
        text(&fetcher, ask(url, &[])).await,
        Err(Reason::NotConnected)
    );

    // Users must have one, and there is none for this address
    let without = net();
    let mut proxies = through(port);
    proxies.default.clear();
    without.set_proxies(proxies);
    let fetcher = Fetcher::new(without, "9.9.9");
    assert_eq!(text(&fetcher, ask(url, &[])).await, Err(Reason::NoProxy));

    // One that makes no tunnel is not asked for the address by its name
    let refusing = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = refusing.local_addr().unwrap().port();
    let asked = tokio::spawn(async move {
        let (mut stream, _) = refusing.accept().await.unwrap();
        let mut head = vec![0; 1024];
        let length = stream.read(&mut head).await.unwrap();
        stream
            .write_all(b"HTTP/1.1 403 No\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        head.truncate(length);
        String::from_utf8(head).unwrap()
    });
    let refused = net();
    refused.set_proxies(through(port));
    let fetcher = Fetcher::new(refused, "9.9.9");
    assert_eq!(text(&fetcher, ask(url, &[])).await, Err(Reason::NoProxy));
    assert!(
        asked
            .await
            .unwrap()
            .starts_with("CONNECT 203.0.113.10:80 HTTP/1.1\r\n")
    );
}

/// The proxy is chosen again for every address.
#[tokio::test]
async fn proxy_of_a_redirect() {
    let world = World::new(|_| world::Answer::redirect("http://203.0.113.10/next")).await;
    let mut proxies = world.net.proxies().as_ref().clone();
    proxies.profiles[0].sites = "src.example.org".to_owned();
    proxies.default.clear();
    world.net.set_proxies(proxies);
    let fetcher = Fetcher::new(world.net.clone(), "9.9.9");
    let got = text(&fetcher, ask("https://src.example.org/s", &[])).await;
    assert_eq!(got, Err(Reason::NoProxy));
    assert_eq!(world.count(), 1);
}

#[tokio::test]
async fn time_limit() {
    let world = World::new(|_| world::Answer::ok("late").after(TIME * 10)).await;
    let fetcher = Fetcher::new(world.net.clone(), "9.9.9");
    let started = Instant::now();
    let late = async {
        while world.count() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        crate::tests::bench::later(TIME).await;
    };
    let (got, ()) = tokio::join!(text(&fetcher, ask("https://src.example.org/s", &[])), late);
    assert_eq!(got, Err(Reason::TimedOut));
    assert!(started.elapsed() < TIME);
}
