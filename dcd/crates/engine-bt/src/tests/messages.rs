//! What dc-bt says, and what it cannot say.

use dcd_sidecar::Unfit;
use serde_json::{Value, json};

use crate::wire::{Bits, Said, read, read_hello, stays_below};

#[test]
fn the_first_message() {
    let good = json!({"hello": {
        "protocol": 2, "version": "2.0", "libtorrent": "2.0.16.0", "ssl": "OpenSSL 3.5.1",
    }});
    let about = read_hello(good.to_string().as_bytes()).unwrap();
    assert_eq!(
        (&about.version[..], &about.libtorrent[..]),
        ("2.0", "2.0.16.0")
    );
    let with = |key: &str, value: Value| {
        let mut other = good.clone();
        other["hello"][key] = value;
        read_hello(other.to_string().as_bytes()).unwrap_err()
    };
    // Whatever else is in the one of another protocol
    for (key, value) in [("protocol", json!(3)), ("protocol", json!(1))] {
        assert!(matches!(with(key, value), Unfit::Version(v) if v == "2.0"));
    }
    let next = json!({"hello": {"protocol": 7, "version": "x".repeat(99), "new": []}});
    let next = read_hello(next.to_string().as_bytes()).unwrap_err();
    assert!(matches!(next, Unfit::Version(v) if v.len() == 32));
    for (key, value) in [
        ("version", json!("x".repeat(33))),
        ("ssl", json!(null)),
        ("more", json!(1)),
        ("protocol", json!("2")),
    ] {
        assert!(matches!(with(key, value), Unfit::Answer(_)), "{key}");
    }
    for text in [
        "",
        "{}",
        "[]",
        r#"{"id":1,"ok":true}"#,
        r#"{"pong":{"number":1}}"#,
    ] {
        assert!(
            matches!(read_hello(text.as_bytes()), Err(Unfit::Answer(_))),
            "{text}"
        );
    }
}

fn entry() -> Value {
    json!({
        "id": 1, "state": "downloading", "paused": false, "goal_reached": false, "error": null,
        "wanted": 10, "done": 5, "uploaded": 0, "downloaded": 5, "down": 1, "up": 0, "peers": 1,
        "seeds": 1, "found": 2, "copies": null, "complete_seen": null, "dht": false,
        "dht_peers": 0, "dht_reply": null, "pieces": 0,
    })
}

fn summary() -> Value {
    json!({"files": 1, "size": 10, "pieces": 1, "piece_length": 16384, "private": false})
}

/// Every message is read as it is, and none in any other way: with a field that
/// is missing, that has another type, or that nobody knows.
#[test]
fn everything_it_says() {
    let error = json!({
        "text": "no", "operation": "file_write", "errno": 28, "file": null, "access": null,
        "stopped": false,
    });
    let mut with_error = entry();
    with_error["error"] = error;
    let good = [
        json!({"settings": {"result": "done"}}),
        json!({"settings": {"result": "restart"}}),
        json!({"settings": {"result": {"field": "down"}}}),
        json!({"read": {"id": 1, "result": {"torrent": summary()}}}),
        json!({"read": {"id": 1, "result": "magnet"}}),
        json!({"read": {"id": 1, "result": {"other": "x"}}}),
        json!({"read": {"id": 1, "result": {"unreadable": "x"}}}),
        json!({"added": {"id": 1, "result": {"resumed": true, "uploaded": 5}}}),
        json!({"added": {"id": 1, "result": {"same": 2}}}),
        json!({"added": {"id": 1, "result": {"folder": 13}}}),
        json!({"added": {"id": 1, "result": {"engine": "no"}}}),
        json!({"metadata": {"id": 1, "torrent": summary()}}),
        json!({"info": {"id": 1, "result": {"length": 70}}}),
        json!({"info": {"id": 1, "result": {"write": 28}}}),
        json!({"refreshed": {"id": 1, "done": true}}),
        json!({"removed": {"id": 1}}),
        json!({"forgotten": {"infohash": "a", "result": "none"}}),
        json!({"changes": {"number": 1, "heard": 2, "more": false, "torrents": [entry()]}}),
        json!({"changes": {"number": 1, "heard": 2, "more": false, "torrents": [with_error]}}),
        json!({"pieces": {"id": 1, "have": "8"}}),
        json!({"complete": {"id": 1, "files": "8"}}),
        json!({"files": {"id": 1, "from": 0, "total": 1, "files": [[0, "a/b", 10, 5, false]]}}),
        json!({"peers": {"id": 1, "peers": [{
            "ip": "::1", "port": 1, "client": "c", "down": 1, "up": 1, "seed": true,
            "progress": 1_000_000,
        }]}}),
        json!({"trackers": {"id": 1, "from": 0, "total": 1, "trackers": [{
            "url": "http://t/", "tier": 0, "contacted": true, "fails": 0, "message": "",
            "seeds": 1, "leechers": null, "updating": false, "unusable": false,
        }]}}),
        json!({"pong": {"number": 1}}),
    ];
    let mut spoilt = 0;
    for message in &good {
        let text = message.to_string();
        read(text.as_bytes()).unwrap_or_else(|why| panic!("{text}: {why}"));
        for other in spoil(message) {
            let text = other.to_string();
            assert!(read(text.as_bytes()).is_err(), "{text}");
            spoilt += 1;
        }
    }
    assert!(spoilt > 200, "{spoilt}");
}

