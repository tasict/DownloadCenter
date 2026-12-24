//! Certificates: which are trusted, what the errors say, and those that servers
//! forget to send.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dcd_engine::{Add, code};
use dcd_net::{Certificate, Profile, Proxies, Proxy, ProxyKind};

use super::pki::{EXPIRED, Node, VALID, pkcs7};
use super::world::{File, FileServer, Rig, Scratch, Setup, add, check, net, noise, run};
use crate::issuers::{Fetch, Issuers};

const UNTRUSTED: &str = "The certificate of 127.0.0.1 cannot be verified: the server does not send its complete certificate chain, or its certificate authority is not trusted";
const FETCHED: &str = "The server 127.0.0.1 does not send its complete certificate chain; the missing certificate was fetched from its certificate authority";
const INTER: &str = "http://ca.example/inter.crt";

type Asked = Arc<Mutex<Vec<String>>>;

/// Answers for these addresses, and what was asked for.
fn offers(list: &[(&str, Vec<u8>)]) -> (Fetch, Asked) {
    let list: Vec<(String, Vec<u8>)> = list
        .iter()
        .map(|(url, data)| ((*url).to_owned(), data.clone()))
        .collect();
    let asked = Asked::default();
    let log = asked.clone();
    let fetch: Fetch = Arc::new(move |url, _| {
        let found = list.iter().find(|(u, _)| *u == url);
        let found = found.map(|(_, data)| data.clone());
        log.lock().unwrap().push(url);
        Box::pin(std::future::ready(found))
    });
    (fetch, asked)
}

async fn trusting(root: &Node, offered: &[(&str, Vec<u8>)]) -> Option<(Rig, Asked)> {
    let (fetch, asked) = offers(offered);
    let rig = Rig::start(Setup {
        authorities: Some(root.pem()),
        issuers: Some(fetch),
        ..Setup::default()
    })
    .await?;
    Some((rig, asked))
}

async fn serving(node: &Node, data: &[u8]) -> FileServer {
    let file = File {
        data: Arc::new(data.to_vec()),
        ranges: true,
        ..File::default()
    };
    FileServer::https(node.alone(), file).await
}

#[test]
fn an_issuer_is_fetched() {
    run(async {
        let root = Node::authority("Root", None, "");
        let inter = Node::authority("Inter", Some(&root), "");
        let leaf = Node::server(&inter, INTER, None, VALID);
        let data = noise(3 << 20, 30);
        let server = serving(&leaf, &data).await;
        let (rig, asked) = trusting(&root, &[(INTER, inter.der.clone())]).await?;
        let dir = Scratch::new();
        rig.run(add("a1", server.url("/f.bin"), &dir)).await;
        rig.complete("a1").await;
        check(dir.join("f.bin"), &data);
        assert_eq!(*asked.lock().unwrap(), [INTER]);
        assert_eq!(rig.logs(), [FETCHED]);
        // The next one to this host has it from the start
        rig.run(add("a2", server.url("/g.bin"), &dir)).await;
        rig.complete("a2").await;
        assert_eq!(asked.lock().unwrap().len(), 1);
        assert_eq!(rig.logs().len(), 1);
        Some(())
    });
}

#[test]
fn two_are_missing() {
    run(async {
        let root = Node::authority("Root", None, "");
        let one = Node::authority("Inter 1", Some(&root), "");
        let two = Node::authority("Inter 2", Some(&one), "http://ca.example/i1.crt");
        let leaf = Node::server(&two, "http://ca.example/i2.p7c", None, VALID);
        let server = serving(&leaf, b"two levels").await;
        let (rig, asked) = trusting(
            &root,
            &[
                ("http://ca.example/i2.p7c", pkcs7(&[&two])),
                ("http://ca.example/i1.crt", one.pem().into()),
            ],
        )
        .await?;
        let dir = Scratch::new();
        rig.run(add("t1", server.url("/f.bin"), &dir)).await;
        rig.complete("t1").await;
        check(dir.join("f.bin"), b"two levels");
        assert_eq!(asked.lock().unwrap().len(), 2);
        assert_eq!(rig.logs(), [FETCHED]);
        Some(())
    });
}

