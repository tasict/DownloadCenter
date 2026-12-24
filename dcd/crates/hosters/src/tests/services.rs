//! The services one by one, with their answers as recorded.

use super::*;

const JAR: &str = "# Netscape HTTP Cookie File\n\
    .example.com\tTRUE\t/\tFALSE\t4102444800\tsession\tabc123\n\
    #HttpOnly_.example.com\tTRUE\t/\tTRUE\t4102444800\tauth\tsecret\n\
    example.com\tFALSE\t/private\tFALSE\t4102444800\tdeep\tyes\n\
    .example.com\tTRUE\t/\tFALSE\t1000\told\tgone\n\
    other.org\tFALSE\t/\tFALSE\t0\tsid\tx\n";

#[tokio::test]
async fn whose_link_it_is() {
    let world = World::new(services).await;
    let of = async |url: &str| world.service_of(url).await.unwrap();
    for (url, service) in [
        ("https://1fichier.com/?abcdef", Some(Service::OneFichier)),
        ("https://www.alterupload.com/?x", Some(Service::OneFichier)),
        (
            "https://rapidgator.net/file/abc/name.rar.html",
            Some(Service::Rapidgator),
        ),
        ("https://rg.to/file/abc", Some(Service::Rapidgator)),
        ("https://mega.nz/file/abc#key", Some(Service::Mega)),
        ("https://example.com/file.zip", None),
        ("https://not1fichier.com/x", None),
        ("ftp://1fichier.com/x", None),
        ("https://uptobox.com/abc", None),
    ] {
        assert_eq!(of(url).await, service, "{url}");
    }
    // No account needs them, so nobody was asked
    assert_eq!(world.server.count(), 0);

    world.put("c1", "alice", "cookies", "", JAR).await;
    world.put("rd1", "bob", "realdebrid", "", SECRET).await;
    world.put("ad1", "bob", "alldebrid", "", SECRET).await;
    for (url, service) in [
        ("https://files.example.com/a.zip", Some(Service::Cookies)),
        ("https://uptobox.com/abc", Some(Service::RealDebrid)),
        ("https://a.b.katfile.com/abc", Some(Service::RealDebrid)),
        ("https://nitroflare.com/view/1", Some(Service::AllDebrid)),
        ("https://ouo.io/x", Some(Service::AllDebrid)),
        ("https://unknown.net/x", None),
        ("https://com/x", None),
    ] {
        assert_eq!(of(url).await, service, "{url}");
    }
    // Several at once are answered one by one
    let links = [
        "https://uptobox.com/abc",
        "no link",
        "https://files.example.com/a.zip",
        "https://1fichier.com/?abcdef",
        "https://unknown.net/x",
        "https://uptobox.com/def",
    ];
    let services = world.hosters.services_of(&links.map(str::to_owned)).await;
    let want = [
        Some(Service::RealDebrid),
        None,
        Some(Service::Cookies),
        Some(Service::OneFichier),
        None,
        Some(Service::RealDebrid),
    ];
    assert_eq!(services.unwrap(), want);
    // Both lists once, and without anybody's key
    let asked = world.server.asked();
    assert_eq!(asked.len(), 2);
    assert!(asked.iter().all(|a| a.header("authorization").is_none()));
    assert!(!format!("{asked:?}").contains("S3cret"));
    world.change("c1", |row| row.enabled = false).await;
    assert_eq!(of("https://files.example.com/a.zip").await, None);
}

