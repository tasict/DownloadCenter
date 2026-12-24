//! Requests nobody would send, the same ones every time.

use tokio::task::JoinSet;

use super::*;

/// Numbers that look random (SplitMix64).
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut n = self.0;
        n = (n ^ (n >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((n ^ (n >> 31)) % sides as u64) as usize
    }

    fn pick<'a, T: ?Sized>(&mut self, of: &[&'a T]) -> &'a T {
        of[self.roll(of.len())]
    }
}

const METHODS: &[&str] = &[
    "GET", "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "CONNECT", "get", "X", "",
];
const PATHS: &[&str] = &[
    "/",
    "/me",
    "/me/prefs",
    "/tokens",
    "/tokens/x",
    "/tokens/x/regenerate",
    "/tokens/audit",
    "/stats",
    "/users",
    "/logout",
    "/tasks",
    "/tasks/torrent",
    "/tasks/bulk",
    "/settings",
    "/..",
    "/%2e%2e",
    "/%2f",
    "%",
    "%zz",
    "/%00",
    "?",
    "?all=1",
    "?sid=1",
    "&token",
    "#",
    ";",
    "\\",
    "\u{e9}",
    "//",
    "/events/stream",
    "/line/x",
    "/js/app.js",
    "/index.html",
    "*",
];
const HEADERS: &[&str] = &[
    "Content-Length: 5\r\n",
    "Content-Length: -1\r\n",
    "Content-Length: 99999999999999999999\r\n",
    "Transfer-Encoding: chunked\r\n",
    "Transfer-Encoding: gzip, chunked\r\n",
    "Content-Type: multipart/form-data; boundary=b\r\n",
    "Content-Type: multipart/form-data\r\n",
    "Content-Type: application/json\r\n",
    "Expect: 100-continue\r\n",
    "Expect: more\r\n",
    "Range: bytes=0-1,3-\r\n",
    "Range: bytes=-\r\n",
    "If-None-Match: *\r\n",
    "X-DC-Lang: TCH\r\n",
    "X-DC-Lang: \u{e9}\r\n",
    "X-DC-Via: webmcp\r\n",
    "X-DC-Remote: 1.2.3.4\r\n",
    "Authorization: Bearer dct_x_y\r\n",
    "Authorization: \r\n",
    "Host: other\r\n",
    "Connection: Upgrade\r\nUpgrade: h2c\r\n",
    "NoColon\r\n",
    ": x\r\n",
    "A: b\r\n c\r\n",
];
const BODIES: &[&str] = &[
    "",
    "{}",
    "[]",
    "null",
    "{\"name\":\"x\",\"scopes\":[\"tasks:read\"]}",
    "{\"name\":",
    "{\"scopes\":[[[[[[[[1]]]]]]]]}",
    "{\"expires_days\":9223372036854775807}",
    "{\"a\":1e999}",
    "{\"\\ud800\":\"\\u0000\"}",
    "0\r\n\r\n",
    "5\r\nhello\r\n0\r\n\r\n",
    "ffffffffffffffff\r\n",
    "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"x\"\r\n\r\nx\r\n--b--\r\n",
    "--b\r\n\r\n--b",
    "\u{0}\u{1}\u{2}",
];

fn request(dice: &mut Dice) -> Vec<u8> {
    let mut text = format!("{} ", dice.pick(METHODS));
    if dice.roll(10) > 0 {
        text += API;
    }
    for _ in 0..[1, 1, 2, 3][dice.roll(4)] {
        text += dice.pick(PATHS);
    }
    text += dice.pick(&[
        " HTTP/1.1\r\n",
        " HTTP/1.1\r\n",
        " HTTP/1.1\r\n",
        " HTTP/1.0\r\n",
        " HTTP/1.1\r\n",
    ]);
    if dice.roll(20) > 0 {
        text += "Host: nas\r\n";
    }
    text += dice.pick(&[CAROL, ALICE, CAROL, ""]);
    for _ in 0..[0, 0, 1, 3][dice.roll(4)] {
        text += dice.pick(HEADERS);
    }
    let body = match dice.roll(8) {
        // Deep, long, or something else altogether
        0 => "[".repeat(dice.roll(200_000)),
        1 => format!("{{\"name\":\"{}\"}}", "x".repeat(dice.roll(300_000))),
        _ => dice.pick(BODIES).to_owned(),
    };
    if dice.roll(8) > 0 {
        text += &format!("Content-Length: {}\r\n", body.len());
    }
    text += "Connection: close\r\n\r\n";
    text += &body;
    let mut bytes = text.into_bytes();
    if dice.roll(4) == 0 {
        for _ in 0..=dice.roll(4) {
            let at = dice.roll(bytes.len().min(600));
            match dice.roll(4) {
                0 => bytes[at] = dice.roll(256) as u8,
                1 => bytes.truncate(at),
                2 => drop(bytes.drain(at..bytes.len().min(at + dice.roll(20)))),
                _ => bytes.insert(
                    at,
                    dice.pick(&["\r", "\n", "\0", " ", "%", "{", "\""])
                        .as_bytes()[0],
                ),
            }
            if bytes.is_empty() {
                break;
            }
        }
    }
    bytes
}

/// Whatever comes, every connection ends, no request breaks the daemon, and no
/// answer says something about its inside.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whatever_comes() {
    let limits = Limits {
        headers: Duration::from_millis(400),
        idle: Duration::from_millis(400),
        stuck: Duration::from_secs(5),
        parting: Duration::from_millis(20),
    };
    let w = Arc::new(World::with(|_| {}, limits, Duration::from_secs(1)).await);
    let folder = w.nas.root.to_string_lossy().into_owned();
    let mut dice = Dice(2026);
    let requests: Vec<_> = (0..4000).map(|_| request(&mut dice)).collect();
    let requests = Arc::new(requests);
    let mut askers = JoinSet::new();
    for asker in 0..32 {
        let (w, requests, folder) = (w.clone(), requests.clone(), folder.clone());
        askers.spawn(async move {
            let mut answers = BTreeMap::<u16, usize>::new();
            for (number, bytes) in requests.iter().enumerate().skip(asker).step_by(32) {
                let raw = w.raw(bytes).await;
                if raw.is_empty() {
                    *answers.entry(0).or_default() += 1;
                    continue;
                }
                let text = String::from_utf8_lossy(&raw);
                let status = Reply::read(&raw).status;
                *answers.entry(status).or_default() += 1;
                assert!(
                    status < 500 || [501, 503].contains(&status),
                    "{number}: {text}"
                );
                for inside in [SECRET, &folder, "panic", ".rs:", "src/", "rusqlite"] {
                    assert!(!text.contains(inside), "{number}: {text}");
                }
            }
            answers
        });
    }
    let mut answers = BTreeMap::<u16, usize>::new();
    while let Some(some) = askers.join_next().await {
        for (status, n) in some.unwrap() {
            *answers.entry(status).or_default() += n;
        }
    }
    // Not all of them are refused at the door
    for (status, least) in [
        (200, 200),
        (400, 500),
        (401, 10),
        (403, 1),
        (404, 100),
        (405, 200),
    ] {
        let n = answers.get(&status).copied().unwrap_or_default();
        assert!(n >= least, "{status}: {answers:?}");
    }
    let answer = w.call(CAROL, "GET /me", "").await;
    assert_eq!(answer.json()["user"], "carol");
}
