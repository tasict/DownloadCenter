//! The file of known hosts, and what is trusted because of it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::Ordering;

use dcd_engine::{Add, code};
use serde_json::json;

use super::fake::{Fake, failed, small};
use super::ssh::{Silent, Ssh, host_key};
use super::world::{Rig, Scratch, Setup, add, check, noise, run};
use crate::hosts::{Host, KnownHosts};
use crate::route::numbered;
use crate::wire::HostKey;

fn shown(name: &str, key: &str) -> HostKey {
    let (kind, key) = key.split_once(' ').unwrap();
    HostKey {
        known: false,
        name: name.to_owned(),
        kind: kind.to_owned(),
        key: key.to_owned(),
    }
}

/// OpenSSH's own output for `ssh-keygen -H`, with the salt and the hash of it.
fn hashed(name: &str) -> String {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use ring::hmac;
    let salt = [7; 20];
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &salt);
    let hash = hmac::sign(&key, name.as_bytes());
    let text = |bytes: &[u8]| STANDARD.encode(bytes);
    format!("|1|{}|{}", text(&salt), text(hash.as_ref()))
}

#[test]
fn looking_up() {
    run(async {
        let folder = Scratch::new();
        let path = folder.join("known");
        let key = host_key;
        let lines = [
            "# a comment".to_owned(),
            format!("one.example {}", key(1)),
            format!("two.example,three.example,192.0.2.7 {} me@pc", key(2)),
            format!("[one.example]:2222 {}", key(3)),
            format!("{} {}", hashed("four.example"), key(4)),
            format!("{} {}", hashed("[four.example]:2222"), key(5)),
            "one.example ssh-ed25519".to_owned(),
            "one.example ssh-ed25519 %%%%".to_owned(),
            "one.example 1024 35 1234567".to_owned(),
            format!("@revoked one.example {}", key(6)),
            format!("  UPPER.example\t{}  ", key(7)),
            format!("one.example {}", key(1)),
            format!("one.example {}", key(8)),
        ];
        fs::write(&path, lines.join("\n")).unwrap();
        let hosts = KnownHosts::new(path.clone());
        let none: &[u8] = &[];
        for (url, seeds) in [
            ("sftp://one.example/f", &[1, 8][..]),
            ("scp://one.example:22/f", &[1, 8]),
            // Those with the port come first
            ("sftp://one.example:2222/f", &[3, 1, 8]),
            ("sftp://ONE.example/f", &[1, 8]),
            ("sftp://three.example/f", &[2]),
            ("sftp://3221225991/f", &[2]),
            ("sftp://four.example/f", &[4]),
            ("sftp://Four.Example:2222/f", &[5, 4]),
            ("sftp://upper.example/f", &[7]),
            ("sftp://five.example/f", none),
            ("sftp://example/f", none),
        ] {
            let host = Host::of(url).unwrap();
            let expected: Vec<_> = seeds.iter().map(|seed| key(*seed)).collect();
            assert_eq!(hosts.keys(&host).await, expected, "{url}");
        }
        // One that is not there knows nobody
        let missing = KnownHosts::new(folder.join("none"));
        assert!(
            missing
                .keys(&Host::of("sftp://a/").unwrap())
                .await
                .is_empty()
        );
        assert!(!folder.join("none").exists());
        Some(())
    });
}

