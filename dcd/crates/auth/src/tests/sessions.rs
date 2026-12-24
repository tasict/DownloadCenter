use std::sync::Arc;

use tokio::task::JoinSet;
use tokio::task::yield_now;

use super::nas::until;
use super::*;

#[tokio::test]
async fn who_signed_in() {
    let w = World::new().await;
    let carol = w.session("carol-1", "192.0.2.1").await.unwrap();
    assert_eq!(
        (carol.user(), carol.role(), carol.via()),
        ("carol", "admin", "session")
    );
    assert!(carol.sees_all() && carol.admin_in_person().is_some());
    assert_eq!(carol.session_id().unwrap().as_str(), "carol-1");
    let alice = w.session("alice-1", "192.0.2.1").await.unwrap();
    assert_eq!((alice.user(), alice.role()), ("alice", "user"));
    assert!(!alice.sees_all() && alice.person().is_some() && alice.admin().is_none());
    // QTS knows joe but does not let him use Download Center
    let joe = w.session("joe-1", "192.0.2.1").await;
    assert_eq!(joe.unwrap_err(), Refusal::NotOnList);
    let nobody = w.session("mallory-1", "192.0.2.1").await;
    assert_eq!(nobody.unwrap_err(), Refusal::NotSignedIn);
    // A row is only made for who gets in
    let users = w.store.read(|db| db.users()).await.unwrap();
    let names: Vec<_> = users.iter().map(|user| user.name.as_str()).collect();
    assert_eq!(names, ["alice", "carol"]);
}

/// A sid QTS refused is not asked about again for a while, and one that cannot
/// be one is never asked about.
#[tokio::test]
async fn how_long_an_answer_counts() {
    let w = World::new().await;
    for _ in 0..3 {
        let refused = w.session("bad-1", "192.0.2.7").await;
        assert_eq!(refused.unwrap_err(), Refusal::NotSignedIn);
        w.session("alice-1", "192.0.2.7").await.unwrap();
    }
    assert_eq!(w.server.asked().len(), 2);
    for sid in ["", "a b", "x;y", "\0", &"x".repeat(200)] {
        let refused = w.session(sid, "192.0.2.7").await;
        assert_eq!(refused.unwrap_err(), Refusal::NotSignedIn);
    }
    assert_eq!(w.server.asked().len(), 0);
    w.pass(29);
    w.session("alice-1", "192.0.2.7").await.unwrap();
    assert_eq!(w.server.asked().len(), 0);
    w.pass(1);
    w.session("alice-1", "192.0.2.7").await.unwrap();
    assert!(w.session("bad-1", "192.0.2.7").await.is_err());
    assert_eq!(w.server.asked().len(), 1);
    w.pass(31);
    assert!(w.session("bad-1", "192.0.2.7").await.is_err());
    assert_eq!(w.server.asked().len(), 1);
}

/// A client that sends many unknown sids stops costing questions, and what it
/// is told does not read as a sign-out.
#[tokio::test]
async fn made_up_sessions_are_limited() {
    let w = World::new().await;
    for i in 0..100 {
        let _ = w.session(&format!("rnd-{i}"), "192.0.2.8").await;
    }
    assert_eq!(w.server.asked().len(), 30);
    let next = w.session("rnd-next", "192.0.2.8").await;
    assert_eq!(next.unwrap_err(), Refusal::Unavailable);
    // Another client is not affected, and this one not for ever
    let other = w.session("rnd-next", "192.0.2.9").await;
    assert_eq!(other.unwrap_err(), Refusal::NotSignedIn);
    w.pass(61);
    w.session("alice-1", "192.0.2.8").await.unwrap();
}

/// Somebody behind the same address who makes up sids does not stop
/// those whose session QTS knows.
#[tokio::test]
async fn a_session_that_was_good_passes_a_limited_address() {
    let w = World::new().await;
    w.session("alice-1", "192.0.2.8").await.unwrap();
    for i in 0..100 {
        let _ = w.session(&format!("rnd-{i}"), "192.0.2.8").await;
    }
    w.server.asked();
    // Long enough that QTS has to be asked again, while the limit still holds
    w.pass(31);
    w.session("alice-1", "192.0.2.8").await.unwrap();
    assert_eq!(w.server.asked().len(), 1);
    let fresh = w.session("alice-2", "192.0.2.8").await;
    assert_eq!(fresh.unwrap_err(), Refusal::Unavailable);
}

/// A machine has a whole network of IPv6 addresses to send from.
#[tokio::test]
async fn an_ipv6_network_counts_as_one_client() {
    let w = World::new().await;
    for i in 0..100 {
        let _ = w
            .session(&format!("rnd-{i}"), &format!("2001:db8::{i:x}"))
            .await;
    }
    assert_eq!(w.server.asked().len(), 30);
    let next = w.session("rnd-next", "2001:db8:0:1::1").await;
    assert_eq!(next.unwrap_err(), Refusal::NotSignedIn);
}

