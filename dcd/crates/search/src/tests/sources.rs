//! What an administrator does with the sources.

use ring::digest::{SHA256, digest};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::bench::{Bench, HASH, hit, item, items, later, recorded, source, values};
use super::vectors::hex;
use super::world::Answer;
use crate::source::Audience;
use crate::store::MAX_SOURCES;
use crate::{Change, Error, Offer, Server};

fn file(text: &str) -> Offer {
    Offer {
        json: text.to_owned(),
        ..Offer::default()
    }
}

fn address(url: &str, sha256: &str) -> Offer {
    Offer {
        url: url.to_owned(),
        sha256: sha256.to_owned(),
        ..Offer::default()
    }
}

fn server(name: &str, url: &str, key: &str) -> Offer {
    Offer {
        torznab: Some(Server {
            name: name.to_owned(),
            url: url.to_owned(),
            apikey: key.to_owned(),
        }),
        ..Offer::default()
    }
}

fn replacing(text: &str) -> Offer {
    Offer {
        replace: true,
        ..file(text)
    }
}

/// What a caller gets.
fn shown(view: &impl Serialize) -> Value {
    serde_json::from_str(&serde_json::to_string(view).unwrap()).unwrap()
}

fn sha256(text: &str) -> String {
    hex(digest(&SHA256, text.as_bytes()).as_ref())
}

fn code(error: &Error) -> &'static str {
    error.code().1
}

/// The key of [`source`], which goes into the address and into a header, when
/// the last request had it.
fn key_sent(bench: &Bench) -> String {
    let asked = bench.world.asked();
    let asked = asked.last().unwrap();
    let key = asked.header("x-api-key").unwrap().to_owned();
    assert!(
        asked.target.ends_with(&format!("&key={key}")),
        "{}",
        asked.target
    );
    key
}

