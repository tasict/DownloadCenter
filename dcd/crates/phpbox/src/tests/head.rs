use super::foreign::{Random, damage};
use crate::head::Ask;

fn plain(head: &str) -> (String, String) {
    match Ask::read(head.as_bytes()) {
        Some(Ask::Plain { target, head }) => (target, String::from_utf8(head).unwrap()),
        other => panic!("{head}: {other:?}"),
    }
}

/// The target gets a request as a browser would send it.
#[test]
fn requests() {
    let (target, head) = plain(
        "GET http://site.example/s?q=ubuntu HTTP/1.1\r\nHost: other.example\r\n\
         Proxy-Authorization: Basic eDp5\r\nProxy-Connection: keep-alive\r\nKeep-Alive: 5\r\n\
         Connection: X-Secret , close\r\nx-secret: 1\r\nX-Plain: 2\r\nTE: trailers\r\n\
         Upgrade: h2c\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    assert_eq!(target, "site.example");
    assert_eq!(
        head,
        "GET /s?q=ubuntu HTTP/1.1\r\nHost: site.example\r\nX-Plain: 2\r\n\
         Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    );
    for (wanted, target, path) in [
        ("http://a.example", "a.example", "/"),
        ("HTTP://a.example:80", "a.example:80", "/"),
        ("http://a.example?q", "a.example", "/?q"),
        ("http://a.example/a//b?c#d", "a.example", "/a//b?c"),
        (
            "http://[2606:4700::1111]:80/a",
            "[2606:4700::1111]:80",
            "/a",
        ),
        ("http://a.example/a@b:c", "a.example", "/a@b:c"),
    ] {
        let (to, head) = plain(&format!("GET {wanted} HTTP/1.0\r\n\r\n"));
        assert_eq!(to, target);
        let expected =
            format!("GET {path} HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n");
        assert_eq!(head, expected, "{wanted}");
    }
}

#[test]
fn bytes_stay_as_they_are() {
    let head = b"GET http://a.example/\xff\xc3 HTTP/1.1\r\nX: \xe4\x80\r\n\r\n";
    let Some(Ask::Plain { head, .. }) = Ask::read(head) else {
        panic!()
    };
    let expected =
        b"GET /\xff\xc3 HTTP/1.1\r\nHost: a.example\r\nX: \xe4\x80\r\nConnection: close\r\n\r\n";
    assert_eq!(head, expected);
}

#[test]
fn tunnels() {
    for (target, host) in [
        ("a.example:443", "a.example"),
        ("a.example", "a.example"),
        ("[2606:4700::1111]:443", "[2606:4700::1111]"),
    ] {
        let ask = Ask::read(format!("CONNECT {target} HTTP/1.1\r\n\r\n").as_bytes());
        let ask = ask.unwrap();
        assert_eq!(ask.url(), format!("https://{target}/"));
        assert_eq!(ask.host(), host);
    }
}

#[test]
fn not_for_a_proxy() {
    for head in [
        "",
        "\r\n\r\n",
        "GET\r\n\r\n",
        "GET /s HTTP/1.1\r\nHost: a.example\r\n\r\n",
        "GET ftp://a.example/ HTTP/1.1\r\n\r\n",
        "GET https://a.example/ HTTP/1.1\r\n\r\n",
        "GET http:///x HTTP/1.1\r\n\r\n",
        "GET http://user:password@a.example/ HTTP/1.1\r\n\r\n",
        "GET http://a.example\\@b.example/ HTTP/1.1\r\n\r\n",
        "GET http://a.example/ HTTP/2\r\n\r\n",
        "GET http://a.example/ HTTP/1.1 \r\n\r\n",
        "GET  http://a.example/ HTTP/1.1\r\n\r\n",
        "GET http://a.example/\tx HTTP/1.1\r\n\r\n",
        " http://a.example/ HTTP/1.1\r\n\r\n",
        "GET http://\u{e4}.example/ HTTP/1.1\r\n\r\n",
        "CONNECT a.example:443/ HTTP/1.1\r\n\r\n",
        "CONNECT x@a.example:443 HTTP/1.1\r\n\r\n",
        "CONNECT http://a.example:443 HTTP/1.1\r\n\r\n",
        // One request in the header of another
        "GET http://a.example/ HTTP/1.1\r\nX: 1\nGET /b HTTP/1.1\r\n\r\n",
        "GET http://a.example/ HTTP/1.1\r\nX: 1\r2\r\n\r\n",
        "GET http://a.example/ HTTP/1.1\r\n folded\r\n\r\n",
        "GET http://a.example/ HTTP/1.1\r\nNo colon\r\n\r\n",
        "GET http://a.example/ HTTP/1.1\r\n: no name\r\n\r\n",
        "GET http://a.example/ HTTP/1.1\r\nBad name: 1\r\n\r\n",
    ] {
        assert_eq!(Ask::read(head.as_bytes()), None, "{head:?}");
    }
}

/// Whatever comes, there is one request with one host in what goes out.
#[test]
fn damaged() {
    let mut random = Random(7);
    let good =
        b"POST http://a.example/a?b HTTP/1.1\r\nHost: a.example\r\nConnection: x\r\nX: y\r\n\r\n";
    for _ in 0..100_000 {
        let mut head = good.to_vec();
        damage(&mut random, &mut head);
        if let Some(Ask::Plain { target, head }) = Ask::read(&head) {
            assert!(head.ends_with(b"\r\n\r\n"));
            let head: String = head.iter().map(|byte| char::from(*byte)).collect();
            let lines: Vec<_> = head.split("\r\n").collect();
            assert!(!head.replace("\r\n", "").contains(['\r', '\n']), "{head}");
            assert_eq!(lines[1], format!("Host: {target}"));
            let hosts = lines
                .iter()
                .filter(|l| l.to_lowercase().starts_with("host:"));
            assert_eq!(hosts.count(), 1, "{head}");
        }
    }
}
