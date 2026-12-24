//! Files that are sent to the server.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Instant;

use dcd_auth::Principal;
use serde_json::json;
use tokio::time::sleep;

use super::*;
use crate::{Answer, Call, Error, routes};

/// Answers with what came, after a while in which the files are still there.
async fn take(most: &AtomicUsize, _: &Principal, call: &mut Call) -> Result<Answer, Error> {
    static NOW: AtomicUsize = AtomicUsize::new(0);
    let form = call.form().await?;
    most.fetch_max(NOW.fetch_add(1, SeqCst) + 1, SeqCst);
    sleep(Duration::from_millis(50)).await;
    NOW.fetch_sub(1, SeqCst);
    let sizes = form.files().map(|file| file.size);
    Ok(Answer::json(&json!({
        "start": form.field("start"),
        "sizes": sizes.collect::<Vec<_>>(),
    })))
}

fn serve_all(api: &mut Api) {
    serve(api, &Arc::default());
}

fn serve(api: &mut Api, most: &Arc<AtomicUsize>) {
    for route in [routes::ADD_TORRENTS, routes::CHECK_TASKS, routes::PROBE] {
        api.serve(route, most, take);
    }
}

async fn world() -> (World, Arc<AtomicUsize>) {
    let most = Arc::default();
    let w = World::attached(|api| serve(api, &most)).await;
    (w, most)
}

fn form(files: &[usize]) -> String {
    let mut form =
        String::from("--b\r\nContent-Disposition: form-data; name=\"start\"\r\n\r\nno\r\n");
    for size in files {
        form +=
            "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.torrent\"\r\n\r\n";
        form += &"x".repeat(*size);
        form += "\r\n";
    }
    form + "--b--\r\n"
}

const FORM: &str = "Content-Type: multipart/form-data; boundary=b\r\n";

#[tokio::test]
async fn files_come_in() {
    let (w, _) = world().await;
    let who = format!("{ALICE}{FORM}");
    let answer = w
        .call(&who, "POST /tasks/torrent", &form(&[5, 300_000]))
        .await;
    assert_eq!(
        answer.json(),
        json!({ "start": "no", "sizes": [5, 300_000] })
    );
    // Nothing is left of them, not even while they are there
    assert_eq!(std::fs::read_dir(w.nas.path("uploads")).unwrap().count(), 0);
}

/// How many MiB of a connection the kernel holds at most: sent, but read by
/// nobody.
fn in_the_kernel() -> usize {
    let most = |name: &str| -> usize {
        let limits = std::fs::read_to_string(format!("/proc/sys/net/ipv4/{name}")).unwrap();
        limits.split_whitespace().last().unwrap().parse().unwrap()
    };
    (most("tcp_rmem") + most("tcp_wmem")).div_ceil(1 << 20)
}

