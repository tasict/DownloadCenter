//! The rules of a release compared with those of the installed versions.

#![allow(clippy::unwrap_used)]

#[path = "../../compat/tests/vectors/mod.rs"]
mod vectors;

use std::cmp::Ordering;
use std::collections::HashMap;
use std::io::{self, Read};
use std::time::Instant;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use dcd_release::*;
use ring::digest::{SHA256, digest};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use vectors::{assemble, bytes, cases, damaged, key};

fn text(value: &Value) -> String {
    String::from_utf8(bytes(value)).unwrap()
}

fn sums(value: &Value) -> Sums {
    let sums = value.as_object().into_iter().flatten();
    sums.map(|(name, hash)| (name.clone(), text(hash)))
        .collect()
}

#[test]
fn versions() {
    for case in cases("release-version") {
        let (version, expected) = (text(&case.input), case.output.unwrap());
        assert_eq!(is_version(&version), expected["valid"], "{version:?}");
        assert_eq!(
            is_prerelease(&version),
            expected["prerelease"],
            "{version:?}"
        );
        assert_eq!(package_name(&version, "x86_64"), expected["package"]);
    }
}

#[test]
fn order_of_versions() {
    for case in cases("release-compare") {
        let (a, b) = (text(&case.input[0]), text(&case.input[1]));
        let order = compare(&a, &b);
        assert_eq!(order as i64, case.output.unwrap(), "{a:?} {b:?}");
        assert_eq!(compare(&b, &a), order.reverse(), "{a:?} {b:?}");
    }
}

#[test]
fn lists() {
    for case in cases("release-sums") {
        if let Some(list) = case.input.get("format") {
            assert_eq!(format_sums(&sums(list)), case.output.unwrap());
            continue;
        }
        let list = match case.input.get("parse") {
            Some(list) => bytes(list),
            None => assemble(&case.input["parse_parts"]),
        };
        match (parse_sums(&list), case.output) {
            (Ok(found), Ok(expected)) => {
                // Names are text here, also when they are not UTF-8
                let name = |name: &str| String::from_utf8_lossy(&key(name)).into_owned();
                let expected = sums(&expected).into_iter();
                let expected = expected.map(|(file, hash)| (name(&file), hash));
                assert_eq!(found, expected.collect(), "{}", case.input);
            }
            (Err(error), Err(expected)) => assert_eq!(error.to_string(), expected),
            (found, expected) => panic!("{}: {found:?}, not {expected:?}", case.input),
        }
    }
    // A line has room for 64 KiB with its end
    let line = |length: usize| format!("{}  {}\n", "a".repeat(64), "x".repeat(length - 66));
    assert!(parse_sums(line(65_535).as_bytes()).is_ok());
    assert_eq!(parse_sums(line(65_536).as_bytes()), Err(SumsError::TooLong));
}

#[test]
fn signatures() {
    for case in cases("release-signature") {
        let input = &case.input;
        let file = |name: &str| bytes(&input[name]);
        let result = if let Some(list) = input.get("sign") {
            let key = SigningKey::parse(&file("private_key")).unwrap();
            Ok(json!(key.sign(&bytes(list))))
        } else if input.get("private_key").is_some() {
            let key = SigningKey::parse(&file("private_key"));
            key.map(|key| json!({"id": key.public().id()}))
                .map_err(|e| e.to_string())
        } else if input.get("sig").is_none() {
            let key = PublicKey::parse(&file("public_key"));
            let found = key
                .map(|key| json!({"id": key.id(), "key": BASE64_STANDARD.encode(key.as_bytes())}));
            found.map_err(|e| e.to_string())
        } else {
            let key = PublicKey::parse(&file("public_key")).unwrap();
            let (list, signature) = (file("sums"), file("sig"));
            if let Some(hashes) = input.get("hashes") {
                let version = input["version"].as_str().unwrap();
                let list = check_set(version, &key, &list, &signature, &sums(hashes));
                list.map(|list| json!(list)).map_err(|e| e.to_string())
            } else {
                let result = key.verify(&list, &signature);
                result.map(|()| json!(true)).map_err(|e| e.to_string())
            }
        };
        assert_eq!(result, case.output, "{}", case.name);
    }
}

/// A new key works in the format of the old ones, and is another one each time.
#[test]
fn new_keys() {
    let [one, other] = [(); 2].map(|()| KeyFiles::generate().unwrap());
    let key = SigningKey::parse(one.private.as_bytes()).unwrap();
    let public = PublicKey::parse(one.public.as_bytes()).unwrap();
    assert_eq!(key.public(), public);
    assert_eq!(public.verify(b"list", key.sign(b"list").as_bytes()), Ok(()));
    assert!(one.public.starts_with("dcrelease-ed25519 ") && one.public.ends_with("=\n"));
    let start = "dcrelease-ed25519-private ";
    assert!(one.private.starts_with(start) && one.private.ends_with("==\n"));
    let other = PublicKey::parse(other.public.as_bytes()).unwrap();
    let signature = key.sign(b"list");
    assert!(other.id() != public.id() && other.verify(b"list", signature.as_bytes()).is_err());
}

