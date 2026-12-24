use std::sync::atomic::AtomicUsize;

use super::server::Asked;
use super::*;

const PART: u64 = 64 << 10;

/// What the server does with a request for a range.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Ranges,
    /// Always the whole file.
    None,
    /// The whole file after the first part.
    Late,
    /// The third part fails once.
    Flaky,
    /// The third part always fails.
    Broken,
    /// It redirects to an address that works three times, as one with a
    /// signature that runs out.
    Signed,
    /// The third part belongs to a file of another size.
    Grown,
    /// The third part is announced as another one.
    Shifted,
    /// The third part ends early.
    Short,
    /// The file is larger than any package.
    Huge,
}

fn content(length: u64) -> Vec<u8> {
    (0..length).map(|i| (i * 7 + i / 251) as u8).collect()
}

fn part(body: &[u8], asked: &Asked) -> Answer {
    let (from, to) = asked.range().unwrap();
    let end = (to as usize + 1).min(body.len());
    let range = format!("bytes {from}-{}/{}", end - 1, body.len());
    Answer::new(206, &[("Content-Range", &range)], &body[from as usize..end])
}

struct Run {
    server: Server,
    here: Installed,
    job: Job,
    most_at_once: usize,
}

impl Run {
    fn ranges(&self) -> usize {
        let asked = self.server.asked();
        asked.iter().filter(|a| a.range().is_some()).count()
    }
}

async fn run(mode: Mode, body: Vec<u8>, signed: Vec<u8>) -> Run {
    let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (counts, seen) = (
        (now.clone(), most.clone()),
        Arc::new(Mutex::new(Vec::new())),
    );
    let file = body.clone();
    let server = Server::slow(move |asked| {
        let ((now, most), seen) = (counts.clone(), seen.clone());
        let body = file.clone();
        async move {
            most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            // Long enough for the parts to overlap
            tokio::time::sleep(Duration::from_millis(5)).await;
            let earlier = {
                let mut seen = seen.lock().unwrap();
                seen.push((asked.path().to_owned(), asked.range()));
                seen.len() - 1
            };
            let third = asked.range().is_some_and(|(from, _)| from == 2 * PART);
            let before = |path: &str| {
                let seen = seen.lock().unwrap();
                seen[..earlier].iter().filter(|(p, _)| p == path).count()
            };
            let again = seen.lock().unwrap()[..earlier]
                .iter()
                .any(|(_, range)| *range == asked.range());
            let answer = match mode {
                Mode::None => Answer::ok(&body),
                Mode::Late if earlier > 0 => Answer::ok(&body),
                Mode::Flaky if third && !again => Answer::new(500, &[], "busy"),
                Mode::Broken if third => Answer::new(500, &[], "gone"),
                Mode::Signed if asked.path() == "/package" => {
                    Answer::redirect(&format!("/signed/{}?key=secret", before("/package") + 1))
                }
                Mode::Signed if asked.path() == "/signed/1" && before("/signed/1") >= 3 => {
                    Answer::new(403, &[], "signature expired")
                }
                Mode::Grown if third => {
                    let range = format!("bytes {}-{}/{}", 2 * PART, 3 * PART - 1, body.len() + 1);
                    Answer::new(206, &[("Content-Range", &range)], vec![0; PART as usize])
                }
                Mode::Shifted if third => {
                    let range = format!("bytes 0-{}/{}", PART - 1, body.len());
                    Answer::new(206, &[("Content-Range", &range)], vec![0; PART as usize])
                }
                Mode::Short if third => {
                    let range = format!("bytes {}-{}/{}", 2 * PART, 3 * PART - 1, body.len());
                    Answer::new(206, &[("Content-Range", &range)], vec![0; 100])
                }
                Mode::Huge => {
                    let range = format!("bytes 0-{}/{}", PART - 1, (512 << 20) + 1);
                    Answer::new(206, &[("Content-Range", &range)], vec![0; PART as usize])
                }
                _ => part(&body, &asked),
            };
            now.fetch_sub(1, Ordering::SeqCst);
            answer
        }
    })
    .await;
    let mut site = Site::of(&[("1.0.0", 1)]);
    site.publish("1.1.0", None, &signed);
    let asset = site.feed[0].assets.get_mut(ARCH).unwrap();
    asset.url = server.url("/package");
    asset.size = body.len() as i64;
    let here = site.installed("1.0.0", 1).await;
    let job = here.install("1.1.0", false).await;
    let most_at_once = most.load(Ordering::SeqCst);
    Run {
        server,
        here,
        job,
        most_at_once,
    }
}

async fn whole(mode: Mode) -> Run {
    let body = content(5 * PART + 1234);
    let run = run(mode, body.clone(), body.clone()).await;
    assert_eq!(run.job.phase, Phase::Install, "{:?}", run.job);
    assert!(run.here.package("1.1.0") == body);
    let all = body.len() as u64;
    assert_eq!((run.job.done, run.job.total), (all, all));
    run
}

async fn failing(mode: Mode) -> Run {
    let body = content(5 * PART + 1234);
    let run = run(mode, body.clone(), body).await;
    let job = &run.job;
    assert_eq!(
        (job.phase, job.error),
        (Phase::Failed, "download"),
        "{job:?}"
    );
    run.here.is_untouched();
    run
}

#[tokio::test]
async fn package_in_parts() {
    let run = whole(Mode::Ranges).await;
    assert_eq!(run.ranges(), 6);
    assert!((2..=4).contains(&run.most_at_once), "{}", run.most_at_once);
    // Also one that ends with a part, and one that is smaller than a part
    for length in [3 * PART, PART, PART + 1, 1] {
        let body = content(length);
        let small = super::parts::run(Mode::Ranges, body.clone(), body.clone()).await;
        assert_eq!(small.job.phase, Phase::Install, "{:?}", small.job);
        assert!(small.here.package("1.1.0") == body);
        assert_eq!(small.ranges() as u64, length.div_ceil(PART));
    }
}

