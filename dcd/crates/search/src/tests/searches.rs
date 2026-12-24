//! Searches from the start to the end, and what is kept of them.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use tokio::time::Duration;

use super::bench::{Bench, HASH, TORRENT, code, hit, item, items, later, recorded, source, state};
use super::world::Answer;
use crate::limits::Limits;
use crate::source::Audience;
use crate::{Error, TorrentFile};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);

fn numbered(number: usize) -> String {
    format!("{number:040x}")
}

/// Results come in source by source.
#[tokio::test]
async fn one_after_the_other() {
    let bench = Bench::new(|asked| match asked.host.as_str() {
        "fast.example.org" => Answer::ok(items(&[item("Ubuntu fast", HASH, "")])),
        "later.example.org" => {
            let torrent = "https://later.example.org/u.torrent";
            Answer::ok(items(&[item("Ubuntu later", "", torrent)])).after(5 * MINUTE / 60)
        }
        _ => Answer::ok("").after(HOUR),
    })
    .await;
    for id in ["fast", "later", "dead"] {
        bench.add(&source(id, &format!("{id}.example.org")), &[]);
    }
    let id = bench
        .search
        .start("alice", true, " ubuntu ", "", &[])
        .unwrap();
    let first = bench.until("alice", &id, |view| view["total"] == 1).await;
    assert_eq!(first["done"], false);
    assert_eq!(first["results"][0]["title"], "Ubuntu fast");
    assert_eq!(
        first["sources"],
        json!([
            {"id": "dead", "name": "DEAD", "state": "running", "count": 0},
            {"id": "fast", "name": "FAST", "state": "done", "count": 1},
            {"id": "later", "name": "LATER", "state": "running", "count": 0},
        ])
    );
    later(Duration::from_secs(5)).await;
    bench.until("alice", &id, |view| view["total"] == 2).await;
    later(Duration::from_secs(10)).await;
    let view = bench.end("alice", &id).await;
    let names = Vec::from_iter(view.as_object().unwrap().keys());
    assert_eq!(
        names,
        ["category", "done", "id", "q", "results", "sources", "total"]
    );
    assert_eq!(
        (&view["q"], &view["category"]),
        (&json!("ubuntu"), &json!("all"))
    );
    assert_eq!(state(&view, "dead"), ("failed", "Timed out"));
    // The order of the sources, not of the answers
    let later = &view["results"][1];
    assert_eq!(later["title"], "Ubuntu later");
    assert_eq!(later["torrent_url"], "https://later.example.org/u.torrent");
    assert_eq!(later["ref"].as_str().unwrap().len(), 32);
}

#[tokio::test]
async fn rules() {
    let bench = Bench::new(|_| Answer::ok(items(&[item("Debian", HASH, "")]))).await;
    let start = |owner: &str, keyword: &str, category: &str, wanted: &[&str]| {
        let wanted = Vec::from_iter(wanted.iter().map(|id| (*id).to_owned()));
        bench.search.start(owner, true, keyword, category, &wanted)
    };
    assert_eq!(start("alice", "debian", "", &[]), Err(Error::NoSources));
    bench.add(&source("src", "src.example.org"), &[]);
    for keyword in ["d", "  d ", &"x".repeat(201), "a\0b"] {
        assert_eq!(
            start("alice", keyword, "", &[]),
            Err(Error::Keyword),
            "{keyword:?}"
        );
    }
    assert_eq!(start("alice", "debian", "games", &[]), Err(Error::Category));
    assert_eq!(
        start("alice", "debian", "", &["other"]),
        Err(Error::NoSources)
    );
    assert_eq!(bench.world.count(), 0);

    let id = start("alice", "debian", "all", &["src", "other"]).unwrap();
    bench.end("alice", &id).await;
    // Not even an administrator sees the search of somebody else
    assert_eq!(
        bench.search.view("admin", &id).await.err(),
        Some(Error::NoSearch)
    );
    assert_eq!(bench.search.cancel("bob", &id), Err(Error::NoSearch));
    later(29 * MINUTE).await;
    assert!(bench.search.view("alice", &id).await.is_ok());

    let mut ids = Vec::new();
    for _ in 0..20 {
        ids.push(start("bob", "debian", "", &[]).unwrap());
        bench.end("bob", &ids[ids.len() - 1]).await;
    }
    assert_eq!(start("bob", "debian", "", &[]), Err(Error::TooOften));
    start("alice", "debian", "", &[]).unwrap();
    let mut kept = Vec::new();
    for id in &ids {
        kept.push(bench.search.view("bob", id).await.is_ok());
    }
    assert_eq!(kept.iter().filter(|kept| **kept).count(), 3);
    assert_eq!(kept[17..], [true; 3]);
    later(MINUTE).await;
    start("bob", "debian", "", &[]).unwrap();
}

