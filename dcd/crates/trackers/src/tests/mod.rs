#![allow(clippy::unwrap_used)]

mod server;
#[path = "../../../compat/tests/vectors/mod.rs"]
mod vectors;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dcd_net::{Net, TrackerProblem};
use serde_json::{Value, json};

use crate::service::{Setup, Trackers};
use crate::*;
use server::{Answer, Server, lookup, net, no_roots, own};
use vectors::{Random, bytes, cases, damaged};

const NAMES: &[(&str, &[&str])] = &[
    ("ok.example.org", &["93.184.216.34"]),
    ("lan.example.org", &["192.168.1.1"]),
    ("loop.example.org", &["93.184.216.34", "127.0.0.1"]),
    ("shared.example.org", &["100.64.3.4"]),
    ("nat64.example.org", &["64:ff9b::a00:1"]),
    ("reserved.example.org", &["240.0.0.1"]),
    ("nas.example.org", &["10.77.0.1"]),
    ("mapped.example.org", &["::ffff:192.168.1.1"]),
];

fn judge(names: &[(&str, &[&str])]) -> Judge {
    Judge::with(no_roots(), lookup(names), own())
}

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn texts(value: &Value) -> Vec<String> {
    let items = value.as_array().into_iter().flatten();
    items
        .map(|item| String::from_utf8(bytes(item)).unwrap())
        .collect()
}

#[test]
fn addresses() {
    let net = net(&[]);
    let one = |url: &str, anywhere| check(&net, [url], anywhere).map_err(|error| error.problem);
    for (url, valid) in [
        ("udp://tracker.opentrackr.org:1337/announce", true),
        ("http://tracker.example.org/announce", true),
        ("https://tracker.example.org:443/announce?passkey=x", true),
        ("HTTP://tracker.example.org/announce", true),
        // udp has no usual port
        ("udp://tracker.example.org/announce", false),
        ("wss://tracker.example.org/announce", false),
        ("magnet:?xt=urn:btih:x", false),
        ("http:///announce", false),
        ("http://tracker.example.org:0/announce", false),
        ("http://tracker.example.org:70000/announce", false),
        ("http://tracker.example.org/ announce", false),
        ("http://tracker.example.org/\nannounce", false),
    ] {
        let found = one(url, true);
        assert_eq!(found.is_ok(), valid, "{url:?}");
        assert!(found.is_ok_and(|list| list == [url]) || !valid);
    }
    let long = format!("http://t.example.org/{}", "a".repeat(500));
    assert_eq!(one(&long, true), Err(TrackerProblem::Invalid));
    for (url, allowed) in [
        ("http://127.0.0.1:8080/announce", false),
        ("udp://[::1]:6969/announce", false),
        ("http://localhost:6969/announce", false),
        ("http://169.254.1.1/announce", false),
        ("http://0.0.0.0/announce", false),
        ("http://10.77.0.1/announce", false),
        // Other machines in the LAN are fine
        ("http://192.168.1.10:6969/announce", true),
        ("udp://tracker.example.org:6969/announce", true),
    ] {
        let expected = allowed.then(|| list(&[url]));
        let refused = TrackerProblem::NotAllowed;
        assert_eq!(one(url, false), expected.ok_or(refused), "{url}");
        assert!(one(url, true).is_ok());
    }
    let refused = |url| check(&net, [url], false).unwrap_err().to_string();
    assert_eq!(refused("x"), "Not a valid tracker address: x");
    assert_eq!(
        refused("http://127.0.0.1/a"),
        "This tracker address is not allowed: http://127.0.0.1/a"
    );
}

#[test]
fn feed() {
    let feed = |schema: i64, trackers: Vec<String>| {
        let feed = Feed {
            schema,
            ..Feed::new(trackers, 0, "")
        };
        serde_json::to_vec(&feed).unwrap()
    };
    let one = || list(&["udp://a.example.org:1/announce"]);
    let mixed = list(&[
        "udp://a.example.org:1/announce",
        "udp://10.0.0.1:6969/announce",
        "http://127.0.0.1/announce",
        "http://[fe80::1]/announce",
        "http://localhost/announce",
        "wss://b.example.org/",
        "udp://a.example.org:1/announce",
        "http://c.example.org/announce",
    ]);
    let kept = [
        "udp://a.example.org:1/announce",
        "http://c.example.org/announce",
    ];
    assert_eq!(parse(&feed(1, mixed)).unwrap(), kept);
    assert_eq!(parse(&feed(2, one())), Err(FeedError::Schema(2)));
    let inside = list(&["udp://10.0.0.1:6969/announce"]);
    assert_eq!(parse(&feed(1, inside)), Err(FeedError::Empty));
    let mut large = feed(1, one());
    large.resize(large.len() + MAX_FEED_SIZE, b' ');
    assert_eq!(parse(&large), Err(FeedError::TooLarge));
    let many = (0..150).map(|n| format!("udp://t{n}.example.org:1/announce"));
    let many = parse(&feed(1, many.collect())).unwrap();
    assert_eq!(many.len(), MAX_TRACKERS);
    assert_eq!(
        serde_json::to_string(&Feed::new(one(), 5, "x")).unwrap(),
        r#"{"schema":1,"generated":5,"source":"x","trackers":["udp://a.example.org:1/announce"]}"#
    );
}

