//! Files and answers nobody meant to be read: damaged ones, and ones made to
//! take long or to take up much memory.

use std::fs;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use dcd_net::Net;
use serde_json::{Value, json};

use super::bench::{Folder, HASH, source, values};
use super::vectors::{Case, bytes, cases, damaged};
use super::world::lonely_net;
use crate::answer::{AnswerError, MAX_ITEMS};
use crate::failure::Failure;
use crate::hit::{Hit, MAX_TRACKERS, has_words, merge};
use crate::plugin::Plugin;
use crate::store::Store;
use crate::value::{self, MAX_TITLE};

const TORZNAB: &str = r#"{"schema":1,"id":"tz","name":"T","type":"torznab"}"#;
/// As much as is read of an answer.
const SIZE: usize = 2 << 20;

fn plugin(text: &str) -> Plugin {
    Plugin::read(text.as_bytes()).unwrap()
}

fn read(plugin: &Plugin, body: &[u8]) -> Result<Vec<Hit>, AnswerError> {
    static NET: LazyLock<Net> = LazyLock::new(lonely_net);
    let net = &*NET;
    plugin.read_answer(body, "https://src.example.org/s", &|tracker| {
        net.is_public_tracker(tracker)
    })
}

/// What a caller can rely on, whatever a site has sent.
fn check(hit: &Hit) {
    assert!(!hit.title.is_empty() && hit.title.chars().count() <= MAX_TITLE);
    assert!(!hit.title.chars().any(char::is_control), "{:?}", hit.title);
    assert!(!hit.infohash.is_empty() || !hit.torrent.is_empty());
    for address in [&hit.page, &hit.torrent] {
        let http = address.starts_with("http://") || address.starts_with("https://");
        assert!(address.is_empty() || http, "{address}");
    }
    let start = format!("magnet:?xt=urn:btih:{}", hit.infohash);
    assert!(
        hit.magnet.is_empty() || hit.magnet.starts_with(&start),
        "{}",
        hit.magnet
    );
    assert!(hit.trackers.len() <= MAX_TRACKERS);
    assert!(hit.size.unwrap_or(1) > 0 && hit.date >= 0);
    assert!(hit.seeders.unwrap_or(0) >= 0 && hit.leechers.unwrap_or(0) >= 0);
}

#[test]
fn damaged_plugin_files() {
    let mut files = vec![source("mine", "src.example.org").into_bytes()];
    for (topic, name) in [("search-answer", "definition"), ("search-shape", "old")] {
        let texts = cases(topic)
            .into_iter()
            .map(|case| case.input[name].clone());
        files.extend(texts.filter_map(|text| Some(text.as_str()?.as_bytes().to_vec())));
    }
    let mut good = 0;
    damaged(&files, 20_000, |file| {
        let Ok(plugin) = Plugin::read(file) else {
            return;
        };
        good += 1;
        // One that is accepted can be written, read again, and used
        let written = plugin.to_file().unwrap();
        assert_eq!(Plugin::read(&written).unwrap(), plugin);
        if let Ok(Some(call)) = plugin.call("a \"b\" {c}", None, &values(&[("key", "k\"#/")])) {
            let host = plugin.host(&values(&[]));
            assert!(
                call.url.starts_with(&format!("https://{host}")),
                "{}",
                call.url
            );
        }
    });
    assert!((500..20_000).contains(&good), "{good}");
}

#[test]
fn damaged_answers() {
    let started = Instant::now();
    let answers = cases("search-answer");
    let mut good = 0;
    for kind in ["json", "rss", "torznab"] {
        let own = |case: &Case| {
            let plugin = match case.input["builtin"].as_str() {
                Some(id) => Arc::clone(crate::builtin::find(id).unwrap()),
                None => Arc::new(plugin(case.input["definition"].as_str().unwrap())),
            };
            let good = plugin.kind().name() == kind && case.input["items"].is_null();
            good.then(|| (plugin, bytes(&case.input["body"])))
        };
        let own = answers.iter().filter_map(own);
        let (plugins, bodies): (Vec<Arc<Plugin>>, Vec<Vec<u8>>) = own.unzip();
        assert!(plugins.len() > 3, "{kind}");
        let mut round = 0;
        // The helper takes the texts in turn, so the plugin is the right one
        damaged(&bodies, 3000, |body| {
            let plugin = &plugins[round % plugins.len()];
            round += 1;
            if let Ok(hits) = read(plugin, body) {
                good += usize::from(!hits.is_empty());
                hits.iter().for_each(check);
                merge([hits.as_slice(), hits.as_slice()])
                    .iter()
                    .for_each(check);
            }
        });
    }
    assert!(good > 300, "{good}");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
}

