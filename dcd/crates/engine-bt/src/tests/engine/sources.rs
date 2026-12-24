//! Trackers and peers, and what is said about them.

use std::net::Ipv4Addr;
use std::time::Duration;

use dcd_engine::{Add, Command, Connection};
use tokio::time::sleep;

use super::super::real::{a_while, dcbt};
use super::super::swarm::Tracker;
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, within};
use super::{Bt, SOON, TEST, data, log_of, put, request};

/// An address of this machine that is not loopback.
pub fn own_address() -> Option<Ipv4Addr> {
    let all = dcd_sys::interface_addresses().unwrap().into_iter();
    let mut own = all.filter_map(|address| match address {
        std::net::IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local() => Some(v4),
        _ => None,
    });
    own.next()
}

/// What the trackers said, and which peers count.
#[test]
fn trackers_and_peers() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let bt = Bt::new(&program, &data).await;
        let good = Tracker::new("d8:completei3e10:incompletei4e8:intervali1800e5:peers0:e").await;
        let bad = Tracker::new("d14:failure reason20:unregistered torrente").await;
        let silent = "http://127.0.0.1:1/announce".to_owned();
        let content = random(PIECE);
        let add = |name: &str, tracker: &str| {
            let torrent = torrent_with(name, &[("f", &content)], tracker, PIECE);
            request(&torrent, &place.join(name))
        };
        let hash = bt
            .run(Add {
                trackers: vec![bad.url(), silent.clone()],
                ..add("s", &good.url())
            })
            .await;
        let mut all = Vec::new();
        within(SOON, "the answers", async || {
            all = bt.session.trackers(&hash).await.unwrap();
            let is_there = |tracker: &dcd_engine::Tracker| match tracker.url == good.url() {
                true => tracker.seeds == 3,
                false => tracker.fails > 0,
            };
            all.len() == 3 && all.iter().all(is_there)
        })
        .await;
        let of = |url: &str| all.iter().find(|tracker| tracker.url == url).unwrap();
        let tracker = of(&good.url());
        assert_eq!((tracker.seeds, tracker.leechers, tracker.fails), (3, 4, 0));
        assert!(
            tracker.contacted && tracker.message.is_empty(),
            "{tracker:?}"
        );
        let tracker = of(&bad.url());
        assert_eq!(
            (&tracker.message[..], tracker.seeds),
            ("unregistered torrent", -1)
        );
        assert!(!of(&silent).message.is_empty() && of(&silent).seeds == -1);
        let status = bt.status(&hash).await;
        assert_eq!(
            (status.availability, status.dht_up, status.dht_reply_at),
            (0.0, false, 0)
        );

        // The NAS itself is no peer, and neither is anybody with the port of
        // dc-bt: DHT gives the own announce back under another address
        if let Some(own) = own_address() {
            let tracker = Tracker::with_peers(&[(own, 6881)]).await;
            let itself = bt.run(add("itself", &tracker.url())).await;
            within(SOON, "the tracker", async || {
                bt.session.trackers(&itself).await.unwrap()[0].contacted
            })
            .await;
            a_while().await;
            assert_eq!(bt.status(&itself).await.known_peers, 0);
        }
        let other = Ipv4Addr::new(10, 1, 11, 251);
        let ports: Vec<_> = (27430..=27439).map(|port| (other, port)).collect();
        let tracker = Tracker::with_peers(&ports).await;
        let echo = bt.run(add("echo", &tracker.url())).await;
        // Beside other tests it may have found two that were free
        let log = log_of(&data);
        let own = ports
            .iter()
            .filter(|(_, port)| log.contains(&format!(":{port}\n")));
        let count = (ports.len() - own.count()) as i64;
        assert!(count < 10, "{log}");
        let all_others = |status: &dcd_engine::Status| status.known_peers == count;
        bt.until(&echo, "its peers", all_others).await;
        a_while().await;
        assert_eq!(bt.status(&echo).await.known_peers, count);
        bt.stop().await;
    });
}

/// A torrent that was checked, or paused, is back at its tracker afterwards.
/// Nobody is asked more often than that.
#[test]
fn started_and_stopped() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let bt = Bt::new(&program, &data).await;
        // Without the second number it is not asked again for 30 seconds
        let answer = "d8:intervali1800e12:min intervali2e5:peers0:e";
        let tracker = Tracker::new(answer).await;
        let content = random(PIECE);
        let mut hashes = Vec::new();
        for name in ["Back", "Stays"] {
            let torrent = torrent_with(name, &[("a", &content)], &tracker.url(), PIECE);
            let add = Add {
                check: true,
                ..request(&torrent, &place.join(name))
            };
            put(&place.join(name).join(name).join("a"), &content);
            hashes.push(bt.run(add).await);
        }
        let [back, stays] = &hashes[..] else {
            unreachable!()
        };
        for torrent in [back, stays] {
            let is_there = async || tracker.events(torrent) == ["started"];
            within(SOON, "it is there", is_there).await;
        }
        a_while().await;
        let stopped = async |count: usize| {
            within(SOON, "it stops", async || {
                let events = tracker.events(back);
                events.iter().filter(|event| *event == "stopped").count() == count
            })
            .await;
        };
        for round in 1..=2 {
            bt.ask(back, Command::Pause).await;
            if round == 2 {
                stopped(round).await;
            }
            bt.ask(back, Command::Resume).await;
            stopped(round).await;
            let last = async || tracker.events(back).last().unwrap() == "started";
            within(SOON, "it is back", last).await;
        }
        sleep(Duration::from_secs(4)).await;
        let expected = ["started", "stopped", "started", "stopped", "started"];
        assert_eq!(tracker.events(back), expected);
        assert_eq!(tracker.events(stays), ["started"]);
        bt.stop().await;
        assert_eq!(tracker.events(stays), ["started", "stopped"]);
    });
}
