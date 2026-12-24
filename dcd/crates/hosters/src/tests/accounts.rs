use dcd_compat::json::{decode_body, string};

use super::*;

fn new(kind: &str, host: &str, username: &str, secret: &str) -> NewAccount {
    NewAccount {
        kind: kind.into(),
        host: host.into(),
        username: username.into(),
        secret: secret.into(),
        enabled: None,
    }
}

fn invalid(text: &str) -> Refused {
    Refused::Invalid(text.into())
}

#[tokio::test]
async fn as_the_api_shows_them() {
    let world = World::new(services).await;
    let mut body = NewAccount::default();
    let text = br#"{"kind":"site","host":" WWW.Example.com ","username":"me","secret":"S3cret &Pass+w0rd"}"#;
    decode_body(text, &mut body).unwrap();
    let site = world.hosters.add_account("alice", body).await.unwrap();
    assert_eq!(site.id.len(), 40);
    assert_eq!(
        string(&site).unwrap(),
        format!(
            r#"{{"id":"{}","owner":"alice","kind":"site","host":"www.example.com","username":"me","enabled":true,"info":{{}},"created_at":{NOW},"has_secret":true}}"#,
            site.id
        )
    );
    // Nobody can be asked about a login
    let same = world.hosters.verify_account("alice", &site.id).await;
    assert_eq!(same.unwrap(), site);
    assert_eq!(world.server.count(), 0);
    let hoster = new("1fichier", "", "", SECRET);
    let hoster = world.hosters.add_account("alice", hoster).await.unwrap();
    assert_eq!(
        string(&hoster.info).unwrap(),
        format!(
            r#"{{"expires_at":{},"plan":"premium","premium":true,"traffic_left":-1,"verified_at":{NOW}}}"#,
            NOW + 3 * DAY
        )
    );
    // One that does not work is there too, and says why
    let bad = world
        .hosters
        .add_account("alice", new("alldebrid", "", "", "bad"));
    let bad = bad.await.unwrap();
    assert_eq!(
        Value::Object(bad.info),
        json!({"error": Failure::BadLogin.to_string(), "verified_at": NOW})
    );
    let jar = "a.example.com\tFALSE\t/\tFALSE\t4102444800\ta\tb\n.example.com\tTRUE\t/\tFALSE\t0\tc\td\nx.org\tFALSE\t/\tFALSE\t5\te\tf\n";
    let cookies = world
        .hosters
        .add_account("alice", new("cookies", "", "", jar));
    assert_eq!(
        Value::Object(cookies.await.unwrap().info),
        json!({"plan": "Cookie", "premium": true, "expires_at": 4_102_444_800_i64, "traffic_left": -1,
            "cookies": 2, "domains": ["a.example.com", "example.com"], "verified_at": NOW})
    );
    let old = "x.org\tFALSE\t/\tFALSE\t5\te\tf\n";
    let old = world
        .hosters
        .add_account("alice", new("cookies", "", "", old));
    let old = old.await.unwrap();
    assert_eq!(
        string(&old.info).unwrap(),
        format!(
            r#"{{"cookies":0,"domains":null,"error":"All cookies have expired. Export them again","expires_at":0,"plan":"Cookie","premium":false,"traffic_left":-1,"verified_at":{NOW}}}"#
        )
    );
    let none = world
        .hosters
        .add_account("alice", new("cookies", "", "", "hello"));
    let info = none.await.unwrap().info;
    assert_eq!(info["error"], Failure::BadCookies.to_string());
    // Sorted as before, and nothing secret in any of them
    let all = world.hosters.accounts("alice").await.unwrap();
    let kinds: Vec<&str> = all.iter().map(|a| a.kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "1fichier",
            "alldebrid",
            "cookies",
            "cookies",
            "cookies",
            "site"
        ]
    );
    let text = format!("{} {all:?}", string(&all).unwrap());
    assert!(!text.contains("S3cret") && !text.contains("4102444800\\t"));
}

#[tokio::test]
async fn only_the_owner() {
    let world = World::new(services).await;
    let account = world
        .hosters
        .add_account("alice", new("site", "a.example", "me", "pw"));
    let id = account.await.unwrap().id;
    assert!(world.hosters.accounts("bob").await.unwrap().is_empty());
    for (owner, id) in [("bob", id.as_str()), ("alice", "nothing"), ("", &id)] {
        let change = AccountChange {
            username: Some("bob".into()),
            ..AccountChange::default()
        };
        let hosters = &world.hosters;
        assert_eq!(
            hosters.change_account(owner, id, change).await,
            Err(Refused::NotFound)
        );
        assert_eq!(
            hosters.verify_account(owner, id).await,
            Err(Refused::NotFound)
        );
        assert_eq!(
            hosters.delete_account(owner, id).await,
            Err(Refused::NotFound)
        );
    }
    assert_eq!(Refused::NotFound.to_string(), "Account not found");
    let account = &world.hosters.accounts("alice").await.unwrap()[0];
    assert_eq!(account.username, "me");
}

