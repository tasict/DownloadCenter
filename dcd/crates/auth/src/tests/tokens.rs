use std::sync::Arc;

use dcd_store::Batch;

use super::*;
use crate::{Scope, TokenError};

const HERE: &str = "192.0.2.1";

#[tokio::test]
async fn a_token_is_edited() {
    let w = World::new().await;
    let alice = person("alice");
    let by = alice.session().unwrap();
    let (made, value) = w
        .make(&alice, |t| {
            t.scopes = vec!["tasks:read".into(), "tasks:add".into()]
        })
        .await;
    assert!(made.id.starts_with("tok_") && made.id.len() == 12);
    assert!(value.starts_with(&format!("dct_{}_", &made.id[4..])) && value.len() == 13 + 43);
    let edited = w.auth.update_token(by, &made.id, |token| {
        token.name = " renamed ".into();
        token.scopes = vec!["tasks:read".into()];
        token.rate_limit = 30;
        token.owner = "carol".into();
    });
    let edited = edited.await.unwrap();
    assert_eq!((edited.name.as_str(), edited.rate_limit), ("renamed", 30));
    assert_eq!((edited.owner.as_str(), &edited.id), ("alice", &made.id));
    // The value keeps working, with the new scopes
    let caller = w.token(&value, HERE).await.unwrap();
    assert_eq!(
        caller.scopes().iter().collect::<Vec<_>>(),
        [Scope::TasksRead]
    );
    // The same rules as for a new one, and nobody edits what is not theirs
    let settings = |token: &mut Token| token.scopes = vec!["settings:write".into()];
    let wrong = w.auth.update_token(by, &made.id, settings).await;
    let why = "Only administrators can create tokens with settings permissions";
    assert_eq!(wrong.unwrap_err().to_string(), why);
    let carol = person("carol");
    let other = w
        .auth
        .update_token(carol.session().unwrap(), &made.id, |_| {})
        .await;
    assert_eq!(other.unwrap_err(), TokenError::NotFound);
    assert_eq!(TokenError::NotFound.to_string(), "Token not found");
}

/// A token never does more than its owner can do now.
#[tokio::test]
async fn a_token_is_a_part_of_its_owner() {
    let w = World::new().await;
    // Made while alice was an administrator, which she is not now
    let was = Principal::pretend("alice", true, Kind::Person);
    let (_, value) = w
        .make(&was, |token| {
            token.scopes = vec!["tasks:read".into(), "settings:write".into()];
            token.tasks = "all".into();
            token.folders = Some(vec!["Download".into()]);
        })
        .await;
    let caller = w.token(&value, HERE).await.unwrap();
    assert!(!caller.is_admin() && !caller.sees_all() && caller.folders().is_empty());
    assert!(caller.can(Scope::TasksRead) && !caller.can(Scope::SettingsWrite));
    // Made by somebody who has become an administrator since: still only what
    // was granted then
    let was = Principal::pretend("carol", false, Kind::Person);
    let (made, value) = w.make(&was, |token| token.tasks = "all".into()).await;
    assert_eq!(made.tasks, "own");
    let caller = w.token(&value, HERE).await.unwrap();
    assert!(caller.is_admin() && !caller.sees_all() && caller.admin_in_person().is_none());
    assert!(!caller.can(Scope::SettingsRead) && !caller.can(Scope::TasksAdd));
}

/// Half a minute after an account lost the use of Download Center its tokens
/// are worth nothing, and after it got it back they work again.
#[tokio::test]
async fn a_token_ends_with_its_owners_access() {
    let w = World::new().await;
    let (_, value) = w.make(&person("alice"), |_| {}).await;
    w.token(&value, HERE).await.unwrap();
    w.nas.allow(&[]);
    w.pass(31);
    let refused = w.token(&value, HERE).await.unwrap_err();
    assert_eq!(refused, Refusal::TokenInvalid);
    w.nas.allow(&["alice"]);
    w.pass(31);
    w.token(&value, HERE).await.unwrap();
}

