//! Which way downloads go. The proxies note what they are asked for; dc-dl is
//! played by a stand-in where only its requests matter.

use std::collections::HashSet;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dcd_engine::{Add, code};
use dcd_net::{Caller, Profile, Proxies, ProxyKind};
use serde_json::{Value, json};

use super::fake::{Fake, Frame, failed, small};
use super::pki::{Node, VALID};
use super::program::Resolver;
use super::world::{
    Answer, Asked, Rig, Scratch, Server, Setup, add, admin, check, http_proxy, run, socks_proxy,
    strict_http_proxy,
};
use crate::route::{Terms, read_proxy};

const USER: Caller = Caller::Session { admin: false };

fn profile(id: &str, port: u16) -> Profile {
    Profile {
        id: id.into(),
        name: id.into(),
        kind: ProxyKind::Http,
        host: "10.9.9.9".into(),
        port,
        user: String::new(),
        password: String::new(),
        sites: String::new(),
        no_proxy: String::new(),
        for_users: true,
    }
}

fn proxies(profiles: Vec<Profile>, default: &str, required_for_users: bool) -> Proxies {
    Proxies {
        profiles,
        default: default.into(),
        notifications: String::new(),
        required_for_users,
    }
}

fn redirect(to: &str) -> Vec<Frame> {
    vec![
        Frame::Head(json!({"status": 302, "length": 0,
            "headers": ["HTTP/1.1 302 Found", format!("Location: {to}")]})),
        Frame::End("done".into()),
    ]
}

/// The addresses and proxies of the requests a stand-in got.
fn ways(rig: &Rig) -> Vec<(String, String)> {
    let requests = rig.fake.as_ref().unwrap().requests();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    requests
        .iter()
        .map(|r| (text(&r["url"]), text(&r["proxy"])))
        .collect()
}

// The rules for each address

