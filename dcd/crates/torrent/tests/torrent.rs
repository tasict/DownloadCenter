//! Torrents, names and magnet links compared with the 1.x daemon, and what
//! hostile ones can do.

#![allow(clippy::unwrap_used)]

#[path = "../../compat/tests/vectors/mod.rs"]
mod vectors;

use std::time::Instant;

use dcd_compat::text::lossy;
use dcd_torrent::{MAX_SIZE, Magnet, MagnetError, Torrent, is_hash, magnet_uri, safe_name};
use ring::digest::{self, digest};
use serde_json::{Map, Value, json};
use vectors::{assemble, bytes, cases, damaged, hex};

fn sha256(data: &[u8]) -> String {
    hex(digest(&digest::SHA256, data).as_ref())
}

/// The text of a string in a vector as the crate gives it.
fn text(value: &Value) -> String {
    lossy(&bytes(value)).into_owned()
}

fn list<'a>(list: impl Iterator<Item = std::borrow::Cow<'a, str>>) -> Value {
    let list: Vec<_> = list.map(String::from).collect();
    if list.is_empty() {
        Value::Null
    } else {
        list.into()
    }
}

fn files(torrent: &Torrent) -> Vec<Value> {
    let files = torrent.files().map(|file| {
        let mut out = json!({
            "index": file.index,
            "path": file.path(),
            "size": file.size,
            "Root": file.pieces_root().unwrap_or_default(),
        });
        if file.is_padding {
            out["pad"] = true.into();
        }
        out
    });
    files.collect()
}

#[test]
fn parse() {
    let mut alone = 0;
    for case in cases("torrent-parse") {
        let data = match case.input.get("torrent") {
            Some(torrent) => bytes(torrent),
            None => {
                let data = assemble(&case.input["parts"]);
                assert_eq!(data.len(), case.input["bytes"].as_u64().unwrap() as usize);
                assert_eq!(sha256(&data), case.input["sha256"], "{}", case.name);
                data
            }
        };
        let (torrent, expected) = match (Torrent::parse(data), case.output) {
            (Ok(torrent), Ok(expected)) => (torrent, expected),
            (Err(error), Err(expected)) => {
                assert_eq!(error.to_string(), expected, "{}", case.name);
                continue;
            }
            (result, expected) => panic!("{}: {result:?}, not {expected:?}", case.name),
        };
        assert_eq!(torrent.info_hash(), expected["infohash"], "{}", case.name);
        assert_eq!(torrent.name(), text(&expected["name"]), "{}", case.name);
        assert_eq!(torrent.size(), expected["size"], "{}", case.name);
        let files = files(&torrent);
        // One file of version 2 that is in no folder, and has another name than
        // the torrent: the 1.x daemon took the torrent's name for that of a
        // folder. Its engine did not, and so the data never was in one
        if let [file] = &*files
            && torrent.info_hash_v2().is_some()
            && let Some(("", name)) = expected["files"][0]["path"]
                .as_str()
                .and_then(|path| path.strip_prefix(torrent.name()))
                .and_then(|path| path.split_once('/'))
            && !name.contains('/')
        {
            assert_eq!(file["path"], name, "{}", case.name);
            assert!(!torrent.is_folder());
            alone += 1;
            continue;
        }
        assert_eq!(torrent.is_folder(), expected["is_folder"], "{}", case.name);
        if let Some(sum) = expected.get("files_sha256") {
            assert_eq!(files.len(), expected["files"]);
            assert_eq!(files.first().unwrap(), &expected["first"], "{}", case.name);
            assert_eq!(files.last().unwrap(), &expected["last"], "{}", case.name);
            let mut all = String::new();
            for file in torrent.files() {
                all += &format!("{} {} {}\n", file.index, file.size, file.path());
            }
            assert_eq!(sha256(all.as_bytes()), *sum, "{}", case.name);
            continue;
        }
        let mut version2 = expected.get("infohash_v2");
        version2 = version2.filter(|hash| *hash != "");
        assert_eq!(
            torrent.info_hash_v2(),
            version2.map(|v| v.as_str().unwrap())
        );
        assert_eq!(
            torrent.comment(),
            text(&expected["comment"]),
            "{}",
            case.name
        );
        assert_eq!(
            torrent.piece_length(),
            expected["piece_length"],
            "{}",
            case.name
        );
        assert_eq!(torrent.is_private(), expected["private"], "{}", case.name);
        assert_eq!(
            list(torrent.trackers()),
            expected["trackers"],
            "{}",
            case.name
        );
        let seeds = expected.get("web_seeds").cloned().unwrap_or_default();
        assert_eq!(list(torrent.web_seeds()), seeds, "{}", case.name);
        assert_eq!(Value::from(files), expected["files"], "{}", case.name);
    }
    assert_eq!(alone, 4);
}