/// The state holds keys, so a damaged one must not stop anything, and must not
/// be lost either.
#[test]
fn damaged_state() {
    let folder = Folder::new();
    let store = Store::open(folder.path().to_owned()).unwrap();
    let mine = plugin(&source("mine", "src.example.org"));
    store
        .install(mine, true, false, &values(&[("key", "K")]))
        .unwrap();
    drop(store);
    let good = fs::read(folder.path().join("state.json")).unwrap();
    damaged(&[good], 400, |state| {
        fs::write(folder.path().join("state.json"), state).unwrap();
        let store = Store::open(folder.path().to_owned()).unwrap();
        let mine = store.get("mine").unwrap();
        // The key goes nowhere else, and is there or it is not
        assert!(mine.values.len() <= 1 && !mine.plugin.host(&mine.values).is_empty());
        for entry in fs::read_dir(folder.path()).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            if !matches!(name.as_str(), "state.json" | "plugins" | "code") {
                assert_eq!(fs::read(entry.path()).unwrap(), state, "{name}");
                fs::remove_file(entry.path()).unwrap();
            }
        }
    });
}

#[test]
fn damaged_values() {
    let texts: Vec<Vec<u8>> = [
        "Mon, 2 Jan 2006 15:04:05 -0700",
        "2026-11-01T10:20:30.123+08:00",
        "1_000_000.5e3",
        "-9223372036854775808",
        "Ubuntu \u{202e}26.04 \u{0}amd64",
        "https://user:pw@example.org/a?apikey=1#x secret SECRET s e c",
    ]
    .iter()
    .map(|text| text.as_bytes().to_vec())
    .collect();
    let secrets = ["secret".to_owned()];
    damaged(&texts, 60_000, |text| {
        let text = String::from_utf8_lossy(text);
        assert!(value::date(&text) >= 0);
        assert!(value::number(&text).unwrap_or(0) >= 0);
        assert_eq!(value::title(&value::title(&text)), value::title(&text));
        let said = Failure::of_torznab(900, &text, &secrets, "s e c")
            .reason
            .to_string();
        assert!(!said.to_lowercase().contains("secret"), "{said}");
    });
}

fn time<T>(what: &str, run: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let result = run();
    let took = started.elapsed();
    println!("{what}: {took:?}");
    assert!(took < Duration::from_secs(5), "{what}: {took:?}");
    result
}

