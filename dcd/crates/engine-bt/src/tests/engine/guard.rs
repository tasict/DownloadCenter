//! A torrent of a regular user does not reach the NAS itself, whatever its
//! trackers are called. Some of it needs a name and an address of this machine
//! that are not loopback, which a container has.

use std::fs;
use std::time::Duration;

use dcd_engine::{Add, Command, Connection, Global, Hop, HopKind};
use tokio::net::UdpSocket;
use tokio::time::{sleep, timeout};

use super::super::real::{a_while, dcbt};
use super::super::swarm::{Seeder, Server, Tracker, proxy};
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, within};
use super::cost::dns;
use super::sources::own_address;
use super::{Bt, SOON, TEST, data, global, log_of, request};

const PEER: (std::net::Ipv4Addr, u16) = (std::net::Ipv4Addr::new(10, 1, 11, 250), 6881);

/// The name of this machine, when it leads to one of its addresses.
pub async fn own_name() -> Option<String> {
    let name = fs::read_to_string("/etc/hostname").unwrap_or_default();
    let name = name.trim().to_owned();
    let found = tokio::net::lookup_host((&*name, 0)).await;
    let own = own_address()?;
    if !found.is_ok_and(|mut found| found.any(|address| address.ip() == own)) {
        eprintln!("{name:?} does not lead to {own}: NOTHING WAS TESTED");
        return None;
    }
    Some(name)
}

struct Guarded {
    bt: Bt,
    data: Scratch,
    place: Scratch,
}

impl Guarded {
    async fn new(program: &std::path::Path, global: Global) -> Guarded {
        let data = data();
        Guarded {
            bt: Bt::with(program, &data, global).await,
            data,
            place: Scratch::new(),
        }
    }

    async fn run(&self, name: &str, guard: bool, tracker: &str, more: &[&str]) -> String {
        let torrent = torrent_with(name, &[("f", &random(PIECE))], tracker, PIECE);
        let add = Add {
            trackers: more.iter().map(|&url| url.to_owned()).collect(),
            guard,
            ..request(&torrent, &self.place.join(name))
        };
        self.bt.run(add).await
    }

    async fn trackers(&self, torrent: &str) -> Vec<String> {
        let trackers = self.bt.session.trackers(torrent).await.unwrap();
        trackers.into_iter().map(|tracker| tracker.url).collect()
    }
}

#[test]
fn trackers_on_the_nas() {
    let program = dcbt!();
    run_for(TEST, async {
        let (a, b) = (
            Tracker::with_peers(&[PEER]).await,
            Tracker::with_peers(&[PEER]).await,
        );
        let one = Guarded::new(&program, global()).await;
        let bt = &one.bt;
        // An administrator's may ask a tracker on the NAS
        let free = one.run("a", false, &a.url(), &[]).await;
        within(SOON, "an announce", async || a.count(&free) > 0).await;
        let status = bt.until(&free, "a peer", |s| s.known_peers > 0).await;
        assert!(!status.private && status.connections == 0);
        // Without a peer, the search begins anew
        let before = a.count(&free);
        bt.ask(&free, Command::RefreshPeers).await;
        within(SOON, "another announce", async || a.count(&free) > before).await;
        bt.ask(&free, Command::SetTrackers(vec![b.url()])).await;
        assert_eq!(one.trackers(&free).await, [b.url()]);
        within(SOON, "the new one", async || b.count(&free) > 0).await;

        // But not one that somebody else gave it
        let more = |guard| Command::AddTrackers {
            trackers: vec![a.url_at("127.0.0.2")],
            guard,
        };
        let before = a.count(&free);
        bt.ask(&free, more(true)).await;
        a_while().await;
        assert_eq!(one.trackers(&free).await, [b.url()]);
        assert_eq!(a.count(&free), before);
        bt.ask(&free, more(false)).await;
        within(SOON, "an announce", async || a.count(&free) > before).await;

        // That of a user may not, by any address
        let port = a.url().rsplit_once(':').unwrap().1.to_owned();
        let local = format!("http://localhost:{port}");
        let more_of_it = ["udp://[::1]:6969/announce", &local];
        let guarded = one.run("g", true, &a.url(), &more_of_it).await;
        assert_eq!(one.trackers(&guarded).await, [""; 0]);
        bt.ask(&guarded, more(false)).await;
        assert_eq!(one.trackers(&guarded).await, [""; 0]);
        // Until it is an administrator's
        bt.ask(&guarded, Command::SetGuard(false)).await;
        assert_eq!(one.trackers(&guarded).await.len(), 4);
        bt.ask(&guarded, Command::SetGuard(true)).await;
        assert_eq!(one.trackers(&guarded).await, [""; 0]);

        // Nor by a name, which is only found out when it is asked
        if let Some(name) = own_name().await {
            let guarded = one.run("n", true, &b.url_at(&name), &[]).await;
            let free = one.run("u", false, &b.url_at(&name), &[]).await;
            within(SOON, "an announce by name", async || b.count(&free) > 0).await;
            a_while().await;
            assert_eq!(b.count(&guarded), 0);
            assert_eq!(one.trackers(&guarded).await.len(), 1);
        }
        one.bt.stop().await;
    });
}