/// `search:use` is a scope of its own: regular users may have it, nothing else
/// implies it, and a session can search.
#[tokio::test]
async fn searching_is_a_scope_of_its_own() {
    let w = World::new().await;
    let alice = person("alice");
    let others = Scope::ALL.into_iter();
    let others = others.filter(|s| *s != Scope::SearchUse && !s.admin_only());
    let others: Vec<_> = others.map(|scope| scope.to_string()).collect();
    let (_, value) = w.make(&alice, |token| token.scopes = others).await;
    assert!(!w.token(&value, HERE).await.unwrap().can(Scope::SearchUse));
    let only = |token: &mut Token| token.scopes = vec!["search:use".into()];
    let (_, value) = w.make(&alice, only).await;
    let caller = w.token(&value, HERE).await.unwrap();
    assert!(caller.can(Scope::SearchUse) && !caller.can(Scope::TasksAdd));
    assert!(alice.can(Scope::SearchUse));
}

/// Failures are counted for each client, never against this machine: all
/// requests look like coming from here when the web server cannot be believed.
#[tokio::test]
async fn guessing_is_stopped() {
    let w = World::new().await;
    for _ in 0..25 {
        for here in ["127.0.0.1", "::1"] {
            let refused = w.token("dct_x_y", here).await.unwrap_err();
            assert_eq!(refused, Refusal::TokenInvalid);
        }
    }
    for wrong in ["dct_x_y", "dct_x", "", "x_y_z", "dct__"].repeat(4) {
        assert_eq!(
            w.token(wrong, HERE).await.unwrap_err(),
            Refusal::TokenInvalid
        );
    }
    assert_eq!(
        w.token("dct_x_y", HERE).await.unwrap_err(),
        Refusal::RateLimited
    );
    let other = w.token("dct_x_y", "192.0.2.3").await.unwrap_err();
    assert_eq!(other, Refusal::TokenInvalid);
    w.pass(601);
    assert_eq!(
        w.token("dct_x_y", HERE).await.unwrap_err(),
        Refusal::TokenInvalid
    );
}

/// Who knows a token is let in, whatever others behind the same
/// address do.
#[tokio::test]
async fn a_right_token_passes_a_stopped_address() {
    let w = World::new().await;
    let (made, value) = w.make(&person("alice"), |_| {}).await;
    for _ in 0..30 {
        let _ = w.token("dct_x_y", HERE).await;
    }
    assert_eq!(
        w.token("dct_x_y", HERE).await.unwrap_err(),
        Refusal::RateLimited
    );
    w.token(&value, HERE).await.unwrap();
    // Its id alone is no token
    let guess = format!("dct_{}_{}", &made.id[4..], "x".repeat(43));
    assert_eq!(
        w.token(&guess, HERE).await.unwrap_err(),
        Refusal::RateLimited
    );
}

/// Filling the table does not free the one who fills it.
#[tokio::test]
async fn a_full_table_of_failures() {
    let w = World::new().await;
    let client = |n: u32| std::net::Ipv4Addr::from_bits(0x0a00_0000 + n).to_string();
    for n in 0..9_999 {
        w.auth.failed(&at(&client(n)));
    }
    for _ in 0..20 {
        w.auth.failed(&at(HERE));
    }
    for n in 0..100 {
        w.auth.failed(&at(&client(20_000 + n)));
    }
    assert_eq!(w.auth.failed(&at(HERE)), Refusal::RateLimited);
}

#[tokio::test]
async fn limits_of_time_and_place() {
    let w = World::new().await;
    let (_, value) = w
        .make(&person("alice"), |token| {
            token.expires_at = nas::START + 1000;
            token.ip_allow = Some(vec!["192.0.2.0/24".into()]);
            token.rate_limit = 3;
        })
        .await;
    let elsewhere = w.token(&value, "198.51.100.1").await.unwrap_err();
    assert_eq!(elsewhere, Refusal::AddressNotAllowed);
    for _ in 0..3 {
        w.token(&value, HERE).await.unwrap();
    }
    assert_eq!(
        w.token(&value, HERE).await.unwrap_err(),
        Refusal::RateLimited
    );
    w.pass(61);
    w.token(&value, HERE).await.unwrap();
    w.pass(939);
    w.token(&value, HERE).await.unwrap();
    w.pass(1);
    assert_eq!(
        w.token(&value, HERE).await.unwrap_err(),
        Refusal::TokenExpired
    );
    // None of this was a wrong token
    for _ in 0..30 {
        let _ = w.token(&value, HERE).await;
    }
    assert_eq!(
        w.token("dct_x_y", HERE).await.unwrap_err(),
        Refusal::TokenInvalid
    );
}

