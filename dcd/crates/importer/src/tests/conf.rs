//! The settings, as 1.5.1 took them over.

use dcd_core::{MemoryProfile, Settings};
use serde_json::{Value, json};

use super::vectors::{Random, cases};
use crate::conf::{Conf, Possible};

const TEMP: &str = "/share/CACHEDEV1_DATA/Download";
const ALL: Possible = Possible {
    socks5: true,
    ports: true,
};

fn defaults() -> Settings {
    Settings::new(MemoryProfile::Normal, TEMP)
}

/// The file of a case; a long line is described by its parts.
fn file(conf: &Value) -> String {
    if let Some(text) = conf.as_str() {
        return text.to_owned();
    }
    let part = |name: &str| conf[name].as_str().unwrap();
    let times = conf["a_times"].as_u64().unwrap() as usize;
    format!("{}{}{}", part("before"), "a".repeat(times), part("after"))
}

#[test]
fn settings_are_those_of_1_5_1() {
    for case in cases("official-settings") {
        let possible = Possible {
            socks5: case.input["socks5"].as_bool().unwrap(),
            ports: case.input["ports"].as_bool().unwrap(),
        };
        let mut settings = defaults();
        let conf = Conf::parse(file(&case.input["conf"]).as_bytes());
        let applied = conf.apply(&mut settings, possible);

        let want = case.output.unwrap();
        let stored: Value = serde_json::from_str(&settings.to_json()).unwrap();
        assert_eq!(stored, want["settings"], "{}", case.name);
        let (id, password) = applied.proxy.clone().unwrap_or_default();
        let warnings = Some(applied.warnings).filter(|warnings| !warnings.is_empty());
        let result = json!({
            "TempShare": applied.temp, "MoveShare": applied.move_to,
            "ProxySocks": applied.proxy.is_some(), "ProxyID": id, "ProxyPass": password,
            "Warnings": warnings,
        });
        assert_eq!(result, want["result"], "{}", case.name);
    }
}

#[test]
fn a_socks5_proxy_of_ours_is_changed_not_doubled() {
    let conf = Conf::parse(b"[bt]\nproxy_type=2\nproxy_hostname=new.example\n");
    let mut settings = defaults();
    conf.apply(&mut settings, ALL);
    settings.proxy.profiles[0].name = "Mine".into();
    settings.proxy.profiles[0].port = 9;
    // Again, and once torrents use none
    for used in ["px-ds", ""] {
        settings.proxy.bt = used.into();
        conf.apply(&mut settings, ALL);
        let [profile] = &settings.proxy.profiles[..] else {
            panic!("{:?}", settings.proxy.profiles);
        };
        assert_eq!((profile.name.as_str(), profile.port), ("Mine", 1080));
        assert_eq!(settings.proxy.bt, "px-ds");
    }
}

#[test]
fn a_password_that_only_looks_like_base64_stays() {
    for (stored, password) in [
        ("c2VjcmV0", "secret"),
        ("aGk=", "hi"),
        // Without padding, and in the alphabet of URLs
        ("aGk", "aGk"),
        ("Pz8_", "Pz8_"),
        ("", ""),
    ] {
        let text = format!("[bt]\nproxy_type=2\nproxy_auth=1\nproxy_password={stored}\n");
        let applied = Conf::parse(text.as_bytes()).apply(&mut defaults(), ALL);
        assert_eq!(applied.proxy.unwrap().1, password, "{stored}");
    }
}

#[test]
fn numbers_that_are_none_change_nothing() {
    for number in ["nan", "inf", "-inf", "1e999", "x", ""] {
        let text = format!("[bt]\nmax_num={number}\nshare_ratio={number}\nshare_time=1\n");
        let mut settings = defaults();
        Conf::parse(text.as_bytes()).apply(&mut settings, ALL);
        assert_eq!(settings.bt.max_num, 5, "{number}");
        assert_eq!(settings.torrent.seed_ratio, 1.5, "{number}");
    }
}

#[test]
fn damaged_files_give_settings_that_can_be_stored() {
    let texts: Vec<String> = cases("official-settings")
        .iter()
        .map(|case| file(&case.input["conf"]))
        .filter(|text| text.len() < 10_000)
        .collect();
    let mut random = Random::new(1);
    for _ in 0..20_000 {
        let text = &texts[random.below(texts.len())];
        let other = &texts[random.below(texts.len())];
        let text = random.damage(text.as_bytes(), other.as_bytes());
        let mut settings = defaults();
        Conf::parse(&text).apply(&mut settings, ALL);
        settings.normalize(&defaults());
        assert!((1..=50).contains(&settings.bt.max_num));
        assert!(serde_json::from_str::<Value>(&settings.to_json()).is_ok());
    }
}
