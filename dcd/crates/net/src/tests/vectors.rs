//! The answers of version 1.5.1. Where this version says the same in other
//! words, or refuses more, the test says so.

use std::net::IpAddr;

use serde_json::Value;

use super::world::*;
use crate::address::{Block, interleave};
use crate::policy::Reach;
use crate::proxy::{Profile, Proxies, ProxyKind};
use crate::tunnel::socks_address;
use crate::{
    Caller, ErrorKind, Purpose, Request, ShareLink, TrackerProblem, host_in_list, host_ip,
    tracker_is_valid,
};

macro_rules! cases {
    ($name:literal) => {
        serde_json::from_str::<Vec<Value>>(include_str!(concat!(
            "../../../../../tests/vectors/",
            $name,
            ".json"
        )))
        .unwrap()
    };
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("no text: {v}"))
}

fn list(v: &Value) -> Vec<&str> {
    v.as_array().unwrap().iter().map(text).collect()
}

/// 1.5.1 had two ways to say that an address is refused, and added the reason to
/// one of them once more.
fn reason(old: &str) -> String {
    let old = old.strip_suffix(": address not allowed").unwrap_or(old);
    match old.strip_prefix("address not allowed: ") {
        Some(what) => format!("address {what} is not allowed"),
        None => old.to_owned(),
    }
}

#[test]
fn address() {
    let net = net(&[]);
    let rules = net.rules();
    let cases = cases!("address");
    for case in &cases {
        let (input, output) = (&case["input"], &case["output"]);
        if let Some(port) = input.get("port") {
            let allowed = rules.literal(Reach::Strict, "8.8.8.8", text(port)).is_ok();
            assert_eq!(output["strict_allows"], allowed, "{case}");
            continue;
        }
        if let Some(resolved) = input.get("resolved") {
            let from: Vec<IpAddr> = list(resolved).into_iter().map(ip).collect();
            let order: Vec<_> = interleave(&from)
                .iter()
                .map(|a| a.to_canonical().to_string())
                .collect();
            assert_eq!(output["tried_in_order"], serde_json::json!(order), "{case}");
            continue;
        }
        let host = text(input);
        let found = host_ip(host);
        match (&output["address"], found) {
            (Value::Null, None) => {}
            (want, Some(found)) => {
                assert_eq!(ip(text(want)).to_canonical(), found, "{case}");
                assert_eq!(
                    output["forbidden"],
                    !rules.allows(Reach::Guard, found),
                    "{case}"
                );
                assert_eq!(
                    output["strict"],
                    !rules.allows(Reach::Strict, found),
                    "{case}"
                );
            }
            _ => panic!("{case}: {found:?}"),
        }
        let refused = rules
            .literal(Reach::Guard, host, "")
            .err()
            .map(|e| e.to_string());
        if matches!(host, "" | ".") {
            // Was let through here and failed later
            assert!(refused.is_some(), "{case}");
        } else {
            let want = output["check_literal"].as_str().map(|old| {
                // The spelling of the address, not its bytes
                let what = old
                    .strip_prefix("address ")
                    .unwrap()
                    .strip_suffix(" is not allowed");
                let what = what.unwrap();
                let what = host_ip(what).map_or(what.to_owned(), |ip| ip.to_string());
                format!("address {what} is not allowed")
            });
            assert_eq!(refused, want, "{case}");
        }
    }
    println!("{} cases", cases.len());
    assert_eq!(cases.len(), 146);
}

fn names(v: &Value) -> Vec<(&str, Vec<&str>)> {
    v.as_object()
        .unwrap()
        .iter()
        .map(|(name, l)| (name.as_str(), list(l)))
        .collect()
}

fn net_of(names: &[(&str, Vec<&str>)]) -> crate::Net {
    let names: Vec<_> = names.iter().map(|(n, l)| (*n, l.as_slice())).collect();
    net(&names)
}