fn hop(kind: HopKind, host: &str, port: u16) -> Option<Hop> {
    Some(Hop {
        kind,
        host: host.to_owned(),
        port: port.into(),
        user: String::new(),
        password: String::new(),
        remote_dns: true,
    })
}

/// With a proxy on the NAS a guarded torrent still gets to its trackers through
/// it, and to nothing it names by its address.
#[test]
fn a_proxy_on_the_nas() {
    let program = dcbt!();
    run_for(TEST, async {
        let Some(name) = own_name().await else { return };
        let tracker = Tracker::with_peers(&[PEER]).await;
        let proxy = proxy().await;
        let through = Global {
            proxy: hop(HopKind::Http, "127.0.0.1", proxy.port),
            apply_trackers: true,
            ..global()
        };
        let one = Guarded::new(&program, through).await;
        let url = tracker.url_at("2130706433");
        let more = [
            "udp://0x7f.1:6969/announce",
            "http://a.localhost:9/announce",
        ];
        let numbers = one.run("pn", true, &url, &more).await;
        assert_eq!(one.trackers(&numbers).await, [""; 0]);
        let free = one.run("ps", false, &tracker.url(), &[]).await;
        assert_eq!(one.trackers(&free).await.len(), 1);
        // The user is no administrator any more
        one.bt.ask(&free, Command::SetGuard(true)).await;
        assert_eq!(one.trackers(&free).await, [""; 0]);
        let through = one.run("pg", true, &tracker.url_at(&name), &[]).await;
        within(SOON, "an announce through the proxy", async || {
            tracker.count(&through) > 0 && proxy.connections() > 0
        })
        .await;
        one.bt.stop().await;
    });
}

/// A proxy that is not used for trackers opens nothing.
#[test]
fn a_proxy_that_is_not_for_trackers() {
    let program = dcbt!();
    run_for(TEST, async {
        let Some(name) = own_name().await else { return };
        let tracker = Tracker::with_peers(&[PEER]).await;
        let not_for_them = Global {
            proxy: hop(HopKind::Http, "192.0.2.1", 3128),
            ..global()
        };
        let one = Guarded::new(&program, not_for_them).await;
        let guarded = one.run("dg", true, &tracker.url_at(&name), &[]).await;
        let free = one.run("du", false, &tracker.url_at(&name), &[]).await;
        within(SOON, "an announce", async || tracker.count(&free) > 0).await;
        a_while().await;
        assert_eq!(tracker.count(&guarded), 0);
        one.bt.stop().await;
    });
}

/// What cannot go through the proxy goes nowhere.
#[test]
fn only_through_the_proxy() {
    let program = dcbt!();
    run_for(TEST, async {
        let proxy = proxy().await;
        for hop in [
            hop(HopKind::Http, "127.0.0.1", proxy.port),
            hop(HopKind::Socks5, "", 0),
            hop(HopKind::Socks5, "127.0.0.1", 0),
        ] {
            let force = Global {
                proxy: hop,
                force: true,
                apply_trackers: true,
                ..global()
            };
            let one = Guarded::new(&program, force).await;
            let content = random(PIECE);
            let seeder = Seeder::new(content.clone()).await;
            let torrent = torrent_with("P", &[("a", &content)], &seeder.url(), PIECE);
            one.bt.run(request(&torrent, &one.place.join("P"))).await;
            sleep(Duration::from_secs(6)).await;
            assert_eq!(seeder.connections(), 0, "a direct connection");
            one.bt.stop().await;
        }
    });
}

pub fn with_seed(mut torrent: Vec<u8>, seed: &str) -> Vec<u8> {
    torrent.pop();
    torrent.extend(format!("8:url-list{}:{seed}e", seed.len()).bytes());
    torrent
}