/// The key that the installed versions know.
#[test]
fn key_of_the_project() {
    let file = include_bytes!("../../../../tools/release-key.pub");
    assert_eq!(PublicKey::parse(file).unwrap().id(), "9f3047f204fa2542");
}

#[test]
fn notes_from_the_changelog() {
    for case in cases("release-notes") {
        let version = text(&case.input["version"]);
        let found = notes(&text(&case.input["changelog"]), &version);
        let found = found.map(Value::from).map_err(|error| error.to_string());
        assert_eq!(found, case.output, "{}", case.input);
    }
}

/// A list as the vectors have it, without an empty one.
fn list<T: serde::Serialize>(list: &[T]) -> Value {
    (!list.is_empty()).then(|| json!(list)).into()
}

/// Opens files that are only in memory.
fn open(files: &HashMap<String, Vec<u8>>) -> impl FnMut(&Asset) -> io::Result<Box<dyn Read>> {
    let files = files.clone();
    move |asset| match files.get(&asset.url) {
        Some(content) => Ok(Box::new(io::Cursor::new(content.clone()))),
        None => Err(io::Error::other(format!(
            "download {}: HTTP 404",
            asset.name
        ))),
    }
}

#[test]
fn feeds() {
    for case in cases("release-feed") {
        let input = &case.input;
        let mut expected = case.output.unwrap();
        let files = input["files"].as_object().into_iter().flatten();
        let files: HashMap<_, _> = files.map(|(k, v)| (k.clone(), bytes(v))).collect();
        let key = PublicKey::parse(&bytes(&input["public_key"])).unwrap();
        let releases: Vec<Release> = serde_json::from_value(input["releases"].clone()).unwrap();
        let repo = input["repo"].as_str().unwrap();
        let (feed, left_out) = build_feed(repo, "", &releases, &key, &mut open(&files));

        assert_eq!(
            serde_json::to_value(&feed).unwrap(),
            expected["feed"],
            "{}",
            case.name
        );
        if case.name.contains("release.json is no JSON") {
            // The text of the JSON reader is another one
            expected["skipped"] = json!(["v1.4.0: expected value at line 1 column 1"]);
        }
        assert_eq!(list(&left_out), expected["skipped"], "{}", case.name);

        let checks = expected["check_release"].as_array().into_iter().flatten();
        assert_eq!(checks.clone().count(), releases.len());
        for (release, expected) in releases.iter().zip(checks) {
            let tag = &release.tag_name;
            let version = tag.strip_prefix('v').unwrap_or(tag);
            let mut found = match check_release(release, version, &key, &mut open(&files)) {
                Ok(sums) => json!({ "sums": sums }),
                Err(error) => json!({ "error": error.to_string() }),
            };
            found["tag"] = tag.as_str().into();
            found["unexpected"] = list(&release.unexpected(version));
            assert_eq!(found, *expected, "{}", case.name);
        }

        // What the feed says is what clients read
        let read = Feed::parse(&serde_json::to_vec(&feed).unwrap()).unwrap();
        assert_eq!(read, feed);
    }
}

/// A key made for these tests only.
fn test_key() -> SigningKey {
    let seed = digest(&SHA256, b"a key for tests of releases");
    let pair = Ed25519KeyPair::from_seed_unchecked(seed.as_ref()).unwrap();
    let key = [seed.as_ref(), pair.public_key().as_ref()].concat();
    let file = format!("dcrelease-ed25519-private {}", BASE64_STANDARD.encode(key));
    SigningKey::parse(file.as_bytes()).unwrap()
}

/// A signed release with that `release.json`, or without one.
fn signed(version: &str, info: Option<&str>) -> (Release, HashMap<String, Vec<u8>>) {
    let mut files = HashMap::new();
    for architecture in ARCHITECTURES {
        let name = package_name(version, architecture);
        files.insert(name, format!("package {architecture}").into_bytes());
    }
    if let Some(info) = info {
        files.insert(INFO_NAME.to_owned(), info.into());
    }
    let hashes = files
        .iter()
        .map(|(name, content)| (name.clone(), hash(&**content).unwrap().0));
    let list = format_sums(&hashes.collect());
    files.insert(
        SIGNATURE_NAME.to_owned(),
        test_key().sign(list.as_bytes()).into(),
    );
    files.insert(SUMS_NAME.to_owned(), list.into());
    let assets = files.iter().map(|(name, content)| Asset {
        name: name.clone(),
        size: content.len() as i64,
        url: name.clone(),
        ..Asset::default()
    });
    let release = Release {
        tag_name: format!("v{version}"),
        assets: assets.collect(),
        ..Release::default()
    };
    (release, files)
}