#[tokio::test]
async fn address_resolve() {
    let cases = cases!("address-resolve");
    let names = names(&cases[0]["input"]["names"]);
    let net = net_of(&names);
    for case in &cases[1..] {
        let (input, output) = (&case["input"], &case["output"]);
        let (host, port) = (text(&input["host"]), text(&input["port"]));
        let reach = match text(&input["rule"]) {
            "guard" => Reach::Guard,
            "strict except lan.example" if matches!(host, "lan.example" | "192.168.1.20") => {
                Reach::Guard
            }
            _ => Reach::Strict,
        };
        let literal = net
            .rules()
            .literal(reach, host, port)
            .err()
            .map(|e| e.to_string());
        assert_eq!(
            literal,
            output["check_literal"].as_str().map(reason),
            "{case}"
        );
        match (
            net.rules().resolve(reach, host, port).await,
            output.get("error"),
        ) {
            (Ok(found), None) => {
                let found: Vec<_> = found.iter().map(IpAddr::to_string).collect();
                assert_eq!(output["addresses"], serde_json::json!(found), "{case}");
            }
            (Err(ErrorKind::NotResolved), Some(e)) => {
                assert_eq!(text(e), format!("lookup {host}: no such host"), "{case}");
            }
            // One of several: any of them is a reason
            (Err(ErrorKind::AddressNotAllowed(what)), Some(_)) if host == "two.example" => {
                assert!(matches!(what.as_str(), "127.0.0.1" | "::1"), "{case}");
            }
            (Err(e), Some(want)) => assert_eq!(e.to_string(), reason(text(want)), "{case}"),
            (got, _) => panic!("{case}: {got:?}"),
        }
    }
    println!("{} cases", cases.len());
    assert_eq!(cases.len(), 79);
}