#[test]
fn learning() {
    run(async {
        let folder = Scratch::new();
        let path = folder.join("known");
        let hosts = KnownHosts::new(path.clone());
        let text = || fs::read_to_string(&path).unwrap();
        let host = |url: &str| Host::of(url).unwrap();
        let (one, two) = (host_key(1), host_key(2));

        let new = host("sftp://NAS.example/f");
        let keys = hosts.learn(&new, &shown("NAS.example", &one)).await;
        assert_eq!(keys, std::slice::from_ref(&one));
        assert_eq!(text(), format!("NAS.example {one}\n"));
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // Somebody else was faster: nothing is added, and the keys that were
        // there are what counts
        let keys = hosts.learn(&new, &shown("NAS.example", &two)).await;
        assert_eq!(keys, std::slice::from_ref(&one));
        // One that is known for every port, or under the name libcurl has for it
        for (url, name) in [
            ("sftp://nas.example:2222/f", "nas.example"),
            ("sftp://other.example/f", "NAS.example"),
        ] {
            let keys = hosts.learn(&host(url), &shown(name, &two)).await;
            assert_eq!(keys, std::slice::from_ref(&one), "{url}");
        }
        // Of whatever type
        let keys = hosts.learn(&new, &shown("NAS.example", ELLIPTIC)).await;
        assert_eq!(keys, std::slice::from_ref(&one));
        assert_eq!(text(), format!("NAS.example {one}\n"));

        // Another port, after a line without an end
        fs::write(&path, "# mine").unwrap();
        let ported = host("scp://[2001:DB8::1]:2222/f");
        hosts.learn(&ported, &shown("2001:db8::1", &two)).await;
        assert_eq!(text(), format!("# mine\n[2001:db8::1]:2222 {two}\n"));
        assert_eq!(hosts.keys(&ported).await, [two]);
        Some(())
    });
}

/// Names that would be more than a word in the file are nobody's.
#[test]
fn names_that_are_none() {
    for url in [
        "sftp:///f",
        "sftp://a%20b/f",
        "sftp://a%0ab/f",
        "sftp://a,b/f",
        "nonsense",
    ] {
        assert_eq!(Host::of(url), None, "{url}");
    }
}

/// A download from a server that nobody knows, from the same one, and from one
/// that has another key now.
#[test]
fn a_server_is_known_again() {
    run(async {
        let data = noise(300_000, 90);
        let ssh = Ssh::start(data.clone(), Silent::Never).await;
        let rig = Rig::start(Setup::default()).await?;
        let known = rig.home.join("ssh_known_hosts");
        let dir = Scratch::new();
        let task = |id: &str, scheme: &str| Add {
            user: "u".into(),
            password: "p".into(),
            out: id.into(),
            ..add(id, ssh.url(scheme), &dir)
        };
        rig.run(task("first", "sftp")).await;
        rig.complete("first").await;
        check(dir.join("first"), &data);
        let line = format!("[127.0.0.1]:{} {}\n", ssh.at.port(), host_key(3));
        assert_eq!(fs::read_to_string(&known).unwrap(), line);
        rig.run(task("second", "scp")).await;
        rig.complete("second").await;
        check(dir.join("second"), &data);
        assert_eq!(fs::read_to_string(&known).unwrap(), line);
        rig.engine.stop().await;

        // libcurl has no connection to it any more
        ssh.key.store(4, Ordering::SeqCst);
        let rig = Rig::start(Setup {
            home: Some(Scratch::at(&*rig.home)),
            ..Setup::default()
        })
        .await?;
        for (id, scheme) in [("third", "sftp"), ("fourth", "scp")] {
            rig.run(task(id, scheme)).await;
            let expected = (
                code::HOST_KEY.into(),
                "the server's host key changed".into(),
            );
            assert_eq!(rig.error(id).await, expected);
            assert!(!dir.join(id).exists());
        }
        assert_eq!(fs::read_to_string(&known).unwrap(), line);
        Some(())
    });
}

/// A key of the type a server does not have.
const ELLIPTIC: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBFOCUiFsPZ1dQ5pObY4p9SM/EfOyRRTVtgqgttSSNKtBwyvOoV++XW0uqjakZFLxJUzDcehENx4lH/uuxYrlmak=";

/// A server that was known by a key of another type is not met for the first
/// time: it is refused, and one that still has one of its keys is not.
#[test]
fn another_type_of_key() {
    run(async {
        let data = noise(300_000, 91);
        let ssh = Ssh::start(data.clone(), Silent::Never).await;
        for (id, also, is_known) in [("one", None, false), ("two", Some(host_key(3)), true)] {
            let home = Scratch::new();
            let known = home.join("ssh_known_hosts");
            let name = format!("[127.0.0.1]:{}", ssh.at.port());
            let mut text = format!("{name} {ELLIPTIC}\n");
            if let Some(key) = also {
                text += &format!("{name} {key}\n");
            }
            fs::write(&known, &text).unwrap();
            let rig = Rig::start(Setup {
                home: Some(home),
                ..Setup::default()
            })
            .await?;
            let dir = Scratch::new();
            rig.run(Add {
                user: "u".into(),
                password: "p".into(),
                out: id.into(),
                ..add(id, ssh.url("sftp"), &dir)
            })
            .await;
            if is_known {
                rig.complete(id).await;
                check(dir.join(id), &data);
            } else {
                let expected = (
                    code::HOST_KEY.into(),
                    "the server's host key changed".into(),
                );
                assert_eq!(rig.error(id).await, expected);
                assert!(!dir.join(id).exists());
            }
            assert_eq!(fs::read_to_string(&known).unwrap(), text);
        }
        Some(())
    });
}

