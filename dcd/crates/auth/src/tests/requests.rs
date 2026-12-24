use std::net::SocketAddr;

use http::{HeaderMap, HeaderValue};

use super::*;
use crate::Denied;

const PROXY: (&str, &str) = ("x-dc-auth", SECRET);

impl World {
    async fn request(
        &self,
        peer: &str,
        headers: &[(&'static str, &str)],
    ) -> Result<Principal, Denied> {
        let peer: SocketAddr = format!("{peer}:4000").parse().unwrap();
        self.auth.authenticate(&fields(headers), peer).await
    }
}

fn fields(list: &[(&'static str, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in list {
        headers.append(*name, HeaderValue::from_str(value).unwrap());
    }
    headers
}

#[tokio::test]
async fn the_order_of_credentials() {
    let w = World::new().await;
    let (_, value) = w.make(&person("carol"), |_| {}).await;
    let bearer = format!("Bearer {value}");
    let cookie = ("cookie", "NAS_USER=x; NAS_SID=alice-1");
    let ask = async |headers: &[(&'static str, &str)]| {
        let caller = w.request("127.0.0.1", headers).await;
        caller
            .map(|c| (c.user().to_owned(), c.kind()))
            .map_err(|why| why.refusal)
    };
    let is = |name: &str, kind| Ok((name.to_owned(), kind));
    assert_eq!(ask(&[cookie]).await, is("alice", Kind::Person));
    assert_eq!(
        ask(&[cookie, ("x-nas-sid", "carol-1")]).await,
        is("carol", Kind::Person)
    );
    assert_eq!(
        ask(&[cookie, ("authorization", &bearer)]).await,
        is("carol", Kind::Token)
    );
    // A wrong token is not made up for by a session
    for wrong in ["Bearer dct_x_y", "Bearer", "Basic YTpi", &value] {
        let answer = ask(&[cookie, ("authorization", wrong)]).await;
        assert_eq!(answer, Err(Refusal::TokenInvalid), "{wrong}");
    }
    assert_eq!(ask(&[]).await, Err(Refusal::NotSignedIn));
    // The daemon's port on its own says nothing about who is there
    assert_eq!(
        ask(&[PROXY, ("x-dc-remote", "192.0.2.1")]).await,
        Err(Refusal::NotSignedIn)
    );
}

/// What a request says about itself makes less of it, and only of a session.
#[tokio::test]
async fn what_a_request_says_about_itself() {
    let w = World::new().await;
    let (_, value) = w.make(&person("carol"), |_| {}).await;
    let bearer = format!("Bearer {value}");
    let session = ("x-nas-sid", "carol-1");
    for (via, kind) in [
        ("webmcp", Kind::Agent),
        ("link", Kind::Link),
        ("widget", Kind::Widget),
        ("session", Kind::Person),
    ] {
        let caller = w
            .request("127.0.0.1", &[session, ("x-dc-via", via)])
            .await
            .unwrap();
        assert_eq!(caller.kind(), kind);
        let person = matches!(kind, Kind::Person | Kind::Widget);
        assert_eq!(caller.admin_in_person().is_some(), person);
        // It stays what it is on a connection that lasts
        let again = w.auth.refresh(&caller, &at("192.0.2.1"), "").await.unwrap();
        assert_eq!(again.kind(), kind);
        let headers = [("authorization", bearer.as_str()), ("x-dc-via", via)];
        let token = w.request("127.0.0.1", &headers).await.unwrap();
        assert!(token.kind() == Kind::Token && token.session().is_none());
    }
}

#[tokio::test]
async fn a_development_instance() {
    let w = World::with(Some("alice"), |_| {}).await;
    let user = async |peer: &str, headers: &[(&'static str, &str)]| {
        let caller = w.request(peer, headers).await;
        caller
            .map(|caller| caller.user().to_owned())
            .map_err(|why| why.refusal)
    };
    assert_eq!(user("127.0.0.1", &[]).await, Ok("alice".into()));
    // Only straight from this machine, and only without credentials
    assert_eq!(user("192.0.2.1", &[]).await, Err(Refusal::NotSignedIn));
    for header in [PROXY, ("x-dc-remote", "192.0.2.1")] {
        let answer = user("127.0.0.1", &[header]).await;
        assert_eq!(answer, Err(Refusal::NotSignedIn));
    }
    let answer = user("127.0.0.1", &[("authorization", "Bearer x")]).await;
    assert_eq!(answer, Err(Refusal::TokenInvalid));
    let caller = w
        .request("127.0.0.1", &[("x-dc-via", "webmcp")])
        .await
        .unwrap();
    assert!(caller.kind() == Kind::Agent && caller.session_id().is_none());
    let again = w.auth.refresh(&caller, &at("127.0.0.1"), "").await.unwrap();
    assert!(again.kind() == Kind::Agent && again.user() == "alice");
    w.nas.calls();
    w.auth.keep_privileges().await;
    w.auth
        .grant(person("carol").admin().unwrap(), "joe")
        .await
        .unwrap();
    assert_eq!(w.nas.calls(), [""; 0], "it asked or changed the NAS");
}

/// One event for each address and reason in a minute, however many
/// tokens are tried.
#[tokio::test]
async fn wrong_tokens_are_reported_once_a_minute() {
    let w = World::new().await;
    let (_, old) = w
        .make(&person("carol"), |token| token.expires_at = nas::START - 1)
        .await;
    let refused = async |token: &str, from: &str| {
        let bearer = format!("Bearer {token}");
        let headers = [PROXY, ("x-dc-remote", from), ("authorization", &bearer)];
        w.request("127.0.0.1", &headers).await.unwrap_err()
    };
    let report = |refusal, from: Option<&str>| Denied {
        refusal,
        report: from.map(str::to_owned),
    };
    let (invalid, expired) = (Refusal::TokenInvalid, Refusal::TokenExpired);
    assert_eq!(
        refused("dct_x_1", "192.0.2.1").await,
        report(invalid, Some("192.0.2.1"))
    );
    assert_eq!(refused("dct_x_2", "192.0.2.1").await, report(invalid, None));
    assert_eq!(
        refused(&old, "192.0.2.1").await,
        report(expired, Some("192.0.2.1"))
    );
    assert_eq!(refused(&old, "192.0.2.1").await, report(expired, None));
    assert_eq!(
        refused("dct_x_1", "192.0.2.2").await,
        report(invalid, Some("192.0.2.2"))
    );
    w.pass(61);
    assert_eq!(
        refused("dct_x_3", "192.0.2.1").await,
        report(invalid, Some("192.0.2.1"))
    );
    // Being stopped is no news
    for _ in 0..30 {
        refused("dct_x_4", "192.0.2.3").await;
    }
    w.pass(61);
    assert_eq!(
        refused("dct_x_4", "192.0.2.3").await,
        report(Refusal::RateLimited, None)
    );
}

/// Codes and statuses are what clients decide by.
#[test]
fn refusals_in_the_api() {
    let all = [
        (Refusal::NotSignedIn, "not_signed_in", 401),
        (Refusal::NotOnList, "not_on_list", 403),
        (Refusal::TokenInvalid, "token_invalid", 401),
        (Refusal::TokenExpired, "token_expired", 401),
        (Refusal::AddressNotAllowed, "ip_not_allowed", 403),
        (Refusal::RateLimited, "rate_limited", 429),
        (Refusal::Unavailable, "auth_unavailable", 503),
    ];
    for (refusal, code, status) in all {
        assert_eq!((refusal.code(), refusal.status()), (code, status));
    }
}
