//! Finding what answers a request, by its method and path.
//!
//! The rules are those of the router that 1.x used, all routes in one table:
//! where a path is cleaned up first, where it is sent to the one with a slash,
//! and which methods `Allow` names.

use std::collections::BTreeSet;

use dcd_compat::text::lossy;
use dcd_compat::url::{Part, escape, unescape};

pub(crate) struct Mux<T> {
    /// The more special before the less special.
    patterns: Vec<Pattern<T>>,
}

struct Pattern<T> {
    method: &'static str,
    path: Vec<Segment>,
    target: T,
}

#[derive(Debug, PartialEq, Eq)]
enum Segment {
    Text(String),
    /// `{name}`, for a segment that is not empty.
    Any(&'static str),
    /// The `/` at the end, for everything below it.
    Rest,
}

/// The values of the `{name}`s of a pattern.
pub(crate) type Params = Vec<(&'static str, String)>;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Found<'t, T> {
    Target(&'t T, Params),
    /// The path is written another way: ask for this one, which is still
    /// escaped.
    Moved(String),
    /// The path takes these methods only.
    Methods(String),
    Nothing,
}

impl<T> Mux<T> {
    pub fn new() -> Mux<T> {
        Mux {
            patterns: Vec::new(),
        }
    }

    /// A path is text, `{name}` for one segment, and a `/` at the end for
    /// everything below.
    pub fn add(&mut self, method: &'static str, base: &str, path: &'static str, target: T) {
        let below = base.split('/').skip(1).map(|s| Segment::Text(s.to_owned()));
        let mut segments: Vec<Segment> = below.collect();
        for segment in path.split('/').skip(1) {
            segments.push(match segment {
                "" => Segment::Rest,
                _ => match segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                    Some(name) => Segment::Any(name),
                    None => Segment::Text(segment.to_owned()),
                },
            });
        }
        let pattern = Pattern {
            method,
            path: segments,
            target,
        };
        let at = self
            .patterns
            .partition_point(|other| other.ranks().le(pattern.ranks()));
        self.patterns.insert(at, pattern);
    }

    /// `path` is as it was sent, with valid escapes only.
    pub fn find(&self, method: &str, path: &str) -> Found<'_, T> {
        let sent = canonical(path);
        let clean = clean(&sent);
        let matched = self.matched(method, &clean);
        let exact = matched.as_ref().is_some_and(|(p, _)| p.is_exact(&clean));
        if !exact && !clean.ends_with('/') {
            let below = format!("{clean}/");
            if self
                .matched(method, &below)
                .is_some_and(|(p, _)| p.is_exact(&below))
            {
                return Found::Moved(below);
            }
        }
        if clean != sent {
            return Found::Moved(clean);
        }
        if let Some((pattern, params)) = matched {
            return Found::Target(&pattern.target, params);
        }
        let mut methods = self.methods(&clean);
        if !clean.ends_with('/') {
            methods.extend(self.methods(&format!("{clean}/")));
        }
        if methods.is_empty() {
            return Found::Nothing;
        }
        if methods.contains("GET") {
            methods.insert("HEAD");
        }
        Found::Methods(Vec::from_iter(methods).join(", "))
    }

    fn matched(&self, method: &str, path: &str) -> Option<(&Pattern<T>, Params)> {
        let segments = segments(path);
        let of = |method: &str| {
            self.patterns
                .iter()
                .filter(|pattern| pattern.method == method)
                .find_map(|pattern| Some((pattern, pattern.matches(&segments)?)))
        };
        match method {
            "HEAD" => of("HEAD").or_else(|| of("GET")),
            _ => of(method),
        }
    }

    fn methods(&self, path: &str) -> BTreeSet<&'static str> {
        let segments = segments(path);
        self.patterns
            .iter()
            .filter(|pattern| pattern.matches(&segments).is_some())
            .map(|pattern| pattern.method)
            .collect()
    }
}

impl<T> Pattern<T> {
    /// The smaller, the more special: text goes before `{name}`, and that
    /// before everything below, wherever two patterns differ first.
    fn ranks(&self) -> impl Iterator<Item = u8> {
        self.path.iter().map(|segment| match segment {
            Segment::Text(_) => 0,
            Segment::Any(_) => 1,
            Segment::Rest => 2,
        })
    }

    fn matches(&self, path: &[String]) -> Option<Params> {
        let mut params = Params::new();
        let mut path = path.iter();
        for segment in &self.path {
            let value = path.next()?;
            match segment {
                Segment::Text(text) if text == value => {}
                Segment::Any(name) if !value.is_empty() => params.push((name, value.clone())),
                Segment::Rest => return Some(params),
                _ => return None,
            }
        }
        path.next().is_none().then_some(params)
    }

    /// Whether the pattern stands for exactly this path, not for one above.
    fn is_exact(&self, path: &str) -> bool {
        match self.path.last() {
            Some(Segment::Rest) => {
                path.ends_with('/') && self.path.len() == path.matches('/').count()
            }
            _ => true,
        }
    }
}

/// The parts between the slashes, without their escapes. A slash at the end
/// gives an empty one.
fn segments(path: &str) -> Vec<String> {
    path.split('/')
        .skip(1)
        .map(|segment| match unescape(segment, Part::Segment) {
            Ok(text) => lossy(&text).into_owned(),
            Err(_) => segment.to_owned(),
        })
        .collect()
}

/// A path that was not escaped where it has to be is escaped anew.
fn canonical(path: &str) -> String {
    let fine = |c: u8| c.is_ascii_alphanumeric() || b"-_.~!$&'()*+,;=:@[]/%".contains(&c);
    match unescape(path, Part::Path) {
        Ok(plain) if !path.bytes().all(fine) => escape(plain, Part::Path),
        _ => path.to_owned(),
    }
}