#[tokio::test]
async fn one_fichier() {
    let world = World::new(services).await;
    world.put("f1", "alice", "1fichier", "", SECRET).await;
    let found = world.resolve("alice", "https://1fichier.com/?abc").await;
    let want = Found {
        url: "https://a-1.1fichier.com/c123456".into(),
        name: "movie.mkv".into(),
        size: 1_234_567,
        expires_at: NOW + 30 * 60,
        account: "f1".into(),
        ..Found::default()
    };
    assert_eq!(found.unwrap(), want);
    let asked = world.server.asked();
    let first = &asked[0];
    assert_eq!(
        (first.method.as_str(), first.target.as_str()),
        ("POST", "/1f/download/get_token.cgi")
    );
    assert_eq!(first.body, r#"{"url":"https://1fichier.com/?abc"}"#);
    for (name, value) in [
        ("accept", "application/json"),
        ("content-type", "application/json"),
        ("user-agent", "DownloadCenter/1.0"),
        ("authorization", "Bearer S3cret &Pass+w0rd"),
    ] {
        assert_eq!(first.header(name), Some(value));
    }
    let gone = world.resolve("alice", "https://1fichier.com/?gone").await;
    assert_eq!(gone, Err(Failure::Missing));
    // Nobody else's account is used, not even when it is asked for
    for account in ["", "f1"] {
        let count = world.server.count();
        let bob = world
            .resolve_with("bob", account, "https://1fichier.com/?abc")
            .await;
        assert_eq!(bob, Err(Failure::NoAccount));
        assert_eq!(world.server.count(), count);
    }
    // An account that ended is noted and said once a day
    world.put("f2", "carol", "1fichier", "", "ended").await;
    for _ in 0..2 {
        let ended = world.resolve("carol", "https://1fichier.com/?abc").await;
        assert_eq!(ended, Err(Failure::Expired));
    }
    let info = Value::Object(world.info("carol", "f2").await);
    let text = Failure::Expired.to_string();
    assert_eq!(
        info,
        json!({"error": text, "premium": false, "verified_at": NOW})
    );
    assert_eq!(world.reasons("carol"), ["expired"]);
    world.later(DAY);
    let _ = world.resolve("carol", "https://1fichier.com/?abc").await;
    assert_eq!(world.reasons("carol"), ["expired", "expired"]);
    // One that ends in less than a week is said as well
    let account = world.hosters.verify_account("alice", "f1").await.unwrap();
    assert_eq!(
        Value::Object(account.info),
        json!({"plan": "premium", "premium": true, "expires_at": NOW + 3 * DAY, "traffic_left": -1, "verified_at": NOW + DAY})
    );
    assert_eq!(world.reasons("alice"), ["expiring"]);
}

fn logins(world: &World) -> usize {
    let asked = world.server.asked();
    let logins = asked.iter().filter(|a| a.path() == "/rg/user/login");
    logins.count()
}

#[tokio::test]
async fn rapidgator_accounts() {
    let world = World::new(services).await;
    let name = "alice@example.com";
    world.put("r1", "alice", "rapidgator", name, SECRET).await;
    let url = "https://rapidgator.net/file/abc123/archive.rar.html";
    let found = world.resolve("alice", url).await.unwrap();
    let want = Found {
        url: "https://pr.rapidgator.net/d/abc123".into(),
        name: "archive.rar".into(),
        size: 2048,
        expires_at: NOW + 2 * 60 * 60,
        account: "r1".into(),
        ..Found::default()
    };
    assert_eq!(found, want);
    // The token is used for an hour, then there is a new one
    let again = "https://rapidgator.net/file/def/x.html";
    world.later(60 * 60 - 1);
    world.resolve("alice", again).await.unwrap();
    assert_eq!(logins(&world), 1);
    world.later(1);
    world.resolve("alice", again).await.unwrap();
    assert_eq!(logins(&world), 2);
    // Nor is it used for another password or another name
    world
        .change("r1", |row| row.username = "other@example.com".into())
        .await;
    world.resolve("alice", again).await.unwrap();
    assert_eq!(logins(&world), 3);

    let missing = world.resolve("alice", "https://rg.to/file/missing").await;
    assert_eq!(missing, Err(Failure::Missing));
    let count = world.server.count();
    let none = world.resolve("alice", "https://rapidgator.net/article/premium");
    assert_eq!(none.await, Err(Failure::Missing));
    assert_eq!(world.server.count(), count);
    for (owner, name, secret, want) in [
        ("bob", "free", SECRET, Failure::Expired),
        ("carol", "empty", SECRET, Failure::NoTraffic),
        ("dave", "dave", "wrong", Failure::BadLogin),
    ] {
        world.put(owner, owner, "rapidgator", name, secret).await;
        let got = world.resolve(owner, "https://rg.to/file/abc").await;
        assert_eq!(got, Err(want), "{name}");
    }
    let info = world.info("carol", "carol").await;
    assert_eq!(info["traffic_left"], 0);
    assert_eq!(world.reasons("carol"), ["traffic"]);
    let info = world.hosters.verify_account("alice", "r1").await.unwrap();
    let info = info.info;
    assert_eq!(
        (&info["premium"], &info["traffic_left"]),
        (&json!(true), &json!(500))
    );
    let free = world.hosters.verify_account("bob", "bob").await.unwrap();
    let text = "This Rapidgator account is not Premium and cannot download";
    assert_eq!(free.info["error"], text);
}

#[tokio::test]
async fn rapidgator_ends_the_session() {
    // The token it gave first is over, whatever its age
    let world = World::new(|asked| {
        if asked.path() == "/rg/file/download" && parameter(asked, "token") == "tok 0" {
            let answer = json!({"response": null, "status": 401, "details": "Session expired"});
            return json_answer(200, answer);
        }
        if asked.path() == "/rg/user/login" {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let token = format!("tok {}", COUNT.fetch_add(1, Ordering::Relaxed));
            let user = json!({"is_premium": true});
            let answer = json!({"response": {"token": token, "user": user}, "status": 200});
            return json_answer(200, answer);
        }
        services(asked)
    })
    .await;
    world
        .put("r1", "alice", "rapidgator", "alice", SECRET)
        .await;
    let url = "https://rapidgator.net/file/abc/x.html";
    // Two at once: the second login must not end the first one's token
    let (one, two) = tokio::join!(world.resolve("alice", url), world.resolve("alice", url));
    assert!(one.unwrap().url.ends_with("/abc") && two.unwrap().url.ends_with("/abc"));
    assert_eq!(logins(&world), 2);
}

#[tokio::test]
async fn real_debrid() {
    let world = World::new(services).await;
    world.put("rd1", "alice", "realdebrid", "", SECRET).await;
    let found = world
        .resolve("alice", "https://uptobox.com/abc?a=1&b=2")
        .await;
    let want = Found {
        url: "https://xyz.download.real-debrid.com/d/rd.zip".into(),
        name: "rd.zip".into(),
        size: 999,
        expires_at: NOW + 6 * 60 * 60,
        account: "rd1".into(),
        ..Found::default()
    };
    assert_eq!(found.unwrap(), want);
    let asked = world.server.asked().pop().unwrap();
    assert_eq!(asked.method, "POST");
    assert_eq!(
        asked.body,
        "link=https%3A%2F%2Fuptobox.com%2Fabc%3Fa%3D1%26b%3D2"
    );
    let kind = asked.header("content-type");
    assert_eq!(kind, Some("application/x-www-form-urlencoded"));
    // It covers a hoster the owner has no account of
    let found = world.resolve("alice", "https://1fichier.com/?abc").await;
    assert_eq!(found.unwrap().account, "rd1");
    let gone = world.resolve("alice", "https://uptobox.com/gone").await;
    assert_eq!(gone, Err(Failure::Missing));
    let info = world.hosters.verify_account("alice", "rd1").await.unwrap();
    assert_eq!(info.info["premium"], true);
    assert_eq!(info.info["expires_at"], NOW + 100 * DAY);
    assert!(world.reasons("alice").is_empty());
    world.put("rd1", "alice", "realdebrid", "", "bad").await;
    let bad = world.resolve("alice", "https://uptobox.com/abc").await;
    assert_eq!(bad, Err(Failure::BadLogin));
}

#[tokio::test]
async fn all_debrid() {
    let world = World::new(services).await;
    world.put("ad1", "alice", "alldebrid", "", SECRET).await;
    let found = world
        .resolve("alice", "https://turbobit.net/abc.html")
        .await;
    let want = Found {
        url: "https://ad.example/dl/file.bin".into(),
        name: "file.bin".into(),
        size: 77,
        expires_at: NOW + 6 * 60 * 60,
        account: "ad1".into(),
        ..Found::default()
    };
    assert_eq!(found.unwrap(), want);
    // Neither the key nor the link is in the address
    let asked = world.server.asked().pop().unwrap();
    assert_eq!(asked.target, "/ad/link/unlock?agent=DownloadCenter");
    let bearer = asked.header("authorization");
    assert_eq!(bearer, Some("Bearer S3cret &Pass+w0rd"));
    assert_eq!(parameter(&asked, "link"), "https://turbobit.net/abc.html");
    for (path, want) in [
        ("nosupport", Failure::OtherSite),
        ("delayed", Failure::TryLater),
        ("nothing", Failure::NoAddress),
    ] {
        let url = format!("https://turbobit.net/{path}");
        assert_eq!(world.resolve("alice", &url).await, Err(want));
    }
    let info = world.hosters.verify_account("alice", "ad1").await.unwrap();
    assert_eq!(info.info["premium"], true);
    let asked = world.server.asked().pop().unwrap();
    assert_eq!(asked.target, "/ad/user?agent=DownloadCenter");
    world.put("ad1", "alice", "alldebrid", "", "bad").await;
    let bad = world
        .resolve("alice", "https://turbobit.net/abc.html")
        .await;
    assert_eq!(bad, Err(Failure::BadLogin));
}

#[tokio::test]
async fn mega_and_other_peoples_accounts() {
    let world = World::new(services).await;
    let mega = world.resolve("alice", "https://mega.nz/file/x#y").await;
    assert_eq!(mega, Err(Failure::Mega));
    // Alice's cookies make it a link of a service; for Bob it is a plain one
    world.put("c1", "alice", "cookies", "", JAR).await;
    let url = "https://files.example.com/a.zip";
    for account in ["", "c1"] {
        let found = world.resolve_with("bob", account, url).await.unwrap();
        assert!(found.is_plain(url) && found.account.is_empty());
    }
    let found = world.resolve("alice", url).await.unwrap();
    assert!(!found.is_plain(url));
    // It is logged by nobody by accident
    let logged = format!("{found:?}");
    assert!(!logged.contains("abc123") && !logged.contains("example.com"));
    assert_eq!(
        (found.account.as_str(), found.name.as_str(), found.headers),
        (
            "c1",
            "a.zip",
            vec!["Cookie: session=abc123; auth=secret".to_owned()]
        )
    );
    // Without an account nothing is looked for
    let bare = Link {
        account: None,
        ..link("alice", url)
    };
    assert_eq!(world.hosters.resolve(&bare).await, Ok(None));
    let bare = Link {
        url: "https://1fichier.com/?abc",
        ..bare
    };
    assert_eq!(world.hosters.resolve(&bare).await, Ok(None));
    assert_eq!(world.server.count(), 0);
    // An account of which every cookie is for something else of the site
    let jar = "example.com\tFALSE\t/private\tFALSE\t0\tdeep\tyes\n";
    world.put("c2", "carol", "cookies", "", jar).await;
    let none = world.resolve("carol", "https://example.com/a.zip").await;
    assert_eq!(none, Err(Failure::NoCookies));
    let none = world.resolve("carol", "file:///etc/passwd").await;
    assert_eq!(none, Err(Failure::NoLink));
}

#[tokio::test]
async fn cookies_of_one_site() {
    let world = World::new(services).await;
    world.put("c1", "alice", "cookies", "", JAR).await;
    let all = world.hosters.verify_account("alice", "c1").await.unwrap();
    assert_eq!(all.info["cookies"], 4);
    for (site, example, other) in [
        ("", true, true),
        ("other.org", false, true),
        ("www.example.com", true, false),
        ("https://www.example.com/login", true, false),
        ("ftp://other.org", false, true),
    ] {
        world.change("c1", |row| row.host = site.into()).await;
        let has = async |url: &str| world.resolve("alice", url).await.unwrap().account == "c1";
        assert_eq!(has("https://example.com/x").await, example, "{site}");
        assert_eq!(has("https://other.org/x").await, other, "{site}");
    }
}

#[tokio::test]
async fn the_order_of_accounts() {
    let world = World::new(services).await;
    // All of them are for the link; the hoster's own is asked first
    world.put("rd1", "alice", "realdebrid", "", SECRET).await;
    world.put("f1", "alice", "1fichier", "", "ended").await;
    let url = "https://1fichier.com/?abc";
    assert_eq!(world.resolve("alice", url).await.unwrap().account, "rd1");
    assert_eq!(world.reasons("alice"), ["expired"]);
    // The chosen one is asked alone
    let chosen = world.resolve_with("alice", "f1", url).await;
    assert_eq!(chosen, Err(Failure::Expired));
    world.put("f1", "alice", "1fichier", "", SECRET).await;
    let chosen = world.resolve_with("alice", "rd1", url).await.unwrap();
    assert_eq!(chosen.account, "rd1");
    // One that is not for the link, or gone, or off does not count
    world.put("r1", "alice", "rapidgator", "a", SECRET).await;
    for account in ["r1", "deleted"] {
        let found = world.resolve_with("alice", account, url).await.unwrap();
        assert_eq!(found.account, "f1");
    }
    world.change("f1", |row| row.enabled = false).await;
    let found = world.resolve_with("alice", "f1", url).await.unwrap();
    assert_eq!(found.account, "rd1");
    // Of a file that is not there no other account is asked
    world.change("f1", |row| row.enabled = true).await;
    let count = world.server.count();
    let gone = world.resolve("alice", "https://1fichier.com/?gone").await;
    assert_eq!(gone, Err(Failure::Missing));
    assert_eq!(world.server.count(), count + 1);
    // The first reason is the one that is told
    world.put("f1", "alice", "1fichier", "", "ended").await;
    world.put("rd1", "alice", "realdebrid", "", "bad").await;
    assert_eq!(world.resolve("alice", url).await, Err(Failure::Expired));
    // An account without its secret has nothing to ask with
    world.put("f1", "alice", "1fichier", "", "").await;
    let count = world.server.count();
    let none = world.resolve_with("alice", "f1", url).await;
    assert_eq!(none, Err(Failure::BadLogin));
    assert_eq!(world.server.count(), count);
}

/// The address a service gives ends; asked again it gives another one, with the
/// account that led to it before.
#[tokio::test]
async fn an_address_that_ended() {
    let count = AtomicU32::new(0);
    let world = World::new(move |asked| match asked.path() {
        "/1f/download/get_token.cgi" => {
            let count = count.fetch_add(1, Ordering::Relaxed);
            let url = format!("https://a-1.1fichier.com/{count}");
            json_answer(200, json!({"status": "OK", "url": url}))
        }
        _ => services(asked),
    })
    .await;
    world.put("f1", "alice", "1fichier", "", SECRET).await;
    world.put("f2", "alice", "1fichier", "", SECRET).await;
    let url = "https://1fichier.com/?abc";
    let first = world.resolve_with("alice", "f2", url).await.unwrap();
    world.later(first.expires_at - NOW);
    let second = world.resolve_with("alice", &first.account, url).await;
    let second = second.unwrap();
    assert_eq!((first.account, &second.account[..]), ("f2".into(), "f2"));
    assert_ne!(first.url, second.url);
    assert_eq!(second.expires_at, first.expires_at + 30 * 60);
}

#[tokio::test]
async fn how_long_the_sites_are_known() {
    let broken = Arc::new(AtomicU32::new(1));
    let state = broken.clone();
    let world = World::new(move |asked| match asked.path() {
        "/rd/hosts/domains" if state.load(Ordering::Relaxed) == 1 => Answer::new(503, &[], ""),
        "/rd/hosts/domains" if state.load(Ordering::Relaxed) == 2 => {
            json_answer(200, json!({"no": "list"}))
        }
        _ => services(asked),
    })
    .await;
    world.put("rd1", "alice", "realdebrid", "", SECRET).await;
    let knows = async || {
        let service = world.service_of("https://uptobox.com/x").await;
        service.unwrap().is_some()
    };
    // Not to be had: nobody asks again for an hour
    assert!(!knows().await && !knows().await);
    assert_eq!(world.server.count(), 1);
    broken.store(0, Ordering::Relaxed);
    world.later(60 * 60);
    assert!(knows().await && knows().await);
    assert_eq!(world.server.count(), 2);
    // The old list counts while there is no new one
    broken.store(2, Ordering::Relaxed);
    world.later(DAY);
    assert!(knows().await && knows().await);
    assert_eq!(world.server.count(), 3);
    // Nor does a clock that went back make it last
    world.later(-30 * DAY);
    assert!(knows().await);
    assert_eq!(world.server.count(), 4);
}

/// The token is as good as the password for an hour.
#[tokio::test]
async fn a_token_in_an_error() {
    let world = World::new(|asked| {
        if asked.path() != "/rg/file/download" {
            return services(asked);
        }
        let said = format!("Odd {}!", parameter(asked, "token"));
        json_answer(200, json!({"status": 500, "details": said}))
    })
    .await;
    world
        .put("r1", "alice", "rapidgator", "alice", SECRET)
        .await;
    let odd = world.resolve("alice", "https://rg.to/file/abc").await;
    assert_eq!(odd.unwrap_err().to_string(), "Rapidgator: Odd ***!");
}

/// Whatever goes wrong, no text that is stored, sent or shown has an address or
/// a secret in it.
#[tokio::test]
async fn nothing_secret_in_an_error() {
    let secret = |text: &str| {
        let hidden = [
            "S3cret", "Pass", "w0rd", "tok ", "private", "?", "&", "%", "@",
        ];
        hidden.iter().any(|part| text.contains(part))
    };
    let kinds = [
        ("1fichier", "https://1fichier.com/?private"),
        ("rapidgator", "https://rapidgator.net/file/private/x?key=1"),
        ("realdebrid", "https://uptobox.com/private?key=1"),
        ("alldebrid", "https://turbobit.net/private?key=1"),
    ];
    // A service that repeats what it was asked, as text and in an address
    let echo = World::new(|asked| {
        if asked.path().ends_with("/domains") {
            return services(asked);
        }
        let key = asked.header("authorization").unwrap_or_default();
        let said = format!(
            "Odd: {key} {} {} http://api.example{} see https://u:p@h.example/x?token=1 {}",
            SECRET,
            parameter(asked, "link"),
            asked.target,
            asked.body,
        );
        json_answer(
            500,
            json!({
                "status": "error", "message": said, "details": said,
                "error": if asked.path().starts_with("/ad/") { json!({"code": "NEW", "message": said}) } else { json!(said) },
            }),
        )
    })
    .await;
    // And nobody at home
    let closed = {
        let server = Server::start(services).await;
        let mut closed = Server::start(services).await;
        drop(server);
        // A port nothing listens on
        closed.at.set_port(1);
        World::at(Arc::new(closed), net(&[]))
    };
    for (world, reason) in [(echo, "Odd: "), (closed, "127.0.0.1: ")] {
        for (kind, url) in kinds {
            world.put(kind, kind, kind, "me@example.com", SECRET).await;
            // They are not known when nobody tells
            let failed = world.resolve(kind, url).await;
            let verified = world.hosters.verify_account(kind, kind).await.unwrap();
            let verified = verified.info["error"].as_str().unwrap().to_owned();
            let failed = match failed {
                Err(failure) => failure.to_string(),
                Ok(found) if found.is_plain(url) => verified.clone(),
                Ok(_) => panic!("{kind}"),
            };
            for text in [failed, verified] {
                let known = text == Failure::BadLogin.to_string();
                assert!(known || text.contains(reason), "{kind}: {text}");
                assert!(!secret(&text), "{kind}: {text}");
                assert!(text.chars().count() <= 260, "{text}");
            }
        }
    }
}
