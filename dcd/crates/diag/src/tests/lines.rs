use std::time::{Duration, Instant};

use crate::names::{Names, What};
use crate::redact::Redactor;
use crate::tests::vectors::{bytes, cases};

const A: &str = "0123456789abcdef0123456789abcdef01234567";
const B: &str = "fedcba9876543210fedcba9876543210fedcba98";

/// The names of the vectors: `logRedaction` in `official.go`.
fn names() -> Names {
    let mut names = Names::default();
    let (a, b) = (names.task(A[..8].into()), names.task(B[..8].into()));
    names.add(A, What::Task(a));
    names.add("My Holiday Video 2026.mkv", What::Name(a));
    names.add("https://files.example.org/x/y?token=abc", What::Link(a));
    names.add("files.example.org", What::Host);
    names.add("photos", What::Name(a));
    names.account("alice");
    names.add("Download", What::Name(a));
    names.add("42", What::Name(a));
    names.account("bob");
    names.add("資料夾", What::Name(b));
    names.account("Alice");
    names.add("My Holiday", What::Name(b));
    names.add("x", What::Name(b));
    names.add("", What::Name(b));
    // One without a task, which 2.0 does not have
    names.add("orphan name", What::Host);
    names
}

fn shown(line: &str) -> String {
    Redactor::new(names(), String::new()).text(line)
}

/// Lines of which 2.0 shows less than 1.5.1, or shows it in another way.
const DIFFERENT: [(&str, &str); 10] = [
    // What nobody told us is a name
    (
        "photoshop.log and photos",
        "<name> and <name in task 01234567>",
    ),
    ("資料夾 and 新資料夾2", "<name in task fedcba98> and <name>"),
    ("a\tb\u{1}c\u{FFFD}", "a\tb\u{1}<name>"),
    ("mail joe@example.com now", "mail <mail address> now"),
    ("token dct_abcdefghijklmnopqrstuvwxyz", "token <code>"),
    // 1.5.1 replaced the name first and then cut in front of it
    (
        "home /share/homes/bob/Download/x and /share/CACHEDEV1_DATA/@DownloadCenterTemp/fedcba9876543210fedcba9876543210fedcba98/a",
        "home /share/homes/… and /share/CACHEDEV1_DATA/@DownloadCenterTemp/…",
    ),
    ("/share/homes/alice", "/share/homes/…"),
    (
        "https://files.example.org/x/y?token=abcd",
        "https://<host>/…",
    ),
    ("https://files.example.org/other", "https://<host>/…"),
    (
        "::1 and [::1]:80 and ::ffff:10.0.0.1",
        "::1 and [::1]:80 and <IP>",
    ),
];