/// What a proxy is asked for, byte by byte.
#[tokio::test]
async fn proxy_route() {
    let table = cases!("address-resolve");
    let names = names(&table[0]["input"]["names"]);
    let http = Server::start(|mut visit| async move {
        visit.request().await?;
        visit
            .say("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
    })
    .await;
    let socks = Server::socks_proxy(None).await;
    let cases = cases!("proxy-route");
    for case in &cases {
        let (input, output) = (&case["input"], &case["output"]);
        if let Some(address) = input.get("socks_address") {
            let hex = |b: Vec<u8>| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
            let address = text(address);
            let split = address.rsplit_once(':').unwrap();
            let host = split.0.trim_matches(|c| c == '[' || c == ']');
            match split.1.parse() {
                Ok(port) if address != "::1" => {
                    assert_eq!(
                        text(output),
                        hex(socks_address(host, port).unwrap()),
                        "{case}"
                    );
                }
                // Not a port: 1.5.1 sent some other number
                _ => assert!(matches!(address, "::1" | "h:99999" | "h:x"), "{case}"),
            }
            continue;
        }
        let proxy = text(&input["proxy"])
            .replace("127.0.0.1:18081", &http.at.to_string())
            .replace("127.0.0.1:18082", &socks.at.to_string());
        let net = net_of(&names);
        let checked = profile(&proxy).and_then(|p| {
            crate::Proxy::new(p.kind, &p.host, p.port, &p.user, &p.password).map(|_| p)
        });
        let profile = match checked {
            Ok(profile) => profile,
            Err(e) => {
                assert_eq!(output["refused"], e.to_string(), "{case}");
                continue;
            }
        };
        net.set_proxies(all_through(profile));
        let url = text(&input["url"]);
        let request = match text(&input["rule"]) {
            "none" => get(url, OPEN),
            "guard" => get(url, GUARDED),
            _ => get_strict(url),
        };
        let answer = net
            .send(&request.header("User-Agent", "test").unwrap())
            .await;
        let asked = [http.seen(), socks.seen()].concat();
        let want: Vec<&str> = output["asked"]
            .as_array()
            .map_or(vec![], |_| list(&output["asked"]));
        if want.is_empty() {
            assert!(asked.is_empty(), "{case}: {asked:?}");
        } else {
            assert_eq!(asked.len(), 1, "{case}");
            // The first line of a SOCKS5 note is the target in words
            let skip = usize::from(want[0].starts_with("05"));
            assert_eq!(
                asked[0].lines().skip(skip).collect::<Vec<_>>(),
                want,
                "{case}"
            );
        }
        match answer {
            Ok(answer) => assert_eq!(output["status"], answer.status.as_u16(), "{case}"),
            Err(e) => {
                let want = text(&output["error"]);
                let same = match e.kind() {
                    ErrorKind::NotResolved => want == format!("lookup {}: no such host", e.host()),
                    // Was the text the proxy sent
                    ErrorKind::TunnelRefused { status: 403, .. } if want == "Forbidden" => true,
                    kind => kind.to_string() == reason(want).replace("a checked", "this"),
                };
                assert!(same, "{case}: {e}");
            }
        }
    }
    println!("{} cases", cases.len());
    assert_eq!(cases.len(), 286);
}

fn profiles(settings: &Value) -> Proxies {
    let profile = |p: &Value| Profile {
        id: text(&p["id"]).into(),
        name: text(&p["name"]).into(),
        kind: match (text(&p["type"]), p["remote_dns"].as_bool().unwrap()) {
            ("socks5", true) => ProxyKind::Socks5RemoteDns,
            ("socks5", false) => ProxyKind::Socks5,
            _ => ProxyKind::Http,
        },
        host: text(&p["host"]).into(),
        port: p["port"].as_u64().unwrap().try_into().unwrap(),
        user: text(&p["user"]).into(),
        // The passwords the generator stored
        password: if p["id"] == "a" {
            "p:w".into()
        } else {
            String::new()
        },
        sites: text(&p["sites"]).into(),
        no_proxy: text(&p["no_proxy"]).into(),
        for_users: p["for_users"].as_bool().unwrap(),
    };
    Proxies {
        profiles: settings["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(profile)
            .collect(),
        default: text(&settings["url_default"]).into(),
        notifications: text(&settings["notify_profile"]).into(),
        required_for_users: settings["require_for_users"].as_bool().unwrap(),
    }
}

#[tokio::test]
async fn proxy_choice() {
    let cases = cases!("proxy-choice");
    let mut proxies = Proxies::default();
    for case in &cases {
        let (input, output) = (&case["input"], &case["output"]);
        if input.get("proxy").is_some() {
            proxies = profiles(&output["stored"]);
            continue;
        }
        let url = text(&input["url"]);
        let admin = input["admin"].as_bool().unwrap();
        match proxies.choose(text(&input["choice"]), url.as_bytes(), admin) {
            Ok(profile) => {
                assert_eq!(
                    output["profile"].as_str(),
                    profile.map(|p| p.id.as_str()),
                    "{case}"
                );
                let proxy = profile.map(|p| {
                    crate::Proxy::new(p.kind, &p.host, p.port, &p.user, &p.password)
                        .unwrap()
                        .url()
                });
                assert_eq!(text(&output["url"]), proxy.unwrap_or_default(), "{case}");
            }
            Err(e) => assert_eq!(text(&case["error"]), e.to_string(), "{case}"),
        }
    }
    println!("{} cases", cases.len());
    assert_eq!(cases.len(), 179);
}

#[test]
fn host_list() {
    let cases = cases!("host-list");
    for case in &cases {
        let input = &case["input"];
        let got = host_in_list(text(&input["url"]), text(&input["list"]));
        assert_eq!(case["output"], got, "{case}");
    }
    println!("{} cases", cases.len());
    // Ranges are read as before
    for (block, inside, outside) in [
        ("10.0.0.0/8", "::ffff:10.1.2.3", "11.0.0.1"),
        ("0.0.0.0/0", "8.8.8.8", "::1"),
        ("::/0", "2001:db8::1", "8.8.8.8"),
        ("::ffff:10.0.0.0/104", "10.1.2.3", "11.0.0.1"),
        ("1.2.3.4/32", "1.2.3.4", "1.2.3.5"),
        ("fd00::1/128", "fd00::1", "fd00::2"),
    ] {
        let block = Block::parse(block).unwrap();
        assert!(
            block.contains(ip(inside)) && !block.contains(ip(outside)),
            "{inside}"
        );
    }
    for bad in [
        "10.0.0.0",
        "10.0.0.0/33",
        "10.0.0.0/+8",
        "10.0.0.0/",
        "::/129",
        "x/8",
        "010.0.0.0/8",
    ] {
        assert!(Block::parse(bad).is_none(), "{bad}");
    }
}

#[test]
fn tracker_address() {
    let net = net(&[]);
    let cases = cases!("tracker-address");
    for case in &cases {
        let (input, output) = (text(&case["input"]), &case["output"]);
        let valid = output["valid"].is_null();
        assert_eq!(tracker_is_valid(input), valid, "{case}");
        let allowed = match net.check_tracker(input) {
            Ok(()) => None,
            Err(TrackerProblem::Invalid) => Some("Not a valid tracker address"),
            Err(TrackerProblem::NotAllowed) => Some("not allowed"),
        };
        match (allowed, output["allowed"].as_str()) {
            (None, None) => {}
            (Some("not allowed"), Some(old)) if old != "Not a valid tracker address" => {}
            (got, want) => assert_eq!(got, want, "{case}"),
        }
        assert_eq!(
            net.is_public_tracker(input),
            output["public"].as_bool().unwrap(),
            "{case}"
        );
    }
    println!("{} cases", cases.len());
    assert_eq!(cases.len(), 46);
    let long = |n: usize| format!("http://t.example/{}", "a".repeat(n - 17));
    assert!(tracker_is_valid(&long(512)) && !tracker_is_valid(&long(513)));
}

/// Who may reach what, and through which proxy.
#[tokio::test]
async fn who_may_reach_what() {
    let admin = Caller::Session { admin: true };
    let others = [
        Caller::Session { admin: false },
        Caller::Program { admin: true },
        Caller::Program { admin: false },
        Caller::System,
    ];
    let download = || Purpose::Download {
        proxy: String::new(),
    };
    for purpose in [download(), Purpose::Page] {
        assert_eq!(purpose.reach(admin, "h"), Reach::Open);
        for other in others {
            assert_eq!(purpose.reach(other, "h"), Reach::Guard, "{other:?}");
        }
    }
    // The owner of a channel decides, whoever triggers it
    assert_eq!(
        Purpose::Notification.reach(Caller::Program { admin: true }, "h"),
        Reach::Open
    );
    assert_eq!(
        Purpose::Notification.reach(Caller::Program { admin: false }, "h"),
        Reach::Guard
    );
    assert_eq!(
        Purpose::Notification.reach(Caller::System, "h"),
        Reach::Guard
    );
    let trusted = Purpose::SearchTorrent {
        trusted_host: Some("Nas2.lan".into()),
    };
    // An administrator changes nothing about what others chose
    for caller in others.into_iter().chain([admin]) {
        assert_eq!(Purpose::Search.reach(caller, "h"), Reach::Guard);
        assert_eq!(Purpose::Plugin.reach(caller, "h"), Reach::Strict);
        assert_eq!(
            Purpose::Certificate { proxy: None }.reach(caller, "h"),
            Reach::Strict
        );
        assert_eq!(trusted.reach(caller, "nas2.LAN"), Reach::Guard);
        assert_eq!(trusted.reach(caller, "other"), Reach::Strict);
        assert_eq!(
            Purpose::SearchTorrent { trusted_host: None }.reach(caller, "nas2.lan"),
            Reach::Strict
        );
    }

    let about = |url: &str| Purpose::Hoster {
        about: Some(ShareLink {
            url: url.into(),
            proxy: String::new(),
        }),
    };
    assert_eq!(
        format!("{:?}", about("https://me:S3cret@share.example/x")),
        "Hoster { about: Some(a link with the proxy \"\") }"
    );

    // The proxy: a regular user's rules for a search, also for an administrator
    let net = net(&[("h.example", &["93.184.216.34"])]);
    net.set_proxies(Proxies {
        required_for_users: true,
        ..Proxies::default()
    });
    let blocked = ErrorKind::Proxy(crate::ProxyProblem::Required);
    for (caller, purpose, allowed) in [
        (admin, download(), true),
        (Caller::Program { admin: true }, download(), true),
        (Caller::Program { admin: false }, download(), false),
        (admin, Purpose::Search, false),
        (admin, Purpose::Plugin, false),
        (admin, Purpose::Certificate { proxy: None }, false),
        (
            admin,
            Purpose::Certificate {
                proxy: Some("none".into()),
            },
            true,
        ),
        (
            Caller::Program { admin: false },
            Purpose::Certificate {
                proxy: Some("none".into()),
            },
            false,
        ),
        (Caller::System, Purpose::Project, true),
        (Caller::System, Purpose::Hoster { about: None }, true),
        (admin, about("https://share.example/x"), true),
        (
            Caller::Program { admin: false },
            about("https://share.example/x"),
            false,
        ),
    ] {
        let target = net.target(caller, &purpose, "http://h.example/").await;
        match target {
            Ok(_) => assert!(allowed, "{caller:?} {purpose:?}"),
            Err(e) => assert!(
                !allowed && *e.kind() == blocked,
                "{caller:?} {purpose:?} {e}"
            ),
        }
        let sent = Request::get("http://h.example/", caller, purpose).unwrap();
        let sent = net
            .send(&sent.timeout(std::time::Duration::from_millis(50)))
            .await;
        assert_eq!(*sent.unwrap_err().kind() == blocked, !allowed, "{caller:?}");
    }
}
