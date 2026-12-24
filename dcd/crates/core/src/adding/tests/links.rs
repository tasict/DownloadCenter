//! Links that lead to a torrent.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::time::sleep;

use super::server::{Answer, Server};
use super::world::{World, admin, hash_of, program, torrent, user};
use crate::error::Error;
use crate::state::Kind;

const TRACKER: &str = "https://files.example/announce";

fn film(number: usize) -> Vec<u8> {
    let name = format!("Film {number}");
    torrent(&name, &[(&name, 5 << 20)], TRACKER, false)
}

/// `/<n>.torrent` is the film with that number.
async fn films(
    after: impl Fn(usize) -> Duration + Send + Sync + 'static,
) -> (Server, Arc<AtomicUsize>) {
    let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let seen = most.clone();
    let server = Server::slow(move |asked| {
        let number: usize = asked.path()[1..]
            .trim_end_matches(".torrent")
            .parse()
            .unwrap();
        let (now, seen, after) = (now.clone(), seen.clone(), after(number));
        async move {
            seen.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            sleep(after).await;
            now.fetch_sub(1, Ordering::SeqCst);
            Answer::ok(film(number))
        }
    });
    (server.await, most)
}

#[tokio::test(flavor = "multi_thread")]
async fn all_at_once_and_in_their_order() {
    let Some(world) = World::new().await else {
        return;
    };
    // The first ones take longest
    let (server, most) = films(|n| Duration::from_millis(400 - 20 * n as u64)).await;
    let links = (0..20)
        .map(|n| server.url(&format!("/{n}.torrent")))
        .collect();
    let began = Instant::now();
    let outcomes = world.adder.add(links, admin()).await;
    let took = began.elapsed();
    assert!(took < Duration::from_secs(4), "{took:?}");
    let most = most.load(Ordering::SeqCst);
    assert!((5..=12).contains(&most), "{most}");
    for (number, outcome) in outcomes.iter().enumerate() {
        assert_eq!(outcome.source, server.url(&format!("/{number}.torrent")));
        assert_eq!(outcome.result.as_ref().unwrap().id, hash_of(&film(number)));
    }
    let queue = world.snapshot();
    let queue = queue.queue();
    let names: Vec<_> = queue.iter().map(|task| task.name.clone()).collect();
    let expected: Vec<_> = (0..20).map(|n| format!("Film {n}")).collect();
    assert_eq!(names, expected, "the queue too");
}

/// Many requests together follow no more links at a time than one.
#[tokio::test(flavor = "multi_thread")]
async fn many_requests_at_once() {
    let Some(world) = World::new().await else {
        return;
    };
    let (server, most) = films(|_| Duration::from_millis(30)).await;
    let requests: Vec<_> = (0..10)
        .map(|request| {
            let numbers = request * 5..request * 5 + 5;
            let links = numbers
                .map(|n| server.url(&format!("/{n}.torrent")))
                .collect();
            let adder = world.adder.clone();
            tokio::spawn(async move { adder.add(links, admin()).await })
        })
        .collect();
    for request in requests {
        let outcomes = request.await.unwrap();
        assert!(outcomes.iter().all(|outcome| outcome.result.is_ok()));
    }
    assert_eq!(world.snapshot().tasks().len(), 50);
    let most = most.load(Ordering::SeqCst);
    assert!(most <= 12, "{most}");
}

/// What was sent is added, whether anybody waits for the answer or not. hide
/// gives up after a few seconds.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_waits_any_more() {
    let Some(world) = World::new().await else {
        return;
    };
    let (server, _) = films(|_| Duration::from_millis(300)).await;
    let links = (0..3)
        .map(|n| server.url(&format!("/{n}.torrent")))
        .collect();
    let adding = world.adder.add(links, admin());
    assert!(
        tokio::time::timeout(Duration::from_millis(50), adding)
            .await
            .is_err()
    );
    sleep(Duration::from_secs(2)).await;
    assert_eq!(world.snapshot().tasks().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_no_torrent_is_a_download() {
    let Some(world) = World::new().await else {
        return;
    };
    let large = {
        let files: Vec<_> = (0..60_000).map(|n| (format!("{n}"), 1)).collect();
        let files: Vec<_> = files.iter().map(|(name, size)| (&**name, *size)).collect();
        torrent("Many", &files, TRACKER, false)
    };
    assert!(large.len() > 1 << 20);
    let many = hash_of(&large);
    let server = Server::start(move |asked| match asked.path() {
        "/page.torrent" => Answer::ok("<html>not found</html>"),
        "/gone.torrent" => Answer::new(404, &[], film(1)),
        "/broken.torrent" => Answer::ok("d4:info"),
        "/moved.TORRENT" => Answer::redirect("/film.bin"),
        "/film.bin" => Answer::ok(film(1)),
        "/round.torrent" => Answer::redirect("/round.torrent"),
        "/large.torrent" => Answer::ok(&large),
        path => panic!("nobody asks for {path}"),
    });
    let server = server.await;
    let add = async |path: &str| {
        let added = world.link(&server.url(path), &admin()).await.unwrap();
        (world.task(&added.id).kind, added.id)
    };
    for path in [
        "/page.torrent",
        "/gone.torrent",
        "/broken.torrent",
        "/round.torrent",
    ] {
        assert_eq!(add(path).await.0, Kind::Http, "{path}");
    }
    assert_eq!(add("/moved.TORRENT?x").await, (Kind::Bt, hash_of(&film(1))));
    assert_eq!(add("/large.torrent").await, (Kind::Bt, many));
    // Only the name of the file counts
    assert_eq!(add("/film.zip?x=.torrent").await.0, Kind::Http);
}

/// Only an administrator's own hand reaches the NAS itself.
#[tokio::test(flavor = "multi_thread")]
async fn torrents_on_this_nas() {
    let Some(world) = World::new().await else {
        return;
    };
    let (server, _) = films(|_| Duration::ZERO).await;
    for (number, choices) in [program(), user("bob")].into_iter().enumerate() {
        let link = server.url(&format!("/{number}.torrent"));
        let added = world.link(&link, &choices).await.unwrap();
        let task = world.task(&added.id);
        assert_eq!(task.kind, Kind::Http, "it fails later, with a reason");
        assert_eq!(task.options.guarded, choices.who.by_program);
    }
    assert_eq!(server.count(), 0);
    let mut choices = admin();
    choices.who.ways.torrents = false;
    let result = world.link(&server.url("/7.torrent"), &choices).await;
    assert_eq!(result.unwrap_err().error.code(), "source_not_allowed");
    choices.who.ways.urls = false;
    let result = world.link(&server.url("/7.torrent"), &choices).await;
    let error = result.unwrap_err().error;
    assert_eq!(error, Error::NotForToken(crate::error::Way::Url));
}

/// Ten servers that never answer cost as long as one.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes half a minute"]
async fn servers_that_never_answer() {
    let Some(world) = World::new().await else {
        return;
    };
    let (server, _) = films(|_| Duration::from_secs(3600)).await;
    let links = (0..10)
        .map(|n| server.url(&format!("/{n}.torrent")))
        .collect();
    let began = Instant::now();
    let outcomes = world.adder.add(links, admin()).await;
    let took = began.elapsed();
    assert!(took < Duration::from_secs(35), "{took:?}");
    assert!(outcomes.iter().all(|outcome| outcome.result.is_ok()));
}
