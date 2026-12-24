//! A link is asked about through the proxy of its download (many services give
//! the address only to who asked), and never without one instead.

use dcd_net::{Profile, Proxies, ProxyKind, ProxyProblem};

use super::*;

fn profile(id: &str, sites: &str, no_proxy: &str, for_users: bool) -> Profile {
    Profile {
        id: id.into(),
        name: id.into(),
        kind: ProxyKind::Http,
        host: "127.0.0.1".into(),
        port: 1,
        user: String::new(),
        password: String::new(),
        sites: sites.into(),
        no_proxy: no_proxy.into(),
        for_users,
    }
}

/// With a proxy that is not there nobody is asked, whichever way it was chosen.
#[tokio::test]
async fn no_proxy_no_question() {
    let server = Arc::new(Server::start(services).await);
    let net = net(&[]);
    let mut dead = profile("dead", "", "", false);
    net.set_proxies(Proxies {
        profiles: vec![dead.clone()],
        default: "dead".into(),
        ..Proxies::default()
    });
    let world = World::at(server.clone(), net.clone());
    let kinds = [
        ("1fichier", "https://1fichier.com/?abc"),
        ("rapidgator", "https://rapidgator.net/file/abc/x"),
    ];
    for (kind, url) in kinds {
        world.put(kind, "alice", kind, "a", SECRET).await;
        for proxy in ["", "auto", "dead", "gone"] {
            let link = Link {
                proxy,
                ..link("alice", url)
            };
            let got = world.hosters.resolve(&link).await.unwrap_err();
            match got {
                Failure::Proxy(ProxyProblem::Gone) if proxy == "gone" => {}
                Failure::Unreachable(_) if proxy != "gone" => {}
                _ => panic!("{kind} {proxy}: {got}"),
            }
        }
        let account = world.hosters.verify_account("alice", kind).await.unwrap();
        assert!(
            account.info["error"]
                .as_str()
                .unwrap()
                .starts_with("Cannot connect")
        );
    }
    let drive = "https://drive.google.com/uc?id=fileRanged0001";
    let got = world.resolve("alice", drive).await;
    assert!(matches!(got, Err(Failure::Unreachable(_))), "{got:?}");
    assert_eq!(server.count(), 0);
    // The proxy of the task, not the default one: it reads the whole address
    let proxy = Arc::new(Server::start(services).await);
    dead.id = "own".into();
    dead.port = proxy.at.port();
    let mut all = (*net.proxies()).clone();
    all.profiles.push(dead);
    net.set_proxies(all);
    let own = Link {
        proxy: "own",
        ..link("alice", kinds[0].1)
    };
    // The test's proxy sees the address of the service in the request line
    let _ = world.hosters.resolve(&own).await;
    assert_eq!(server.count(), 0);
    let asked = proxy.asked();
    assert_eq!(asked[0].target, server.url("/1f/download/get_token.cgi"));
    // Regular users who may not go without one do not, here either
    let mut all = (*net.proxies()).clone();
    (all.default, all.required_for_users) = (String::new(), true);
    net.set_proxies(all);
    let link = Link {
        admin: false,
        ..link("alice", kinds[0].1)
    };
    let got = world.hosters.resolve(&link).await;
    assert_eq!(got, Err(Failure::Proxy(ProxyProblem::Required)));
    assert_eq!(server.count(), 0);
}

/// The rules of the administrator are about the link, not about the service,
/// and hold for the whole question.
#[tokio::test]
async fn the_rule_for_the_link() {
    let server = Arc::new(Server::start(services).await);
    let net = net(&[]);
    let own = server.url("");
    let proxy = Server::start(move |asked| match asked.target.strip_prefix(&own) {
        Some(target) if target.starts_with("/ad/") => Answer::redirect("http://other.example/x"),
        Some(target) => services(&Asked {
            method: asked.method.clone(),
            target: target.to_owned(),
            headers: asked.headers.clone(),
            body: asked.body.clone(),
        }),
        None => Answer::new(404, &[], ""),
    })
    .await;
    // Nobody but the administrator may choose this one; the rule gives it to
    // everybody
    let mut hoster = profile("hoster", "1fichier.com, turbobit.net", "", false);
    hoster.port = proxy.at.port();
    // The address of the service is in both lists, and neither counts
    let dead = profile("dead", "127.0.0.1, other.example", "", false);
    hoster.no_proxy = "127.0.0.1, other.example, free.1fichier.com".into();
    net.set_proxies(Proxies {
        profiles: vec![dead, hoster],
        ..Proxies::default()
    });
    let world = World::at(server.clone(), net.clone());
    world.put("f1", "alice", "1fichier", "", SECRET).await;
    for admin in [true, false] {
        let before = proxy.count();
        let link = Link {
            admin,
            ..link("alice", "https://1fichier.com/?abc")
        };
        let found = world.hosters.resolve(&link).await.unwrap().unwrap();
        assert_eq!(found.account, "f1");
        assert!(proxy.count() > before);
        assert_eq!(server.count(), 0);
    }

    // A redirect goes the same way
    world.put("ad1", "bob", "alldebrid", "", SECRET).await;
    let row = world.store.read(|db| db.account("ad1")).await;
    let row = row.unwrap().unwrap();
    for admin in [true, false] {
        let link = Link {
            admin,
            ..link("bob", "https://turbobit.net/x")
        };
        let _ = world.hosters.0.resolve_with(&link, &row).await;
        assert_eq!(
            proxy.asked().last().unwrap().target,
            "http://other.example/x"
        );
    }
    assert_eq!(server.count(), 0);

    // A link the administrator exempts is asked about directly
    let before = proxy.count();
    let found = world.resolve("alice", "https://free.1fichier.com/?abc");
    assert!(found.await.is_ok());
    assert_eq!((server.count() > 0, proxy.count()), (true, before));
}