/// Since 2.0.0 the signed `release.json` says that a release is one.
#[test]
fn channel_of_a_release() {
    let key = test_key().public();
    let info =
        |version: &str, rest: &str| format!("{{\"version\":\"{version}\",\"schema\":2{rest}}}");
    let release = ",\"channel\":\"release\"";
    let not = |version: &str| {
        Some(format!(
            "release.json does not say that {version} is a release"
        ))
    };
    for (version, text, expected) in [
        ("1.9.0", info("1.9.0", ""), None),
        ("1.9.0", info("1.9.0", ",\"channel\":\"test\""), None),
        ("2.0.0", info("2.0.0", release), None),
        ("2.0.0-dev.1", info("2.0.0-dev.1", release), None),
        ("2.0.0", info("2.0.0", ""), not("2.0.0")),
        ("2.0.0", info("2.0.0", ",\"channel\":null"), not("2.0.0")),
        (
            "2.0.0",
            info("2.0.0", ",\"channel\":\"test\""),
            not("2.0.0"),
        ),
        (
            "2.0.0",
            info("2.0.0", ",\"channel\":\"Release\""),
            not("2.0.0"),
        ),
        ("2.0.0-dev.1", info("2.0.0-dev.1", ""), not("2.0.0-dev.1")),
        ("10.0.0", info("10.0.0", ""), not("10.0.0")),
        (
            "2.0.0",
            info("2.0.1", release),
            Some("release.json is for 2.0.1".to_owned()),
        ),
        (
            "2.0.0",
            "{\"channel\":\"release\"}".to_owned(),
            Some("release.json is for ".to_owned()),
        ),
    ] {
        let (release, files) = signed(version, Some(&text));
        let found = check_release(&release, version, &key, &mut open(&files));
        assert_eq!(
            found.err().map(|error| error.to_string()),
            expected,
            "{version} {text}"
        );
        let (feed, left_out) = build_feed("o/r", "", &[release], &key, &mut open(&files));
        let expected = expected.map(|error| format!("v{version}: {error}"));
        assert_eq!(left_out, Vec::from_iter(expected), "{version} {text}");
        assert_eq!(feed.releases.len(), 1 - left_out.len());
        let info = Info::parse(text.as_bytes()).unwrap();
        assert_eq!(
            info.check(version).is_ok(),
            left_out.is_empty(),
            "{version} {text}"
        );
        let list = parse_sums(&files[SUMS_NAME]).unwrap();
        let checked = check_info(version, &list, text.as_bytes());
        assert_eq!(checked.is_ok(), left_out.is_empty(), "{version} {text}");
    }
    let info_of_2 = info("2.0.0", release);
    let checked = check_info("2.0.0", &Sums::new(), info_of_2.as_bytes());
    let error = checked.unwrap_err().to_string();
    assert_eq!(error, "release.json does not match SHA256SUMS");
    assert!(check_info("1.5.1", &Sums::new(), b"").is_ok());
    // What is not signed cannot say it
    let (mut release, mut files) = signed("2.0.0", None);
    files.insert(
        INFO_NAME.to_owned(),
        info("2.0.0", ",\"channel\":\"release\"").into(),
    );
    release.assets.push(Asset {
        name: INFO_NAME.to_owned(),
        url: INFO_NAME.to_owned(),
        ..Asset::default()
    });
    assert!(check_release(&release, "2.0.0", &key, &mut open(&files)).is_err());
    let (feed, _) = build_feed("o/r", "", &[release], &key, &mut open(&files));
    assert_eq!(feed.releases, []);
}

#[test]
fn info_file() {
    let info = |text: &str| Info::parse(text.as_bytes());
    let old = info("{\"version\":\"1.5.1\",\"schema\":2}\n").unwrap();
    assert_eq!(
        (&*old.version, old.schema(), old.channel),
        ("1.5.1", 2, None)
    );
    assert_eq!(
        serde_json::to_string(&old).unwrap(),
        "{\"version\":\"1.5.1\",\"schema\":2}"
    );
    let new = Info {
        version: "2.0.0".to_owned(),
        schema: 2,
        channel: Some(Channel::Release),
    };
    let text = "{\"version\":\"2.0.0\",\"schema\":2,\"channel\":\"release\"}";
    assert_eq!(serde_json::to_string(&new).unwrap(), text);
    assert_eq!(info(text).unwrap(), new);
    // Later versions can add members, and have others that are not known
    let later = info("{\"date\":{\"x\":[1]},\"schema\":null,\"channel\":\"beta\"}").unwrap();
    assert_eq!((later.schema(), later.channel), (1, Some(Channel::Test)));
    assert_eq!(old.check("1.5.1"), Ok(()));
    assert_eq!(
        old.check("1.5.0").unwrap_err().to_string(),
        "release.json is for 1.5.1"
    );
    assert_eq!(info("{}").unwrap().check("1.5.0"), Ok(()));
    assert!(info("[1]").is_err() && info("{\"schema\":\"2\"}").is_err());
}