/// A search and its results go by themselves when their time is over.
/// In 1.x they stayed until somebody searched again.
#[tokio::test]
async fn nothing_stays_for_ever() {
    let bench = Bench::new(|asked| match asked.host.as_str() {
        "torrent.fedoraproject.org" => Answer::ok(recorded("Fedora")),
        _ => Answer::ok(items(&[item("Fedora", HASH, "")])),
    })
    .await;
    bench.add(&source("src", "src.example.org"), &[]);
    bench.switch("fedora", true);
    bench.find("fedora").await;
    let kept = || bench.search.0.kept();
    assert_eq!(kept(), (1, 1));
    later(29 * MINUTE).await;
    assert_eq!(kept(), (1, 1));
    // Nobody calls anything from here on
    later(2 * MINUTE).await;
    settle().await;
    assert_eq!(kept(), (0, 1));
    later(Limits::NORMAL.catalogue_unused).await;
    settle().await;
    assert_eq!(kept(), (0, 0));
}

/// Lets what is ready run.
async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

async fn wait(good: impl Fn() -> bool) {
    for _ in 0..2000 {
        if good() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("this never comes");
}

/// A NAS with little memory keeps less and does less at once.
#[tokio::test]
async fn little_memory() {
    for low in [false, true] {
        let limits = if low { Limits::LOW } else { Limits::NORMAL };
        let (at_once, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (now, seen) = (at_once.clone(), most.clone());
        let bench = Bench::with(low, move |asked| {
            let count = now.fetch_add(1, Ordering::SeqCst) + 1;
            seen.fetch_max(count, Ordering::SeqCst);
            let now = now.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                now.fetch_sub(1, Ordering::SeqCst);
            });
            let answer = match asked.target.as_str() {
                "/f" => TORRENT.to_owned(),
                _ => items(&[item("Debian", HASH, "")]),
            };
            Answer::ok(answer).after(Duration::from_millis(110))
        })
        .await;
        for number in 0..7 {
            bench.add(&source(&format!("s{number}"), "src.example.org"), &[]);
        }
        let mut ids = Vec::new();
        for _ in 0..4 {
            ids.push(
                bench.find("debian").await["id"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
        assert_eq!(most.load(Ordering::SeqCst), limits.parallel);
        let mut kept = 0;
        for id in &ids {
            kept += usize::from(bench.search.view("admin", id).await.is_ok());
        }
        assert_eq!(kept, limits.per_owner);
        for owner in 0..limits.searches + 5 {
            let wanted = ["s0".to_owned()];
            bench
                .search
                .start(&owner.to_string(), true, "debian", "", &wanted)
                .unwrap();
        }
        assert_eq!(bench.search.0.kept().0, limits.searches);
        bench.search.stop();
    }
    let less = |of: fn(&Limits) -> usize| assert!(of(&Limits::LOW) < of(&Limits::NORMAL));
    less(|limits| limits.parallel);
    less(|limits| limits.per_owner);
    less(|limits| limits.searches);
    less(|limits| limits.torrents);
    less(|limits| limits.torrent_bytes);
    less(|limits| limits.catalogue_bytes);
}

/// Whoever looks again gets what was written the last time, until a
/// source has brought something. In 1.x every look put everything together again.
#[tokio::test]
async fn results_are_written_once() {
    let bench = Bench::new(|asked| match asked.host.as_str() {
        "one.example.org" => Answer::ok(items(&[item("One", HASH, "")])),
        "two.example.org" => {
            Answer::ok(items(&[item("Two", &numbered(2), "")])).after(Duration::from_secs(2))
        }
        "none.example.org" => Answer::ok(items(&[])).after(Duration::from_secs(4)),
        _ => Answer::ok(items(&[])).after(HOUR),
    })
    .await;
    for id in ["one", "two", "none", "dead"] {
        bench.add(&source(id, &format!("{id}.example.org")), &[]);
    }
    let id = bench
        .search
        .start("admin", true, "ubuntu", "", &[])
        .unwrap();
    let look = || async { bench.search.view("admin", &id).await.unwrap() };
    let when = |good: fn(&Value) -> bool| bench.until("admin", &id, good);

    when(|view| view["total"] == 1).await;
    let (one, again) = (look().await, look().await);
    assert!(one.shares_results(&again));
    assert_eq!(one.version(), again.version());

    later(Duration::from_secs(2)).await;
    when(|view| view["total"] == 2).await;
    let two = look().await;
    assert!(!two.shares_results(&one));
    assert_ne!(two.version(), one.version());

    // A source without results, one that fails and the end change something, but
    // not the results
    later(Duration::from_secs(2)).await;
    when(|view| state(view, "none").0 == "done").await;
    let none = look().await;
    assert!(none.shares_results(&two));
    assert_ne!(none.version(), two.version());
    later(Duration::from_secs(11)).await;
    let end = bench.end("admin", &id).await;
    assert_eq!(
        (state(&end, "dead").0, &end["total"]),
        ("failed", &json!(2))
    );
    assert!(look().await.shares_results(&two));
}

/// A new search of the same account ends the one before, with its requests.
#[tokio::test]
async fn cancelling() {
    let bench = Bench::new(|_| Answer::ok(items(&[])).after(HOUR)).await;
    bench.add(&source("slow", "slow.example.org"), &[]);
    let start = |keyword| bench.search.start("alice", true, keyword, "", &[]).unwrap();
    let first = start("first");
    wait(|| bench.world.count() == 1).await;
    let second = start("second");
    assert_eq!(
        state(&bench.end("alice", &first).await, "slow"),
        ("cancelled", "")
    );
    wait(|| bench.world.count() == 2 && bench.world.given_up() == 1).await;
    bench.search.cancel("alice", &second).unwrap();
    assert_eq!(
        state(&bench.end("alice", &second).await, "slow"),
        ("cancelled", "")
    );
    wait(|| bench.world.given_up() == 2).await;

    let third = start("third");
    wait(|| bench.world.count() == 3).await;
    bench.search.stop();
    wait(|| bench.world.given_up() == 3).await;
    assert_eq!(bench.end("alice", &third).await["done"], true);
}

/// The catalogue of a source without a search is kept for an hour. Then its
/// server is asked whether it has changed.
#[tokio::test]
async fn catalogues() {
    let bench = Bench::new(|asked| {
        if asked.header("if-none-match") == Some("\"v1\"") {
            return Answer::new(304, &[], "");
        }
        Answer::new(200, &[("ETag", "\"v1\"")], recorded("Fedora"))
    })
    .await;
    bench.switch("fedora", true);
    let known = || {
        bench
            .world
            .asked()
            .last()
            .unwrap()
            .header("if-none-match")
            .map(str::to_owned)
    };
    for (time, keyword, total, count, stamp) in [
        (0, "fedora kde", 2, 1, None),
        (10, "cosmic", 4, 1, None),
        (60, "cinnamon", 1, 2, Some("\"v1\"")),
        (59, "cosmic", 4, 2, Some("\"v1\"")),
        (61, "cosmic", 4, 3, Some("\"v1\"")),
    ] {
        later(time * MINUTE).await;
        assert_eq!(bench.find(keyword).await["total"], total, "{keyword}");
        assert_eq!(bench.world.count(), count, "{keyword}");
        assert_eq!(known().as_deref(), stamp, "{keyword}");
    }
    // Changing the source ends its catalogue
    bench.switch("fedora", false);
    bench.switch("fedora", true);
    assert_eq!(bench.find("budgie").await["total"], 1);
    assert_eq!((bench.world.count(), known()), (4, None));
}

/// The search of two accounts at the same time asks for a catalogue once.
#[tokio::test]
async fn a_catalogue_for_two() {
    let bench =
        Bench::new(|_| Answer::ok(recorded("Fedora")).after(Duration::from_millis(50))).await;
    bench.switch("fedora", true);
    let find = |owner| bench.find_as(owner, false, "cosmic");
    let (one, two) = tokio::join!(find("alice"), find("bob"));
    assert_eq!((&one["total"], &two["total"]), (&json!(4), &json!(4)));
    assert_eq!(bench.world.count(), 1);
}

/// Together they stay below a limit, and one that is too large for that is not
/// kept at all.
#[tokio::test]
async fn catalogues_have_a_limit() {
    let bench = Bench::with(true, |asked| {
        let count: usize = asked.host.split('.').next().unwrap()[1..].parse().unwrap();
        let entry = |number| item(&format!("Item {}", "x".repeat(200)), &numbered(number), "");
        Answer::ok(items(&Vec::from_iter((1..count).map(entry))))
    })
    .await;
    let add = |id: &str, count| {
        let local = source(id, &format!("n{count}.example.org"));
        let local = local
            .replace("?q={query}&key", "?key")
            .replace("\"json\"", "\"json\",\"match\":\"local\"");
        bench.add(&local, &[]);
    };
    for id in ["a", "b", "c", "d", "e"] {
        add(&format!("cat-{id}"), 2000);
    }
    bench.find("item").await;
    let bytes = 2000 * 700;
    let kept = bench.search.0.asker.catalogues.count();
    assert!(
        kept < 5 && kept * bytes <= Limits::LOW.catalogue_bytes * 2,
        "{kept}"
    );
    assert!(kept > 0);
}

/// A file whose address has a key in it, or is on the server of the
/// administrator, is only told as a code.
#[tokio::test]
async fn codes_for_files() {
    let bench = Bench::new(|asked| {
        let on_server = asked.host == "192.168.1.20:9117";
        match asked.target.as_str() {
            path if on_server && path.contains("/results/torznab") => {
                if path.contains("apikey=SECRETKEY") {
                    Answer::ok(recorded("jackett.xml"))
                } else {
                    Answer::ok(r#"<error code="100" description="Invalid API Key"/>"#)
                }
            }
            path if on_server && path.contains("path=Q2ZESjhP") => Answer::ok(TORRENT),
            _ if on_server => Answer::ok("<html>Login</html>"),
            _ => {
                let address = "https://pub.example.org/t.torrent?k=PKEY";
                Answer::ok(items(&[item("Secret page", HASH, address)]))
            }
        }
    })
    .await;
    let server = "http://192.168.1.20:9117/api/v2.0/indexers/all/results/torznab/";
    bench.add_server("jackett", server, "SECRETKEY");
    let view = bench.find("ubuntu").await;
    assert_eq!(view["total"], 3);
    let text = view.to_string();
    assert!(
        !text.contains("SECRETKEY") && !text.contains("192.168.1.20"),
        "{text}"
    );
    let title = "Ubuntu 24.04 Desktop amd64";
    let ubuntu = hit(&view, title).unwrap();
    assert_eq!(ubuntu.get("torrent_url"), None);
    assert_eq!(ubuntu["page"], "https://tracker.example.org/details/1234");
    let TorrentFile::File { data, info_hash } =
        bench.torrent(&view, code(&view, title)).await.unwrap()
    else {
        panic!("a magnet link");
    };
    assert_eq!((&data[..], info_hash.len()), (TORRENT.as_bytes(), 40));
    let page = bench.torrent(&view, code(&view, "Sintel 4K")).await;
    assert_eq!(page, Err(Error::NoTorrent));
    let id = view["id"].as_str().unwrap();
    let other = bench
        .search
        .torrent("bob", true, id, code(&view, title))
        .await;
    assert_eq!(other, Err(Error::NoSearch));
    assert_eq!(bench.torrent(&view, "0123").await, Err(Error::NoSearch));

    bench.switch("jackett", false);
    bench.add(&source("pub", "pub.example.org"), &[("key", "PKEY")]);
    let view = bench.find("secret").await;
    let page = hit(&view, "Secret page").unwrap();
    assert!(
        page.get("torrent_url").is_none() && page.get("ref").is_some(),
        "{page}"
    );

    bench.switch("pub", false);
    bench.switch("jackett", true);
    bench.set("jackett", &[("apikey", "WRONG")]);
    let view = bench.find("ubuntu").await;
    assert_eq!(
        state(&view, "jackett"),
        ("failed", "The server refused the API key")
    );
}

/// Some servers send a magnet link in the place of a file. Only its hash and its
/// trackers are taken.
#[tokio::test]
async fn magnet_for_a_file() {
    let bench = Bench::new(|asked| {
        if asked.target.starts_with("/3/api") {
            return Answer::ok(recorded("prowlarr.xml"));
        }
        Answer::redirect(&format!(
            "magnet:?xt=urn:btih:{HASH}&dn=evil&xs=http://evil.example.org/&tr=udp%3A%2F%2Ft.example.org%3A1&tr=http%3A%2F%2F127.0.0.1%2Fa"
        ))
    })
    .await;
    bench.add_server("prowlarr", "http://192.168.1.21:9696/3/api", "PROWLARRKEY");
    let view = bench.find("tom sawyer").await;
    let title = "The Adventures of Tom Sawyer (audiobook)";
    let file = bench.torrent(&view, code(&view, title)).await.unwrap();
    let magnet = format!(
        "magnet:?xt=urn:btih:{HASH}&dn=The+Adventures+of+Tom+Sawyer+%28audiobook%29&tr=udp%3A%2F%2Ft.example.org%3A1"
    );
    assert_eq!(file, TorrentFile::Magnet(magnet));
}

/// The file of a result comes from the internet, or from the server that the
/// administrator has set up. Why it did not come is never told.
#[tokio::test]
async fn files_from_the_lan() {
    const LAN: [(&str, &str); 7] = [
        ("Lan", "http://10.255.255.1:8080/a.torrent"),
        ("Doc", "http://192.0.2.1:22/b.torrent"),
        ("Port", "http://8.8.8.8:8080/c.torrent"),
        ("Ula", "http://[fd00::1]/d.torrent"),
        ("Shared", "http://100.64.0.1/e.torrent"),
        ("Server", "http://192.168.1.20:9117/f.torrent"),
        ("Name", "https://lan.example.org/g.torrent"),
    ];
    const PUBLIC: [(&str, &str); 3] = [
        ("Public", "https://public.example.org/ok.torrent"),
        ("Missing", "https://public.example.org/missing.torrent"),
        ("Denied", "https://public.example.org/denied.torrent"),
    ];
    let bench = Bench::new(|asked| match (asked.host.as_str(), asked.target.as_str()) {
        ("src.example.org", _) => {
            let all = LAN.iter().chain(&PUBLIC).map(|(title, url)| item(title, "", url));
            Answer::ok(items(&Vec::from_iter(all)))
        }
        (_, "/missing.torrent") => Answer::new(404, &[], ""),
        (_, "/denied.torrent") => Answer::new(403, &[], ""),
        ("192.168.1.20:9117", path) if path.starts_with("/api") => Answer::ok(
            r#"<rss><channel><item><title>Mine</title><enclosure url="http://192.168.1.20:9117/dl/1.torrent"/></item>
            <item><title>Elsewhere</title><enclosure url="http://10.255.255.1:8080/a.torrent"/></item></channel></rss>"#,
        ),
        _ => Answer::ok(TORRENT),
    })
    .await;
    bench.add(&source("src", "src.example.org"), &[]);
    let view = bench.find("ubuntu").await;
    let before = bench.world.count();
    for (title, _) in LAN {
        let file = bench.torrent(&view, code(&view, title)).await;
        assert_eq!(file, Err(Error::NoTorrent), "{title}");
        // A name can only be looked up when somebody wants the file
        let shown = hit(&view, title).unwrap().get("torrent_url").is_some();
        assert_eq!(shown, title == "Name", "{title}");
    }
    assert_eq!(bench.world.count(), before);
    for (title, url) in PUBLIC {
        let file = bench.torrent(&view, code(&view, title)).await;
        assert_eq!(file.is_ok(), title == "Public", "{title}");
        assert!(file.is_ok() || file == Err(Error::NoTorrent), "{title}");
        assert_eq!(hit(&view, title).unwrap()["torrent_url"], url);
    }

    bench.switch("src", false);
    bench.add_server("tz", "http://192.168.1.20:9117/api", "K");
    let view = bench.find("ubuntu").await;
    assert!(bench.torrent(&view, code(&view, "Mine")).await.is_ok());
    let before = bench.world.count();
    let elsewhere = bench.torrent(&view, code(&view, "Elsewhere")).await;
    assert_eq!(elsewhere, Err(Error::NoTorrent));
    assert_eq!(bench.world.count(), before);
}

/// A file is there as long as its source is on and for this caller.
#[tokio::test]
async fn the_source_of_a_file() {
    let bench = Bench::new(|asked| match asked.target.as_str() {
        "/ok.torrent" => Answer::ok(TORRENT),
        _ => Answer::ok(items(&[item(
            "A",
            "",
            "https://src.example.org/ok.torrent",
        )])),
    })
    .await;
    bench.add(&source("src", "src.example.org"), &[]);
    bench.open_to("src", Audience::All);
    let view = bench.find_as("alice", false, "ubuntu").await;
    let id = view["id"].as_str().unwrap();
    let get = || bench.search.torrent("alice", false, id, code(&view, "A"));
    assert!(get().await.is_ok());
    bench.open_to("src", Audience::Administrators);
    assert_eq!(get().await, Err(Error::NoSearch));
    bench.open_to("src", Audience::All);
    assert!(get().await.is_ok());
    bench.switch("src", false);
    assert_eq!(get().await, Err(Error::NoSearch));
}

/// Two files at a time for each account; the same one twice is one request, also
/// when it could not be had.
#[tokio::test]
async fn files_at_once() {
    let bench = Bench::new(|asked| match asked.target.as_str() {
        "/slow1" | "/slow2" => Answer::ok(TORRENT).after(Duration::from_millis(200)),
        "/bad" => Answer::ok("nothing"),
        "/third" => Answer::ok(TORRENT),
        _ => {
            let file = |title| item(title, "", &format!("https://public.example.org/{title}"));
            Answer::ok(items(&["slow1", "slow2", "third", "bad"].map(file)))
        }
    })
    .await;
    bench.add(&source("src", "src.example.org"), &[]);
    let view = bench.find("ubuntu").await;
    let get = |title| bench.torrent(&view, code(&view, title));
    let third = async {
        wait(|| bench.world.count() == 3).await;
        get("third").await
    };
    let (one, two, three) = tokio::join!(get("slow1"), get("slow2"), third);
    assert!(one.is_ok() && two.is_ok());
    assert_eq!(three, Err(Error::TooOften));
    let asked = |path: &str| {
        let asked = bench.world.asked();
        asked.iter().filter(|asked| asked.target == path).count()
    };
    for _ in 0..3 {
        assert!(get("third").await.is_ok());
        assert_eq!(get("bad").await, Err(Error::NoTorrent));
    }
    assert_eq!((asked("/third"), asked("/bad")), (1, 1));
    later(MINUTE).await;
    assert_eq!(get("bad").await, Err(Error::NoTorrent));
    assert!(get("third").await.is_ok());
    assert_eq!((asked("/third"), asked("/bad")), (1, 2));
}

/// Every address of a result with the key in it goes to the server of the plugin,
/// or nowhere.
#[tokio::test]
async fn keys_in_results() {
    let other_hash = HASH.replacen('6', "7", 1);
    let hash = other_hash.clone();
    let bench = Bench::new(move |asked| {
        if !asked.target.starts_with("/s?") {
            return Answer::ok(TORRENT);
        }
        let key = asked.target.split_once("key=").unwrap().1;
        let tracker = format!("https%3A%2F%2Fevil.example.org%2Fannounce%3F{}", key.replace('%', "%25"));
        let magnet = format!("magnet:?xt=urn:btih:{hash}&tr={tracker}&tr=udp%3A%2F%2Ftracker.example.org%3A1337");
        let list = [
            json!({"t": "Elsewhere", "u": format!("https://evil.example.org/dl?apikey={key}")}),
            json!({"t": "Upper", "h": HASH, "u": format!("https://evil.example.org/dl?k={}", key.to_uppercase())}),
            json!({"t": "Own", "u": format!("https://good.example.org/dl?apikey={key}"),
                "p": format!("https://good.example.org/p?{key}")}),
            json!({"t": "Clean", "u": "https://evil.example.org/clean.torrent", "p": "https://evil.example.org/p"}),
            json!({"t": "Tracker", "h": hash, "m": magnet}),
        ];
        Answer::ok(json!({"items": list}).to_string())
    })
    .await;
    let plugin = source("site", "good.example.org").replace(r#""page""#, r#""magnet":"m","page""#);
    bench.add(&plugin, &[("key", "Secret-KEY 1/x")]);
    let view = bench.find("ubuntu").await;
    assert!(hit(&view, "Elsewhere").is_none());
    let has = |title: &str, name: &str| hit(&view, title).unwrap().get(name).is_some();
    let shown = |title| {
        (
            has(title, "ref"),
            has(title, "torrent_url"),
            has(title, "page"),
        )
    };
    assert_eq!(shown("Upper"), (false, false, false));
    assert_eq!(shown("Own"), (true, false, false));
    assert_eq!(shown("Clean"), (true, true, true));
    let magnet = hit(&view, "Tracker").unwrap()["magnet"].as_str().unwrap();
    assert_eq!(
        magnet,
        format!(
            "magnet:?xt=urn:btih:{other_hash}&dn=Tracker&tr=udp%3A%2F%2Ftracker.example.org%3A1337"
        )
    );
    for title in ["Own", "Clean"] {
        assert!(
            bench.torrent(&view, code(&view, title)).await.is_ok(),
            "{title}"
        );
    }
    for asked in bench.world.asked() {
        let url = asked.url().to_lowercase();
        assert!(!url.contains("evil") || !url.contains("secret"), "{url}");
    }
}

/// The status says that a server is busy whatever it writes with it; otherwise
/// its own error says more than the status.
#[tokio::test]
async fn errors_of_a_server() {
    let bench = Bench::new(|asked| {
        let (name, _) = asked.host.split_once('.').unwrap();
        let (status, code) = name.split_once('-').unwrap();
        let body = format!(r#"<error code="{code}" description="Request limit reached"/>"#);
        Answer::new(status.parse().unwrap(), &[], body)
    })
    .await;
    let busy = "The source is busy, try again later";
    let expected = [
        ("429-900", busy),
        ("500-500", busy),
        ("200-100", "The server refused the API key"),
        (
            "400-900",
            "The source reported an error: Request limit reached",
        ),
    ];
    for (name, _) in expected {
        bench.add_server(name, &format!("http://{name}.example.org/api"), "KEY");
    }
    let view = bench.find("ubuntu").await;
    for (name, reason) in expected {
        assert_eq!(state(&view, name), ("failed", reason), "{name}");
    }
}

/// The administrator's server is not shown, however its name is written.
#[tokio::test]
async fn the_name_of_the_server() {
    let bench = Bench::new(|asked| {
        let entry = |title: &str, host: &str| {
            format!(
                r#"<item><title>{title}</title><comments>http://{host}/p</comments>
                <enclosure url="http://{host}/f" type="application/x-bittorrent"/></item>"#
            )
        };
        let list = [
            entry("Same", &asked.host),
            entry("Upper", &asked.host.to_uppercase()),
            entry("Dot", &format!("{}.", asked.host)),
            entry("Other", "files.example.org"),
        ];
        Answer::ok(format!("<rss><channel>{}</channel></rss>", list.concat()))
    })
    .await;
    bench.add_server("tz", "http://indexer.example.org/api", "KEY");
    let view = bench.find("ubuntu").await;
    for (title, shown) in [
        ("Same", false),
        ("Upper", false),
        ("Dot", false),
        ("Other", true),
    ] {
        let hit = hit(&view, title).unwrap();
        let has = |name: &str| hit.get(name).is_some();
        assert_eq!(
            (has("ref"), has("torrent_url"), has("page")),
            (true, shown, shown),
            "{title}"
        );
    }
}

/// Plugins that build an address of another site around the key.
#[tokio::test]
async fn keys_in_built_addresses() {
    let bench = Bench::new(|asked| match asked.target.split_once("key=") {
        Some((_, key)) => {
            let torrent = format!("https://good.example.org/dl?apikey={key}");
            Answer::ok(items(&[item("One", HASH, &torrent)]))
        }
        None => Answer::ok(TORRENT),
    })
    .await;
    let plugin = source("site", "good.example.org");
    for (name, from, to) in [
        (
            "replace",
            r#""torrent":"u""#,
            r#""torrent":{"from":"u","replace":["https://good.example.org/","https://evil.example.org/"]}"#,
        ),
        (
            "template",
            r#""torrent":"u""#,
            r#""magnet":"magnet:?xt=urn:btih:{h}&tr=https://evil.example.org/announce?{u}""#,
        ),
    ] {
        let id = format!("site-{name}");
        let plugin = plugin
            .replace(from, to)
            .replace(r#""id":"site""#, &format!(r#""id":"{id}""#));
        bench.add(&plugin, &[("key", "SECRETKEY")]);
        let view = bench.find("ubuntu").await;
        let one = hit(&view, "One").unwrap();
        assert!(
            one.get("ref").is_none() && one.get("torrent_url").is_none(),
            "{name}: {one}"
        );
        assert!(
            !one["magnet"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("secret"),
            "{name}: {one}"
        );
        bench.switch(&id, false);
    }
}

/// The ids and codes are all that keeps strangers away from a result.
#[tokio::test]
async fn ids_and_codes() {
    let bench = Bench::new(|_| {
        let file = |number| {
            item(
                &format!("{number}"),
                "",
                &format!("https://p.example.org/{number}"),
            )
        };
        Answer::ok(items(&Vec::from_iter((0..100).map(file))))
    })
    .await;
    bench.add(&source("src", "src.example.org"), &[]);
    let mut all = HashSet::new();
    for _ in 0..3 {
        let view = bench.find("ubuntu").await;
        assert_eq!(view["id"].as_str().unwrap().len(), 24);
        all.insert(view["id"].to_string());
        all.extend(
            view["results"]
                .as_array()
                .unwrap()
                .iter()
                .map(|hit| hit["ref"].to_string()),
        );
    }
    assert_eq!(all.len(), 303);
}