/// A web seed whose name leads to the NAS is taken out, as is one that names its
/// address.
#[test]
fn web_seeds_on_the_nas() {
    let program = dcbt!();
    run_for(TEST, async {
        let one = Guarded::new(&program, global()).await;
        let server = Server::new(|client| Box::pin(async move { drop(client) })).await;
        let add = |name: &str, seed: &str| {
            let torrent = torrent_with(name, &[("a", &random(PIECE))], "", PIECE);
            Add {
                torrent: with_seed(torrent.0.clone(), seed),
                guard: true,
                ..request(&torrent, &one.place.join(name))
            }
        };
        let local = format!("http://127.0.0.1:{}/", server.port);
        one.bt.run(add("W", &local)).await;
        if let Some(name) = own_name().await {
            let seed = format!("http://{name}:{}/", server.port);
            let named = one.bt.run(add("N", &seed)).await;
            let line = format!("{named}: web seed removed");
            let is_said = async || log_of(&one.data).contains(&line);
            within(SOON, "it is removed", is_said).await;
        }
        a_while().await;
        assert_eq!(server.connections(), 0);
        one.bt.stop().await;
    });
}

/// A guarded torrent that runs from the moment it is added has asked nobody on
/// the NAS by then, not through the proxy on the NAS either, which would get
/// there; and neither has a look for a list of files.
#[test]
fn nobody_is_asked_while_it_is_added() {
    let program = dcbt!();
    run_for(TEST, async {
        let (tracker, proxy) = (Tracker::with_peers(&[PEER]).await, proxy().await);
        let through = Global {
            proxy: hop(HopKind::Http, "127.0.0.1", proxy.port),
            apply_trackers: true,
            ..global()
        };
        let one = Guarded::new(&program, through).await;
        let local = tracker.url_at("localhost");
        let probes = one.data.join("probe");
        fs::create_dir(&probes).unwrap();
        for i in 1..=20u32 {
            let link = format!(
                "magnet:?xt=urn:btih:{i:040x}&tr={}&tr={local}&tr={}",
                tracker.url_at("0x7f.1"),
                tracker.url()
            );
            let dir = probes.to_str().unwrap();
            let probe = one.bt.session.probe(&link, dir, true);
            assert_eq!(probe.await, Ok(true));
            let name = format!("N{i}");
            let hash = one.run(&name, true, &tracker.url(), &[&local]).await;
            assert_eq!(one.trackers(&hash).await, [""; 0]);
        }
        sleep(Duration::from_secs(3)).await;
        assert_eq!((tracker.announces().len(), proxy.connections()), (0, 0));
        one.bt.stop().await;
    });
}

/// An HTTP proxy cannot carry UDP. Such a tracker is not asked past it, its name
/// is not looked up, and it says why it does not work. Without the proxy it is
/// asked again.
#[test]
fn udp_and_an_http_proxy() {
    let program = dcbt!();
    let dns = dns();
    run_for(TEST, async {
        let proxy = proxy().await;
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let url = format!("udp://{}/announce", udp.local_addr().unwrap());
        let named = "udp://tracker-behind.example:6969/announce";
        let through = |proxy: Option<Hop>| Global {
            proxy,
            apply_trackers: true,
            ..global()
        };
        let http = hop(HopKind::Http, "127.0.0.1", proxy.port);
        let one = Guarded::new(&program, through(http.clone())).await;
        let hash = one.run("Udp", false, &url, &[named]).await;
        let mut packet = [0; 100];
        let heard = timeout(Duration::from_secs(6), udp.recv(&mut packet)).await;
        assert!(heard.is_err(), "it was asked past the proxy");
        if let Some(dns) = dns {
            assert!(!dns.was_asked_for("tracker-behind.example"));
        }
        let all = one.bt.session.trackers(&hash).await.unwrap();
        assert_eq!(all.len(), 2);
        for (tracker, url) in all.iter().zip([&url[..], named]) {
            assert_eq!(
                (&tracker.url[..], tracker.contacted, tracker.fails),
                (url, true, 1)
            );
            assert_eq!(tracker.message, "an HTTP proxy cannot carry UDP trackers");
        }
        dcd_engine::Engine::apply(&one.bt.engine, through(None));
        let heard = timeout(SOON, udp.recv(&mut packet)).await;
        assert!(heard.is_ok_and(|n| n.unwrap() > 0), "it is not asked again");
        one.bt.stop().await;
    });
}
