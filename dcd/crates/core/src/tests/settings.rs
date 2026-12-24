use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::text;
use super::vectors::{cases, value};
use crate::memory::MemoryProfile;
use crate::settings::Settings;

const DOWNLOAD: &str = "/share/CACHEDEV1_DATA/Download";

fn memory(name: &Value) -> MemoryProfile {
    if name == "low" {
        MemoryProfile::Low
    } else {
        MemoryProfile::Normal
    }
}

/// What a 1.x daemon writes: it drops names it does not know.
fn without_unknown(settings: &Settings) -> Settings {
    let mut settings = settings.clone();
    let kinds = [&mut settings.http, &mut settings.ftp, &mut settings.bt];
    kinds.into_iter().for_each(|kind| kind.other.clear());
    settings.other.clear();
    settings.schedule.other.clear();
    settings.torrent.other.clear();
    settings.proxy.other.clear();
    settings
        .proxy
        .profiles
        .iter_mut()
        .for_each(|profile| profile.other.clear());
    settings
}

#[test]
fn a_start_reads_them_as_before() {
    for case in cases("settings-load") {
        let (input, wanted) = (&case.input, case.output.unwrap());
        if input.get("row").is_none() {
            let mut settings = Settings::new(MemoryProfile::Normal, DOWNLOAD);
            settings.torrent.peer_mode = input["peer_mode"].as_i64().unwrap();
            settings.torrent.peer_id = text(&input["peer_id"]);
            settings.torrent.peer_version = text(&input["peer_version"]);
            settings.torrent.peer_agent = text(&input["peer_agent"]);
            let (prefix, agent) = settings.identity();
            assert_eq!(value(prefix.as_bytes()), wanted["prefix"], "{}", case.name);
            assert_eq!(agent, wanted["agent"], "{}", case.name);
            continue;
        }
        let defaults = Settings::new(memory(&input["memory_profile"]), DOWNLOAD);
        let row = text(&input["row"]);
        let row = (!row.is_empty()).then_some(row.as_str());
        let loaded = Settings::load(row, &defaults, input["seeding_default"] == "profile");
        let settings = without_unknown(&loaded.settings).to_json();
        assert_eq!(settings, wanted["settings"], "{}", case.name);
        assert_eq!(
            loaded.migrated,
            wanted["row"] == "the settings",
            "{}",
            case.name
        );
        if let Some(secrets) = wanted.get("secrets") {
            let mut after = json!({ "proxy:password": "", "proxy:px1": "" });
            if let Some(id) = loaded.password_to {
                after[format!("proxy:{id}")] = input["proxy_password"].clone();
            }
            assert_eq!(&after, secrets, "{}", case.name);
        }
    }
}

/// The value of each field by its path, as the cases show changes.
fn flat(value: &Value) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    fn walk(path: String, value: &Value, out: &mut BTreeMap<String, Value>) {
        match value {
            Value::Object(object) if !object.is_empty() => {
                for (name, value) in object {
                    let path = if path.is_empty() {
                        name.clone()
                    } else {
                        format!("{path}.{name}")
                    };
                    walk(path, value, out);
                }
            }
            value => drop(out.insert(path, value.clone())),
        }
    }
    walk(String::new(), value, &mut out);
    out
}

fn as_json(settings: &Settings) -> Value {
    serde_json::from_str(&settings.to_json()).unwrap()
}

