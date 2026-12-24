//! The table of routes against that of 1.5.1.

use std::collections::{BTreeMap, BTreeSet};

use crate::route::Rule;
use crate::{routes, usage};

/// `GET /tasks` and what it asks for: `tasks:read`, `admin session`, `public`.
type Table = BTreeMap<String, String>;

/// Taken from the source of 1.5.1.
const OF_1_5_1: &str = include_str!("routes-1.5.1.json");

fn asks(scope: &str, admin: bool, session: bool, public: bool) -> String {
    let words = [
        (scope, !scope.is_empty()),
        ("admin", admin),
        ("session", session),
        ("public", public),
    ];
    let words = words.iter().filter(|(_, set)| *set).map(|(word, _)| *word);
    words.collect::<Vec<_>>().join(" ")
}

#[test]
fn every_route_of_1_5_1_and_no_other() {
    let of_rule = |rule: &Rule| {
        let scope = rule.scope.map_or("", |scope| scope.name());
        (
            format!("{} {}", rule.method, rule.path),
            asks(scope, rule.admin, rule.session, rule.public),
        )
    };
    let ours: Table = routes::ALL.iter().map(of_rule).collect();
    assert_eq!(ours.len(), routes::ALL.len(), "one is there twice");
    let theirs: Table = serde_json::from_str(OF_1_5_1).unwrap();
    let differ: Vec<_> = ours
        .keys()
        .chain(theirs.keys())
        .filter(|route| ours.get(*route) != theirs.get(*route))
        .map(|route| (route, ours.get(route), theirs.get(route)))
        .collect();
    assert!(differ.is_empty(), "{differ:#?}");
    assert_eq!(ours.len(), 105);
}

/// A route of an administrator is never open to everybody, whatever changes.
#[test]
fn what_goes_together() {
    for rule in routes::ALL {
        let route = format!("{} {}", rule.method, rule.path);
        assert!(!rule.public || (!rule.admin && !rule.session), "{route}");
        assert!(rule.scope.is_none() || !rule.public, "{route}");
        // Those that find out in the handler what the caller may do
        let open = !rule.public && !rule.session && rule.scope.is_none();
        let known = ["GET /me", "POST /tasks/bulk", "POST /commands"];
        assert_eq!(open, known.contains(&route.as_str()), "{route}");
        let contents = [
            "GET /tasks/{id}/preview",
            "GET /tasks/{id}/archive",
            "GET /tasks/{id}/torrent",
        ];
        assert_eq!(rule.contents, contents.contains(&route.as_str()), "{route}");
    }
}

#[test]
fn every_route_has_a_name_in_the_statistics() {
    let mut names = BTreeSet::new();
    for rule in routes::ALL {
        let name = usage::of_route(rule.method, rule.path);
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        assert!(name.chars().all(plain) && name.len() <= 40, "{name}");
        assert_ne!(name, "api_other", "{}", rule.path);
        assert!(names.insert(name.clone()), "{name} twice");
    }
}
