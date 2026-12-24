//! Nobody can keep others from being served.

use std::time::Instant;

use dcd_auth::Principal;
use tokio::time::sleep;

use super::*;
use crate::{Answer, Call, Error, routes};

const HEALTH: &str = "GET /DownloadCenter/healthz HTTP/1.1\r\nHost: nas\r\n";
const SOON: Duration = Duration::from_millis(300);

/// Limits short enough for a test.
fn short() -> Limits {
    Limits {
        headers: SOON,
        idle: 2 * SOON,
        stuck: SOON,
        parting: Duration::from_millis(50),
    }
}

/// How long the other side takes to close it.
async fn until_closed(mut stream: TcpStream) -> (Duration, Vec<u8>) {
    let began = Instant::now();
    let read = rest(&mut stream).await;
    (began.elapsed(), read)
}

fn about(time: Duration, expected: Duration) {
    let most = expected + Duration::from_secs(2);
    let least = expected.mul_f32(0.8);
    assert!((least..most).contains(&time), "{time:?}, not {expected:?}");
}

#[tokio::test]
async fn silence_ends_a_connection() {
    let w = World::with(|_| {}, short(), SOON).await;
    let (time, read) = until_closed(w.connect().await).await;
    about(time, SOON);
    assert!(read.is_empty());

    let mut used = w.connect().await;
    used.write_all(format!("{HEALTH}\r\n").as_bytes())
        .await
        .unwrap();
    let (time, read) = until_closed(used).await;
    about(time, 2 * SOON);
    assert_eq!(Reply::read(&read).status, 200);
}

/// A byte now and then does not keep it open.
#[tokio::test]
async fn slow_headers_end_a_connection() {
    let w = World::with(|_| {}, short(), SOON).await;
    let (mut from, mut to) = w.connect().await.into_split();
    let began = Instant::now();
    let slow = tokio::spawn(async move {
        for byte in HEALTH.as_bytes().iter().cycle() {
            if to.write_all(&[*byte]).await.is_err() {
                return;
            }
            sleep(Duration::from_millis(20)).await;
        }
    });
    let mut read = Vec::new();
    let _ = from.read_to_end(&mut read).await;
    about(began.elapsed(), SOON);
    slow.abort();
}

/// Somebody who does not take the answer gives the connection back.
#[tokio::test]
async fn an_answer_nobody_reads_ends_a_connection() {
    async fn endless(_: &(), _: &Principal, _: &mut Call) -> Result<Answer, Error> {
        let (more, chunks) = tokio::sync::mpsc::channel(1);
        tokio::spawn(async move { while more.send(vec![b'x'; 1 << 16].into()).await.is_ok() {} });
        Ok(Answer::stream(chunks))
    }
    let attach = |api: &mut Api| api.serve(routes::TASKS, &Arc::new(()), endless);
    let w = World::with(attach, short(), SOON).await;
    let mut stream = w.connect().await;
    let ask = format!("GET {API}/tasks HTTP/1.1\r\nHost: nas\r\n{CAROL}\r\n");
    stream.write_all(ask.as_bytes()).await.unwrap();
    let mut beginning = [0; 12];
    stream.read_exact(&mut beginning).await.unwrap();
    assert_eq!(&beginning, b"HTTP/1.1 200");
    sleep(4 * SOON).await;
    // What was on its way still comes, then it is over
    until_closed(stream).await;
}

/// The one that did nothing for longest makes room; those at work stay.
#[tokio::test]
async fn there_is_always_room_for_one_more() {
    let w = World::new().await;
    let mut all = Vec::new();
    for _ in 0..520 {
        all.push(w.connect().await);
    }
    let began = Instant::now();
    let answer = w.call("", "GET =/DownloadCenter/healthz", "").await;
    assert_eq!(answer.status, 200);
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    // The newest are still there
    let mut newest = all.pop().unwrap();
    let ask = format!("{HEALTH}Connection: close\r\n\r\n");
    newest.write_all(ask.as_bytes()).await.unwrap();
    assert_eq!(Reply::read(&rest(&mut newest).await).status, 200);
}