#[test]
fn built_in_list() {
    let text = include_str!("../builtin.txt");
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    // Every line passes the rules of a fetched list
    assert_eq!(builtin(), lines);
    assert!(lines.len() >= 10);
}

/// The answers of version 1.5.1. What it kept of a fetched list although it
/// leads into a shared network, this version leaves out.
#[tokio::test]
async fn old_answers() {
    let net = net(&[]);
    for case in cases("tracker-list") {
        let (input, name) = (&case.input, &case.name);
        if let Some(given) = input.get("clean") {
            assert_eq!(clean(texts(given)), texts(&case.output.unwrap()), "{name}");
        } else if let Some(feed) = input.get("feed") {
            match (parse(&bytes(feed)), case.output) {
                (Ok(found), Ok(expected)) => assert_eq!(found, texts(&expected), "{name}"),
                (Err(found), Err(expected)) => {
                    // A value of another type is described in other words
                    let old = "trackers.json: json: cannot unmarshal ";
                    let same = found.to_string() == expected
                        || found.to_string().starts_with(old) && expected.starts_with(old);
                    assert!(same, "{name}: {found}, not {expected}");
                }
                (found, expected) => panic!("{name}: {found:?}, not {expected:?}"),
            }
        } else if let Some(count) = input.get("generated") {
            let trackers = (0..count.as_u64().unwrap())
                .map(|n| format!("udp://t{n}.example.org:1/announce"))
                .collect();
            let text = serde_json::to_vec(&Feed::new(trackers, 0, "")).unwrap();
            let kept = parse(&text).unwrap();
            let found = json!({ "kept": kept.len(), "last": kept.last() });
            assert_eq!(found, case.output.unwrap(), "{name}");
        } else if let Some(size) = input.get("longer_than") {
            let text = vec![b' '; size.as_u64().unwrap() as usize + 1];
            let found = parse(&text).unwrap_err().to_string();
            assert_eq!(found, case.output.unwrap_err(), "{name}");
        } else if let Some(given) = input.get("check") {
            let given = match given.get("generated") {
                Some(count) => (0..count.as_u64().unwrap())
                    .map(|n| format!("udp://t{n}.example.org:1/announce"))
                    .collect(),
                None => texts(given),
            };
            let expected = case.output.unwrap();
            let found = match check(&net, given, input["admin"] == true) {
                Ok(kept) if kept.is_empty() => json!({ "kept": null }),
                Ok(kept) => json!({ "kept": kept }),
                Err(refused) => {
                    let text = refused.to_string();
                    let (error, bad) = text.split_once(": ").unwrap();
                    json!({ "bad": bad, "error": error })
                }
            };
            assert_eq!(found, expected, "{name}");
        } else if let Some(have) = input.get("have") {
            let found = missing(&texts(&input["list"]), &texts(have));
            assert_eq!(found, texts(&case.output.unwrap()), "{name}");
        } else {
            let names = input["names"].as_object().unwrap();
            let names: Vec<(&str, Vec<&str>)> = names
                .iter()
                .map(|(name, list)| {
                    let list = list.as_array().unwrap().iter();
                    (name.as_str(), list.map(|ip| ip.as_str().unwrap()).collect())
                })
                .collect();
            let names: Vec<(&str, &[&str])> = names
                .iter()
                .map(|(name, list)| (*name, &list[..]))
                .collect();
            let found = judge(&names).outside(texts(&input["resolve"])).await;
            let mut expected = texts(&case.output.unwrap());
            expected.retain(|tracker| tracker != "http://cgnat.example/announce");
            assert_eq!(found, expected, "{name}");
        }
    }
}

