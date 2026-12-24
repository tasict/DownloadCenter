//! The log says which source failed and why, in our own words: never what
//! somebody looked for, who it was, a key, or anything a site has said.

use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine};
use dcd_logs::{Log, Output};
use dcd_phpbox::RunError;

use super::bench::{Bench, Folder, source, state};
use super::packages::{file, module};
use super::world::Answer;
use crate::Offer;

/// The log of the process can be set once, so this is one test; the ids of its
/// sources are its own.
#[tokio::test]
async fn the_log() {
    let folder = Folder::new();
    let path = folder.path().join("dcd.log");
    let log = Log::new(Output::File(path), |_| String::new()).unwrap();
    dcd_logs::set_global(log.clone());

    // "ubuntu" in Base64, backwards and in letters, and a name
    const LEAK: &str = "dWJ1bnR1 utnubu u-b-u-n-t-u alicia SOURCETEXT";
    let bench = Bench::new(|asked| match asked.host.as_str() {
        "quoting.example.org" => {
            let words = format!(
                "Incorrect parameter q=secret ubuntu apikey=SECRETKEY at {}",
                asked.target
            );
            let words = words.replace('&', "&amp;");
            Answer::new(
                400,
                &[],
                format!(r#"<error code="201" description="{words}"/>"#),
            )
        }
        "said.example.org" => Answer::ok(format!(r#"<error code="900" description="{LEAK}"/>"#)),
        _ => Answer::ok(format!("<html>{LEAK} SECRETKEY")),
    })
    .await;
    // Its certificate is for other names
    bench.add(
        &source("log-gone", "gone.example.com"),
        &[("key", "SECRETKEY")],
    );
    bench.add_server("log-quoting", "http://quoting.example.org/api", "SECRETKEY");
    bench.add_server("log-said", "http://said.example.org/api", "SECRETKEY");
    bench.add(
        &source("log-page", "page.example.org"),
        &[("key", "SECRETKEY")],
    );
    let info =
        r#"{"name":"logged","module":"s.php","type":"search","class":"A","accountsupport":true}"#;
    let data = module(&[file("INFO", info), file("s.php", "<?php")]);
    let offer = Offer {
        accept_risk: true,
        file: BASE64_STANDARD.encode(&data),
        filename: "l.dlm".to_owned(),
        sha256: super::vectors::hex(ring::digest::digest(&ring::digest::SHA256, &data).as_ref()),
        ..Offer::default()
    };
    bench.search.install("alicia", offer).await.unwrap();
    bench.set(
        "dlm-logged",
        &[("username", "alicia"), ("password", "SECRETKEY")],
    );
    bench.switch("dlm-logged", true);
    bench.runner.lock().error = Some(RunError::Failed);

    let view = bench.find_as("alicia", true, "secret ubuntu").await;
    let told = [
        ("log-gone", "Could not connect"),
        (
            "log-quoting",
            "The source reported an error: Incorrect parameter q=… apikey=… at /api…",
        ),
        (
            "log-said",
            "The source reported an error: dWJ1bnR1 utnubu u-b-u-n-t-u alicia SOURCETEXT",
        ),
        ("log-page", "Could not read the answer"),
        ("dlm-logged", "The plugin failed"),
    ];
    for (id, reason) in told {
        assert_eq!(state(&view, id), ("failed", reason), "{id}");
    }
    let _ = bench
        .search
        .torrent("alicia", true, "secret", "ubuntu")
        .await;
    assert!(log.flush(Duration::from_secs(10)));

    let text = folder.read("dcd.log");
    // Other tests write to it too
    let ours = |line: &&str| line.contains("log-") || line.contains("logged");
    let text = Vec::from_iter(text.lines().filter(ours)).join("\n");
    for (id, reason) in told {
        let reason = reason.split_once(": ").map_or(reason, |(ours, _)| ours);
        let line = format!("search: source {id} failed: {reason}");
        assert!(text.contains(&line), "{id}:\n{text}");
    }
    assert!(text.contains("search: plugin dlm-logged ran"), "{text}");
    let private = ["secret", "SECRETKEY", "ubuntu", "example.org", "http", "?"];
    for word in LEAK.split(' ').chain(private) {
        assert!(!text.contains(word), "{word}:\n{text}");
    }
}