#[tokio::test]
async fn too_much_of_everything() {
    let w = World::new().await;
    let ask = async |headers: String| {
        let raw = w
            .raw(format!("{HEALTH}{headers}Connection: close\r\n\r\n"))
            .await;
        Reply::read(&raw).status
    };
    let many = |n| (0..n).map(|i| format!("X-{i}: 1\r\n")).collect::<String>();
    assert_eq!(ask(many(150)).await, 200);
    assert_eq!(ask(many(300)).await, 431);
    assert_eq!(ask(format!("A: {}\r\n", "x".repeat(60 << 10))).await, 200);
    assert_eq!(ask(format!("A: {}\r\n", "x".repeat(300 << 10))).await, 431);
    // Of a body nobody wants only a little is read
    let refused = w
        .raw(format!(
            "POST {API}/tokens HTTP/1.1\r\nHost: nas\r\nContent-Length: 1000000000\r\n\r\n{}",
            "x".repeat(1 << 20)
        ))
        .await;
    let refused = Reply::read(&refused);
    assert_eq!(refused.short(), "401 not_signed_in");
    assert_eq!(refused.header("connection"), Some("close"));
}

/// The rest of a small body is taken, so that the connection can be used again.
#[tokio::test]
async fn a_body_nobody_wants_does_not_get_in_the_way() {
    let w = World::new().await;
    let body = "x".repeat(100_000);
    let raw = w
        .raw(format!(
            "POST {API}/tokens HTTP/1.1\r\nHost: nas\r\nContent-Length: {}\r\n\r\n{body}\
             {HEALTH}Connection: close\r\n\r\n",
            body.len()
        ))
        .await;
    let text = String::from_utf8(raw).unwrap();
    let starts = text.match_indices("HTTP/1.1 ");
    let answers: Vec<_> = starts.map(|(at, _)| &text[at + 9..at + 12]).collect();
    assert_eq!(answers, ["401", "200"]);
}

/// A panic is the end of one request and nothing else, and says nothing.
#[tokio::test]
async fn a_panic_is_one_answer() {
    async fn broken(_: &(), _: &Principal, call: &mut Call) -> Result<Answer, Error> {
        panic!("with {}", call.query("q"));
    }
    let w = World::attached(|api| api.serve(routes::TASKS, &Arc::new(()), broken)).await;
    let ask = format!("GET {API}/tasks?q=private HTTP/1.1\r\nHost: nas\r\n{CAROL}\r\n");
    let raw = w
        .raw(format!("{ask}{HEALTH}Connection: close\r\n\r\n"))
        .await;
    let text = String::from_utf8(raw).unwrap();
    assert!(
        text.starts_with("HTTP/1.1 500 Internal Server Error"),
        "{text}"
    );
    assert!(text.contains(r#"{"error":{"code":"internal","message":"Internal error"}}"#));
    assert!(!text.contains("private"));
    // The same connection goes on
    assert!(text.contains("HTTP/1.1 200 OK"), "{text}");
    let token = w.token("carol", |_| {}).await;
    w.call(&token, "GET /tasks", "").await;
    assert!(w.counted().contains("api_status_500=1"));
}

/// At the end idle connections are closed at once, and what is under way gets
/// its time, but no more.
#[tokio::test]
async fn the_end() {
    async fn slow(_: &(), _: &Principal, call: &mut Call) -> Result<Answer, Error> {
        let time: u64 = call.query("ms").parse().unwrap();
        sleep(Duration::from_millis(time)).await;
        Ok(Answer::ok())
    }
    let attach = |api: &mut Api| api.serve(routes::TASKS, &Arc::new(()), slow);
    for (time, status, takes) in [(400, Some(200), 400), (20_000, None, 1000)] {
        let mut w = World::with(attach, Limits::default(), Duration::from_secs(1)).await;
        let mut idle = w.connect().await;
        idle.write_all(format!("{HEALTH}\r\n").as_bytes())
            .await
            .unwrap();
        let _silent = w.connect().await;
        let mut busy = w.connect().await;
        let ask = format!("GET {API}/tasks?ms={time} HTTP/1.1\r\nHost: nas\r\n{CAROL}\r\n");
        busy.write_all(ask.as_bytes()).await.unwrap();
        sleep(Duration::from_millis(100)).await;

        let began = Instant::now();
        w.stop.take().unwrap().send(()).unwrap();
        let (ended, read) = until_closed(idle).await;
        assert!(ended < Duration::from_millis(300), "{ended:?}");
        assert_eq!(Reply::read(&read).status, 200);
        let read = rest(&mut busy).await;
        let got = (!read.is_empty()).then(|| Reply::read(&read).status);
        assert_eq!(got, status);
        (&mut w.run).await.unwrap().unwrap();
        about(began.elapsed(), Duration::from_millis(takes - 100));
        assert!(TcpStream::connect(("127.0.0.1", w.port)).await.is_err());
    }
}