/// What the engine makes of these, and the 1.x daemon did not know.
#[test]
fn files_without_contents_of_their_own() {
    let list = |name: &str, more: &str| {
        let files = "d4:attr1:l6:lengthi5e4:pathl4:linkeed6:lengthi7e4:pathl1:aee\
            d6:lengthi9e4:pathl21:_____padding_file_0_xeed6:lengthi3e4:pathl1:bee";
        let data = format!(
            "d4:infod5:filesl{files}e{more}4:name{}:{name}ee",
            name.len()
        );
        let torrent = Torrent::parse(data.into_bytes()).unwrap();
        let files = torrent.files();
        let files: Vec<_> = files.map(|file| (file.size, file.is_padding)).collect();
        (torrent.size(), files)
    };
    // A link has no size, whatever it says; padding may be told by its name only
    let expected = vec![(0, false), (7, false), (9, true), (3, false)];
    assert_eq!(list("n", ""), (10, expected));
    let all = vec![(0, true), (7, true), (9, true), (3, true)];
    assert_eq!(list("_____padding_file_", ""), (0, all));

    let tree = "9:file treed4:linkd0:d4:attr1:l6:lengthi5eee1:ad0:d6:lengthi7eeee\
        12:meta versioni2e4:name1:n";
    let torrent = Torrent::parse(format!("d4:infod{tree}ee").into_bytes()).unwrap();
    assert_eq!(torrent.size(), 7);
}

#[test]
fn names() {
    for case in cases("safe-name") {
        let name = safe_name(bytes(&case.input));
        assert_eq!(name, case.output.unwrap(), "{}", case.name);
        assert_eq!(safe_name(&name), name, "{}", case.name);
    }
}

#[test]
fn magnet_links() {
    for case in cases("magnet-parse") {
        let link = bytes(&case.input);
        let (magnet, expected) = match (Magnet::parse(&link), case.output) {
            (Ok(magnet), Ok(expected)) => (magnet, expected),
            (Err(error), Err(expected)) => {
                assert_eq!(error.to_string(), expected, "{}", case.name);
                continue;
            }
            (result, expected) => panic!("{}: {result:?}, not {expected:?}", case.name),
        };
        let found = json!({
            "infohash": magnet.info_hash(),
            "v1": magnet.v1().unwrap_or_default(),
            "v2": magnet.v2().unwrap_or_default(),
            "name": magnet.name(),
            "trackers": list(magnet.trackers()),
            "web_seeds": list(magnet.web_seeds()),
            "peers": list(magnet.peers()),
            "only": magnet.only(),
            "link": magnet.link(),
        });
        assert_eq!(found, expected, "{}", case.name);
    }
}

