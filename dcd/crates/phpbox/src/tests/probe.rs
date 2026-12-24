use dcd_sys::Exit;
use serde_json::{Value, json};

use crate::probe::{NO_CURL, NOT_STARTED, judge};
use crate::relay::Counts;
use crate::sandbox::Ended;

fn seen() -> Value {
    json!({
        "curl": true, "functions": [], "direct": false, "relay": "dcd-probe-ok", "outside": false,
        "loosened": false, "writable": [], "tmp": true, "refused": 1,
    })
}

fn ended(answer: Option<Vec<u8>>) -> Ended {
    Ended {
        answer,
        exit: Exit::Code(0),
        counts: Counts {
            asked: true,
            tunnelled: true,
            ..Counts::default()
        },
    }
}

fn answered(seen: Value) -> Ended {
    ended(Some(
        json!({"ok": true, "probe": seen}).to_string().into_bytes(),
    ))
}

#[test]
fn everything_has_to_be_right() {
    assert_eq!(judge(&answered(seen())), Ok(()));
    for (field, value, flaw) in [
        ("curl", json!(false), NO_CURL),
        ("functions", json!(["exec"]), "functions"),
        ("direct", json!(true), "network"),
        ("relay", json!(""), "relay"),
        ("outside", json!(true), "open_basedir"),
        ("loosened", json!(true), "open_basedir"),
        ("writable", json!(["/plugin"]), "files"),
        ("tmp", json!(false), "files"),
        // The FIFO was made, or something else was in its way
        ("refused", json!(0), "calls"),
        ("refused", json!(13), "calls"),
        ("refused", json!("1"), "answer"),
        ("tmp", json!(null), "answer"),
    ] {
        let mut seen = seen();
        seen[field] = value;
        assert_eq!(judge(&answered(seen)), Err(flaw), "{field}");
    }
}

/// What PHP says about the network, the relay has to have seen.
#[test]
fn the_relay_was_asked() {
    for (asked, tunnelled) in [(false, true), (true, false)] {
        let mut ended = answered(seen());
        ended.counts = Counts {
            asked,
            tunnelled,
            ..Counts::default()
        };
        assert_eq!(judge(&ended), Err("relay"));
    }
}

#[test]
fn no_answer() {
    assert_eq!(judge(&ended(None)), Err("answer"));
    for answer in [
        "",
        "{}",
        r#"{"ok":true}"#,
        r#"{"ok":false,"probe":{}}"#,
        "x",
    ] {
        assert_eq!(
            judge(&ended(Some(answer.into()))),
            Err("answer"),
            "{answer}"
        );
    }
    let mut ended = ended(Some(Vec::new()));
    ended.exit = Exit::Code(127);
    assert_eq!(judge(&ended), Err(NOT_STARTED));
}