/// Names that lead inside, or that no resolver can be asked for.
const INSIDE: [&str; 9] = [
    "udp://lan.example.org:1/announce",
    "http://loop.example.org/announce",
    "udp://shared.example.org:1/announce",
    "http://nat64.example.org:8080/announce",
    "udp://reserved.example.org:1/announce",
    "http://nas.example.org/announce",
    "https://mapped.example.org/announce",
    "http://localhost/announce",
    "http://a%25b.example.org/announce",
];

#[tokio::test]
async fn names_that_lead_inside_are_left_out() {
    let judge = judge(NAMES);
    let mut given = list(&[
        "udp://ok.example.org:1/announce",
        "udp://gone.example.org:1/announce",
        "udp://93.184.216.34:1/announce",
    ]);
    let kept = given.clone();
    given.splice(1..1, list(&INSIDE));
    // Both ways into a torrent, in the order given
    assert_eq!(judge.outside(given.clone()).await, kept);
    assert_eq!(judge.for_merging(given).await, kept);

    // An address that is written out: a public list has none in the LAN, a
    // program may add one, though never one of this NAS
    let written = list(&[
        "udp://192.168.1.5:1/announce",
        "http://100.64.3.4/announce",
        "http://10.77.0.1/announce",
        "http://0x7f.1/announce",
    ]);
    assert!(judge.outside(written.clone()).await.is_empty());
    assert_eq!(judge.for_merging(written.clone()).await, written[..2]);

    assert!(judge.outside(Vec::new()).await.is_empty());
    // Other spellings of private addresses never get as far as that
    let odd = [
        "udp://2130706433:1/announce",
        "udp://0xc0a80101:1/announce",
        "udp://ok.example.org:1/announce",
    ];
    assert_eq!(clean(odd), odd[2..]);
}

#[tokio::test(start_paused = true)]
async fn hosts_that_somebody_is_asked_about() {
    let set = |hosts: &[&str]| hosts.iter().map(|host| (*host).to_owned()).collect();
    let judge = judge(NAMES);
    let asked = set(&[
        "ok.example.org",
        "gone.example.org",
        "lan.example.org",
        "loop.example.org",
        "192.168.1.5",
        "0x7f.1",
        "::1",
        "2606::1",
        "localhost",
    ]);
    let inside = set(&[
        "lan.example.org",
        "loop.example.org",
        "192.168.1.5",
        "0x7f.1",
        "::1",
        "localhost",
    ]);
    assert_eq!(judge.inside(asked).await, inside);
    // Nobody knows where it leads, so the question is asked
    let never = Arc::new(|_| Box::pin(std::future::pending()) as dcd_net::LookupFuture);
    let slow = Judge::with(no_roots(), never, own());
    let asked = set(&["slow.example.org", "93.184.216.34"]);
    assert_eq!(slow.inside(asked).await, set(&["slow.example.org"]));
}

/// The judgement does not go through the proxies, so a proxy that is wrong or
/// that resolves names itself does not leave a list unchecked.
#[tokio::test]
async fn proxies_do_not_matter_to_the_judge() {
    let shared = net(NAMES);
    let proxies = dcd_net::Proxies {
        required_for_users: true,
        ..Default::default()
    };
    shared.set_proxies(proxies);
    let judge = judge(NAMES);
    let given = list(&["udp://lan.example.org:1/a", "udp://ok.example.org:1/a"]);
    assert_eq!(judge.outside(given.clone()).await, given[1..]);
}

