//! What callers read: codes, sentences in every language, and the document
//! about plugin files, whose examples work as it says.

use std::collections::BTreeMap;

use dcd_i18n::{Language, translate};
use dcd_phpbox::{PackageError, Unavailable};
use serde_json::{Value, json};

use super::bench::{HASH, recorded, values};
use super::world::lonely_net;
use crate::category::Category;
use crate::error::{Error, Invalid, NotFetched};
use crate::failure::{Failure, Reason};
use crate::hit::Hit;
use crate::plugin::{Kind, Plugin};
use crate::{builtin, messages};

const UNAVAILABLE: [Unavailable; 6] = [
    Unavailable::Unchecked,
    Unavailable::PhpMissing,
    Unavailable::PhpDoesNotStart,
    Unavailable::PhpLacksCurl,
    Unavailable::NoIsolation,
    Unavailable::CheckFailed,
];

fn errors() -> Vec<(Error, u16, &'static str)> {
    vec![
        (Error::Keyword, 400, "invalid_request"),
        (Error::Category, 400, "invalid_request"),
        (Error::CheckFirst, 400, "invalid_request"),
        (Error::Audience("x1".to_owned()), 400, "invalid_request"),
        (Error::NoAccount, 400, "invalid_request"),
        (Error::NoFile, 400, "invalid_request"),
        (
            Error::Invalid(Invalid::new(messages::NO_TITLE)),
            400,
            "search_plugin_invalid",
        ),
        (
            Error::Package(PackageError::Unsafe),
            400,
            "search_plugin_invalid",
        ),
        (Error::Consent, 400, "search_consent_required"),
        (Error::NoSearch, 404, "not_found"),
        (Error::NoSource, 404, "not_found"),
        (Error::NoSources, 409, "search_no_sources"),
        (Error::Builtin, 409, "search_plugin_builtin"),
        (Error::Changed, 409, "search_plugin_changed"),
        (Error::Taken, 409, "search_plugin_exists"),
        (Error::TooMany, 409, "search_plugin_limit"),
        (
            Error::CannotRun(Unavailable::PhpMissing),
            409,
            "search_runtime_unavailable",
        ),
        (Error::TooOften, 429, "rate_limited"),
        (Error::Internal, 500, "internal"),
        (
            Error::NotFetched(NotFetched(Failure::new(Reason::TimedOut))),
            502,
            "fetch_failed",
        ),
        (Error::NoTorrent, 502, "search_torrent_failed"),
    ]
}

#[test]
fn codes() {
    for (error, status, code) in errors() {
        assert_eq!(error.code(), (status, code), "{error}");
    }
}

/// Every sentence somebody can get is one the dictionaries know.
#[test]
fn translations() {
    let mut texts: Vec<String> = errors()
        .iter()
        .map(|(error, ..)| error.to_string())
        .collect();
    // The constants of the file, so that a new one is not forgotten
    let source = include_str!("../messages.rs").lines();
    let source: String = source.filter(|line| !line.starts_with("//")).collect();
    let constants = source.split('"').skip(1).step_by(2);
    let constants: Vec<String> = constants
        .map(|text| text.replace("{0}", "x1").replace("{1}", "x2"))
        .collect();
    assert_eq!(constants.len(), source.matches("const ").count());
    texts.extend(constants);
    let mut reasons = vec![
        Reason::TimedOut,
        Reason::NotConnected,
        Reason::KeyRefused,
        Reason::Unreadable,
        Reason::NotAllowed,
        Reason::Busy,
        Reason::TooLarge,
        Reason::Status(418),
        Reason::Reported("x1".to_owned()),
        Reason::NeedsSetup,
        Reason::NoProxy,
        Reason::NotTorrent,
        Reason::PluginFailed,
        Reason::PluginTimedOut,
    ];
    reasons.extend(UNAVAILABLE.map(Reason::CannotRun));
    texts.extend(reasons.iter().map(Reason::to_string));
    texts.extend(UNAVAILABLE.map(|why| why.to_string()));
    let packages = [
        PackageError::TooLarge,
        PackageError::NotPlugin,
        PackageError::OnlySearch,
        PackageError::TooLargeUnpacked,
        PackageError::TooManyFiles,
        PackageError::Unsafe,
        PackageError::Missing("INFO".to_owned()),
        PackageError::Field("name"),
        PackageError::Damaged,
        PackageError::NoSearch,
    ];
    texts.extend(packages.iter().map(PackageError::to_string));
    for code in ["TCH", "JPN", "GER", "THA"] {
        let language = Language::from_code(code).unwrap();
        for text in &texts {
            assert_ne!(translate(language, text), *text, "{code}");
        }
    }
    // Also what stands in another sentence
    let language = Language::from_code("TCH").unwrap();
    let inner = Unavailable::NoIsolation.to_string();
    let whole = Reason::CannotRun(Unavailable::NoIsolation).to_string();
    let translated = translate(language, &whole);
    assert!(
        translated.ends_with(translate(language, &inner).as_ref()),
        "{translated}"
    );
}

