//! Links in texts and pages, compared with those 1.5.1 finds.

use serde_json::{Value, json};

use super::server::{Answer, Server};
use super::vectors::cases;
use super::world::{World, admin, program};
use crate::adding::PageError;

#[tokio::test(flavor = "multi_thread")]
async fn links_like_1_5_1() {
    let Some(world) = World::new().await else {
        return;
    };
    let mut count = 0;
    for case in cases("link-extract") {
        let expected = case.output.unwrap();
        let input = |name: &str| case.input.get(name).and_then(Value::as_str);
        let answer = if let Some(text) = input("text") {
            json!({ "links": world.adder.links_in_text(text).await.unwrap() })
        } else {
            let url = input("url").unwrap().to_owned();
            let page = input("page").unwrap_or_default().to_owned();
            let is_missing = case.input.get("status").is_some();
            let redirect = input("redirect").map(str::to_owned);
            let first = url.clone();
            let there = "127.0.0.1:18080";
            let server = Server::start(move |asked| {
                let is_first = first.ends_with(&asked.target);
                match &redirect {
                    _ if is_missing => Answer(b"HTTP/1.1 404 Not Found\r\n\r\n".to_vec()),
                    Some(to) if is_first => {
                        Answer::redirect(&to.replace(there, asked.header("host").unwrap()))
                    }
                    _ => Answer::ok(&page),
                }
            });
            // The addresses of the cases, at a port that is free
            let server = server.await;
            let here = server.at.to_string();
            let url = url.replace(there, &here);
            match world.adder.links_in_page(&url, &admin().who).await {
                Ok((links, page)) => json!({ "links": links, "page": page }),
                Err(error) => json!({
                    "error": { "code": error.code(), "message": error.to_string() }
                }),
            }
            .to_string()
            .replace(&here, there)
            .parse()
            .unwrap()
        };
        assert_eq!(answer, expected, "{}", case.name);
        count += 1;
    }
    assert!(count > 60);
}

#[tokio::test(flavor = "multi_thread")]
async fn entities_and_other_signs() {
    let Some(world) = World::new().await else {
        return;
    };
    let urls = async |text: &str| {
        let links = world.adder.links_in_text(text).await.unwrap();
        Vec::from_iter(links.into_iter().map(|link| link.url))
    };
    // 1.5.1 made a copyright sign of it
    let link = "http://h.example/?a=1&copy=2&region=3";
    assert_eq!(urls(link).await, [link]);
    let text = "http://h.example/caf&eacute;&#x26;&#38b&#0;&nosuch;&;&";
    assert_eq!(
        urls(text).await,
        ["http://h.example/caf\u{e9}&&b\u{fffd}&nosuch;&;&"]
    );
    assert_eq!(
        urls("xmagnet:?xt=a http:// magnet:?").await,
        ["magnet:?xt=a"]
    );
    assert_eq!(urls("_http://h/a -http://h/b").await, ["http://h/b"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_more_than_two_thousand() {
    let Some(world) = World::new().await else {
        return;
    };
    let text: String = (0..3000)
        .map(|n| format!("http://h.example/{n} "))
        .collect();
    let links = world.adder.links_in_text(&text).await.unwrap();
    assert_eq!(links.len(), 2000);
    assert_eq!(links[1999].url, "http://h.example/1999");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hoster_makes_a_page_a_download() {
    let Some(world) = World::new().await else {
        return;
    };
    let page = "<a href='https://shelf.example/f/1/'>x</a><a href='https://other.example/'>y</a>";
    let server = Server::start(move |_| Answer::ok(page)).await;
    let (url, who) = (server.url("/"), admin().who);
    let (links, _) = world.adder.links_in_page(&url, &who).await.unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!((links[0].kind, &*links[0].hoster), ("url", "shelf"));
    assert_eq!(
        server.asked()[0].header("user-agent"),
        Some("Mozilla/5.0 (compatible; DownloadCenter/1.0)")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_on_this_nas() {
    let Some(world) = World::new().await else {
        return;
    };
    let server = Server::start(|_| Answer::ok("secret http://h.example/a.zip")).await;
    let mut user = admin().who;
    user.admin = false;
    for who in [program().who, user] {
        let error = world.adder.links_in_page(&server.url("/"), &who).await;
        let error = error.unwrap_err();
        assert!(matches!(error, PageError::Unreadable(_)), "{error}");
        assert_eq!((error.status(), error.code()), (502, "fetch_failed"));
    }
    assert_eq!(server.count(), 0);
}

/// Pages that would take long when they were read carelessly.
#[tokio::test(flavor = "multi_thread")]
async fn odd_pages_are_read_quickly() {
    let Some(world) = World::new().await else {
        return;
    };
    let odd = [
        "href=\"".repeat(800_000),
        "href       ".repeat(400_000),
        "href='a' ".repeat(500_000),
        "&#".repeat(2_000_000),
        "http://".repeat(700_000),
        "http://a.b/c?".repeat(400_000),
        "magnet:?&amp;".repeat(400_000),
        "\u{3000}http://h/".repeat(400_000),
    ];
    for page in odd {
        let server = Server::start(move |_| Answer::ok(&page)).await;
        let began = std::time::Instant::now();
        world
            .adder
            .links_in_page(&server.url("/"), &admin().who)
            .await
            .unwrap();
        assert!(began.elapsed().as_secs() < 8, "{:?}", began.elapsed());
    }
}
