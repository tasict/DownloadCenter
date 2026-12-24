//! The settings, against those of the 1.5.1 daemon in `tests/vectors`.

use std::collections::BTreeMap;

use dcd_engine::{Global, Hop, HopKind};
use serde_json::{Value, json};

use super::request::facts;
use super::vectors::cases;
use crate::settings::Identity;
use crate::wire::Settings;

#[test]
fn identities() {
    let mut count = 0;
    for case in cases("engine-version") {
        if let Some(version) = case.input["libtorrent"].as_str() {
            let own = Identity::of(version);
            let own = json!({"peer_id_prefix": own.peer_id, "user_agent": own.agent});
            assert_eq!(own, case.output.unwrap(), "{}", case.name);
            count += 1;
        }
    }
    assert!(count > 3);
}

/// The settings of a case, in the names of 1.5.1.
fn global(value: &Value) -> Global {
    let text = |key: &str| value[key].as_str().unwrap().to_owned();
    let int = |key: &str| value[key].as_i64().unwrap();
    let flag = |key: &str| value[key].as_bool().unwrap();
    let proxy = &value["Proxy"];
    let part = |key: &str| proxy[key].as_str().unwrap().to_owned();
    let kind = match proxy["Type"].as_str().unwrap() {
        "http" => Some(HopKind::Http),
        "socks5" => Some(HopKind::Socks5),
        _ => None,
    };
    Global {
        max_down: int("MaxDown"),
        max_up: int("MaxUp"),
        port_from: int("PortFrom"),
        port_to: int("PortTo"),
        dht: flag("DHT"),
        lsd: flag("LSD"),
        pex: flag("PEX"),
        upnp: flag("UPnP"),
        encrypt: flag("Encrypt"),
        max_conn: int("MaxConn"),
        torrent_max_conn: int("TorrentMaxConn"),
        torrent_max_up: int("TorrentMaxUp"),
        seed_ratio: value["SeedRatio"].as_f64().unwrap(),
        seed_time: int("SeedTime"),
        peer_id: text("PeerID"),
        peer_agent: text("PeerAgent"),
        proxy: kind.map(|kind| Hop {
            kind,
            host: part("Host"),
            port: proxy["Port"].as_i64().unwrap(),
            user: part("User"),
            password: part("Pass"),
            remote_dns: proxy["RemoteDNS"].as_bool().unwrap(),
        }),
        no_proxy: part("NoProxy"),
        apply_trackers: proxy["ApplyTrackers"].as_bool().unwrap(),
        apply_peers: proxy["ApplyPeers"].as_bool().unwrap(),
        force: proxy["Force"].as_bool().unwrap(),
        memory_profile: text("MemoryProfile"),
    }
}

/// What 1.5.1 sent, in the names and with the bounds of this protocol.
fn renamed(old: &Value) -> Value {
    let or = |value: &Value, other: Value| {
        if value.is_null() {
            other
        } else {
            value.clone()
        }
    };
    let proxy = &old["proxy"];
    let kind = proxy["type"].as_str().unwrap();
    let is_there = kind != "none" && (proxy["host"] != "" || proxy["force"] == true);
    let has_host = !or(&proxy["host"], json!("")).as_str().unwrap().is_empty();
    json!({
        "listen_from": old["listen_from"], "listen_to": old["listen_to"],
        "dht": old["dht"], "lsd": old["lsd"], "pex": old["pex"], "upnp": old["upnp"],
        "encrypt": old["encrypt"],
        "connections": if old["connections_limit"] == 0 { json!(300) } else { old["connections_limit"].clone() },
        "down": old["max_down"], "up": old["max_up"],
        "peer_id": old["peer_id_prefix"], "user_agent": old["user_agent"],
        "memory": if old["memory_profile"] == "low" { "low" } else { "normal" },
        "proxy": is_there.then(|| json!({
            "type": kind, "host": or(&proxy["host"], json!("")),
            "port": if has_host { proxy["port"].clone() } else { json!(0) },
            "user": or(&proxy["user"], json!("")), "password": or(&proxy["pass"], json!("")),
            "hostnames": or(&proxy["hostnames"], json!(false)),
            "peers": or(&proxy["peers"], json!(false)),
            "trackers": or(&proxy["trackers"], json!(false)),
            "force": or(&proxy["force"], json!(false)),
        })),
        "dht_nodes": null,
    })
}

#[test]
fn as_in_1_5_1() {
    let (mut settings, mut levels) = (0, 0);
    for case in cases("torrent-settings") {
        let output = case.output.unwrap();
        if let Some(libtorrent) = case.input["libtorrent"].as_str() {
            let new = Settings::new(&global(&case.input["settings"]), libtorrent);
            let new = serde_json::to_value(new).unwrap();
            assert_eq!(new, renamed(&output), "{}\n{output}", case.name);
            settings += 1;
            continue;
        }
        // The levels of files: 1.5.1 only said those that are not ordinary
        let priorities: BTreeMap<i64, i64> =
            serde_json::from_value(case.input["priorities"].clone()).unwrap_or_default();
        let choice = facts(16).choice(None, &priorities).unwrap();
        for file in 0..16 {
            let wanted = output[file.to_string()].as_i64().unwrap_or(4);
            assert_eq!(choice.priority(file), wanted, "{} {file}", case.name);
        }
        levels += 1;
    }
    assert!(settings > 5 && levels > 5, "{settings} {levels}");
}

/// What nobody can use must not turn into a direct connection, or into a message
/// that dc-bt refuses.
#[test]
fn out_of_bounds() {
    let hop = Hop {
        kind: HopKind::Socks5,
        host: "proxy.example".to_owned(),
        port: 1080,
        user: String::new(),
        password: String::new(),
        remote_dns: true,
    };
    let bad = [
        Hop {
            port: 0,
            ..hop.clone()
        },
        Hop {
            port: 65536,
            ..hop.clone()
        },
        Hop {
            host: "x".repeat(256),
            ..hop.clone()
        },
        Hop {
            user: "a\0b".to_owned(),
            ..hop.clone()
        },
        Hop {
            password: "x".repeat(1025),
            ..hop.clone()
        },
    ];
    for hop in bad {
        let global = Global {
            proxy: Some(hop),
            ..Global::default()
        };
        let settings = Settings::new(&global, "2.0.16.0");
        let proxy = settings.proxy.unwrap();
        assert!(proxy.force && proxy.host.is_empty() && proxy.port == 0);
        assert!(!proxy.user.contains('\0') && proxy.password.len() <= 1024);
    }
    let odd = Global {
        port_from: -3,
        port_to: 99999,
        max_conn: 1 << 40,
        max_down: -1,
        max_up: i64::MAX,
        peer_id: "x".repeat(40),
        peer_agent: "é".repeat(200),
        ..Global::default()
    };
    let settings = Settings::new(&odd, "2.0.16.0");
    assert_eq!((settings.listen_from, settings.listen_to), (16891, 16899));
    assert_eq!((settings.connections, settings.down), (65535, 0));
    assert_eq!(settings.up, i64::from(i32::MAX));
    assert_eq!(
        (settings.peer_id.len(), settings.user_agent.len()),
        (20, 256)
    );
    let backwards = Global {
        port_from: 5000,
        port_to: 4000,
        ..Global::default()
    };
    let settings = Settings::new(&backwards, "");
    assert_eq!((settings.listen_from, settings.listen_to), (5000, 5000));
}