#[tokio::test(start_paused = true)]
async fn a_slow_resolver_does_not_hold_a_list_up() {
    let never = Arc::new(|_| Box::pin(std::future::pending()) as dcd_net::LookupFuture);
    let judge = Judge::with(no_roots(), never, own());
    let many: Vec<String> = (0..500)
        .map(|n| format!("udp://t{n}.example.org:1/announce"))
        .collect();
    let start = tokio::time::Instant::now();
    assert_eq!(judge.outside(many.clone()).await, many);
    assert!(start.elapsed() <= Duration::from_secs(31));
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("dcd-trackers-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type Kept = Arc<Mutex<Option<String>>>;

fn service(folder: &Folder, net: Net, kept: &Kept, now: &Arc<AtomicI64>) -> Trackers {
    let (to, clock) = (kept.clone(), now.clone());
    let setup = Setup {
        net,
        judge: judge(&[
            ("a.example.org", &["93.184.216.34"]),
            ("lan.example.org", &["192.168.1.1"]),
        ]),
        data: &folder.0,
        version: "1.3.0",
        kept: kept.lock().unwrap().clone(),
        keep: Box::new(move |text| *to.lock().unwrap() = Some(text)),
    };
    Trackers::with_clock(setup, Box::new(move || clock.load(Ordering::SeqCst)))
}

async fn idle(trackers: &Trackers) {
    let until = Instant::now() + Duration::from_secs(10);
    while trackers.is_fetching() {
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn the_list_is_fetched_when_it_is_used() {
    let body = Arc::new(Mutex::new(String::from(
        r#"{"schema":1,"trackers":["udp://a.example.org:1/announce","udp://b.example.org:1/announce","udp://lan.example.org:1/announce"]}"#,
    )));
    let up = Arc::new(AtomicBool::new(false));
    let (text, answers) = (body.clone(), up.clone());
    let server = Server::start(move |_| match answers.load(Ordering::SeqCst) {
        false => Answer::new(503, &[], "down"),
        true => Answer::ok(text.lock().unwrap().as_str()),
    })
    .await;
    let folder = Folder::new("service");
    let (kept, now) = (Kept::default(), Arc::new(AtomicI64::new(1_800_000_000)));
    fs::write(
        folder.0.join("trackers_feed"),
        server.url("/list?key=x") + "\n",
    )
    .unwrap();
    let trackers = service(&folder, net(&[]), &kept, &now);
    let pass = |seconds| now.fetch_add(seconds, Ordering::SeqCst);

    // Nothing is fetched until the list is used
    let seen = trackers.peek(false);
    assert_eq!((seen.source, seen.count), ("builtin", builtin().len()));
    assert!(seen.trackers.is_empty());
    trackers.tick(false);
    idle(&trackers).await;
    assert_eq!(server.count(), 0);
    // The first use gets the built-in list, and a fetch that fails
    assert_eq!(trackers.current(), builtin());
    idle(&trackers).await;
    let seen = trackers.peek(false);
    assert_eq!((seen.source, seen.checked_at), ("builtin", 1_800_000_000));
    // Neither the path nor the query is in the message
    assert_eq!(seen.error, "127.0.0.1: HTTP 503");
    // No other attempt within the hour
    pass(30 * 60);
    trackers.current();
    idle(&trackers).await;
    assert_eq!(server.count(), 1);
    // After it the list is there for the call after the next
    up.store(true, Ordering::SeqCst);
    pass(31 * 60);
    assert_eq!(trackers.current(), builtin());
    idle(&trackers).await;
    let seen = trackers.peek(true);
    let fetched = [
        "udp://a.example.org:1/announce",
        "udp://b.example.org:1/announce",
    ];
    assert_eq!((seen.source, seen.error.as_str()), ("feed", ""));
    assert_eq!(seen.updated_at, now.load(Ordering::SeqCst));
    // The third one leads inside
    assert_eq!((&seen.trackers[..], seen.count), (&list(&fetched)[..], 2));
    // It is good for a day
    pass(23 * 3600);
    trackers.current();
    trackers.tick(true);
    idle(&trackers).await;
    assert_eq!(server.count(), 2);
    pass(2 * 3600);
    trackers.tick(true);
    idle(&trackers).await;
    assert_eq!(server.count(), 3);
    // A bad list leaves the one that is used
    *body.lock().unwrap() = r#"{"schema":2,"trackers":["udp://c.example.org:1/a"]}"#.into();
    let seen = trackers.refresh().await;
    assert_eq!(
        (&seen.trackers[..], seen.source),
        (&list(&fetched)[..], "feed")
    );
    assert_eq!(seen.error, "unknown trackers.json schema 2");
    let agent = server.asked()[0].header("user-agent").unwrap().to_owned();
    assert_eq!(agent, "DownloadCenter/1.3.0");

    // Kept across a restart, in the form of version 1
    let text = kept.lock().unwrap().clone().unwrap();
    let at = now.load(Ordering::SeqCst);
    let expected = format!(
        r#"{{"trackers":["{}","{}"],"updated_at":{at},"checked_at":{at},"error":"unknown trackers.json schema 2"}}"#,
        fetched[0], fetched[1]
    );
    assert_eq!(text, expected);
    let trackers = service(&folder, net(&[]), &kept, &now);
    assert_eq!(trackers.peek(true), seen);
    assert_eq!(
        serde_json::to_value(trackers.peek(false)).unwrap(),
        json!({ "count": 2, "source": "feed", "updated_at": at, "checked_at": at,
            "error": "unknown trackers.json schema 2" })
    );
    // What cannot be read is no list
    *kept.lock().unwrap() = Some("{".into());
    let trackers = service(&folder, net(&[]), &kept, &now);
    assert_eq!(trackers.peek(true).source, "builtin");
}

#[tokio::test]
async fn where_the_list_may_come_from() {
    let folder = Folder::new("sources");
    let (kept, now) = (Kept::default(), Arc::new(AtomicI64::new(1_800_000_000)));
    let file = folder.0.join("list.json");
    let feed = Feed::new(list(&["udp://a.example.org:1/a"]), 0, "");
    fs::write(&file, serde_json::to_vec(&feed).unwrap()).unwrap();
    let from = |first_line: &str| {
        fs::write(folder.0.join("trackers_feed"), first_line).unwrap();
        service(&folder, net(&[]), &kept, &now)
    };
    let path = file.display();
    let seen = from(&format!(" file://{path} \nmore")).refresh().await;
    assert_eq!(
        (seen.source, seen.count, seen.error.as_str()),
        ("feed", 1, "")
    );
    for wrong in ["ftp://a.example.org/", "/etc/passwd", "gopher:x"] {
        let seen = from(wrong).refresh().await;
        assert_eq!(seen.error, "the address of the list is not an https one");
    }
    // Too large, as it says and as it comes
    let large = "x".repeat(MAX_FEED_SIZE + 1);
    fs::write(&file, &large).unwrap();
    let seen = from(&format!("file://{path}")).refresh().await;
    assert_eq!(seen.error, "trackers.json is too large");
    let server = Server::start(move |_| Answer::ok(&large)).await;
    let seen = from(&server.url("/")).refresh().await;
    assert_eq!(seen.error, "trackers.json is too large");
    // A redirect is followed, though not for ever
    let server = Server::start(|asked| match asked.path() {
        "/list" => Answer::redirect("/there"),
        "/there" => Answer::ok(r#"{"schema":1,"trackers":["udp://a.example.org:1/b"]}"#),
        _ => Answer::redirect("/round"),
    })
    .await;
    let seen = from(&server.url("/list")).refresh().await;
    assert_eq!(seen.trackers, ["udp://a.example.org:1/b"]);
    let seen = from(&server.url("/round")).refresh().await;
    assert_eq!(seen.error, "127.0.0.1: too many redirects");
    // Without the file it is the site
    fs::write(folder.0.join("trackers_feed"), "\n").unwrap();
    let trackers = service(&folder, net(&[]), &Kept::default(), &now);
    let seen = trackers.refresh().await;
    assert_eq!(seen.error, "tasict.github.io: no such host");
}

#[tokio::test]
async fn damaged_lists() {
    let feeds: Vec<Vec<u8>> = cases("tracker-list")
        .iter()
        .filter_map(|case| case.input.get("feed").map(bytes))
        .chain([serde_json::to_vec(&Feed::new(builtin(), 1, "x")).unwrap()])
        .collect();
    let net = net(NAMES);
    let mut read = 0;
    damaged(&feeds, 30_000, |text| {
        if let Ok(list) = parse(text) {
            read += 1;
            assert!(!list.is_empty() && list.len() <= MAX_TRACKERS);
            assert!(check(&net, &list, false).is_ok_and(|same| same == list));
            assert_eq!(clean(&list), list);
        }
    });
    assert!(read > 1000, "{read}");
    // Hosts made of what a host is usually not made of
    let judge = judge(NAMES);
    let mut random = Random::new(7);
    let parts: [&[u8]; 14] = [
        b"lan.example.org",
        b"ok.example.org",
        b"%",
        b"%2e",
        b"%ff",
        b"[",
        b"]",
        b"::1",
        b"192.168.1.1",
        b".",
        b"@",
        b":80",
        b"/",
        "\u{ff4c}\u{ff41}\u{ff4e}".as_bytes(),
    ];
    let mut given = Vec::new();
    for _ in 0..5_000 {
        let host: Vec<u8> = (0..=random.below(3))
            .flat_map(|_| parts[random.below(parts.len())])
            .copied()
            .collect();
        given.push(format!("http://{}/a", String::from_utf8_lossy(&host)));
    }
    let kept = judge.outside(given.clone()).await;
    assert!(
        kept.iter()
            .all(|tracker| !tracker.contains("//lan.example.org/"))
    );
    assert!(kept.len() < given.len());
}
