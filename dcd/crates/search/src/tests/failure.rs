use super::*;

#[test]
fn refused_answers() {
    for (status, has_key, text) in [
        (429, false, "The source is busy, try again later"),
        (503, true, "The source is busy, try again later"),
        (401, true, "The server refused the API key"),
        (403, true, "The server refused the API key"),
        (403, false, "The source answered with HTTP 403"),
        (500, true, "The source answered with HTTP 500"),
    ] {
        let failure = Failure::of_status(status, has_key);
        assert_eq!(failure.reason.to_string(), text, "{status}");
    }
}

#[test]
fn words_of_servers() {
    let secrets = [
        "SECRET/1".to_owned(),
        "SECRET".to_owned(),
        "two  words".to_owned(),
    ];
    let say = |words: &str| {
        let failure = Failure::of_torznab(201, words, &secrets, "private Keyword é&x");
        assert_eq!(
            failure.for_log(),
            "The source reported an error: {0} (torznab 201)"
        );
        let text = failure.reason.to_string();
        text.strip_prefix("The source reported an error: ")
            .unwrap()
            .to_owned()
    };
    for (words, shown) in [
        ("Incorrect parameter", "Incorrect parameter"),
        (
            "Bad PRIVATE keyword; key secret%2f1 \x07 end",
            "Bad … …; key … end",
        ),
        ("at http://h.example.org/x?apikey=SECRET now", "at … now"),
        ("at (https://h.example.org/x) now", "at (… now"),
        ("see /api?t=search now", "see /api… now"),
        ("why? because", "why? because"),
        ("é&x or %C3%A9%26x or É&X", "… or … or …"),
        ("Two  Words", "…"),
        ("two\nwords", "…"),
        ("", "201"),
    ] {
        assert_eq!(say(words), shown, "{words:?}");
    }
    assert_eq!(say(&"x".repeat(500)), format!("{}…", "x".repeat(120)));

    let reason = |code| Failure::of_torznab(code, "text", &[], "").reason;
    assert_eq!(reason(100), Reason::KeyRefused);
    assert_eq!(reason(199), Reason::KeyRefused);
    assert_eq!(reason(500), Reason::Busy);
    assert_eq!(reason(900), Reason::Reported("text".to_owned()));
}

#[test]
fn addresses_with_secrets() {
    let secrets = ["a b/ç".to_owned()];
    for address in [
        "https://x.example.org/?k=a+b%2F%C3%A7",
        "https://x.example.org/a%20b%2f%c3%a7/x",
        "https://x.example.org/?k=A+B%2F%C3%A7",
        "https://x.example.org/?k=a b/ç",
    ] {
        assert!(has_secret(address, &secrets), "{address}");
    }
    assert!(!has_secret("https://x.example.org/?k=a+b", &secrets));
}

/// Every place in a long text could be the start of the value.
#[test]
fn long_texts() {
    let start = std::time::Instant::now();
    let secret = format!("{}b", "a".repeat(2000));
    let words = "a".repeat(200_000);
    Failure::of_torznab(900, &words, &[secret], "aaaa aaab aaac");
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
}