#[test]
fn feed_of_a_client() {
    let feed = Feed::parse(
        br#"{"schema":1,"latest":null,"more":[{}],"releases":[
            {"version":"1.6.0-beta.1","prerelease":false,"size":1},
            {"version":"1.6.0/../x","prerelease":false},
            {"version":"","assets":null},{},
            {"version":"1.5.1","prerelease":true,"assets":{"x86_64":{"name":"n","size":5}}}]}"#,
    );
    let feed = feed.unwrap();
    let releases: Vec<_> = feed
        .releases
        .iter()
        .map(|r| (&*r.version, r.prerelease))
        .collect();
    assert_eq!(releases, [("1.6.0-beta.1", true), ("1.5.1", false)]);
    assert_eq!(feed.releases[1].assets["x86_64"].size, 5);
    let error = Feed::parse(b"{\"schema\":2,\"releases\":[]}").unwrap_err();
    assert_eq!(error.to_string(), "unknown updates.json schema 2");
    assert_eq!(Feed::parse(b"{}"), Err(FeedError::Schema(0)));
    assert_eq!(
        Feed::parse(b"{\"schema\":1,\"releases\":null}")
            .unwrap()
            .releases,
        []
    );
    let deep = "[".repeat(100_000);
    assert!(Feed::parse(format!("{{\"schema\":1,\"x\":{deep}").as_bytes()).is_err());
}

#[test]
fn damaged_input() {
    let (mut lists, mut others) = (Vec::new(), Vec::new());
    for case in cases("release-sums") {
        lists.extend(case.input.get("parse").map(bytes));
    }
    for case in cases("release-signature") {
        for name in ["public_key", "sig", "sums"] {
            others.extend(case.input.get(name).map(bytes));
        }
    }
    for case in cases("release-feed") {
        if let Ok(output) = &case.output {
            others.push(output["feed"].to_string().into_bytes());
        }
    }
    for topic in ["release-version", "release-notes"] {
        let input = cases(topic).into_iter().map(|case| case.input);
        others.extend(input.map(|i| bytes(i.get("changelog").unwrap_or(&i))));
    }
    lists.extend(others);
    let key = test_key().public();
    damaged(&lists, 60_000, |input| {
        if let Ok(list) = parse_sums(input) {
            // Of a star in front of a name one goes each time
            if !list
                .keys()
                .any(|name| name.is_empty() || name.starts_with('*'))
            {
                assert_eq!(parse_sums(format_sums(&list).as_bytes()), Ok(list));
            }
        }
        let _ = (PublicKey::parse(input), SigningKey::parse(input).is_ok());
        assert!(key.verify(b"", input).is_err());
        let _ = (Info::parse(input), Feed::parse(input));
        let input = String::from_utf8_lossy(input);
        let _ = notes(&input, "1.0.0");
        let _ = Info::default().check(&input);
        assert_eq!(compare(&input, &input), Ordering::Equal);
        let _ = compare(&input, "1.0.0-beta.1");
        assert!(!is_version(&input) || !input.contains(['/', '\n', '\'', '"', ' ']));
    });
}

#[test]
fn large_input_takes_linear_time() {
    let started = Instant::now();
    let size = (16 << 20) / if cfg!(debug_assertions) { 16 } else { 1 };
    let line = format!("{}  f\n", "a".repeat(64));
    let key = test_key().public();
    for unit in [
        "\n",
        " ",
        "a",
        "x ",
        "## 1\n",
        "## 1.0.0\n",
        "-",
        ".",
        "1.",
        "[",
        "\u{e9}",
        &line,
    ] {
        let text = unit.repeat(size / unit.len());
        let _ = parse_sums(text.as_bytes());
        let _ = parse_sums(text.replace('\n', "").as_bytes());
        let _ = (
            key.verify(b"", text.as_bytes()),
            PublicKey::parse(text.as_bytes()),
        );
        let _ = (
            notes(&text, "1.0.0"),
            is_version(&text),
            Feed::parse(text.as_bytes()),
        );
        let _ = notes(&format!("## 1.0.0\n{text}"), "1.0.0");
        assert_eq!(compare(&text, &text), Ordering::Equal);
        assert_eq!(
            compare(&format!("1.0.0-{text}"), &format!("1.0.0-{text}")),
            Ordering::Equal
        );
    }
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}