/// When the web server cannot be believed every request comes from here.
#[tokio::test]
async fn this_machine_is_not_limited() {
    let w = World::new().await;
    for i in 0..40 {
        let _ = w.session(&format!("rnd-{i}"), "127.0.0.1").await;
    }
    assert_eq!(w.server.asked().len(), 40);
}

/// Fifty requests with one sid are one question.
#[tokio::test]
async fn equal_sessions_are_asked_about_once() {
    let w = Arc::new(World::new().await);
    w.server.wait();
    let mut requests = JoinSet::new();
    for _ in 0..50 {
        let w = w.clone();
        requests.spawn(async move { w.session("alice-1", "192.0.2.1").await.unwrap() });
    }
    until(|| w.server.waiting() == 1).await;
    w.server.go();
    let callers = requests.join_all().await;
    assert!(callers.len() == 50 && callers.iter().all(|c| c.user() == "alice"));
    assert_eq!(w.server.asked().len(), 1);
}

/// The first of them going away does not take the answer with it; all of them
/// going away ends the question and gives its place back.
#[tokio::test]
async fn requests_that_leave() {
    let w = Arc::new(World::new().await);
    w.server.wait();
    let ask = |id: String| {
        let w = w.clone();
        tokio::spawn(async move { w.session(&id, "192.0.2.1").await.map(drop) })
    };
    let (first, second) = (ask("alice-1".into()), ask("alice-1".into()));
    until(|| w.server.waiting() == 1).await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    w.server.go();
    assert_eq!(second.await.unwrap(), Ok(()));
    assert_eq!(w.server.asked().len(), 1);

    w.server.wait();
    let all: Vec<_> = (0..8).map(|i| ask(format!("carol-{i}"))).collect();
    until(|| w.server.waiting() == 8).await;
    let ninth = ask("alice-9".into());
    for _ in 0..100 {
        yield_now().await;
    }
    assert_eq!(w.server.waiting(), 8);
    for request in all {
        request.abort();
    }
    // Their places are free without an answer from QTS
    until(|| {
        w.server
            .asked()
            .iter()
            .any(|asked| asked.sid() == "alice-9")
    })
    .await;
    w.server.go();
    assert_eq!(ninth.await.unwrap(), Ok(()));
}

/// At most eight questions at a time, and who waited for a place is not asked
/// about any more when the limit was reached meanwhile.
#[tokio::test]
async fn a_flood_of_sessions() {
    let w = Arc::new(World::new().await);
    let mut requests = JoinSet::new();
    for i in 0..200 {
        let w = w.clone();
        requests.spawn(async move {
            let answer = w.session(&format!("rnd-{i}"), "192.0.2.8").await;
            answer.unwrap_err()
        });
    }
    let answers = requests.join_all().await;
    assert!(w.server.most() <= 8);
    // Seven more may have been on their way
    let asked = w.server.asked().len();
    assert!((30..=37).contains(&asked), "{asked}");
    let refused = answers.iter().filter(|why| **why == Refusal::NotSignedIn);
    assert_eq!(refused.count(), asked);
}

#[tokio::test]
async fn signing_out() {
    let w = Arc::new(World::new().await);
    w.session("alice-1", "192.0.2.1").await.unwrap();
    w.auth.forget_session("alice-1");
    w.session("alice-1", "192.0.2.1").await.unwrap();
    assert_eq!(w.server.asked().len(), 2);
    // An answer from before the sign-out is not kept
    w.pass(31);
    w.server.wait();
    let request = {
        let w = w.clone();
        tokio::spawn(async move { w.session("alice-1", "192.0.2.1").await.map(drop) })
    };
    until(|| w.server.waiting() == 1).await;
    w.auth.forget_session("alice-1");
    w.server.go();
    request.await.unwrap().unwrap();
    w.session("alice-1", "192.0.2.1").await.unwrap();
    assert_eq!(w.server.asked().len(), 2);
}

/// QTS saying nothing is neither a yes nor a sign-out.
#[tokio::test]
async fn no_answer_from_qts() {
    let mut w = World::new().await;
    w.server = Server::start(|_| nas::http("500 Internal Server Error", b"")).await;
    w.nas.listens(w.server.port, Who::Root);
    w.auth = Auth::new(
        w.store.clone(),
        Qts::new(w.nas.place(w.server.port)),
        ProxySecret::default(),
        None,
    );
    for _ in 0..2 {
        let answer = w.session("alice-1", "192.0.2.1").await;
        assert_eq!(answer.unwrap_err(), Refusal::Unavailable);
    }
    assert_eq!(w.server.asked().len(), 2);
}