fn read(plugin: &Plugin, body: &[u8], base: &str) -> Vec<Hit> {
    let net = lonely_net();
    plugin
        .read_answer(body, base, &|tracker| net.is_public_tracker(tracker))
        .unwrap()
}

#[test]
fn builtin_sources() {
    let samples = [
        ("archlinux", "Arch Linux", "arch linux"),
        ("fedora", "Fedora", "fedora"),
        ("fosstorrents", "FOSS Torrents", "ubuntu"),
        (
            "internet-archive",
            "Internet Archive",
            "night of the living dead",
        ),
        ("kiwix", "Kiwix", "wikipedia"),
    ];
    let plugins = builtin::all();
    assert!(
        plugins
            .iter()
            .map(|p| p.id())
            .eq(samples.map(|(id, ..)| id))
    );
    for (plugin, (id, answer, keyword)) in plugins.iter().zip(samples) {
        let file = plugin.file();
        assert!(
            plugin.kind() != Kind::Torznab && plugin.settings().is_empty(),
            "{id}"
        );
        assert!(
            ![&file.test_query, &file.homepage, &file.description]
                .iter()
                .any(|text| text.is_empty()),
            "{id}"
        );
        // One that has no terms of use waits until somebody switches it on
        assert_eq!(plugin.enabled_by_default(), id != "fosstorrents", "{id}");
        assert!(builtin::find(id).is_some_and(|found| found.id() == id));

        let none = values(&[]);
        for nothing in [" ", ".", " .. "] {
            assert!(plugin.is_local() || plugin.call(nothing, None, &none).unwrap().is_none());
        }
        let call = plugin.call(keyword, None, &none).unwrap().unwrap();
        assert!(
            call.url
                .starts_with(&format!("https://{}/", plugin.host(&none))),
            "{}",
            call.url
        );
        let hits = read(plugin, recorded(answer).as_bytes(), &call.url);
        let hits = plugin.select(&hits, keyword, None);
        assert!(!hits.is_empty(), "{id}");
        for hit in hits {
            assert!(hit.category.is_some() && hit.sources == [id], "{hit:?}");
        }
    }
    assert!(builtin::find("example").is_none());
}

/// Dots in the place of a part of the path would lead to another one, whoever
/// they are from.
#[test]
fn dots_lead_nowhere() {
    let plugin = json!({
        "schema": 1, "id": "folders", "name": "Folders", "version": "1.0", "type": "json",
        "settings": [{ "id": "library", "label": "Library" }],
        "categories": { "video": "..", "audio": "a..b" },
        "request": { "url": "https://example.org/{category}/{setting:library}/find?q={query}" },
        "response": { "items": "items", "fields": { "title": "t", "torrent": "u" } },
    });
    let plugin = Plugin::read(plugin.to_string().as_bytes()).unwrap();
    let url = |category, library| {
        let call = plugin.call("x", category, &values(&[("library", library)]));
        call.unwrap().map(|call| call.url)
    };
    let audio = Some(Category::Audio);
    assert_eq!(
        url(audio, "...").as_deref(),
        Some("https://example.org/a..b/.../find?q=x")
    );
    for (category, library) in [
        (audio, "."),
        (audio, ".."),
        (Some(Category::Video), "books"),
    ] {
        assert_eq!(url(category, library), None, "{category:?} {library}");
    }
}

/// The examples of the document, as JSON.
fn examples() -> Vec<String> {
    let document = include_str!("../../../../../docs/SEARCH-PLUGINS.md");
    let mut parts = document.split("```json\n").skip(1);
    let example = |part: &str| part.split_once("```").unwrap().0.to_owned();
    parts.by_ref().map(example).collect()
}