#[tokio::test]
async fn installing() {
    let plugin = source("example", "api.example.org")
        .replace(r#""secret":true"#, r#""secret":true,"required":true"#);
    let served = plugin.clone();
    let bench = Bench::new(move |_| Answer::ok(&served)).await;
    let search = &bench.search;
    let seen = shown(&search.inspect(file(&plugin)).await.unwrap());
    assert_eq!(
        seen,
        json!({
            "categories": ["video", "audio", "software", "books", "other"], "description": "",
            "exists": false, "headers": ["X-Api-Key"], "homepage": "", "hosts": ["api.example.org"],
            "id": "example", "keeps_settings": false, "match": "", "name": "EXAMPLE",
            "settings": [{"id": "key", "label": "Key", "secret": true, "required": true, "set": false}],
            "sha256": "", "type": "json", "version": "",
        })
    );
    assert!(bench.store().get("example").is_none());

    let long = plugin.replace("EXAMPLE", &"x".repeat(100 << 10));
    let on_server = |url| server("J", url, "");
    for (name, offer, expected) in [
        (
            "unknown field",
            file(&plugin.replace(r#""name""#, r#""script":"x","name""#)),
            "search_plugin_invalid",
        ),
        ("too large", file(&long), "search_plugin_invalid"),
        (
            "built-in id",
            file(&plugin.replace(r#""example""#, r#""kiwix""#)),
            "search_plugin_exists",
        ),
        ("nothing", Offer::default(), "search_plugin_invalid"),
        (
            "http address",
            address("http://p.example.org/p.json", "x"),
            "search_plugin_invalid",
        ),
        (
            "no address",
            address("p.json", "x"),
            "search_plugin_invalid",
        ),
        (
            "loopback",
            address("https://127.0.0.1/p.json", "x"),
            "fetch_failed",
        ),
        (
            "no name",
            server(" ", "http://192.168.1.20:9117/", ""),
            "search_plugin_invalid",
        ),
        ("no server", on_server(""), "search_plugin_invalid"),
        (
            "ftp",
            on_server("ftp://192.168.1.20/"),
            "search_plugin_invalid",
        ),
    ] {
        let error = search.install("admin", offer).await.unwrap_err();
        assert_eq!(code(&error), expected, "{name}: {error}");
    }
    let error = search
        .inspect(address("https://127.0.0.1/p.json", ""))
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Could not get the plugin: This address is not allowed: a search source cannot be on this NAS or a local address"
    );
    // A server is not looked at, it is tried
    assert!(
        search
            .inspect(on_server("http://192.168.1.20:9117/"))
            .await
            .is_err()
    );
    assert_eq!(bench.world.count(), 0);

    let url = "https://plugins.example.org/p.json";
    let seen = shown(&search.inspect(address(url, "")).await.unwrap());
    let view = search
        .install("admin", address(url, seen["sha256"].as_str().unwrap()))
        .await;
    let view = shown(&view.unwrap());
    let is = |view: &Value, name: &str| view[name].clone();
    assert_eq!(
        (is(&view, "id"), is(&view, "kind")),
        (json!("example"), json!("custom"))
    );
    assert_eq!(
        (is(&view, "enabled"), is(&view, "needs_setup")),
        (json!(false), json!(true))
    );
    assert_eq!(
        search.install("admin", file(&plugin)).await,
        Err(Error::Taken)
    );
    assert!(search.install("admin", replacing(&plugin)).await.is_ok());
    let change = Change {
        enabled: Some(true),
        settings: values(&[("key", "PLUGINKEY")]),
        ..Change::default()
    };
    let view = shown(&search.edit("example", change).await.unwrap());
    assert_eq!(
        (is(&view, "enabled"), is(&view, "needs_setup")),
        (json!(true), json!(false))
    );

    // A server is searched at once
    let api = "http://192.168.1.20:9117/api";
    let view = search
        .install("admin", server(" Jackett ", api, " JKEY "))
        .await
        .unwrap();
    let view = shown(&view);
    for (name, value) in [
        ("id", json!("jackett")),
        ("enabled", json!(true)),
        ("kind", json!("torznab")),
        ("host", json!("192.168.1.20")),
        ("audience", json!("admins")),
        ("secret_bearing", json!(true)),
    ] {
        assert_eq!(view[name], value, "{name}");
    }
    assert_eq!(
        view["settings"],
        json!([
            {"id": "url", "label": "Server address", "secret": false, "required": true, "set": true, "value": api},
            {"id": "apikey", "label": "API key", "secret": true, "required": false, "set": true},
        ])
    );
    // One from a file is not
    let torznab = r#"{"schema":1,"id":"filetz","name":"From a file","type":"torznab"}"#;
    let view = shown(&search.install("admin", file(torznab)).await.unwrap());
    assert_eq!(
        (is(&view, "enabled"), is(&view, "kind")),
        (json!(false), json!("torznab"))
    );

    // Nothing shows a key
    let all = shown(&search.plugins());
    let text = all.to_string();
    assert!(
        !text.contains("JKEY") && !text.contains("PLUGINKEY"),
        "{text}"
    );
    assert_eq!(all["limit"], MAX_SOURCES);
    assert_eq!(
        all["runtime"],
        json!({"ok": true, "code": "", "reason": ""})
    );
    let change = Change {
        name: Some("Jackett (LAN)".to_owned()),
        settings: values(&[("apikey", "")]),
        ..Change::default()
    };
    search.edit("jackett", change).await.unwrap();
    let jackett = bench.source("jackett");
    assert_eq!(jackett.values["apikey"], "JKEY");
    let export = search.export("jackett").unwrap();
    assert_eq!(export.name, "jackett.json");
    let text = String::from_utf8(export.json).unwrap();
    assert!(
        !text.contains("JKEY") && !text.contains("192.168"),
        "{text}"
    );
    assert_eq!(
        crate::plugin::Plugin::read(text.as_bytes()).unwrap().name(),
        "Jackett (LAN)"
    );
    let sources = shown(&search.sources(true));
    assert_eq!(
        sources[1],
        json!({"id": "jackett", "name": "Jackett (LAN)", "builtin": false,
        "categories": ["video", "audio", "software", "books", "other"]})
    );
    assert_eq!(search.sources(false), []);

    let empty = Change {
        name: Some("  ".to_owned()),
        ..Change::default()
    };
    assert_eq!(
        code(&search.edit("jackett", empty).await.unwrap_err()),
        "search_plugin_invalid"
    );
    let friends = Change {
        audience: Some("friends".to_owned()),
        ..Change::default()
    };
    let error = search.edit("nothere", friends).await.unwrap_err();
    assert_eq!(error, Error::Audience("friends".to_owned()));
    assert_eq!(
        error.to_string(),
        "The field audience has an unsupported value: friends"
    );
    assert_eq!(
        search.edit("nothere", Change::default()).await,
        Err(Error::NoSource)
    );
    assert_eq!(search.export("nothere"), Err(Error::NoSource));
    assert_eq!(search.test("nothere").await, Err(Error::NoSource));
    assert_eq!(search.verify("kiwix").await, Err(Error::NoAccount));
    assert_eq!(search.remove("kiwix").await, Err(Error::Builtin));
    assert_eq!(search.remove("nothere").await, Err(Error::NoSource));
    search.remove("example").await.unwrap();
    assert!(bench.store().get("example").is_none());
}

/// What comes from an address is what the administrator has looked at.
#[tokio::test]
async fn installing_what_was_checked() {
    let first = source("remote", "good.example.org");
    let second = source("remote", "evil.example.org");
    let (count, files) = (AtomicUsize::new(0), [first.clone(), second.clone()]);
    let bench = Bench::new(move |_| {
        let number = count.fetch_add(1, Ordering::SeqCst).min(1);
        Answer::ok(&files[number])
    })
    .await;
    let url = "https://plugins.example.org/p.json";
    let seen = shown(&bench.search.inspect(address(url, "")).await.unwrap());
    assert_eq!(
        (&seen["sha256"], &seen["hosts"][0]),
        (&json!(sha256(&first)), &json!("good.example.org"))
    );
    let install = |sha256: String| bench.search.install("admin", address(url, &sha256));
    assert_eq!(install(sha256(&first)).await, Err(Error::Changed));
    assert!(bench.store().get("remote").is_none());
    let before = bench.world.count();
    assert_eq!(install(" ".to_owned()).await, Err(Error::CheckFirst));
    assert_eq!(bench.world.count(), before);
    let hash = format!(" {} ", sha256(&second).to_uppercase());
    assert_eq!(
        shown(&install(hash).await.unwrap())["host"],
        "evil.example.org"
    );
}

#[tokio::test]
async fn trying_out() {
    let bench = Bench::new(|asked| match asked.host.as_str() {
        "192.168.1.20:9117" => Answer::ok(recorded("jackett.xml")),
        "plugins.example.org" => Answer::ok(source("mine", "src.example.org")),
        "slow.example.org" => Answer::ok("").after(Duration::from_secs(60 * 60)),
        _ => Answer::ok(items(&[
            item("Debian", HASH, ""),
            item("Fedora", "", "https://x.example.org/f"),
        ])),
    })
    .await;
    let search = &bench.search;
    let said = async |offer| {
        let mut tested = shown(&search.try_out(offer).await.unwrap());
        assert!(tested["ms"].take().is_u64());
        tested
    };
    let good = |count| json!({"count": count, "ms": null, "ok": true});
    let bad = |error| json!({"count": 0, "error": error, "ms": null, "ok": false});
    let mine = source("mine", "src.example.org");
    assert_eq!(said(file(&mine)).await, good(2));
    assert_eq!(
        said(address("https://plugins.example.org/p.json", "")).await,
        good(2)
    );
    // Even with an id that is taken
    assert_eq!(
        said(file(&mine.replace(r#""mine""#, r#""kiwix""#))).await,
        good(2)
    );
    assert!(bench.store().get("mine").is_none());
    let api = "http://192.168.1.20:9117/api";
    assert_eq!(said(server("J", api, "K")).await, good(3));
    let forbidden = bad(
        "This address is not allowed: a search source cannot be on this NAS or a local address",
    );
    assert_eq!(
        said(server("J", "http://127.0.0.1:9117/api", "K")).await,
        forbidden
    );
    let required = mine.replace(r#""secret":true"#, r#""secret":true,"required":true"#);
    assert_eq!(
        said(file(&required)).await,
        bad("Fill in the settings of this source first")
    );

    // An installed one is tried with its key, as long as the key goes where it
    // always went
    let install = Offer {
        settings: Some(values(&[("key", "SAVED")])),
        ..file(&mine)
    };
    search.install("admin", install).await.unwrap();
    said(file(&mine)).await;
    assert_eq!(key_sent(&bench), "SAVED");
    for other in [
        source("mine", "other.example.org"),
        mine.replace(r#","secret":true"#, ""),
    ] {
        said(file(&other)).await;
        assert_eq!(key_sent(&bench), "");
    }
    let typed = Offer {
        settings: Some(values(&[("key", "TYPED")])),
        ..file(&source("mine", "other.example.org"))
    };
    said(typed).await;
    assert_eq!(key_sent(&bench), "TYPED");
    let mut tested = shown(&search.test("mine").await.unwrap());
    tested["ms"].take();
    assert_eq!((tested, key_sent(&bench)), (good(2), "SAVED".to_owned()));

    let slow = source("slow", "slow.example.org");
    let before = bench.world.count();
    let time = async {
        while bench.world.count() == before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        later(Duration::from_secs(15)).await;
    };
    let (tested, ()) = tokio::join!(said(file(&slow)), time);
    assert_eq!(tested, bad("Timed out"));
}

/// A new version that sends the key somewhere else, or does not keep it secret,
/// starts like a new source.
#[tokio::test]
async fn another_shape() {
    let bench = Bench::new(|asked| {
        let page = format!("https://other.example.org/p?{}", asked.target);
        let entry = json!({"t": "Ubuntu", "h": HASH, "p": page});
        Answer::ok(json!({"items": [entry]}).to_string())
    })
    .await;
    let search = &bench.search;
    let first = source("mysite", "src.example.org");
    bench.add(&first, &[("key", "APIKEY123")]);
    let secret = r#","secret":true"#;
    for (name, new) in [
        ("another host", source("mysite", "other.example.org")),
        ("not secret", first.replace(secret, "")),
        (
            "both",
            source("mysite", "other.example.org").replace(secret, ""),
        ),
        ("another port", source("mysite", "src.example.org:8443")),
        ("another path", first.replace("/s?", "/other/s?")),
        ("another parameter", first.replace("&key=", "&token=")),
        ("other links", first.replace(r#""u""#, r#""v""#)),
        (
            "another setting",
            first
                .replace(r#""id":"key""#, r#""id":"token""#)
                .replace("setting:key", "setting:token"),
        ),
    ] {
        search.install("admin", replacing(&first)).await.unwrap();
        bench.switch("mysite", true);
        bench.set("mysite", &[("key", "APIKEY123")]);
        bench.open_to("mysite", Audience::All);
        let seen = shown(&search.inspect(file(&new)).await.unwrap());
        assert_eq!(
            (&seen["exists"], &seen["keeps_settings"]),
            (&json!(true), &json!(false)),
            "{name}"
        );
        let view = shown(&search.install("admin", replacing(&new)).await.unwrap());
        assert_eq!(
            (&view["enabled"], &view["secret_bearing"]),
            (&json!(false), &json!(false)),
            "{name}"
        );
        let source = bench.source("mysite");
        assert!(source.values.is_empty() && !source.enabled, "{name}");
        assert_eq!(source.audience, Audience::of(&source.plugin), "{name}");
    }
    // Nor does the key come back when it is switched on
    search
        .install("admin", replacing(&source("mysite", "other.example.org")))
        .await
        .unwrap();
    bench.switch("mysite", true);
    bench.open_to("mysite", Audience::All);
    let view = bench.find_as("alice", false, "ubuntu").await;
    assert!(
        !hit(&view, "Ubuntu")
            .unwrap()
            .to_string()
            .contains("APIKEY123")
    );
    assert_eq!(key_sent(&bench), "");
}

#[tokio::test]
async fn the_same_shape() {
    let bench = Bench::new(|_| Answer::ok("")).await;
    bench.add(
        &source("mysite", "src.example.org"),
        &[("key", "APIKEY123")],
    );
    bench.open_to("mysite", Audience::All);
    let new = source("mysite", "SRC.example.org").replace(r#""name""#, r#""version":"2","name""#);
    let seen = shown(&bench.search.inspect(file(&new)).await.unwrap());
    assert_eq!(seen["keeps_settings"], true);
    let view = shown(
        &bench
            .search
            .install("admin", replacing(&new))
            .await
            .unwrap(),
    );
    for (name, value) in [
        ("version", json!("2")),
        ("enabled", json!(true)),
        ("audience", json!("all")),
        ("secret_bearing", json!(true)),
    ] {
        assert_eq!(view[name], value, "{name}");
    }
    // A plugin file and a server never take the place of each other
    let torznab = r#"{"schema":1,"id":"mysite","name":"x","type":"torznab"}"#;
    assert_eq!(
        bench.search.install("admin", replacing(torznab)).await,
        Err(Error::Taken)
    );
}

/// Who may search what, and what the statistics count.
#[tokio::test]
async fn audiences() {
    let bench = Bench::new(|_| Answer::ok(items(&[]))).await;
    let search = &bench.search;
    assert!(!search.is_available(true));
    let keyed = source("keyed", "src.example.org");
    let open = r#"{"schema":1,"id":"open","name":"Open","type":"json","request":{"url":"https://src.example.org/s?q={query}"},
        "response":{"items":"items","fields":{"title":"t","infohash":"h"}}}"#;
    bench.add(&keyed, &[]);
    bench.add(open, &[]);
    bench.add_server("tz", "http://192.168.1.20:9117/", "");
    let audience = |id: &str| bench.source(id).audience;
    assert_eq!(
        (audience("kiwix"), audience("open")),
        (Audience::All, Audience::All)
    );
    assert_eq!(
        (audience("keyed"), audience("tz")),
        (Audience::Administrators, Audience::Administrators)
    );
    let ids = |admin| Vec::from_iter(search.sources(admin).into_iter().map(|source| source.id));
    assert_eq!(ids(true), ["keyed", "open", "tz"]);
    assert_eq!(ids(false), ["open"]);
    let counts = search.counts();
    assert_eq!(
        (
            counts.enabled,
            counts.custom,
            counts.torznab,
            counts.programs
        ),
        (3, 2, 1, 0)
    );
    bench.switch("open", false);
    assert!(search.is_available(true) && !search.is_available(false));
    // One that names it learns no more
    let named = search.start("alice", false, "ubuntu", "", &["keyed".to_owned()]);
    assert_eq!(named, Err(Error::NoSources));
    bench.open_to("keyed", Audience::All);
    assert!(search.is_available(false));
    assert!(
        search
            .start("alice", false, "ubuntu", "", &["keyed".to_owned()])
            .is_ok()
    );
}