/// What was fetched completes a chain and is never the end of one.
#[test]
fn a_chain_of_an_attacker() {
    run(async {
        let root = Node::authority("Root", None, "");
        let evil = Node::authority("Root", None, "");
        let fake = Node::authority("Inter", Some(&evil), "http://evil.example/root.crt");
        let leaf = Node::server(&fake, "http://evil.example/inter.crt", None, VALID);
        let server = serving(&leaf, b"x").await;
        let (rig, asked) = trusting(
            &root,
            &[
                ("http://evil.example/inter.crt", fake.der.clone()),
                ("http://evil.example/root.crt", evil.der.clone()),
            ],
        )
        .await?;
        let dir = Scratch::new();
        rig.run(add("f1", server.url("/f.bin"), &dir)).await;
        let (code, message) = rig.error("f1").await;
        assert_eq!(code, code::UNKNOWN);
        let refused = "The certificate of 127.0.0.1 cannot be verified";
        assert!(message.starts_with(refused), "{message}");
        assert!(!asked.lock().unwrap().is_empty());

        let own = Node::authority("Self", None, "");
        let leaf = Node::server(&own, "http://evil.example/self.crt", None, VALID);
        let server = serving(&leaf, b"x").await;
        let offered = [("http://evil.example/self.crt", own.der.clone())];
        let (rig, _) = trusting(&root, &offered).await?;
        rig.run(add("f2", server.url("/f.bin"), &dir)).await;
        let (_, message) = rig.error("f2").await;
        assert!(message.starts_with(refused), "{message}");
        assert!(dir.names().is_empty());
        Some(())
    });
}

/// A complete chain is not enough.
#[test]
fn the_other_checks_stay() {
    run(async {
        let root = Node::authority("Root", None, "");
        let inter = Node::authority("Inter", Some(&root), "");
        let old = serving(&Node::server(&inter, INTER, None, EXPIRED), b"x").await;
        let other = Node::server(&inter, INTER, Some("other.example"), VALID);
        let other = serving(&other, b"x").await;
        let (rig, asked) = trusting(&root, &[(INTER, inter.der.clone())]).await?;
        let dir = Scratch::new();
        rig.run(add("x1", old.url("/f.bin"), &dir)).await;
        assert_eq!(
            rig.error("x1").await.1,
            "The certificate of 127.0.0.1 has expired or is not valid yet; check the NAS's date and time"
        );
        assert_eq!(asked.lock().unwrap().len(), 1);
        rig.run(add("x2", other.url("/f.bin"), &dir)).await;
        assert_eq!(
            rig.error("x2").await.1,
            "The certificate of 127.0.0.1 was issued for another host name"
        );
        Some(())
    });
}

#[test]
fn skipping_the_check() {
    run(async {
        let root = Node::authority("Root", None, "");
        let unknown = Node::authority("Unknown", None, "");
        let own = serving(&Node::server(&unknown, INTER, None, VALID), b"own").await;
        let old = serving(&Node::server(&root, "", None, EXPIRED), b"old").await;
        let name = Node::server(&root, "", Some("other.example"), VALID);
        let name = serving(&name, b"name").await;
        let (rig, asked) = trusting(&root, &[]).await?;
        for (id, server, data) in [
            ("own", &own, "own"),
            ("old", &old, "old"),
            ("name", &name, "name"),
        ] {
            let dir = Scratch::new();
            rig.run(Add {
                skip_cert_check: true,
                ..add(id, server.url("/f.bin"), &dir)
            })
            .await;
            rig.complete(id).await;
            check(dir.join("f.bin"), data.as_bytes());
        }
        assert!(asked.lock().unwrap().is_empty());
        // The connection that was not checked is still open. It is not for
        // tasks that want the check
        let dir = Scratch::new();
        rig.run(add("v1", own.url("/f.bin"), &dir)).await;
        assert_eq!(rig.error("v1").await.1, UNTRUSTED);
        Some(())
    });
}

/// dc-dl trusts whom dcd trusts, and nobody else: it gets the list from there.
#[test]
fn trusted_authorities() {
    run(async {
        let listed = Node::authority("Listed", None, "");
        let unknown = Node::authority("Unknown", None, "");
        let rig = Rig::start(Setup {
            authorities: Some(listed.pem()),
            ..Setup::default()
        })
        .await?;
        let dir = Scratch::new();
        for (id, authority, good) in [("listed", &listed, true), ("unknown", &unknown, false)] {
            let server = serving(&Node::server(authority, "", None, VALID), b"tls").await;
            rig.run(add(id, server.url(&format!("/{id}")), &dir)).await;
            if good {
                rig.complete(id).await;
                check(dir.join(id), b"tls");
            } else {
                let expected = (code::UNKNOWN.into(), UNTRUSTED.into());
                assert_eq!(rig.error(id).await, expected, "{id}");
            }
        }
        // Nobody can change it once it is written
        let names = fs::read_dir(rig.home.join("run")).unwrap();
        let mut names: Vec<_> = names.map(|e| e.unwrap().file_name()).collect();
        names.retain(|name| name != "dc-dl.view");
        assert_eq!(names, ["dc-dl.pid"]);
        Some(())
    });
}

// Without dc-dl

fn answering(count: &Arc<AtomicUsize>, answer: Vec<u8>) -> Issuers {
    let count = count.clone();
    Issuers::with(Arc::new(move |_, _| {
        count.fetch_add(1, Ordering::SeqCst);
        let answer = answer.clone();
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Some(answer)
        })
    }))
}

