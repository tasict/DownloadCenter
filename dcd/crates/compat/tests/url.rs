//! URLs taken apart and put together. The vectors about URLs are run by the
//! crate that makes task ids of them.

#![allow(clippy::unwrap_used)]

mod vectors;

use std::time::Instant;

use dcd_compat::url::{Part, Query, Url, UrlError, escape, unescape};
use vectors::{bytes, cases, damaged};

#[test]
fn parts() {
    let url = Url::parse("HTTP://us%65r:p%40@H.example:8080/a%2Fb%20c?x=1&y#f%20g").unwrap();
    assert_eq!(url.scheme, "http");
    let user = url.user.as_ref().unwrap();
    assert_eq!(
        (&user.name[..], user.password.as_deref()),
        (&b"user"[..], Some(&b"p@"[..]))
    );
    assert_eq!((&*url.hostname(), url.port()), ("H.example", "8080"));
    assert_eq!(url.path(), b"/a/b c");
    assert_eq!(url.raw_query, b"x=1&y");
    assert_eq!(url.fragment(), b"f g");
    assert_eq!(
        url.to_string(),
        "http://user:p%40@H.example:8080/a%2Fb%20c?x=1&y#f%20g"
    );

    let url = Url::parse("magnet:?xt=urn:btih:a&dn=b+c%26").unwrap();
    assert_eq!((url.scheme.as_str(), url.opaque.len()), ("magnet", 0));
    assert_eq!(url.query().get("dn"), Some(&b"b c&"[..]));

    let url = Url::parse("http://[FE80::1%25eth0]:80/").unwrap();
    assert_eq!((&*url.hostname(), url.port()), ("FE80::1%eth0", "80"));
    assert_eq!(url.to_string(), "http://[FE80::1%25eth0]:80/");
}

/// What comes back is what went in, or its other form.
#[test]
fn round_trips() {
    for (text, other) in [
        ("", ""),
        ("*", "*"),
        ("a", "a"),
        ("/a", "/a"),
        ("//h/a", "//h/a"),
        ("///a", "///a"),
        ("?", "?"),
        ("??", "??"),
        ("#", ""),
        ("#a b", "#a%20b"),
        ("http:", "http:"),
        ("http://", "http:"),
        ("http:///a", "http:///a"),
        ("http:/a", "http:/a"),
        ("http://h", "http://h"),
        ("http://@h", "http://@h"),
        ("http://:@h", "http://:@h"),
        ("http://h:", "http://h:"),
        ("http://h/%zz?", "invalid URL escape \"%zz\""),
        ("http://h/a b%2f\u{e9}", "http://h/a%20b/%C3%A9"),
        ("http://h/%2f%7e", "http://h/%2f%7e"),
        ("http://h/%2A", "http://h/%2A"),
        ("%2A", "*"),
        ("http://h/[a]'(b)", "http://h/[a]'(b)"),
        ("mailto:a@b?c", "mailto:a@b?c"),
        ("x:/%2fa", "x:/%2fa"),
        ("a/b:c", "a/b:c"),
        ("a:b", "a:b"),
        ("a%3Ab", "a%3Ab"),
        ("1a:b", "first path segment in URL cannot contain colon"),
        (":a", "missing protocol scheme"),
        ("http://h\n", "net/url: invalid control character in URL"),
        ("http://h/#\n", "http://h/#%0A"),
        ("http://h y/", "invalid character \" \" in host name"),
        ("http://h%41/", "invalid URL escape \"%41\""),
        ("http://h:8a/", "invalid port \":8a\" after host"),
        ("http://a:b:8/", "invalid port \":b:8\" after host"),
        ("ftp://a:b:8/", "ftp://a:b:8/"),
        ("http://[::1/", "missing ']' in host"),
        ("http://[1.2.3.4]/", "invalid IP-literal"),
        ("http://[::1%25]/", "invalid IP-literal"),
        ("http://a[::1]/", "invalid IP-literal"),
        ("http://a b@h/", "net/url: invalid userinfo"),
    ] {
        let result = match Url::parse(text) {
            Ok(url) => url.to_string(),
            Err(error) => error.to_string(),
        };
        assert_eq!(result, other, "{text:?}");
    }
}