/// A connection that lasts goes on with what the token may do now.
#[tokio::test]
async fn a_token_on_a_lasting_connection() {
    let w = World::new().await;
    let alice = person("alice");
    let by = alice.session().unwrap();
    let (made, value) = w.make(&alice, |_| {}).await;
    let caller = w.token(&value, HERE).await.unwrap();
    let refresh = async || w.auth.refresh(&caller, &at(HERE), "").await;
    assert!(refresh().await.unwrap().sees_like(&caller));
    let more = |token: &mut Token| token.scopes = vec!["events:read".into()];
    w.auth.update_token(by, &made.id, more).await.unwrap();
    assert!(refresh().await.unwrap().can(Scope::EventsRead));
    // It is not used by that
    assert_eq!(w.auth.tokens(by).await.unwrap()[0].use_count, 1);

    let soon = |token: &mut Token| token.expires_at = nas::START + 10;
    w.auth.update_token(by, &made.id, soon).await.unwrap();
    w.pass(11);
    assert_eq!(refresh().await.unwrap_err(), Refusal::TokenExpired);
    let never = |token: &mut Token| token.expires_at = 0;
    w.auth.update_token(by, &made.id, never).await.unwrap();
    refresh().await.unwrap();
    w.auth.revoke_token(by, &made.id).await.unwrap();
    assert_eq!(refresh().await.unwrap_err(), Refusal::TokenInvalid);
}

/// A new value ends what was opened with the old one.
#[tokio::test]
async fn a_new_value_ends_lasting_connections() {
    let w = World::new().await;
    let alice = person("alice");
    let by = alice.session().unwrap();
    let (made, old) = w.make(&alice, |_| {}).await;
    let caller = w.token(&old, HERE).await.unwrap();
    let new = w.auth.regenerate_token(by, &made.id).await.unwrap();
    let refused = w.auth.refresh(&caller, &at(HERE), "").await.unwrap_err();
    assert_eq!(refused, Refusal::TokenInvalid);
    assert_eq!(
        w.token(&old, HERE).await.unwrap_err(),
        Refusal::TokenInvalid
    );
    let caller = w.token(&new, HERE).await.unwrap();
    w.auth.refresh(&caller, &at(HERE), "").await.unwrap();
}

/// So does a list of addresses that this one is not on.
#[tokio::test]
async fn new_addresses_end_lasting_connections() {
    let w = World::new().await;
    let alice = person("alice");
    let (made, value) = w.make(&alice, |_| {}).await;
    let caller = w.token(&value, HERE).await.unwrap();
    let elsewhere = |token: &mut Token| token.ip_allow = Some(vec!["10.0.0.0/8".into()]);
    let changed = w
        .auth
        .update_token(alice.session().unwrap(), &made.id, elsewhere);
    changed.await.unwrap();
    let refused = w.auth.refresh(&caller, &at(HERE), "").await.unwrap_err();
    assert_eq!(refused, Refusal::AddressNotAllowed);
    w.auth.refresh(&caller, &at("10.1.2.3"), "").await.unwrap();
}

