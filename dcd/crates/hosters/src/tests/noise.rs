//! Answers and files as nobody writes them: always an answer, in little time
//! and memory.

use std::time::{Duration, Instant};

use super::vectors_file::{Random, damaged};
use super::*;
use crate::cookies::{cookies, header, verify};
use crate::disposition::file_name;
use crate::link::{DriveLink, file_name as name_of_link, host_of};
use crate::services::drive::{DOWNLOAD, form};
use crate::value::{Value as Read, object};

#[test]
fn damaged_texts() {
    let jar = "# Netscape HTTP Cookie File\n#HttpOnly_.example.com\tTRUE\t/a\tTRUE\t4102444800\tauth\tsecret\r\nexample.com FALSE / FALSE 0 k v w\n";
    let page = r#"<p>x</p><form id="download-form" action="https://drive.usercontent.google.com/download"><input type="hidden" name="id" value="1&amp;Ab"><input type='hidden' name=confirm value=t></form>"#;
    let disposition = r#"attachment; filename="a\"b.bin"; filename*=UTF-8''%E9%9B%BB.bin"#;
    let links = "https://drive.google.com/file/u/1/d/1AbC_d-EfGhIjKlMnOp/view?resourcekey=0-a https://rapidgator.net/file/abc%2520d/x.html";
    let answer = r#"{"status":"OK","response":{"token":"t","user":{"is_premium":true,"premium_end_time":"2027-01-18 08:00:00","traffic":{"left":"12"}}},"data":{"hosts":["a.b"]},"error":{"code":"X","message":"\ud83d\ude00"}}"#;
    let texts = [jar, page, disposition, links, answer].map(|t| t.as_bytes().to_vec());
    let start = Instant::now();
    damaged(&texts, 200_000, |bytes| {
        let text = String::from_utf8_lossy(bytes);
        let _ = verify(&text, NOW);
        let count = cookies(&text).count();
        assert!(count <= text.len());
        let line = header(&text, "https://a.example.com/a/b", NOW);
        assert!(!line.contains(['\r', '\n']));
        if let Some(address) = form(&text, DOWNLOAD) {
            let host = host_of(&address).unwrap();
            assert!(address.starts_with("https://") && address.len() <= 4096);
            assert!(
                host == "google.com" || host.ends_with(".google.com"),
                "{address}"
            );
        }
        let _ = (file_name(&text), name_of_link(&text));
        if let Some(link) = DriveLink::of(&text) {
            assert!(link.id.bytes().all(|c| c.is_ascii_graphic()));
        }
        if let Some(answer) = object(bytes) {
            let answer = Read::from(&answer);
            for name in ["status", "response", "data", "error"] {
                let value = answer.get(name);
                let _ = (
                    value.text(),
                    value.whole(),
                    value.decimal(),
                    value.is_true(),
                );
                for name in ["token", "user", "hosts", "code", "message"] {
                    let value = value.get(name);
                    let _ = (value.time(), value.items().count());
                    let _ = value.get("premium_end_time").time();
                }
            }
        }
    });
    assert!(start.elapsed() < Duration::from_secs(60));
}

/// Times that are not, and some that are.
#[test]
fn damaged_times() {
    let texts = [
        "2027-01-18T08:00:00.000+08:00",
        "2027-01-18 08:00:00",
        "1800000000",
    ];
    let texts = texts.map(|t| t.as_bytes().to_vec());
    damaged(&texts, 50_000, |bytes| {
        let text = json!(String::from_utf8_lossy(bytes)).to_string();
        let answer = object(format!("{{\"t\":{text}}}").as_bytes()).unwrap();
        let _ = Read::from(&answer).get("t").time();
    });
}

/// The largest there can be, made to take long.
#[test]
fn large_texts() {
    let start = Instant::now();
    let size = 256 << 10;
    for part in [
        "<form id=\"download-form\" action=\"https://drive.google.com/\">",
        "<form id=",
        "<",
        "<input type=hidden name=id value=1>",
        "a=\"",
        "&#",
    ] {
        let page = part.repeat(size / part.len());
        let _ = form(&page, DOWNLOAD);
        let page = format!("<form id=\"download-form\" {page}");
        let _ = form(&page, DOWNLOAD);
        let _ = file_name(&format!("a; {page}"));
    }
    for part in [
        "a.b\tTRUE\t/\tTRUE\t0\ta\tb\n",
        "\n",
        "\t",
        "a ",
        "#HttpOnly_",
    ] {
        let jar = part.repeat((1 << 20) / part.len());
        let _ = (verify(&jar, NOW), header(&jar, "https://a.b/", NOW));
    }
    let mut random = Random::new(7);
    for part in ["[", "{\"a\":", "{\"a\":1},", "[],", "\"a\","] {
        let text = part.repeat((4 << 20) / part.len());
        let text = format!("[{text}0]{}", random.below(2));
        let _ = object(text.as_bytes());
    }
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
}

/// Every service, with an answer of any kind: a failure or a download.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn services_that_answer_anything() {
    let texts = [
        r#"{"status":"OK","url":"https://a.example/x","message":"premium"}"#,
        r#"{"status":200,"response":{"token":"t","user":{"is_premium":true},"download_url":"https://a.example/x","file":{"name":"n","size":1}}}"#,
        r#"{"download":"https://a.example/x","filename":"n","filesize":1,"error_code":8}"#,
        r#"{"status":"success","data":{"link":"https://a.example/x","hosts":["uptobox.com"],"user":{"isPremium":1}}}"#,
        r#"["uptobox.com","turbobit.net"]"#,
        r#"<form id="download-form" action="https://drive.usercontent.google.com/download"><input type="hidden" name="id" value="1"></form>"#,
    ];
    let random = Mutex::new(Random::new(20_261_223));
    let world = World::new(move |_| {
        let mut random = random.lock().unwrap();
        let text = texts[random.below(texts.len())].as_bytes();
        let body = match random.below(20) {
            0 => vec![b'['; 9 << 20],
            1 => b"[\"a.b\",".repeat(1 << 20),
            2..8 => text.to_vec(),
            _ => {
                let other = texts[random.below(texts.len())].as_bytes();
                random.damage(text, other)
            }
        };
        let status = [200, 200, 200, 206, 302, 401, 404, 500][random.below(8)];
        let kind = ["text/html", "application/json", "\u{e9}"][random.below(3)];
        let place = ["/x", "http://[", "https://accounts.google.com/"][random.below(3)];
        let headers = [
            ("Content-Type", kind),
            ("Location", place),
            ("Content-Range", "bytes 0-0/-5"),
            ("Content-Disposition", "a; filename=\"x"),
        ];
        Answer::new(status, &headers, body)
    })
    .await;
    let links = [
        ("1fichier", "https://1fichier.com/?a"),
        ("rapidgator", "https://rapidgator.net/file/a"),
        ("realdebrid", "https://uptobox.com/a"),
        ("alldebrid", "https://turbobit.net/a"),
        ("cookies", "https://drive.google.com/uc?id=1AbCdEfGhIjK"),
    ];
    for (kind, _) in links {
        world.put(kind, "alice", kind, "a", SECRET).await;
    }
    let start = Instant::now();
    for _ in 0..60 {
        for (kind, url) in links {
            if let Ok(found) = world.resolve("alice", url).await {
                assert!(!found.url.is_empty() && found.size >= 0);
            }
            world.hosters.verify_account("alice", kind).await.unwrap();
        }
        world.later(DAY);
    }
    assert!(start.elapsed() < Duration::from_secs(120));
}