/// The same with one thing wrong, for each thing that can be.
fn spoil(value: &Value) -> Vec<Value> {
    let mut all = Vec::new();
    match value {
        Value::Object(fields) => {
            let mut more = fields.clone();
            more.insert("surprise".to_owned(), json!(1));
            all.push(Value::Object(more));
            for (key, field) in fields {
                let mut less = fields.clone();
                less.remove(key);
                all.push(Value::Object(less));
                for other in spoil(field) {
                    let mut fields = fields.clone();
                    fields.insert(key.clone(), other);
                    all.push(Value::Object(fields));
                }
            }
        }
        Value::Array(parts) => {
            for (at, part) in parts.iter().enumerate() {
                for other in spoil(part) {
                    let mut parts = parts.clone();
                    parts[at] = other;
                    all.push(Value::Array(parts));
                }
            }
            all.push(json!({}));
        }
        Value::Number(_) => all.extend([json!(-1), json!("1"), json!(1.5), json!([])]),
        Value::String(_) | Value::Bool(_) => all.extend([json!(1), json!(null), json!([])]),
        Value::Null => all.push(json!("x")),
    }
    all
}

#[test]
fn out_of_all_bounds() {
    let large = (1u64 << 53) as f64;
    assert!(large > 0.0);
    let too = |change: &dyn Fn(&mut Value)| {
        let mut entry = entry();
        change(&mut entry);
        json!({"changes": {"number": 1, "heard": 1, "more": false, "torrents": [entry]}})
    };
    let torrent = |key: &str, value: u64| {
        let mut summary = summary();
        summary[key] = value.into();
        json!({"metadata": {"id": 1, "torrent": summary}})
    };
    let long = "x".repeat(513);
    let bad = [
        too(&|e| e["wanted"] = (1u64 << 53).into()),
        too(&|e| e["done"] = 11.into()),
        too(&|e| e["copies"] = u64::MAX.into()),
        torrent("files", 2_000_001),
        torrent("pieces", (1 << 21) + 1),
        torrent("size", 1 << 53),
        json!({"read": {"id": 1, "result": {"unreadable": long}}}),
        json!({"added": {"id": 1, "result": {"folder": 0}}}),
        json!({"added": {"id": 1, "result": {"field": "x".repeat(33)}}}),
        json!({"info": {"id": 1, "result": {"length": (30 << 20) + 1}}}),
        json!({"files": {"id": 1, "from": 0, "total": 1, "files": [[0, "a", 10, 11, false]]}}),
        json!({"files": {"id": 1, "from": 0, "total": 2_000_001, "files": []}}),
        json!({"trackers": {"id": 1, "from": 0, "total": 2001, "trackers": []}}),
        json!({"trackers": {"id": 1, "from": 0, "total": 1, "trackers": [{
            "url": "x".repeat(3 * 4096 + 1), "tier": 0, "contacted": true, "fails": 0,
            "message": "", "seeds": null, "leechers": null, "updating": false, "unusable": false,
        }]}}),
    ];
    for message in bad {
        let text = message.to_string();
        let why = read(text.as_bytes()).err();
        assert!(
            why.is_some_and(|why| why.contains("out of all bounds")),
            "{text}"
        );
    }
}

/// The words for the log have nothing in them that a stranger said.
#[test]
fn what_the_log_says() {
    for text in [
        r#"{"removed":{"id":"secret"}}"#,
        r#"{"secret":{}}"#,
        "secret",
        r#"{"settings":{"result":"secret"}}"#,
    ] {
        let why = read(text.as_bytes()).err().unwrap();
        assert!(!why.contains("secret"), "{why}");
    }
}

#[test]
fn paths() {
    for good in ["a", "a/b", ".a/..b/c..", "a b/ü", "a\\b"] {
        assert!(stays_below(good), "{good}");
    }
    let long = format!("a/{}", "b".repeat(4096));
    for bad in [
        "", "/a", "a/", "a//b", "..", "a/../b", "./a", "a/.", "a\0b", &long,
    ] {
        assert!(!stays_below(bad), "{bad}");
    }
}

#[test]
fn bits() {
    let parse = |text: &str, count| Bits::parse(text.to_owned(), count);
    let bits = parse("8c1", 12).unwrap();
    let set: Vec<u64> = (0..20).filter(|at| bits.has(*at)).collect();
    assert_eq!((set, bits.count()), (vec![0, 4, 5, 11], 4));
    assert!(parse("", 0).is_some() && parse("8", 1).is_some());
    for (text, count) in [
        ("", 1),
        ("4", 1),
        ("8c1", 11),
        ("8c", 9),
        ("8C", 8),
        ("8x", 8),
    ] {
        assert_eq!(parse(text, count), None, "{text} {count}");
    }
    assert_eq!(Bits::none(9), parse("000", 9).unwrap());
    let said = read(br#"{"pieces":{"id":1,"have":"8"}}"#);
    assert!(matches!(said, Ok(Said::Pieces { id: 1, .. })));
}