/// Whatever dc-dl says about a key it does not know: once one is recorded no
/// other is trusted.
#[test]
fn nothing_is_learned_beside_a_known_key() {
    run(async {
        let new = host_key(1);
        let (kind, key) = new.split_once(' ').unwrap();
        let answer = json!({"host_key": {"known": false, "name": "h.example", "type": kind,
            "key": key}});
        let fake = Fake::start(move |_, _| failed(answer.clone()));
        let home = Scratch::new();
        let known = home.join("ssh_known_hosts");
        let text = format!("h.example {ELLIPTIC}\n");
        fs::write(&known, &text).unwrap();
        let rig = Rig::start(Setup {
            fake: Some(fake),
            home: Some(home),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        rig.run(add("k", "sftp://h.example/f", &dir)).await;
        assert_eq!(rig.error("k").await.0, code::HOST_KEY);
        assert_eq!(rig.fake.as_ref()?.requests().len(), 1);
        assert_eq!(fs::read_to_string(&known).unwrap(), text);
        Some(())
    });
}

/// dc-dl never finds a key it was sent, which cannot be: it is asked twice at
/// most.
#[test]
fn a_key_is_learned_once() {
    run(async {
        let (one, two) = (host_key(1), host_key(2));
        for shown in [[&one, &two], [&one, &one]] {
            let answers = shown.map(|key| {
                let (kind, key) = key.split_once(' ').unwrap();
                json!({"host_key": {"known": false, "name": "h.example", "type": kind,
                    "key": key}})
            });
            let fake = Fake::start(move |number, _| match answers.get(number) {
                Some(answer) => failed(answer.clone()),
                None => small("data"),
            });
            let rig = Rig::start(Setup {
                fake: Some(fake),
                ..Setup::default()
            })
            .await?;
            let dir = Scratch::new();
            rig.run(add("k", "sftp://h.example/f", &dir)).await;
            if shown[0] == shown[1] {
                // It has it, so nothing it says is believed any more
                rig.wait("k", dcd_engine::State::Paused).await;
            } else {
                assert_eq!(rig.error("k").await.0, code::HOST_KEY);
            }
            let requests = rig.fake.as_ref()?.requests();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[0]["host_keys"], json!([]));
            assert_eq!(requests[1]["host_keys"], json!([one]));
        }
        Some(())
    });
}

/// The name of an interface becomes its number, and nothing else changes.
#[test]
fn names_of_interfaces() {
    let index = fs::read_to_string("/sys/class/net/lo/ifindex").unwrap();
    let index = index.trim();
    for (url, there) in [
        ("http://[fe80::1%25lo]/f", true),
        ("http://[fe80::1%lo]:80/f", true),
        ("sftp://u:p%40w@[fe80::1%25lo]:22/f?q=[a%25lo]", true),
        ("http://[fe80::1%25nobody0]/", false),
        ("http://[fe80::1%251]/", false),
        ("http://[fe80::1%25../lo]/", false),
        ("http://[fe80::1%25..]/", false),
        ("http://[fe80::1]/a%25lo]", false),
        ("http://h.example/[fe80::1%25lo]", false),
        ("http://h.example", false),
    ] {
        let expected = there.then(|| {
            let url = url.replacen("%25lo]", &format!("%25{index}]"), 1);
            url.replacen("%lo]", &format!("%25{index}]"), 1)
        });
        assert_eq!(numbered(url), expected, "{url}");
    }
}