/// Adds a task whose link redirects to `http://far.example/f`, and returns the
/// ways it took and its error.
async fn hop(proxies: Proxies, caller: Caller, link: &str, first: &str) -> (Vec<String>, String) {
    let fake = Fake::start(|_, request| {
        if request["url"] == "http://far.example/f" {
            small("data")
        } else {
            redirect("http://far.example/f")
        }
    });
    let rig = Rig::start(Setup {
        names: vec![
            ("far.example", &["203.0.113.10"]),
            ("near.example", &["203.0.113.11"]),
        ],
        proxies: Some(proxies),
        fake: Some(fake),
        ..Setup::default()
    })
    .await
    .unwrap();
    let dir = Scratch::new();
    let task = Add {
        proxy: first.into(),
        ..add("hop", link, &dir)
    };
    let terms = Terms { caller, ..admin() };
    rig.engine.add(task, terms).await.unwrap();
    rig.resume("hop").await;
    let status = loop {
        let status = rig.status("hop");
        if status.state.is_final() {
            break status;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    };
    let ways = ways(&rig).into_iter().map(|(_, proxy)| proxy).collect();
    (ways, status.error_message)
}

trait Final {
    fn is_final(&self) -> bool;
}

impl Final for dcd_engine::State {
    fn is_final(&self) -> bool {
        matches!(self, dcd_engine::State::Complete | dcd_engine::State::Error)
    }
}

const NEAR: &str = "http://near.example/r";

#[test]
fn a_redirect_out_of_the_exceptions_is_proxied() {
    run(async {
        // Everything has to go through the proxy but for one host, and that one
        // redirects
        let mut p = profile("p", 1);
        p.no_proxy = "near.example".into();
        for caller in [USER, admin().caller] {
            let (ways, error) = hop(proxies(vec![p.clone()], "p", true), caller, NEAR, "").await;
            assert_eq!(
                (ways.join(" "), error),
                (" http://10.9.9.9:1".into(), String::new())
            );
        }
        Some(())
    });
}

#[test]
fn a_redirect_without_a_rule_stays_in_the_proxy() {
    run(async {
        // A file host has a proxy, the servers it sends people to are in no
        // rule or among the exceptions
        let mut site = profile("p", 1);
        site.sites = "near.example".into();
        let mut exception = profile("p", 1);
        exception.no_proxy = "far.example".into();
        let first = "http://10.9.9.9:1";
        for (profile, default) in [(site, ""), (exception, "p")] {
            for required in [false, true] {
                for caller in [USER, admin().caller] {
                    let all = proxies(vec![profile.clone()], default, required);
                    let (ways, error) = hop(all, caller, NEAR, first).await;
                    assert_eq!((ways, error), (vec![first.into(); 2], String::new()));
                }
            }
        }
        Some(())
    });
}

#[test]
fn a_redirect_never_leads_to_a_direct_connection_where_a_proxy_is_required() {
    run(async {
        // The first address is an exception, for the second one there is nothing
        let mut p = profile("p", 1);
        p.sites = "near.example".into();
        p.no_proxy = "near.example".into();
        let all = proxies(vec![p.clone()], "", true);
        let (ways, error) = hop(all.clone(), USER, NEAR, "").await;
        assert_eq!(ways, [""]);
        assert_eq!(error, dcd_net::ProxyProblem::Required.to_string());
        let (ways, error) = hop(all, admin().caller, NEAR, "").await;
        assert_eq!((ways, error), (vec![String::new(); 2], String::new()));
        Some(())
    });
}

#[test]
fn a_redirect_to_a_site_with_a_proxy_of_its_own() {
    run(async {
        let mut q = profile("q", 2);
        q.sites = "far.example".into();
        let all = proxies(vec![profile("p", 1), q], "p", false);
        let (ways, _) = hop(all, USER, NEAR, "http://10.9.9.9:1").await;
        assert_eq!(ways, ["http://10.9.9.9:1", "http://10.9.9.9:2"]);
        Some(())
    });
}

#[test]
fn proxies_that_cannot_be_used() {
    run(async {
        // Never a direct connection instead
        for bad in [
            "https://10.9.9.9:1",
            "http://10.9.9.9",
            "http://",
            "x",
            "http://10.9.9.9:x",
        ] {
            let (ways, error) = hop(proxies(vec![], "", false), USER, NEAR, bad).await;
            assert!(ways.is_empty(), "{bad}");
            assert_eq!(error, dcd_net::ErrorKind::BadProxy.to_string());
        }
        // The profile the task chose has gone, which is seen at the redirect
        let fake = Fake::start(|_, _| redirect("http://far.example/f"));
        let rig = Rig::start(Setup {
            names: vec![("near.example", &["203.0.113.11"])],
            fake: Some(fake),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        let terms = Terms {
            proxy: "gone".into(),
            ..admin()
        };
        let task = Add {
            proxy: "http://10.9.9.9:1".into(),
            ..add("gone", NEAR, &dir)
        };
        rig.engine.add(task, terms).await.unwrap();
        rig.resume("gone").await;
        let expected = dcd_net::ProxyProblem::Gone.to_string();
        assert_eq!(rig.error("gone").await, (code::UNKNOWN.into(), expected));
        assert_eq!(ways(&rig).len(), 1);
        Some(())
    });
}

#[test]
fn urls_of_proxies() {
    for url in [
        "http://10.9.9.9:3128",
        "socks5://u:p%40w@10.9.9.9:1080",
        "socks5h://[2001:db8::1]:1080",
        "http://proxy.example:80",
    ] {
        assert_eq!(read_proxy(url).unwrap().url(), url);
    }
}

// Addresses that were checked

/// Names that stand for a public address when they are checked, and for the NAS
/// ever after.
fn rebinding() -> dcd_net::Lookup {
    let asked = Mutex::new(HashSet::new());
    Arc::new(move |host| {
        let first = asked.lock().unwrap().insert(host);
        let ip = if first { "203.0.113.10" } else { "127.0.0.1" };
        Box::pin(std::future::ready(Ok(vec![ip.parse().unwrap()])))
    })
}

/// A guarded download with the real dc-dl, until its end.
async fn guarded(proxy: String, url: &str, root: &Node) -> Option<(Rig, Scratch)> {
    let rig = Rig::start(Setup {
        lookup: Some(rebinding()),
        authorities: Some(root.pem()),
        ..Setup::default()
    })
    .await?;
    let dir = Scratch::new();
    rig.run(Add {
        guard: true,
        proxy,
        ..add("t", url, &dir)
    })
    .await;
    while !rig.status("t").state.is_final() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    Some((rig, dir))
}

fn asked(seen: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    seen.lock().unwrap().clone()
}

/// A guarded download goes to the addresses that were checked, whatever the
/// names stand for afterwards. The proxy never gets a name and nobody looks one
/// up; the server still sees it, in the request and in the handshake.
#[test]
fn a_proxy_gets_the_address_that_was_checked() {
    run(async {
        let root = Node::authority("Root", None, "");
        let leaf = Node::server(&root, "", Some("*.checked.test"), VALID);
        let site = |scheme: &'static str| {
            move |asked: &Asked| match asked.header("Host") {
                "one.checked.test" => Answer::redirect(format!("{scheme}://two.checked.test/f")),
                host => Answer::new(200, format!("for {host}")),
            }
        };
        let http = Server::start(site("http")).await;
        let https = Server::https(leaf.alone(), site("https")).await;
        let resolver = Resolver::get();

        for (scheme, port, server) in [("http", 80, &http), ("https", 443, &https)] {
            let at = format!("203.0.113.10:{port}");
            let tunnel = format!("CONNECT {at} {at}");
            let plain = |name: &str| format!("GET http://203.0.113.10/f {name}.checked.test");
            let (open, open_seen) = http_proxy(Some(server.at)).await;
            let (strict, strict_seen) = strict_http_proxy(https.at, http.at).await;
            let (socks, socks_seen) = socks_proxy(server.at).await;
            let strict_way = if scheme == "http" {
                vec![tunnel.clone(), plain("one"), plain("two")]
            } else {
                vec![tunnel.clone(); 2]
            };
            for (proxy, seen, expected) in [
                (format!("http://{open}"), open_seen, vec![tunnel; 2]),
                (format!("http://{strict}"), strict_seen, strict_way),
                (format!("socks5://{socks}"), socks_seen, vec![at; 2]),
            ] {
                let url = format!("{scheme}://one.checked.test/f");
                let (rig, dir) = guarded(proxy.clone(), &url, &root).await?;
                let error = rig.status("t").error_message;
                assert_eq!(error, "", "{proxy} {url}: {:?}", asked(&seen));
                check(dir.join("f"), b"for two.checked.test");
                assert_eq!(asked(&seen), expected, "{proxy} {url}");
            }
        }
        for name in ["one.checked.test", "two.checked.test"] {
            assert_eq!(resolver.map_or(0, |r| r.asked(name)), 0);
        }
        Some(())
    });
}

/// Many proxies open tunnels to port 443 only. They get the address in the
/// request instead of the name, and are not asked for a tunnel again.
#[test]
fn a_proxy_without_tunnels_for_http() {
    run(async {
        let root = Node::authority("Root", None, "");
        let (at, seen) = http_proxy(None).await;
        let url = "http://name.example/f";
        let (rig, _) = guarded(format!("http://{at}"), url, &root).await?;
        // It fetches from 203.0.113.10, which does not exist
        assert_ne!(rig.status("t").error_message, "");
        let seen = asked(&seen);
        assert_eq!(seen[0], "CONNECT 203.0.113.10:80 203.0.113.10:80");
        assert_eq!(seen[1], "GET http://203.0.113.10/f name.example");
        assert!(seen[1..].iter().all(|s| *s == seen[1]), "{seen:?}");
        // What needs a tunnel is not sent without
        let (at, seen) = http_proxy(None).await;
        let url = "https://name.example/f";
        let (rig, _) = guarded(format!("http://{at}"), url, &root).await?;
        assert_ne!(rig.status("t").error_message, "");
        let tunnel = "CONNECT 203.0.113.10:443 203.0.113.10:443";
        assert!(asked(&seen).iter().all(|s| s == tunnel), "{seen:?}");
        Some(())
    });
}

/// What needs an HTTP proxy to open a tunnel is not sent in any other way when
/// it refuses. FTP it fetches itself, from the address.
#[test]
fn other_schemes_through_an_http_proxy() {
    run(async {
        for (link, url, tunnel) in [
            (
                "https://name.example/f",
                "https://name.example/f",
                "[2001:db8::7]:443",
            ),
            (
                "https://name.example:8443/f",
                "https://name.example:8443/f",
                "[2001:db8::7]:8443",
            ),
            (
                "ftps://name.example/f",
                "ftps://name.example/f",
                "[2001:db8::7]:990",
            ),
            (
                "sftp://name.example/f",
                "sftp://name.example/f",
                "[2001:db8::7]:22",
            ),
            (
                "scp://name.example/f",
                "scp://name.example/f",
                "[2001:db8::7]:22",
            ),
            ("ftp://name.example/f", "ftp://[2001:db8::7]:21/f", ""),
        ] {
            let fake = Fake::start(|_, _| {
                failed(json!({"curl": {"code": 56, "connect_status": 403, "text": "no tunnel"}}))
            });
            let rig = Rig::start(Setup {
                names: vec![("name.example", &["2001:db8::7"])],
                fake: Some(fake),
                ..Setup::default()
            })
            .await?;
            let dir = Scratch::new();
            rig.run(Add {
                guard: true,
                proxy: "http://10.9.9.9:1".into(),
                ..add("t", link, &dir)
            })
            .await;
            rig.error("t").await;
            let requests = rig.fake.as_ref()?.requests();
            assert!(!requests.is_empty());
            for request in requests {
                assert_eq!(request["url"], url);
                let expected = match tunnel {
                    "" => json!("any"),
                    tunnel => json!({"tunnel": tunnel}),
                };
                assert_eq!(request["connect"], expected);
                assert_eq!(request["proxy"], "http://10.9.9.9:1");
                assert_eq!(request["guard"], true);
            }
        }
        Some(())
    });
}

/// Without a proxy the addresses are handed on as well.
#[test]
fn direct_downloads() {
    run(async {
        let rig = Rig::start(Setup {
            names: vec![
                ("name.example", &["127.0.0.1", "203.0.113.10"]),
                ("nas.example", &["10.77.0.1"]),
            ],
            fake: Some(Fake::start(|_, _| small("data"))),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        for (id, host) in [
            ("t", "name.example"),
            ("n", "nas.example"),
            ("x", "none.example"),
        ] {
            rig.run(Add {
                guard: true,
                ..add(id, format!("http://{host}/{id}"), &dir)
            })
            .await;
        }
        rig.complete("t").await;
        // The words are those of dc-dl
        let expected = (code::UNKNOWN.into(), "address is not allowed".into());
        assert_eq!(rig.error("n").await, expected);
        let message = "Could not resolve host: none.example".into();
        assert_eq!(rig.error("x").await, (code::RESOLVE.into(), message));
        let requests = rig.fake.as_ref()?.requests();
        assert!(!requests.is_empty());
        for request in requests {
            assert_eq!(request["url"], "http://name.example/t");
            assert_eq!(request["connect"], json!({"addresses": ["203.0.113.10"]}));
            assert_eq!(request["guard"], true);
        }
        Some(())
    });
}

/// A proxy that resolves names itself is there so that nobody else learns them.
#[test]
fn names_for_a_proxy_that_resolves() {
    run(async {
        let count = Arc::new(AtomicUsize::new(0));
        let asked = count.clone();
        let rig = Rig::start(Setup {
            lookup: Some(Arc::new(move |_| {
                asked.fetch_add(1, Ordering::SeqCst);
                Box::pin(std::future::ready(Err(io::Error::other("asked"))))
            })),
            fake: Some(Fake::start(|_, _| small("data"))),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        let through = |id: &str, url: &str| Add {
            guard: true,
            proxy: "socks5h://10.9.9.9:1".into(),
            ..add(id, url, &dir)
        };
        rig.run(through("n", "http://name.example/f")).await;
        rig.complete("n").await;
        assert_eq!(rig.fake.as_ref()?.requests()[0]["connect"], "any");
        // An address or the NAS by its usual name need no resolver
        for (i, host) in [
            "127.0.0.1",
            "0x7f000001",
            "localhost",
            "LOCALHOST.",
            "10.77.0.1",
            "[::1]",
        ]
        .iter()
        .enumerate()
        {
            let id = i.to_string();
            rig.run(through(&id, &format!("http://{host}/f"))).await;
            let (_, message) = rig.error(&id).await;
            assert!(message.ends_with(" is not allowed"), "{host}: {message}");
        }
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert_eq!(rig.fake.as_ref()?.requests().len(), 1);
        Some(())
    });
}