#[test]
fn it_hides_what_1_5_1_hides() {
    let mut wrong = Vec::new();
    for case in cases("log-redaction") {
        let mut redactor = Redactor::new(names(), "2026/11/01 00:00:00".into());
        let output = case.output.unwrap();
        let lines = case.input["lines"].as_array().unwrap();
        for (line, expected) in lines.iter().zip(output["lines"].as_array().unwrap()) {
            let line = bytes(line);
            let shown = redactor.line(&line);
            let line = String::from_utf8_lossy(&line);
            let text = line.get(20..).unwrap_or_default();
            let expected = match DIFFERENT.iter().find(|(line, _)| *line == text) {
                _ if text == "orphan name" => Some(format!("{}<host>", &line[..20])),
                Some((_, now)) => Some(format!("{}{now}", &line[..20])),
                None if expected.is_null() => None,
                None => Some(String::from_utf8_lossy(&bytes(expected)).into_owned()),
            };
            if shown != expected {
                wrong.push(format!("{line}\n  is   {shown:?}\n  not  {expected:?}"));
            }
        }
        assert_eq!(redactor.counts.lines, output["dropped"], "{}", case.name);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What must not be in the log of anybody.
#[test]
fn it_hides_what_1_5_1_showed() {
    for (line, expected) in [
        // An IPv4 address in the form of IPv6
        (
            "peer [::ffff:192.168.1.5]:6881 left",
            "peer [<IP>]:6881 left",
        ),
        (
            "from ::ffff:7f00:1 and ::ffff:c0a8:105",
            "from ::ffff:7f00:1 and <IP>",
        ),
        ("gateway 24:5e:be:90:b9:a9 answers", "gateway <IP> answers"),
        // Known hosts were shown with what follows them (FX-8)
        (
            "GET https://files.example.org/secret/file?sig=1: timed out",
            "GET https://<host>/… timed out",
        ),
        (
            "https://u:p@files.example.org/ and more",
            "https://<host>/… and more",
        ),
        (
            "http://127.0.0.1:9091/private/list",
            "http://127.0.0.1:9091/…",
        ),
        ("http://a@127.0.0.1/x", "http://<host>/…"),
        ("thunder://QUFodHRwOi8vYS5iL2NaWg== added", "<link> added"),
        ("www.example.com/private/film.mkv", "<name>/…"),
        (
            "tracker.example:8080/announce?key=1 failed",
            "<name>:8080/… failed",
        ),
        (
            "connect to mynas:8080 failed",
            "connect to <host>:8080 failed",
        ),
        (
            "dns: lookup mynas: no such host",
            "dns: lookup <host>: no such host",
        ),
        // Names that nobody told us
        (
            "file Some.Film.2026.mkv is missing",
            "file <name> is missing",
        ),
        ("file 影片 is missing", "file <name> is missing"),
        ("file Wedding%20Day is missing", "file <name> is missing"),
        (r#"file "a \"b\" c" is missing"#, r#"file "…" is missing"#),
        (
            r#"file "photos" is missing"#,
            r#"file "<name in task 01234567>" is missing"#,
        ),
        (r#"file "photos of x" is missing"#, r#"file "…" is missing"#),
        ("/mnt/usb/film/x: not found", "/mnt/… not found"),
        ("/srv/film/x: not found", "/… not found"),
        ("/share/Multimedia/Films/x y", "/share/Multimedia/… y"),
        ("@DownloadCenterTemp/abc/Film/x", "@DownloadCenterTemp/…"),
        ("/share/homes/alice/Download/x", "/share/homes/…"),
        // Codes
        (
            "key AbCdEf0123456789AbCdEf0123456789 is wrong",
            "key <code> is wrong",
        ),
        ("key dct_short is wrong", "key <code> is wrong"),
        (
            "id 0123456789abcdef-0123-4567-89ab-cdef01234567",
            "id <code>",
        ),
        (
            "mail to a.b+c@mail.example.com failed",
            "mail to <mail address> failed",
        ),
        // Somebody who writes our marks into a name
        ("\u{F0000}\u{F0001} x", "<name> x"),
    ] {
        assert_eq!(shown(line), expected, "{line}");
    }
}

/// A log nobody can read is of no use.
#[test]
fn it_leaves_what_our_programs_say() {
    for line in [
        "Download Center 2.0.0 starting (pid 4711)",
        "ready on 127.0.0.1:18780",
        "libtorrent: started dc-bt 1.9 (libtorrent 2.0.16.0, pid 14435)",
        "libtorrent: not connected: Connection refused (os error 111)",
        "dc-dl: started 1.6 (libcurl/8.22.1 OpenSSL/3.5.9 zlib/1.3.2 libssh2/1.11.1 nghttp2/1.70.0)",
        "the CA list of 2026-12-02 has 121 certificates",
        "dcd.log was too large; the rest is in dcd.log.1",
        "thread 'main' panicked at crates/core/src/coordinator/run.rs:120:9:",
        "index out of bounds: the len is 3 but the index is 7",
        "   at /rustc/2a5b.../library/core/src/panicking.rs:75:14",
        "signal 11, address 0x7f3a, rip 0x401000",
        "listening on 0.0.0.0:16891 and [::]:16891",
        "status 503 after 1.5s, 3 of 10 tries, 12.5 MiB/s, 85%",
        "Out of memory: Killed process 1234 (dc-bt) total-vm:812345kB, anon-rss:301234kB, file-rss:0kB, UID:0 pgtables:812kB oom_score_adj:0",
        "/etc/config/qpkg.conf has no [DownloadCenter]",
        "/share/CACHEDEV1_DATA/.qpkg/DownloadCenter/data/run/dc-bt.sock: No such file or directory",
        "watchdog: dcd did not answer for 60 seconds, restarted at 10:20:30",
        "update: 1.5.1 -> 2.0.0-rc1 installed, schema 4",
        "https://127.0.0.1 answers",
        "session 1/2, HTTP/1.1, text/html, and/or",
    ] {
        assert_eq!(shown(line), line);
    }
}

#[test]
fn a_file_that_says_nothing_of_its_age_is_left_out() {
    let mut redactor = Redactor::new(Names::default(), "2026/11/01 00:00:00".into());
    assert_eq!(redactor.line(b"goroutine 1"), None);
    assert!(redactor.line(b"2026-11-01 00:00:00 +0800 x").is_some());
    assert!(redactor.line(b"goroutine 1").is_some());
    redactor.next_file();
    assert_eq!(redactor.line(b"goroutine 1"), None);
    let long = format!("2026/11/02 00:00:00 {}", "a b ".repeat(20_000));
    assert_eq!(redactor.line(long.as_bytes()), None);
    assert_eq!(redactor.counts.lines, 3);
}

#[test]
fn many_names_take_no_longer() {
    let mut names = Names::default();
    let task = names.task("0a1b2c3d".into());
    for number in 0..200_000 {
        names.add(&format!("episode {number} of a series"), What::Name(task));
    }
    names.add("The Secret Film", What::Name(task));
    let mut redactor = Redactor::new(names, String::new());
    let begun = Instant::now();
    let mut shown = String::new();
    for _ in 0..20_000 {
        shown = redactor.text("core: moving the secret film into place, episodes too");
    }
    assert_eq!(
        shown,
        "core: moving <name in task 0a1b2c3d> into place, episodes too"
    );
    assert!(begun.elapsed() < Duration::from_secs(20));
}

/// Whatever is in a line, it neither panics nor takes long, and no name comes
/// through.
#[test]
fn any_line_is_dealt_with() {
    let parts = [
        "photos",
        "\"",
        "\\",
        "/",
        "/share/",
        "://",
        "https",
        "magnet:?",
        "@",
        "%2",
        "%20",
        ":",
        "::",
        ".",
        "1.2.3.4",
        "ffff",
        " ",
        "'",
        "資料夾",
        "é",
        "\u{F0000}",
        "…",
        A,
        "<",
        "[",
        "]",
        "@DownloadCenterTemp",
        "-",
        "0",
        "homes",
        "v",
        "\0",
        "\t",
        "alice",
    ];
    let mut state = 7_u32;
    let mut random = |below: usize| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (state >> 8) as usize % below
    };
    let mut redactor = Redactor::new(names(), String::new());
    for _ in 0..50_000 {
        let line: String = (0..random(12))
            .map(|_| parts[random(parts.len())])
            .collect();
        let shown = redactor.text(&line);
        // The names of shared folders are shown, whatever they are
        if line.contains("/share/") {
            continue;
        }
        assert!(!shown.contains(A), "{line:?} -> {shown:?}");
        assert!(!shown.contains("資料夾"), "{line:?} -> {shown:?}");
    }
    // Nor is there one that takes long: strangers write into these logs too
    let mixed = [
        "a.",
        "a:",
        "a/",
        "a%",
        "a@",
        "a-",
        "\\\"",
        "\" ",
        "a://",
        "http://a ",
        "1:",
        "1.",
        "/a ",
        "a b",
        "é a",
        "::1 ",
        "/share/",
        "magnet:?a ",
        "a+",
    ];
    let mut slow = Vec::new();
    for part in parts.into_iter().chain(mixed) {
        let line = part.repeat((64 << 10) / part.len());
        let begun = Instant::now();
        redactor.text(&line);
        let took = begun.elapsed();
        if took > Duration::from_millis(500) {
            slow.push(format!("{part:?}: {took:?}"));
        }
    }
    assert!(slow.is_empty(), "{slow:?}");
}