#[tokio::test]
async fn a_part_is_tried_again() {
    assert_eq!(whole(Mode::Flaky).await.ranges(), 7);
}

#[tokio::test]
async fn a_part_that_keeps_failing() {
    let run = failing(Mode::Broken).await;
    assert_eq!(run.job.detail, "127.0.0.1: HTTP 500");
    assert_eq!(run.job.at, Some(NOW));
}

#[tokio::test]
async fn no_ranges() {
    assert_eq!(whole(Mode::None).await.server.count(), 1);
}

#[tokio::test]
async fn ranges_that_stop() {
    assert!(whole(Mode::Late).await.server.count() >= 3);
}

/// What has been put together is checked against the signed list.
#[tokio::test]
async fn a_byte_that_is_different() {
    let body = content(5 * PART + 1234);
    let mut signed = body.clone();
    signed[body.len() / 2] ^= 1;
    for mode in [Mode::Ranges, Mode::None] {
        let run = run(mode, body.clone(), signed.clone()).await;
        assert_eq!((run.job.phase, run.job.error), (Phase::Failed, "hash"));
        run.here.is_untouched();
    }
}

/// The parts go to the signed address of the first, and to the original one
/// again once its signature has run out. The range goes along.
#[tokio::test]
async fn signed_address() {
    let run = whole(Mode::Signed).await;
    let asked = run.server.asked();
    let redirects = asked.iter().filter(|a| a.path() == "/package").count();
    assert!((2..=4).contains(&redirects), "{redirects}");
    assert!(asked.iter().all(|a| a.range().is_some()));
}

#[tokio::test]
async fn answers_that_do_not_fit() {
    let detail = async |mode| failing(mode).await.job.detail;
    let all = 5 * PART + 1234;
    let grown = format!("the package changed size ({}, was {all})", all + 1);
    assert_eq!(detail(Mode::Grown).await, grown);
    let shifted = format!("unexpected Content-Range \"bytes 0-65535/{all}\"");
    assert_eq!(detail(Mode::Shifted).await, shifted);
    assert_eq!(detail(Mode::Short).await, "downloaded 100 of 65536 bytes");
    assert_eq!(detail(Mode::Huge).await, "the package is too large");
}

/// Headers that no server should send.
#[tokio::test]
async fn odd_ranges() {
    for range in [
        "",
        "bytes",
        "bytes 0-0/0",
        "bytes 0-65535/*",
        "bytes 0-65535/65535",
        "bytes -1-65535/65536",
        "bytes +0-65535/65536",
        "bytes 0-65535/99999999999999999999999",
        "bytes 1-65535/65536",
        "bytes 0-100/65536",
        "bytes 0-65536/99999",
        "bytes 0-65535/65536 x",
        "items 0-65535/65536",
    ] {
        let server = Server::start(move |_| {
            Answer::new(206, &[("Content-Range", range)], vec![0; PART as usize])
        })
        .await;
        let mut site = Site::of(&[("1.0.0", 1), ("1.1.0", 1)]);
        site.feed[0].assets.get_mut(ARCH).unwrap().url = server.url("/");
        let here = site.installed("1.0.0", 1).await;
        let job = here.install("1.1.0", false).await;
        assert_eq!(job.error, "download", "{range}");
        assert_eq!(job.detail, format!("unexpected Content-Range {range:?}"));
        assert_eq!(server.count(), 1);
    }
}

/// Run with `--ignored` and `DCD_FULL_DISK` as a folder on a disk of about two
/// megabytes.
#[tokio::test]
#[ignore = "needs a small disk"]
async fn a_full_disk() {
    let disk = PathBuf::from(std::env::var("DCD_FULL_DISK").unwrap());
    let used = || {
        let files = names(&disk.join("updates"));
        assert!(
            !files
                .iter()
                .any(|name| name.contains("qpkg") || name.contains("json"))
        );
        names(&disk.join("backups"))
    };
    let install = async |length: u64, filler: u64| {
        let body = content(length);
        let mut site = Site::of(&[("1.0.0", 1)]);
        site.publish("1.1.0", None, &body);
        let mut here = site.installed("1.0.0", 1).await;
        for name in ["updates", "backups"] {
            let _ = fs::remove_dir_all(disk.join(name));
            fs::create_dir(disk.join(name)).unwrap();
            std::os::unix::fs::symlink(disk.join(name), here.data.join(name)).unwrap();
        }
        fs::write(disk.join("filler"), vec![0; filler as usize]).unwrap();
        let job = here.install("1.1.0", false).await;
        here.updater = None;
        (job.phase, job.error, job.detail)
    };
    // The package does not fit, the backup does not, and then both do
    let (phase, step, detail) = install(4 << 20, 0).await;
    assert_eq!((phase, step), (Phase::Failed, "download"));
    assert!(detail.contains("No space left"), "{detail}");
    assert_eq!(used(), Vec::<String>::new());
    let (phase, step, detail) = install(1 << 20, 900 << 10).await;
    assert_eq!((phase, step), (Phase::Failed, "backup"), "{detail}");
    assert!(detail.contains("full"), "{detail}");
    assert_eq!(used(), Vec::<String>::new());
    let (phase, _, detail) = install(1 << 20, 0).await;
    assert_eq!(phase, Phase::Install, "{detail}");
}