/// A token that may not have the contents of files. Its hash is one
/// that 1.5.1 compares with nothing.
#[tokio::test]
async fn a_token_without_the_contents_of_files() {
    let w = World::new().await;
    let alice = person("alice");
    let by = alice.session().unwrap();
    let (made, value) = w.make(&alice, |token| token.no_file_content = true).await;
    assert!(made.no_file_content);
    let caller = w.token(&value, HERE).await.unwrap();
    assert!(!caller.may_read_files() && caller.can(Scope::TasksRead));
    let stored = w.row(&made.id).await.secret_hash;
    let hash = stored.strip_prefix("no-files:").unwrap();
    assert!(hash.len() == 64 && value.ends_with(&value[13..]));
    // It stays so with a new value and when something else is changed
    let value = w.auth.regenerate_token(by, &made.id).await.unwrap();
    let rename = |token: &mut Token| token.name = "x".into();
    w.auth.update_token(by, &made.id, rename).await.unwrap();
    assert!(!w.token(&value, HERE).await.unwrap().may_read_files());
    assert!(w.row(&made.id).await.secret_hash.starts_with("no-files:"));
    assert!(w.auth.tokens(by).await.unwrap()[0].no_file_content);
    // All others have the hash of 1.x
    let (made, value) = w.make(&alice, |_| {}).await;
    assert_eq!(w.row(&made.id).await.secret_hash.len(), 64);
    assert!(w.token(&value, HERE).await.unwrap().may_read_files());
}

/// How much an account can have. What is there already stays.
#[tokio::test]
async fn how_much_an_account_can_have() {
    let w = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    let by = alice.session().unwrap();
    let (first, _) = w.make(&alice, |_| {}).await;
    let row = w.row(&first.id).await;
    let mut batch = Batch::new();
    for i in 0..60 {
        let mut row = row.clone();
        row.id = format!("tok_old{i}");
        row.name = "x".repeat(300);
        row.rate_limit = 100_000;
        batch.add_token(row);
    }
    w.store.write(batch).await.unwrap();
    let more = |token: &mut Token| {
        token.name = "x".into();
        token.scopes = vec!["tasks:read".into()];
    };
    let why = w.auth.create_token(by, more).await.unwrap_err();
    assert_eq!(why.to_string(), "An account can have at most 50 tokens");
    w.make(&carol, |_| {}).await;
    assert_eq!(w.auth.tokens(by).await.unwrap().len(), 61);
    // An old one can be changed without getting smaller
    let slower = |token: &mut Token| token.scopes = vec!["stats:read".into()];
    let changed = w.auth.update_token(by, "tok_old1", slower).await.unwrap();
    assert_eq!((changed.name.len(), changed.rate_limit), (300, 100_000));
    let longer = |token: &mut Token| token.name = "y".repeat(200);
    let why = w
        .auth
        .update_token(by, "tok_old1", longer)
        .await
        .unwrap_err();
    assert_eq!(why.to_string(), "The field name is too long");
}

/// An administrator sees and ends the tokens of others in person only.
#[tokio::test]
async fn tokens_of_others() {
    let w = World::new().await;
    let (alice, carol) = (person("alice"), person("carol"));
    let (hers, _) = w.make(&alice, |_| {}).await;
    w.pass(1);
    let (own, _) = w.make(&carol, |_| {}).await;
    let ids = |tokens: Vec<Token>| tokens.into_iter().map(|t| t.id).collect::<Vec<_>>();
    let listed = w.auth.tokens(carol.session().unwrap()).await.unwrap();
    assert_eq!(ids(listed), [own.id.as_str()]);
    let all = w.auth.all_tokens(carol.admin_in_person().unwrap()).await;
    assert_eq!(ids(all.unwrap()), [own.id.as_str(), hers.id.as_str()]);
    let revoke = async |by: &Principal, id: &str| {
        w.auth
            .revoke_token(by.session().unwrap(), id)
            .await
            .unwrap()
    };
    let agent = Principal::pretend("carol", true, Kind::Agent);
    assert!(agent.admin_in_person().is_none());
    assert_eq!(revoke(&agent, &hers.id).await, None);
    assert_eq!(revoke(&alice, &own.id).await, None);
    assert!(w.auth.token_exists(&hers.id).await.unwrap());
    assert_eq!(revoke(&carol, &hers.id).await.as_deref(), Some("alice"));
    assert!(!w.auth.token_exists(&hers.id).await.unwrap());
    assert_eq!(revoke(&carol, &hers.id).await, None);
}