#[test]
fn escapes() {
    let text = "a b/\u{e9}+&=;,?:@$~!*'()\"%";
    for (part, expected) in [
        (Part::Path, "a%20b/%C3%A9+&=;,%3F:@$~%21%2A%27%28%29%22%25"),
        (
            Part::Segment,
            "a%20b%2F%C3%A9+&=%3B%2C%3F:@$~%21%2A%27%28%29%22%25",
        ),
        (
            Part::User,
            "a%20b%2F%C3%A9+&=;,%3F%3A%40$~%21%2A%27%28%29%22%25",
        ),
        (
            Part::Query,
            "a+b%2F%C3%A9%2B%26%3D%3B%2C%3F%3A%40%24~%21%2A%27%28%29%22%25",
        ),
        (Part::Fragment, "a%20b/%C3%A9+&=;,?:@$~!*%27()%22%25"),
    ] {
        assert_eq!(escape(text, part), expected);
        assert_eq!(unescape(expected, part).unwrap(), text.as_bytes());
    }
    assert_eq!(unescape("a+b", Part::Segment).unwrap(), b"a+b");
    for (text, wrong) in [
        ("%", "%"),
        ("a%4", "%4"),
        ("%4g1", "%4g"),
        ("a%\u{e9}b", "%\u{e9}"),
    ] {
        assert_eq!(
            unescape(text, Part::Query),
            Err(UrlError::Escape(wrong.into()))
        );
    }
}

#[test]
fn queries() {
    let query = Query::parse("b=1&a=x%20y&&b=2;c&b=3&=4&c&d=%zz&%62=5&e=f=g");
    let all: Vec<_> = query.iter().map(|(n, v)| [n, b"|", v].concat()).collect();
    let all: Vec<_> = all
        .iter()
        .map(|p| std::str::from_utf8(p).unwrap())
        .collect();
    assert_eq!(all, ["b|1", "a|x y", "b|3", "|4", "c|", "b|5", "e|f=g"]);
    assert_eq!(query.encode(), "=4&a=x+y&b=1&b=3&b=5&c=&e=f%3Dg");
    assert_eq!(query.all("b").count(), 3);
    assert_eq!((query.get("c"), query.get("d")), (Some(&b""[..]), None));
    let many = |n: usize| Query::parse("a=1&".repeat(n - 1)).iter().count();
    assert_eq!((many(10_000), many(10_001)), (9_999, 0));
    let mut query = Query::default();
    query.add("z", "1");
    query.add("a", b"\xff".to_vec());
    assert_eq!(query.encode(), "a=%FF&z=1");
}

/// Damaged URLs: no panic, and what was written once is read as the same.
#[test]
fn damaged_input() {
    let mut texts = Vec::new();
    for topic in ["url", "magnet-parse"] {
        texts.extend(cases(topic).iter().map(|case| bytes(&case.input)));
    }
    let mut good = 0;
    damaged(&texts, 100_000, |text| {
        let Ok(url) = Url::parse(text) else {
            return;
        };
        good += 1;
        let _ = (url.hostname(), url.port(), url.query().encode());
        let written = url.to_bytes();
        if let Ok(again) = Url::parse(&written) {
            assert_eq!(again.to_bytes(), written, "{:?}", text.escape_ascii());
            assert_eq!((again.host, again.user), (url.host, url.user));
        }
    });
    assert!(good > 10_000, "{good}");
}

#[test]
fn large_input_takes_linear_time() {
    let started = Instant::now();
    for (start, unit) in [
        ("http://", "a"),
        ("http://", "a@"),
        ("http://", ":"),
        ("ftp://", ":"),
        ("http://[", "[]"),
        ("http://[::1", "%25"),
        ("http://h/", "%"),
        ("http://h/", "%41"),
        ("http://h/", "/."),
        ("http://h/", "?"),
        ("http://h/?", "&"),
        ("http://h/?", "a=%41"),
        ("http://h/#", " "),
        ("", ":"),
        ("", "a"),
    ] {
        let text = start.to_owned() + &unit.repeat((4 << 20) / unit.len());
        if let Ok(url) = Url::parse(&text) {
            let _ = (url.to_bytes(), url.query().encode());
        }
    }
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}