#[tokio::test]
async fn changes() {
    let world = World::new(services).await;
    let account = world
        .hosters
        .add_account("alice", new("site", "a.example", "me", "pw"));
    let id = account.await.unwrap().id;
    let secret = async || world.hosters.0.secret(&id).await.unwrap();
    let change = async |text: &str| {
        let mut body = AccountChange::default();
        decode_body(text.as_bytes(), &mut body).unwrap();
        world.hosters.change_account("alice", &id, body).await
    };
    let same = change("{}").await.unwrap();
    assert_eq!((&same.host[..], &same.username[..]), ("a.example", "me"));
    let got = change(r#"{"host":" B.example ","username":"","enabled":false,"secret":""}"#).await;
    let got = got.unwrap();
    assert_eq!(
        (
            &got.host[..],
            &got.username[..],
            got.enabled,
            got.has_secret
        ),
        ("b.example", "", false, true)
    );
    // An empty secret is the one that is there
    assert_eq!(secret().await, "pw");
    change(r#"{"secret":"new"}"#).await.unwrap();
    assert_eq!(secret().await, "new");
    assert_eq!(
        change(r#"{"host":" "}"#).await,
        Err(invalid("Enter the site"))
    );
    world.hosters.delete_account("alice", &id).await.unwrap();
    assert!(world.hosters.accounts("alice").await.unwrap().is_empty());
    assert_eq!(secret().await, "");
}

/// There is a limit to how many there are and how long they are, and
/// what is larger already can be read, used, switched off and shortened.
#[tokio::test]
async fn limits() {
    let world = World::new(services).await;
    let add = async |account: NewAccount| world.hosters.add_account("alice", account).await;
    let long = |count| "x".repeat(count);
    let too_long = |name: &str| Err(invalid(&format!("The field {name} is too long")));
    assert_eq!(
        add(new("site", &long(1025), "", "")).await,
        too_long("host")
    );
    assert_eq!(
        add(new("site", "a", &long(257), "")).await,
        too_long("username")
    );
    assert_eq!(
        add(new("site", "a", "", &long(4097))).await,
        too_long("secret")
    );
    let jar = |count| format!("a.b\tFALSE\t/\tFALSE\t0\ta\t{}", long(count));
    assert_eq!(
        add(new("cookies", "", "", &jar(1 << 20))).await,
        too_long("secret")
    );
    add(new("cookies", "", "", &jar(1_000_000))).await.unwrap();
    add(new("site", &long(1024), &long(256), &long(4096)))
        .await
        .unwrap();
    assert_eq!(
        add(new("other", "", "", "")).await,
        Err(invalid("unknown account kind"))
    );
    assert_eq!(
        add(new("site", " ", "", "")).await,
        Err(invalid("Enter the site"))
    );

    // As an older version may have stored it
    let mut row = AccountRow {
        id: "old".into(),
        owner: "alice".into(),
        kind: "site".into(),
        host: long(2000),
        username: long(3000),
        enabled: true,
        info: "{}".into(),
        created_at: 1,
    };
    world.put_row(row.clone(), &long(5000)).await;
    let change = async |change| world.hosters.change_account("alice", "old", change).await;
    let old = change(AccountChange {
        host: Some(long(2000)),
        username: Some(long(3000)),
        enabled: Some(false),
        ..AccountChange::default()
    });
    let old = old.await.unwrap();
    assert_eq!(
        (old.host.len(), old.username.len(), old.enabled),
        (2000, 3000, false)
    );
    assert_eq!(world.hosters.0.secret("old").await.unwrap().len(), 5000);
    for (host, username, secret, name) in [
        (Some(long(1999)), None, String::new(), "host"),
        (None, Some(long(2999)), String::new(), "username"),
        (None, None, long(4999), "secret"),
    ] {
        let got = change(AccountChange {
            host,
            username,
            secret,
            enabled: None,
        });
        assert_eq!(got.await, too_long(name));
    }

    let mut batch = Batch::new();
    for i in 0..200 {
        row.id = format!("{i}");
        batch.put_account(row.clone());
    }
    world.store.write(batch).await.unwrap();
    assert_eq!(world.hosters.accounts("alice").await.unwrap().len(), 203);
    assert_eq!(
        add(new("site", "a", "", "")).await,
        Err(invalid("There can be at most 100 site accounts"))
    );
    // Somebody else has room, up to the last one
    for i in 0..100 {
        let account = new("site", &format!("{i}.example"), "", "");
        world.hosters.add_account("bob", account).await.unwrap();
    }
    let more = world.hosters.add_account("bob", new("site", "a", "", ""));
    assert!(more.await.is_err());
}

/// 1.x stored the address it could not reach, with the password in it.
#[tokio::test]
async fn an_error_of_an_older_version() {
    let world = World::new(services).await;
    let error = "Cannot connect to the file-hosting site: Get \"https://rapidgator.net/api/v2/user/login?login=me%40example.com&password=S3cret\": dial tcp 10.0.0.1:443: connect: connection refused";
    let info = json!({"error": error, "verified_at": 5}).to_string();
    world.put("r1", "alice", "rapidgator", "me", SECRET).await;
    world.change("r1", |row| row.info = info).await;
    let info = world.info("alice", "r1").await;
    assert_eq!(
        info["error"],
        "Cannot connect to the file-hosting site: Get \"https://rapidgator.net/… dial tcp 10.0.0.1:443: connect: connection refused"
    );
    // Broken ones are as good as none
    world.change("r1", |row| row.info = "[1".into()).await;
    assert!(world.info("alice", "r1").await.is_empty());
}

#[tokio::test]
async fn logins_of_sites() {
    let world = World::new(services).await;
    for (id, owner, host) in [
        ("a", "alice", "example.com"),
        ("b", "alice", "https://files.example.net:8443/login"),
        ("c", "bob", "bob.example"),
    ] {
        world.put(id, owner, "site", id, "pw").await;
        world.change(id, |row| row.host = host.into()).await;
    }
    world.put("d", "alice", "cookies", "d", "x").await;
    world.put("e", "alice", "rapidgator", "e", "pw").await;
    let login = async |chosen: Option<&str>, address: &str| {
        let login = world.hosters.site_login("alice", chosen, address).await;
        login.unwrap().map(|login| login.username)
    };
    for (address, want) in [
        ("https://example.com/x", Some("a")),
        ("ftp://u@FTP.example.com:21/x", Some("a")),
        ("https://notexample.com/x", None),
        ("sftp://files.example.net/x", Some("b")),
        ("https://example.net/x", None),
        ("https://bob.example/x", None),
        ("%zz", None),
        ("", None),
    ] {
        assert_eq!(login(None, address).await.as_deref(), want, "{address}");
    }
    // The chosen one, whatever the address, but only one's own
    assert_eq!(
        login(Some("a"), "https://x.example/").await.as_deref(),
        Some("a")
    );
    assert_eq!(login(Some("c"), "https://bob.example/").await, None);
    assert_eq!(login(Some("gone"), "https://example.com/").await, None);
    // What is no login of a site does not become one
    for (id, address) in [
        ("d", "https://x.example/"),
        ("e", "https://x.example/"),
        ("e", "https://rapidgator.net/file/x"),
    ] {
        assert_eq!(login(Some(id), address).await, None, "{id} {address}");
    }
    world.change("a", |row| row.enabled = false).await;
    assert_eq!(login(None, "https://example.com/x").await, None);
    assert_eq!(login(Some("a"), "https://example.com/x").await, None);
}

#[test]
fn what_the_interface_offers() {
    let all = services_of_the_interface();
    let ids: Vec<&str> = all.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "1fichier",
            "rapidgator",
            "realdebrid",
            "alldebrid",
            "cookies",
            "gdrive"
        ]
    );
    for service in &all[..5] {
        assert!(ACCOUNT_KINDS.contains(&service["id"].as_str().unwrap()));
        for name in ["title", "secret_label", "help"] {
            assert_ne!(service[name], "");
            assert!(service[name].is_string());
        }
        assert!(service.get("no_account").is_none() && service["hosts"].is_array());
        assert_eq!(service["needs_username"], service["id"] == "rapidgator");
    }
    assert_eq!(
        all[5],
        json!({"id": "gdrive", "title": "Google Drive", "no_account": true,
            "hosts": ["drive.google.com", "drive.usercontent.google.com"]})
    );
}

fn services_of_the_interface() -> Vec<Value> {
    let text = string(&crate::services()).unwrap();
    serde_json::from_str(&text).unwrap()
}