#[test]
fn an_issuer_must_have_signed() {
    run(async {
        let root = Node::authority("Root", None, "");
        let inter = Node::authority("Inter", Some(&root), "");
        let namesake = Node::authority("Inter", Some(&root), "");
        let leaf = Node::server(&inter, INTER, None, VALID);
        let missing = leaf.missing(INTER);
        let count = Arc::new(AtomicUsize::new(0));
        let issuers = answering(&count, namesake.der.clone());
        assert!(!issuers.complete("dl.example", &missing, None).await);
        // An address that gave nothing useful is not asked again at once
        assert!(!issuers.complete("dl.example", &missing, None).await);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(issuers.for_host("dl.example").is_empty());

        // Neither is one that would need a certificate, or a password
        let count = Arc::new(AtomicUsize::new(0));
        let issuers = answering(&count, inter.der.clone());
        for url in [
            "https://ca.example/inter.crt",
            "ftp://ca.example/inter.crt",
            "http://user:pw@ca.example/inter.crt",
        ] {
            assert!(
                !issuers
                    .complete("dl.example", &leaf.missing(url), None)
                    .await
            );
        }
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(issuers.complete("DL.example", &missing, None).await);
        assert_eq!(issuers.for_host("dl.EXAMPLE").len(), 1);
        Some(())
    });
}

#[test]
fn an_issuer_is_fetched_once() {
    run(async {
        let root = Node::authority("Root", None, "");
        let inter = Node::authority("Inter", Some(&root), "");
        let missing = Node::server(&inter, INTER, None, VALID).missing(INTER);
        let count = Arc::new(AtomicUsize::new(0));
        let issuers = answering(&count, inter.der.clone());
        let all = tokio::join!(
            issuers.complete("dl.example", &missing, None),
            issuers.complete("dl.example", &missing, None),
            issuers.complete("dl.example", &missing, None),
            issuers.complete("dl.example", &missing, None),
        );
        assert_eq!(all, (true, true, true, true));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let (_, searches, _) = issuers.counts();
        assert_eq!(searches, 0);
        Some(())
    });
}

/// Certificates are fetched from public addresses only.
#[test]
fn issuers_on_private_addresses() {
    run(async {
        let root = Node::authority("Root", None, "");
        let inter = Node::authority("Inter", Some(&root), "");
        let leaf = Node::server(&inter, INTER, None, VALID);
        let private = net(&[("lan.example", &["192.168.1.1"])]);
        let issuers = Issuers::new(private);
        let begun = std::time::Instant::now();
        for url in [
            "http://192.168.1.1/ca.crt",
            "http://127.0.0.1/ca.crt",
            "http://10.0.0.1:80/ca.crt",
            "http://[::1]/ca.crt",
            "http://169.254.169.254/latest",
            "http://localhost/ca.crt",
            "http://lan.example/ca.crt",
            "http://203.0.113.10:8080/ca.crt",
        ] {
            let done = issuers
                .complete("dl.example", &leaf.missing(url), None)
                .await;
            assert!(!done, "{url}");
        }
        assert!(begun.elapsed() < Duration::from_secs(5));
        Some(())
    });
}

fn profile(id: &str, host: &str) -> Profile {
    Profile {
        id: id.into(),
        name: id.into(),
        kind: ProxyKind::Http,
        host: host.into(),
        port: 1,
        user: String::new(),
        password: String::new(),
        sites: String::new(),
        no_proxy: String::new(),
        for_users: true,
    }
}

/// The fetch goes through the proxy of the download, and is left out when that
/// is not possible.
#[test]
fn issuers_through_the_proxy() {
    use crate::route::profile_of;
    let proxy = |host: &str| Proxy::new(ProxyKind::Http, host, 1, "", "").unwrap();
    let mut proxies = Proxies {
        default: "a".into(),
        notifications: String::new(),
        profiles: vec![profile("a", "10.0.0.1"), profile("b", "10.0.0.2")],
        required_for_users: false,
    };
    let found = |proxies: &Proxies, host: &str| profile_of(proxies, &proxy(host), INTER);
    assert_eq!(found(&proxies, "10.0.0.2").as_deref(), Some("b"));
    assert_eq!(found(&proxies, "10.0.0.3"), None);
    // The settings would send this address past the proxy
    proxies.profiles[1].no_proxy = "ca.example".into();
    assert_eq!(found(&proxies, "10.0.0.2"), None);
}

#[test]
fn test_certificates_are_read() {
    let root = Node::authority("Root", None, "");
    let leaf = Node::server(&root, INTER, None, VALID);
    let (parent, child) = (Certificate::read(&root.der), Certificate::read(&leaf.der));
    let (parent, child) = (parent.unwrap(), child.unwrap());
    assert!(parent.is_authority() && !child.is_authority());
    assert!(child.is_signed_by(&parent));
    assert!(child.authority_key_id.is_some());
}