#[test]
fn documentation() {
    let mut plugins = BTreeMap::new();
    let mut answer = None;
    for example in examples() {
        let value: Value = serde_json::from_str(&example).unwrap();
        if value.get("schema").is_some() {
            let plugin = Plugin::read(example.as_bytes()).map_err(Error::from);
            let plugin = plugin.and_then(builtin::not_one).unwrap();
            plugins.insert(plugin.id().to_owned(), plugin);
        } else if value.get("data").is_some() {
            answer = Some(example);
        }
    }
    assert!(plugins.len() >= 3, "{:?}", plugins.keys());
    assert_eq!(plugins["jackett-lan"].kind(), Kind::Torznab);

    let library = &plugins["example-library"];
    let settings = values(&[("apikey", "k/y&z"), ("language", "en")]);
    library.check_values(&settings).unwrap();
    let call =
        |keyword, category, settings| library.call(keyword, category, settings).unwrap().unwrap();
    let asked = call(r#"big "buck" (bunny)"#, Some(Category::Video), &settings);
    assert_eq!(
        asked.url,
        "https://api.example.org/v2/search?q=big+buck+bunny&kind=film&rows=100&page=1&lang=en"
    );
    let header = |headers: &[(String, String)], wanted: &str| {
        let mut headers = headers.iter();
        headers
            .find(|(name, _)| name == wanted)
            .map(|(_, value)| value.clone())
    };
    assert_eq!(
        header(&asked.headers, "Authorization").unwrap(),
        "Bearer k/y&z"
    );
    assert_eq!(
        header(&asked.headers, "Accept").unwrap(),
        "application/json"
    );
    // A setting is escaped in the address and stands in a header as it is
    let asked = call(
        "x y",
        None,
        &values(&[("apikey", "a b"), ("language", "pt BR&x=1")]),
    );
    assert!(asked.url.ends_with("&lang=pt+BR%26x%3D1"), "{}", asked.url);
    assert_eq!(
        header(&asked.headers, "Authorization").unwrap(),
        "Bearer a b"
    );
    assert!(!library.asks(Some(Category::Software)) && library.asks(Some(Category::Other)));
    assert!(library.is_complete(&values(&[("apikey", "k")])) && !library.is_complete(&values(&[])));

    let hits = read(
        library,
        answer.unwrap().as_bytes(),
        "https://api.example.org/v2/search?q=big",
    );
    let hits: Vec<Value> = hits
        .iter()
        .map(|hit| {
            let mut value = serde_json::to_value(hit).unwrap();
            value["file"] = json!(hit.torrent);
            value
        })
        .collect();
    assert_eq!(
        hits,
        [
            json!({"title": "Big Buck Bunny (1080p)", "size": 276_445_467, "seeders": 31, "leechers": 2,
            "webseed": true, "date": 1_211_241_600, "category": "video", "sources": ["example-library"],
            "page": "https://www.example.org/films/big-buck-bunny-1080p",
            "infohash": "3f9a2c0b7d5e41a8b6c2e9f0d1a47b3c5e8f2a61",
            "file": "https://dl.example.org/torrents/big-buck-bunny-1080p.torrent"}),
            json!({"title": "Field Recordings, Vol. 2", "seeders": 0, "webseed": true, "date": 1_717_401_600,
            "category": "audio", "sources": ["example-library"],
            "infohash": "9b2e4d6f8a0c1e3b5d7f9a1c3e5b7d9f0a2c4e6b",
            "magnet": "magnet:?xt=urn:btih:9b2e4d6f8a0c1e3b5d7f9a1c3e5b7d9f0a2c4e6b&dn=Field+Recordings%2C+Vol.+2&tr=udp%3A%2F%2Ftracker.example.org%3A6969%2Fannounce",
            "file": ""}),
        ]
    );

    // One that has no search is asked for the same address whatever the keyword
    let releases = &plugins["example-os-releases"];
    let asked = releases
        .call("example os", None, &values(&[]))
        .unwrap()
        .unwrap();
    assert!(releases.is_local());
    assert_eq!(asked.url, "https://releases.example.net/torrents.rss");
}

/// A hash can be given in base32 too.
#[test]
fn hashes_in_base32() {
    let file = r#"{"schema":1,"id":"tz","name":"T","type":"torznab"}"#;
    let plugin = Plugin::read(file.as_bytes()).unwrap();
    let entry = |hash: &str| {
        format!(r#"<rss><item><title>a</title><attr name="infohash" value="{hash}"/></item></rss>"#)
    };
    for hash in [
        HASH,
        &HASH.to_uppercase(),
        "MFRGGZDFMZTWQ2LKNNWG23TPOBYXE43U",
    ] {
        assert_eq!(read(&plugin, entry(hash).as_bytes(), "")[0].infohash, HASH);
    }
}