/// A token that is revoked while it is used: what runs ends normally and is
/// written down, the next request is refused.
#[tokio::test]
async fn a_token_revoked_during_a_request() {
    let w = Arc::new(World::new().await);
    let alice = person("alice");
    let (made, value) = w.make(&alice, |_| {}).await;
    let caller = w.token(&value, HERE).await.unwrap();
    w.auth
        .revoke_token(alice.session().unwrap(), &made.id)
        .await
        .unwrap();
    let token = caller.token().unwrap();
    w.auth
        .audit(&token.id, &token.owner, &at(HERE), "GET", "/tasks", 200);
    let log = w
        .auth
        .audit_log(alice.session().unwrap(), 200)
        .await
        .unwrap();
    assert!(log.len() == 1 && log[0].token_id == made.id);
    assert_eq!(
        w.token(&value, HERE).await.unwrap_err(),
        Refusal::TokenInvalid
    );

    // At the same time, over and over: a request gets in or is refused, and no
    // token comes back
    for _ in 0..50 {
        let (made, value) = w.make(&alice, |_| {}).await;
        let request = {
            let w = w.clone();
            tokio::spawn(async move { w.token(&value, HERE).await.map(drop) })
        };
        w.auth
            .revoke_token(alice.session().unwrap(), &made.id)
            .await
            .unwrap();
        let answer = request.await.unwrap();
        assert!(matches!(answer, Ok(()) | Err(Refusal::TokenInvalid)));
        w.auth.flush().await.unwrap();
        assert!(!w.auth.token_exists(&made.id).await.unwrap());
        w.pass(61);
    }
}

/// Two changes at the same time both count.
#[tokio::test]
async fn changes_at_the_same_time() {
    let w = Arc::new(World::new().await);
    let alice = person("alice");
    let (made, _) = w.make(&alice, |_| {}).await;
    let by = alice.session().unwrap();
    for i in 1..20 {
        let name = format!("name {i}");
        let (a, b, c) = tokio::join!(
            w.auth
                .update_token(by, &made.id, |token| token.name = name.clone()),
            w.auth.regenerate_token(by, &made.id),
            w.auth
                .update_token(by, &made.id, |token| token.rate_limit = i),
        );
        assert!(a.is_ok() && c.is_ok());
        let caller = w.token(&b.unwrap(), HERE).await.unwrap();
        let token = caller.token().unwrap();
        assert_eq!((&token.name, token.rate_limit), (&name, i));
        w.pass(61);
    }
}

/// A token that could not be written is not handed out, and a database that
/// cannot be read does not make a token wrong.
#[tokio::test]
async fn when_the_database_fails() {
    let w = World::new().await;
    let alice = person("alice");
    let by = alice.session().unwrap();
    let (made, value) = w.make(&alice, |_| {}).await;
    w.faults.fail_batches(3);
    let wanted = |token: &mut Token| {
        token.name = "x".into();
        token.scopes = vec!["tasks:read".into()];
    };
    let failed = w.auth.create_token(by, wanted).await;
    assert!(matches!(failed, Err(TokenError::Store(_))));
    assert!(w.auth.regenerate_token(by, &made.id).await.is_err());
    assert!(w.auth.revoke_token(by, &made.id).await.is_err());
    w.token(&value, HERE).await.unwrap();
    assert_eq!(w.auth.tokens(by).await.unwrap().len(), 1);
    w.store.close();
    for _ in 0..30 {
        assert_eq!(
            w.token(&value, HERE).await.unwrap_err(),
            Refusal::Unavailable
        );
    }
}

/// What a linked chat may do, and an account somebody else acts for.
#[tokio::test]
async fn callers_without_a_request() {
    let w = World::new().await;
    let chat = w.auth.for_chat("carol", [Scope::TasksAdd]).await.unwrap();
    assert!(chat.sees_all() && chat.can(Scope::TasksAdd) && !chat.can(Scope::TasksRead));
    assert!(chat.via() == "chat" && chat.session().is_none());
    let refused = w.auth.for_chat("joe", [Scope::TasksAdd]).await;
    assert_eq!(refused.unwrap_err(), Refusal::NotOnList);
    let carol = person("carol");
    let other = w
        .auth
        .on_behalf_of(carol.admin().unwrap(), "admin")
        .await
        .unwrap();
    assert!(other.is_admin() && other.via().is_empty() && other.session().is_none());
    assert!(
        other.admin_in_person().is_none(),
        "nobody is there in person"
    );
}