/// The path without `.`, `..` and slashes that say nothing.
pub(crate) fn clean(path: &str) -> String {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }
    let slash = path.ends_with('/') && !parts.is_empty();
    format!("/{}{}", parts.join("/"), if slash { "/" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mux() -> Mux<&'static str> {
        let mut mux = Mux::new();
        for (method, base, path) in [
            ("GET", "/d", ""),
            ("GET", "/d", "/"),
            ("GET", "/d", "/old"),
            ("GET", "/d", "/old/"),
            ("POST", "/d", "/old/"),
            ("GET", "/d/api", "/tasks"),
            ("POST", "/d/api", "/tasks"),
            ("GET", "/d/api", "/tasks/{id}"),
            ("PATCH", "/d/api", "/tasks/{id}"),
            ("POST", "/d/api", "/tasks/bulk"),
            ("GET", "/d/api", "/tasks/{id}/files"),
            ("GET", "/d/api", "/search/{id}/torrent/{ref}"),
            ("GET", "/d/api", "/search/sources"),
        ] {
            let name = format!("{method} {base}{path}").leak();
            mux.add(method, base, path, &*name);
        }
        mux
    }

    fn find(method: &str, path: &str) -> String {
        match mux().find(method, path) {
            Found::Target(name, params) => {
                let params = params
                    .iter()
                    .map(|(name, value)| format!(" {name}={value}"));
                format!("{name}{}", params.collect::<String>())
            }
            Found::Moved(path) => format!("-> {path}"),
            Found::Methods(methods) => format!("405 {methods}"),
            Found::Nothing => "404".to_owned(),
        }
    }

    #[test]
    fn the_most_special_pattern_answers() {
        for (method, path, answer) in [
            ("GET", "/d/api/tasks", "GET /d/api/tasks"),
            ("HEAD", "/d/api/tasks", "GET /d/api/tasks"),
            ("GET", "/d/api/tasks/x", "GET /d/api/tasks/{id} id=x"),
            // Another method of a more special pattern does not get in the way
            ("GET", "/d/api/tasks/bulk", "GET /d/api/tasks/{id} id=bulk"),
            (
                "PATCH",
                "/d/api/tasks/bulk",
                "PATCH /d/api/tasks/{id} id=bulk",
            ),
            ("POST", "/d/api/tasks/bulk", "POST /d/api/tasks/bulk"),
            (
                "GET",
                "/d/api/tasks/x/files",
                "GET /d/api/tasks/{id}/files id=x",
            ),
            (
                "GET",
                "/d/api/search/a/torrent/b",
                "GET /d/api/search/{id}/torrent/{ref} id=a ref=b",
            ),
            // What no route answers goes to the page
            ("GET", "/d/api/tasks/", "GET /d/"),
            ("GET", "/d/api/tasks/x/nothing", "GET /d/"),
            ("GET", "/d/", "GET /d/"),
            ("GET", "/d", "GET /d"),
        ] {
            assert_eq!(find(method, path), answer, "{method} {path}");
        }
    }

    #[test]
    fn escapes_are_resolved_a_segment_at_a_time() {
        assert_eq!(
            find("GET", "/d/api/tasks/a%2Fb"),
            "GET /d/api/tasks/{id} id=a/b"
        );
        assert_eq!(find("GET", "/d/api/%74asks"), "GET /d/api/tasks");
        assert_eq!(
            find("GET", "/d/api/tasks/%ff"),
            "GET /d/api/tasks/{id} id=\u{fffd}"
        );
        // Not what a path may have: it is escaped before it is compared
        assert_eq!(find("GET", "/d/./a|b"), "-> /d/a%7Cb");
    }

    #[test]
    fn paths_are_cleaned_up_first() {
        for (method, path, answer) in [
            ("GET", "/d/../data/dc.db", "-> /data/dc.db"),
            ("GET", "//d/api/tasks", "-> /d/api/tasks"),
            ("GET", "/d/js/../api/./tasks", "-> /d/api/tasks"),
            ("PUT", "/d//api/tasks", "-> /d/api/tasks"),
            ("GET", "/..", "-> /"),
            ("GET", "/d/%2e%2e/data", "GET /d/"),
        ] {
            assert_eq!(find(method, path), answer, "{method} {path}");
        }
    }

    #[test]
    fn a_path_that_only_answers_with_a_slash_is_sent_there() {
        assert_eq!(find("POST", "/d/old"), "-> /d/old/");
        assert_eq!(find("GET", "/d/old"), "GET /d/old");
        assert_eq!(find("POST", "/d/old/x"), "POST /d/old/");
    }

    #[test]
    fn other_methods_are_named() {
        for (method, path, answer) in [
            ("DELETE", "/d/api/tasks", "405 GET, HEAD, POST"),
            ("OPTIONS", "/d/api/tasks/bulk", "405 GET, HEAD, PATCH, POST"),
            ("POST", "/d", "405 GET, HEAD"),
            ("PUT", "/d/old", "405 GET, HEAD, POST"),
            ("get", "/d/", "405 GET, HEAD"),
            ("GET", "/", "404"),
            ("GET", "/dx", "404"),
        ] {
            assert_eq!(find(method, path), answer, "{method} {path}");
        }
    }

    #[test]
    fn clean_paths() {
        for (path, expected) in [
            ("", "/"),
            ("/", "/"),
            ("a", "/a"),
            ("/a/b/", "/a/b/"),
            ("/a/b/..", "/a"),
            ("/a/../", "/"),
            ("/a/./", "/a/"),
            ("/../../a", "/a"),
            ("/a/...", "/a/..."),
        ] {
            assert_eq!(clean(path), expected, "{path}");
        }
    }
}