#[test]
fn a_request_changes_what_it_names() {
    let mut cases = cases("settings-patch").into_iter();
    let first = cases.next().unwrap().input["settings"].to_string();
    let defaults = Settings::new(MemoryProfile::Normal, DOWNLOAD);
    let before = Settings::load(Some(&first), &defaults, true).settings;
    let folders = [
        ("/Public", "/share/CACHEDEV1_DATA/Public"),
        ("/Media/Films", "/share/CACHEDEV2_DATA/Media/Films"),
        (DOWNLOAD, DOWNLOAD),
        ("", ""),
    ];
    for case in cases {
        let wanted = case.output.unwrap();
        let mut after = before.clone();
        let given = match after.merge(case.input["put"].as_str().unwrap().as_bytes()) {
            Ok(given) => given,
            Err(error) => {
                assert_eq!(wanted["status"], 400, "{}: {error}", case.name);
                assert_eq!(wanted["code"], "bad_request", "{}", case.name);
                // Which field it was is said in other words
                let message = error.to_string();
                let words = message.split(" into ").next().unwrap();
                assert!(
                    wanted["message"].as_str().unwrap().starts_with(words),
                    "{message}"
                );
                continue;
            }
        };
        // Finding the folders is up to whoever answers the request
        let real = |shown: &str| folders.iter().find(|(name, _)| *name == shown);
        let (temp, target) = (real(&after.temp_dir), real(&after.move_dir));
        let (Some((_, temp)), Some((_, target)), false) = (temp, target, after.temp_dir.is_empty())
        else {
            assert!(
                wanted["code"].as_str().unwrap().starts_with("folder_"),
                "{}",
                case.name
            );
            continue;
        };
        (after.temp_dir, after.move_dir) = ((*temp).to_owned(), (*target).to_owned());
        after.normalize(&defaults);
        assert_eq!(wanted["status"], 200, "{}: {wanted}", case.name);
        let (old, new) = (flat(&as_json(&before)), flat(&as_json(&after)));
        let changed: BTreeMap<_, _> = new
            .iter()
            .filter(|(path, value)| old.get(*path) != Some(value))
            .collect();
        assert_eq!(json!(changed), wanted["changed"], "{}", case.name);
        assert!(
            old.keys().all(|path| new.contains_key(path)),
            "{}",
            case.name
        );
        let passwords = after.passwords(&before, given);
        let password = passwords.get("px1").cloned().unwrap_or_default();
        assert_eq!(password, wanted["proxy_password"], "{}", case.name);
    }
}

#[test]
fn unknown_names_survive_a_start_and_a_request() {
    let row = r#"{"later":[1],"v4_takeover":true,"BT":{"max_num":4,"burst":2},"schedule":{"zone":"x"},"torrent":{"utp":false,"DHT":false},"proxy":{"chain":["a"],"profiles":[{"id":"a","host":"h","port":1,"tag":"t"}]}}"#;
    let defaults = Settings::new(MemoryProfile::Normal, DOWNLOAD);
    let mut settings = Settings::load(Some(row), &defaults, true).settings;
    settings
        .merge(br#"{"disk_low_mb":5,"http":{"other":1},"unknown":2}"#)
        .unwrap();
    settings.normalize(&defaults);
    let stored = as_json(&settings);
    assert_eq!(stored["later"], json!([1]));
    assert_eq!(stored["bt"]["burst"], 2);
    assert_eq!(stored["bt"]["max_num"], 4);
    assert_eq!(stored["schedule"]["zone"], "x");
    assert_eq!(stored["torrent"]["utp"], false);
    assert_eq!(stored["torrent"]["dht"], false);
    assert_eq!(stored["proxy"]["chain"], json!(["a"]));
    assert_eq!(stored["proxy"]["profiles"][0]["tag"], "t");
    // What a request says that nobody knows is not stored, and neither is what
    // means nothing any more
    for gone in ["unknown", "v4_takeover"] {
        assert_eq!(stored.get(gone), None);
    }
    assert_eq!(stored["http"].get("other"), None);
}

#[test]
fn passwords_go_with_their_profiles() {
    let defaults = Settings::new(MemoryProfile::Normal, DOWNLOAD);
    let row = r#"{"proxy":{"profiles":[{"id":"a","host":"h"},{"id":"b","host":"h"}]}}"#;
    let old = Settings::load(Some(row), &defaults, true).settings;
    let mut new = old.clone();
    let given = new
        .merge(
            br#"{"proxy":{"profiles":[{"id":"a"}]},"proxy_passwords":{"a":"x","b":"y","c":"z"}}"#,
        )
        .unwrap();
    new.normalize(&defaults);
    let passwords = new.passwords(&old, given);
    assert_eq!(
        passwords,
        BTreeMap::from([("a".into(), "x".into()), ("b".into(), String::new())])
    );
}

#[test]
fn the_memory_decides_the_profile() {
    let of = |total: &str, file| {
        MemoryProfile::detect(&format!("MemFree: 1 kB\nMemTotal: {total} kB\n"), file)
    };
    let (low, normal) = (MemoryProfile::Low, MemoryProfile::Normal);
    for (total, file, profile) in [
        ("509940", None, low),
        ("1572864", None, low),
        ("1573888", None, normal),
        ("16000000", None, normal),
        ("0", None, normal),
        ("50x", None, normal),
        ("509940", Some("normal\n"), normal),
        ("16000000", Some(" LOW \nnormal"), low),
        ("509940", Some("huge\nnormal"), low),
        ("509940", Some(""), low),
    ] {
        assert_eq!(of(total, file), profile, "{total} {file:?}");
    }
    assert_eq!(MemoryProfile::detect("", None), normal);
    assert_eq!(crate::memory::total_mib("MemTotal:  2048 kB\n"), 2);
}