/// Refused on every route that takes files, as soon as it is too much. What
/// the sender had on its way is taken for a moment, so that it can read why.
#[tokio::test]
async fn too_large_a_form() {
    for (route, parting) in [("check", 20), ("probe", 20), ("torrent", 500)] {
        let limits = Limits {
            parting: Duration::from_millis(parting),
            ..Limits::default()
        };
        let w = World::with(serve_all, limits, Duration::from_secs(5)).await;
        let mut stream = w.connect().await;
        let head = format!(
            "POST {API}/tasks/{route} HTTP/1.1\r\nHost: nas\r\n{ALICE}{FORM}\
             Transfer-Encoding: chunked\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        let start = form(&[0]).replace("\r\n--b--\r\n", "");
        let chunk = |text: &str| format!("{:x}\r\n{text}\r\n", text.len());
        stream.write_all(chunk(&start).as_bytes()).await.unwrap();
        let (mut from, mut to) = stream.into_split();
        let megabyte = chunk(&"x".repeat(1 << 20));
        let sent = Arc::new(AtomicUsize::new(0));
        let sender = tokio::spawn({
            let sent = sent.clone();
            async move {
                while to.write_all(megabyte.as_bytes()).await.is_ok() {
                    sent.fetch_add(1, SeqCst);
                }
            }
        });
        let mut beginning = [0; 12];
        from.read_exact(&mut beginning).await.unwrap();
        let answered = Instant::now();
        let mut read = beginning.to_vec();
        let _ = from.read_to_end(&mut read).await;
        let took = answered.elapsed();
        drop(from);
        sender.await.unwrap();
        let answer = Reply::read(&read);
        assert_eq!(answer.short(), "413 too_large", "{route}");
        assert!(
            answer
                .head
                .starts_with("HTTP/1.1 413 Request Entity Too Large")
        );
        assert!(
            took < Duration::from_millis(parting + 1000),
            "{route}: {took:?}"
        );
        let sent = sent.load(SeqCst);
        // Read, given away after the answer, and one that was half sent
        let most = 32 + 1 + 1 + in_the_kernel();
        assert!(
            (32..=most).contains(&sent),
            "{route}: {sent} MiB, not {most}"
        );
        assert_eq!(std::fs::read_dir(w.nas.path("uploads")).unwrap().count(), 0);
    }
}

/// So many at once, two of an account; the others wait and are served too.
#[tokio::test]
async fn uploads_take_turns() {
    let (w, most) = world().await;
    let body = form(&[200_000]);
    let ask = async |who: &str, n: usize| {
        let who = format!("{}{FORM}", who.replace("-1", &format!("-{n}")));
        let answer = w.call(&who, "POST /tasks/torrent", &body).await;
        assert_eq!(answer.json()["sizes"], json!([200_000]));
    };
    tokio::join!(
        ask(ALICE, 1),
        ask(ALICE, 2),
        ask(ALICE, 3),
        ask(ALICE, 4),
        ask(ALICE, 5),
    );
    assert_eq!(most.swap(0, SeqCst), 2);
    tokio::join!(
        ask(ALICE, 1),
        ask(ALICE, 2),
        ask(ALICE, 3),
        ask(CAROL, 4),
        ask(CAROL, 5),
        ask(CAROL, 6),
    );
    assert!((3..=4).contains(&most.load(SeqCst)), "{most:?}");
}

/// Nothing but the ends of lines, or what is almost the end of a part: no
/// form takes more work than its size says.
#[tokio::test]
async fn a_form_made_to_be_slow() {
    const SIZE: usize = 8 << 20;
    let (w, _) = world().await;
    let who = format!("{ALICE}{FORM}");
    let lines = "\n".repeat(SIZE) + &form(&[5]);
    let almost = "\r\n--bx".repeat(SIZE / 6);
    let almost = form(&[0]).replace("\r\n--b--", &format!("{almost}\r\n--b--"));
    for (body, size) in [(lines, 5), (almost, SIZE / 6 * 6)] {
        let start = Instant::now();
        let answer = w.call(&who, "POST /tasks/torrent", &body).await;
        assert_eq!(answer.json()["sizes"], json!([size]));
        let took = start.elapsed();
        println!("{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
    }
}

/// Wherever the pieces are cut that it comes in.
#[tokio::test]
async fn a_form_in_little_pieces() {
    let (w, _) = world().await;
    let data = "\r\n--\r\n--bx\r\r\n-\n--b\r\n--";
    let form = form(&[0, 0, 3]).replacen("\r\n\r\n\r\n", &format!("\r\n\r\n{data}\r\n"), 1);
    let sizes = json!([data.len(), 0, 3]);
    for size in 1..=9 {
        let mut request = format!(
            "POST {API}/tasks/torrent HTTP/1.1\r\nHost: nas\r\n{ALICE}{FORM}Connection: close\r\n\
             Transfer-Encoding: chunked\r\n\r\n"
        );
        for piece in form.as_bytes().chunks(size) {
            let piece = std::str::from_utf8(piece).unwrap();
            request += &format!("{:x}\r\n{piece}\r\n", piece.len());
        }
        let mut stream = w.connect().await;
        stream.write_all(request.as_bytes()).await.unwrap();
        stream.write_all(b"0\r\n\r\n").await.unwrap();
        let answer = Reply::read(&rest(&mut stream).await);
        assert_eq!(answer.json()["sizes"], sizes, "{size}");
    }
}

/// Whoever goes away in the middle gives the place back.
#[tokio::test]
async fn a_broken_upload_is_over() {
    let (w, _) = world().await;
    for _ in 0..6 {
        let mut stream = w.connect().await;
        let head = format!(
            "POST {API}/tasks/torrent HTTP/1.1\r\nHost: nas\r\n{ALICE}{FORM}\
             Content-Length: 1000000\r\n\r\n{}",
            &form(&[100_000])[..90_000]
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        sleep(Duration::from_millis(20)).await;
    }
    let who = format!("{ALICE}{FORM}");
    let answer = w.call(&who, "POST /tasks/torrent", &form(&[5])).await;
    assert_eq!(answer.status, 200);
}

/// Eight of 16 MiB at once. Alone, because the memory of the process is looked
/// at: `cargo test -- --ignored uploads_are_not_held`.
#[tokio::test]
#[ignore = "needs the process for itself"]
async fn uploads_are_not_held_in_memory() {
    const SIZE: usize = 16 << 20;
    let (w, _) = world().await;
    let send = async |who: usize| {
        let form = form(&[0]);
        let (start, end) = form.split_at(form.len() - "\r\n--b--\r\n".len());
        let mut stream = w.connect().await;
        let head = format!(
            "POST {API}/tasks/torrent HTTP/1.1\r\nHost: nas\r\nCookie: NAS_SID={}\r\n\
             X-Requested-With: XMLHttpRequest\r\n{FORM}Connection: close\r\n\
             Content-Length: {}\r\n\r\n{start}",
            ["carol-1", "alice-1"][who % 2],
            form.len() + SIZE
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        for _ in 0..SIZE / 4096 {
            stream.write_all(&[b'x'; 4096]).await.unwrap();
        }
        stream.write_all(end.as_bytes()).await.unwrap();
        let answer = Reply::read(&rest(&mut stream).await);
        assert_eq!(answer.json()["sizes"], json!([SIZE]));
    };
    let kilobytes = |name: &str| -> usize {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|line| line.starts_with(name)).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    };
    w.call(CAROL, "GET /me", "").await;
    // The highest from now on
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = kilobytes("VmRSS:");
    tokio::join!(
        send(0),
        send(1),
        send(2),
        send(3),
        send(4),
        send(5),
        send(6),
        send(7)
    );
    let grown = kilobytes("VmHWM:").saturating_sub(before);
    println!("{before} kB before, {grown} kB more at most");
    assert!(grown <= 8 << 10, "{grown} kB");
}
