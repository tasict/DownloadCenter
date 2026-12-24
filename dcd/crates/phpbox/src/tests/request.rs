use super::foreign::{Random, damage};
use crate::request::{Answer, Mode, Request};
use crate::run::Found;

fn found(results: &str) -> Vec<Found> {
    let answer = format!(r#"{{"ok":true,"results":{results}}}"#);
    Answer::read(answer.as_bytes()).unwrap().found()
}

#[test]
fn questions() {
    let mut request = Request::new(Mode::Search);
    request.keyword = "a\"b\u{0}\u{e4}".to_owned();
    request.trust(true, true);
    let text = serde_json::to_value(&request).unwrap();
    assert_eq!(text["mode"], "search");
    assert_eq!(text["keyword"], "a\"b\u{0}\u{e4}");
    assert_eq!(text["capath"], "/etc/ssl/certs");
    assert_eq!(text["cainfo"], "/host/cacert.pem");
    request.trust(false, false);
    assert_eq!((request.capath, request.cainfo), ("", ""));
}

#[test]
fn answers() {
    let answer = |text: &str| Answer::read(text.as_bytes());
    assert!(answer("{}").is_some_and(|answer| !answer.ok));
    assert_eq!(
        answer(r#"{"ok":true,"verified":false}"#).unwrap().verified,
        Some(false)
    );
    for bad in [
        "",
        "null",
        "{",
        r#"{"ok":1}"#,
        r#"{"ok":true} x"#,
        r#"{"ok":true}{"ok":true}"#,
    ] {
        assert!(answer(bad).is_none(), "{bad}");
    }
}

/// Numbers and texts that cannot be are left out, results with them are not.
#[test]
fn results() {
    let one = found(
        r#"[{"title":"a","download":"b","size":12,"seeds":-1,"leechs":3.7,"hash":"h","page":"p",
            "category":"c","date":"d","more":{}}]"#,
    );
    assert_eq!(
        one,
        [Found {
            title: "a".into(),
            download: "b".into(),
            page: "p".into(),
            hash: "h".into(),
            category: "c".into(),
            date: "d".into(),
            size: Some(12),
            seeders: None,
            leechers: Some(3),
        }]
    );
    let sizes = |number: &str| found(&format!(r#"[{{"size":{number}}}]"#))[0].size;
    assert_eq!(sizes("0"), Some(0));
    assert_eq!(sizes("4611686018427387904"), Some(1 << 62));
    for number in ["9300000000000000000", "-5", "1e300", "null"] {
        assert_eq!(sizes(number), None, "{number}");
    }
    // Something else in the place of a text
    assert_eq!(
        found(r#"[{"title":["a"]},{"title":"b"},7,null,"x"]"#).len(),
        1
    );
}

#[test]
fn too_much() {
    let long = "\u{e4}".repeat(5000);
    let one = &found(&format!(
        r#"[{{"title":"{long}","download":"{long}","hash":"{long}"}}]"#
    ))[0];
    let lengths = [&one.title, &one.download, &one.hash].map(String::len);
    assert_eq!(lengths, [1000, 4096, 100]);
    let many = vec![r#"{"title":"a"}"#; 300].join(",");
    assert_eq!(found(&format!("[{many}]")).len(), 200);
}

#[test]
fn damaged_answers() {
    let good = br#"{"ok":true,"results":[{"title":"\u00e4","size":12,"seeds":-1}],"verified":true,"probe":{}}"#;
    let mut random = Random(3);
    for _ in 0..50_000 {
        let mut answer = good.to_vec();
        damage(&mut random, &mut answer);
        let _ = Answer::read(&answer).map(Answer::found);
    }
    // Deeper than anybody could mean
    let deep = format!(r#"{{"ok":true,"probe":{}"#, "[".repeat(1 << 20));
    assert!(Answer::read(deep.as_bytes()).is_none());
}