#[test]
fn slow_plugin_files() {
    let good = source("mine", "src.example.org");
    let size = crate::definition::MAX_SIZE - good.len() - 40;
    let with = |member: String| good.replacen('{', &format!("{{{member}"), 1);
    let of = |text: &str| text.repeat(size / text.len());
    for (what, file) in [
        ("deep", with(format!("\"x\":{}", of("[")))),
        ("names", with(of(r#""id":"b","#))),
        (
            "headers",
            good.replace(
                r#""X-Api-Key""#,
                &format!("{}\"X-Api-Key\"", of(r#""a":"b","#)),
            ),
        ),
        (
            "braces",
            good.replace("{query}", &format!("{{query}}{}", of("{"))),
        ),
        ("variables", good.replace("{query}", &of("{query}"))),
        ("spaces", with(of(" "))),
        ("escapes", good.replace("MINE", &of(r"\u0061"))),
        (
            "dots",
            good.replace(r#""items":"items""#, &format!(r#""items":"{}""#, of("a."))),
        ),
        ("number", with(format!("\"schema\":{},", of("1")))),
    ] {
        assert!(file.len() > size, "{what}");
        let _ = time(what, || Plugin::read(file.as_bytes()));
    }
}

#[test]
fn slow_answers() {
    let of = |text: &str| text.repeat(SIZE / text.len());
    let mine = plugin(&source("mine", "src.example.org"));
    let item = format!(r#"{{"t":"a","h":"{HASH}"}},"#);
    let object = |members: &str| format!(r#"{{"items":[{{{members}"t":"a","h":"{HASH}"}}]}}"#);
    let magnet = format!("magnet:?xt=urn:btih:{HASH}{}", "&tr=udp://a:1".repeat(1200));
    for (what, body, count) in [
        ("deep", of("["), None),
        (
            "deep in an entry",
            format!(r#"{{"items":[{{"t":{}"#, of("[")),
            None,
        ),
        (
            "entries",
            format!(r#"{{"items":[{}{{}}]}}"#, of(&item)),
            Some(MAX_ITEMS),
        ),
        (
            "empty entries",
            format!(r#"{{"items":[{}{{}}]}}"#, of("{},")),
            Some(0),
        ),
        ("members", object(&of(r#""t":"b","#)), Some(1)),
        (
            "lists as values",
            object(&format!(r#""u":[{}1],"#, of("[],"))),
            Some(1),
        ),
        (
            "a long title",
            object(&format!(r#""x":"{}","#, of("a"))),
            Some(1),
        ),
        (
            "escapes",
            object(&format!(r#""u":"{}","#, of(r"\u0061"))),
            Some(1),
        ),
        ("quotes", of("\""), None),
        ("backslashes", format!("\"{}", of("\\")), None),
    ] {
        let hits = time(what, || read(&mine, body.as_bytes()));
        assert_eq!(hits.ok().map(|hits| hits.len()), count, "{what}");
    }

    let tz = plugin(TORZNAB);
    let entry = |inside: &str| format!("<rss><channel><item>{inside}</item></channel></rss>");
    let good = format!(r#"<title>a</title><attr name="infohash" value="{HASH}"/>"#);
    let many = of(&format!("<item>{good}</item>"));
    let links = format!(
        "<item><title>a</title><link>{}</link></item>",
        magnet.replace('&', "&amp;")
    );
    for (what, body, count) in [
        (
            "feed entries",
            format!("<rss><channel>{many}</channel></rss>"),
            Some(MAX_ITEMS),
        ),
        ("children", entry(&(good.clone() + &of("<a/>"))), Some(1)),
        ("depth", of("<a>"), None),
        (
            "attributes",
            entry(&format!("{good}<a {}/>", of(r#"b="c" "#))),
            Some(1),
        ),
        (
            "names",
            entry(&format!("{good}<a {}/>", numbered("x", r#"="c" "#))),
            Some(1),
        ),
        (
            "prefixes",
            entry(&format!("{good}<a {}/>", numbered("xmlns:p", r#"="u" "#))),
            Some(1),
        ),
        (
            "prefixes again",
            entry(&format!("{good}{}", of(r#"<a xmlns:p="u"/>"#))),
            Some(1),
        ),
        (
            "references",
            entry(&format!("{good}<b>{}</b>", of("&amp;"))),
            Some(1),
        ),
        (
            "ampersands",
            entry(&format!("{good}<b>{}</b>", of("&"))),
            None,
        ),
        (
            "line ends",
            entry(&format!("{good}<b>{}</b>", of("\r"))),
            Some(1),
        ),
        (
            "sections",
            entry(&format!("{good}<b>{}</b>", of("<![CDATA[x]]>"))),
            Some(1),
        ),
        (
            "open sections",
            entry(&format!("{good}{}", of("<![CDATA["))),
            None,
        ),
        (
            "comments",
            entry(&format!("{good}{}", of("<!-- -->"))),
            Some(1),
        ),
        (
            "open comments",
            entry(&format!("{good}{}", of("<!-- "))),
            None,
        ),
        ("signs", of("<"), None),
        ("closed", format!("<rss>{}", of("</rss>")), None),
        ("declarations", of("<?xml version="), None),
        (
            "a type",
            format!("<!DOCTYPE {}", of("<!ENTITY a \"b\">")),
            None,
        ),
        (
            "magnets",
            format!("<rss><channel>{}</channel></rss>", of(&links)),
            Some(SIZE / links.len()),
        ),
        (
            "a report",
            format!(r#"<error code="900" description="{}"/>"#, of("a?b://c ")),
            None,
        ),
    ] {
        let hits = time(what, || read(&tz, body.as_bytes()));
        assert_eq!(hits.ok().map(|hits| hits.len()), count, "{what}");
    }
}

/// As many different ones as fit.
fn numbered(before: &str, after: &str) -> String {
    let one = |n| format!("{before}{n}{after}");
    let count = SIZE / (before.len() + after.len() + 7);
    (0..count).map(one).collect()
}

#[test]
fn slow_values() {
    let of = |text: &str| text.repeat(SIZE / text.len());
    let almost = format!("{}b", "a".repeat(199));
    let key = format!("{}b", "a".repeat(1000));
    for text in [
        of("a"),
        of("a "),
        of("://a"),
        of("a?"),
        of("A\u{202e}"),
        of("1_"),
        of("0"),
    ] {
        time("a title", || value::title(&text));
        time("a number", || value::number(&text));
        time("a date", || value::date(&text));
        time("words", || {
            has_words(&value::title(&text), std::slice::from_ref(&almost))
        });
        time("a report", || {
            Failure::of_torznab(900, &text, std::slice::from_ref(&key), &almost)
        });
    }
}

/// Many results for the same torrent, and many for different ones.
#[test]
fn slow_merges() {
    let trackers =
        |n: usize| (0..MAX_TRACKERS).map(move |i| format!("udp://t{}.example.org:1", n * i));
    let hit = |n: usize, hash: usize| Hit {
        title: "a".repeat(MAX_TITLE),
        infohash: format!("{hash:040x}"),
        magnet: "magnet:?xt=urn:btih:".to_owned(),
        trackers: trackers(n).collect(),
        sources: vec![format!("source{}", n % 50)],
        ..Hit::default()
    };
    let lists: Vec<Vec<Hit>> = (0..50)
        .map(|list| (0..100).map(|n| hit(list * 100 + n, 1)).collect())
        .collect();
    let merged = time("the same", || merge(lists.iter().map(Vec::as_slice)));
    assert_eq!((merged.len(), merged[0].sources.len()), (1, 50));
    let lists: Vec<Vec<Hit>> = (0..50)
        .map(|list| (0..100).map(|n| hit(n, list * 100 + n)).collect())
        .collect();
    let merged = time("different ones", || merge(lists.iter().map(Vec::as_slice)));
    assert_eq!(merged.len(), 5000);
}

/// A plugin file can name the same long value many times over.
#[test]
fn long_values() {
    let again = "{t}".repeat(10);
    let fields = [
        "title", "infohash", "size", "date", "seeders", "leechers", "category", "page", "torrent",
        "magnet",
    ];
    let fields = fields.map(|name| (name.to_owned(), Value::from(again.clone())));
    let file = json!({
        "schema": 1, "id": "again", "name": "A", "type": "json",
        "request": {"url": "https://src.example.org/s?q={query}"},
        "response": {"items": "items", "fields": serde_json::Map::from_iter(fields)},
    });
    let again = plugin(&file.to_string());
    let raw = again
        .mapping()
        .unwrap()
        .read(&|_| "é".repeat(1 << 20), again.categories());
    let raw = raw.unwrap();
    let texts = [
        &raw.title,
        &raw.size,
        &raw.date,
        &raw.page,
        &raw.torrent,
        &raw.magnet,
    ];
    for text in texts {
        assert!(
            !text.is_empty() && text.len() <= 10 * 3 * (64 << 10),
            "{}",
            text.len()
        );
    }
    // More than that is of no use to a result either
    let body = json!({"items": [{"t": "a".repeat(SIZE)}]}).to_string();
    assert_eq!(read(&again, body.as_bytes()).unwrap(), []);
    let mine = plugin(&source("mine", "src.example.org"));
    let body = json!({"items": [{"t": "a".repeat(SIZE), "h": HASH}]}).to_string();
    let hits = read(&mine, body.as_bytes()).unwrap();
    assert_eq!(hits[0].title, "a".repeat(MAX_TITLE));
}