#[test]
fn magnet_links_for_a_hash() {
    for case in cases("magnet-uri") {
        let trackers = case.input["trackers"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let trackers = trackers.iter().map(bytes);
        let hash = case.input["hash"].as_str().unwrap();
        let link = magnet_uri(hash, bytes(&case.input["name"]), trackers);
        assert_eq!(link, case.output.unwrap(), "{}", case.name);
    }
}

/// The cases of the 1.x tests that are not in the vectors.
#[test]
fn magnet_hash_is_hexadecimal() {
    let (a, zero) = ("a".repeat(40), "0".repeat(24));
    let up = "../../elsewhere";
    let up = up.to_owned() + &"/".repeat(40 - up.len());
    for link in [
        format!("magnet:?xt=urn:btmh:1220{up}{zero}"),
        format!("magnet:?x%74=urn:btmh:1220{up}{zero}&xt.1=urn:btih:{a}"),
        format!("magnet:?xt=urn:btmh:1220{}", "g".repeat(64)),
        format!("magnet:?xt=urn:btmh:1220{}%00", "a".repeat(63)),
        format!("magnet:?xt=urn:btih:{}", "g".repeat(40)),
        format!("magnet:?xt=urn:btih:{}", ".".repeat(40)),
        format!("magnet:?xt=urn:btih:{}", "%2F".repeat(40)),
        "magnet:?dn=x".to_owned(),
    ] {
        assert_eq!(Magnet::parse(&link), Err(MagnetError::InfoHash), "{link}");
    }
}

#[test]
fn link_says_what_was_read() {
    let (v1, v2) = ("ab".repeat(20), "cd".repeat(32));
    let magnet = Magnet::parse(format!(
        "magnet:?x%74=urn:btih:{}&xt=urn:btmh:1220{v2}&xt.1=urn:btih:{}&XT=urn:btih:{}\
         &dn=A%20%26%20B&tr=udp%3A%2F%2Fa%3A1&tr.10=udp%3A%2F%2Fc%3A1&tr.2=udp%3A%2F%2Fb%3A1\
         &ws=http%3A%2F%2Fw%2Ff&x.pe=192.0.2.1%3A6000&so=0,2-4",
        v1.to_uppercase(),
        "e".repeat(40),
        "f".repeat(40),
    ))
    .unwrap();
    let link = magnet.link();
    assert!(!link.contains("eeee") && !link.contains("ffff"), "{link}");
    let again = Magnet::parse(&link).unwrap();
    assert_eq!(again, magnet);
    assert_eq!((again.info_hash(), again.v2()), (&*v1, Some(&*v2)));
    assert_eq!((again.name(), &*again.only()), ("A & B", "0,2-4"));
    let trackers: Vec<_> = again.trackers().collect();
    assert_eq!(trackers, ["udp://a:1", "udp://b:1", "udp://c:1"]);

    let magnet = Magnet::parse(format!("magnet:?xt=urn:btmh:1220{v2}")).unwrap();
    assert_eq!(magnet.info_hash(), &v2[..40]);
    assert_eq!(magnet.link(), format!("magnet:?xt=urn:btmh:1220{v2}"));
}

/// A `.torrent` file with that text in front of the info dictionary.
fn with_info(before: &str, info: &str) -> Vec<u8> {
    format!("d{before}4:infod{info}ee").into_bytes()
}

#[test]
fn length_of_all_paths() {
    let list = "5:filesld4:pathl1:a2:bceed4:pathl1:deee4:name4:demo";
    let torrent = Torrent::parse(with_info("", list)).unwrap();
    let paths: Vec<_> = torrent.files().map(|file| file.path()).collect();
    assert_eq!(paths, ["demo/a/bc", "demo/d"]);
    assert_eq!(torrent.paths_length(), 15);

    let leaf = "d0:d6:lengthi1eee";
    let torrent = Torrent::parse(with_info(
        "",
        &format!("9:file treed1:ad2:bb{leaf}e1:c{leaf}e4:name4:demo"),
    ))
    .unwrap();
    let paths: Vec<_> = torrent.files().map(|file| file.path()).collect();
    assert_eq!(paths, ["demo/a/bb", "demo/c"]);
    assert_eq!(torrent.paths_length(), 15);

    let torrent = Torrent::parse(with_info("", "6:lengthi1e4:name4:demo")).unwrap();
    assert_eq!(torrent.paths_length(), 4);
}

/// Of two keys with the same name the last one counts, in a tree too.
#[test]
fn keys_that_come_twice() {
    let leaf = |size: u8| format!("d0:d6:lengthi{size}eee");
    let tree = format!(
        "9:file treed1:b{}1:a{}1:b{}1:c{}1:ci0ee4:name1:n4:name1:m",
        leaf(1),
        leaf(2),
        leaf(3),
        leaf(4)
    );
    let torrent = Torrent::parse(with_info("", &tree)).unwrap();
    let files: Vec<_> = torrent.files().map(|f| (f.path(), f.size)).collect();
    assert_eq!(files, [("m/a".to_owned(), 2), ("m/b".to_owned(), 3)]);
}

#[test]
fn size_is_limited() {
    let mut data = with_info("", "6:lengthi1e4:name4:demo");
    data.resize(MAX_SIZE, b' ');
    let torrent = Torrent::parse(data.clone()).unwrap();
    assert_eq!(torrent.data().len(), MAX_SIZE);
    data.push(b' ');
    assert!(Torrent::parse(data).is_err());
}

#[test]
fn hashes_of_pieces() {
    let hashes = |info: &str| {
        let torrent = Torrent::parse(with_info("", info)).unwrap();
        torrent.pieces().map(<[u8]>::to_vec)
    };
    assert_eq!(hashes("4:name1:n6:pieces3:abc"), Some(b"abc".to_vec()));
    assert_eq!(hashes("4:name1:n6:pieces0:"), Some(Vec::new()));
    assert_eq!(hashes("4:name1:n6:piecesi3e"), None);
    assert_eq!(hashes("4:name1:n"), None);
}

/// Uses everything a torrent has.
fn use_all(torrent: &Torrent) -> Map<String, Value> {
    let mut length = 0;
    for file in torrent.files() {
        let path = file.path();
        length += path.len() as u64;
        assert!(!path.starts_with('/') && !path.split('/').any(|part| part.is_empty()));
        assert!(
            !path.split('/').any(|part| matches!(part, "." | "..")),
            "{path}"
        );
        let _ = (file.pieces_root(), file.is_padding);
    }
    // An invalid byte becomes a character of three
    assert!(length <= torrent.paths_length() * 3);
    assert!(is_hash(torrent.info_hash(), 40));
    let _ = torrent.pieces();
    let mut out = Map::new();
    out.insert("trackers".into(), list(torrent.trackers()));
    out.insert("web_seeds".into(), list(torrent.web_seeds()));
    out
}

#[test]
fn damaged_input() {
    let mut torrents = Vec::new();
    for case in cases("torrent-parse") {
        if let Some(torrent) = case.input.get("torrent") {
            torrents.push(bytes(torrent));
        }
    }
    let mut good = 0;
    damaged(&torrents, 150_000, |data| {
        if let Ok(torrent) = Torrent::parse(data) {
            use_all(&torrent);
            good += 1;
        }
    });
    assert!(good > 5000, "{good}");

    let links: Vec<_> = cases("magnet-parse")
        .iter()
        .map(|c| bytes(&c.input))
        .collect();
    let mut good = 0;
    damaged(&links, 100_000, |link| {
        if let Ok(magnet) = Magnet::parse(link) {
            assert!(is_hash(magnet.info_hash(), 40));
            assert_eq!(Magnet::parse(magnet.link()).as_ref(), Ok(&magnet));
            good += 1;
        }
    });
    assert!(good > 5000, "{good}");
}

/// The worst shapes for a file of 32 MiB; smaller ones in a build without
/// optimisation, which is many times slower.
#[test]
fn large_input_takes_linear_time() {
    let started = Instant::now();
    let size = if cfg!(debug_assertions) {
        MAX_SIZE / 32
    } else {
        MAX_SIZE
    };
    let fill = |start: &str, unit: &str, end: &str| {
        let room = size - start.len() - end.len();
        [
            start.as_bytes(),
            &unit.as_bytes().repeat(room / unit.len()),
            end.as_bytes(),
        ]
        .concat()
    };
    let end = "4:name1:nee";
    let numbered = |n: usize| {
        let units = (0..n).map(|i| format!("{}:t{i}", i.to_string().len() + 1));
        units.collect::<String>()
    };
    // Deep, and wide at every level
    let level = "1:k0:".repeat(size / 420);
    let deep = format!("{}{}", format!("1:zd{level}").repeat(60), "e".repeat(60));
    for (name, data, valid) in [
        ("lists", fill("", "l", ""), false),
        ("dictionaries", fill("", "d1:a", ""), false),
        ("closed lists", fill("d1:al", "le", "ee"), false),
        ("numbers", fill("d1:al", "i0e", "ee"), false),
        ("a long number", fill("d1:ai", "0", "ee"), false),
        ("a long length", fill("d", "0", ":0:e"), false),
        ("a length without an end", fill("d", "1", ""), false),
        ("info twice", fill("d", "4:infode", "e"), false),
        (
            "other keys",
            fill("d", "0:0:", "4:infod6:lengthi1e4:name1:nee"),
            true,
        ),
        (
            "files",
            fill("d4:infod5:filesl", "de", &format!("e{end}")),
            true,
        ),
        (
            "files that are none",
            fill("d4:infod5:filesl", "0:", &format!("dee{end}")),
            true,
        ),
        (
            "one long path",
            fill("d4:infod5:filesld4:pathl", "0:", &format!("eee{end}")),
            true,
        ),
        ("lists of files", fill("d4:infod", "5:filesldee", end), true),
        (
            "trees",
            fill("d4:infod", "9:file treed1:ad0:deee", end),
            true,
        ),
        (
            "a wide tree",
            fill("d4:infod9:file treed", "1:ad0:dee", &format!("e{end}")),
            true,
        ),
        (
            "empty names",
            fill("d4:infod9:file treed", "0:de", &format!("1:ad0:deee{end}")),
            true,
        ),
        (
            "a deep tree",
            with_info("", &format!("9:file treed{deep}1:ad0:deee4:name1:n")),
            true,
        ),
        (
            "trackers",
            fill("d13:announce-listll", "1:a", &format!("ee4:infodd{end}")),
            false,
        ),
        (
            "different trackers",
            with_info(
                &format!("13:announce-listll{}ee", numbered(size / 11)),
                "6:lengthi1e4:name1:n",
            ),
            true,
        ),
        (
            "long trackers",
            fill(
                "d13:announce-listl",
                &format!("l100000:{}e", "a".repeat(100_000)),
                "e4:infod6:lengthi1e4:name1:nee",
            ),
            true,
        ),
        (
            "web seeds",
            fill("d8:url-listl", "1:a", "e4:infod6:lengthi1e4:name1:nee"),
            true,
        ),
    ] {
        let torrent = Torrent::parse(data);
        assert_eq!(torrent.is_ok(), valid, "{name}");
        if let Ok(torrent) = torrent {
            use_all(&torrent);
        }
        eprintln!("{name}: {:?}", started.elapsed());
    }
    for unit in ["tr=a&", "tr.1=a&", "&", "xt=urn:btih:&", "a"] {
        let link = fill("magnet:?", unit, "");
        assert!(Magnet::parse(&link).is_err());
    }
    // Half a minute on a small NAS; hours if it were not linear
    assert!(started.elapsed().as_secs() < 180, "{:?}", started.elapsed());
}
