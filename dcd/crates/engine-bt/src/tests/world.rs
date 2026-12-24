//! Folders, waiting, and torrents to test with.

use std::fs;
use std::future::Future;
use std::ops::Deref;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::time::{Instant, sleep, timeout};

pub const PIECE: usize = 16384;

/// A folder that goes away with the test.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("bt{}-{n}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Scratch(path)
    }
}

impl Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs a test, and ends it when it hangs.
pub fn run(test: impl Future<Output = ()>) {
    run_for(Duration::from_secs(90), test);
}

pub fn run_for(time: Duration, test: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async { timeout(time, test).await.expect("the test hangs") });
    runtime.shutdown_background();
}

pub async fn within(time: Duration, what: &str, mut check: impl AsyncFnMut() -> bool) {
    let until = Instant::now() + time;
    while !check().await {
        assert!(Instant::now() < until, "not in time: {what}");
        sleep(Duration::from_millis(20)).await;
    }
}

/// A port nobody listens on, another one each time.
pub fn port() -> u16 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    loop {
        let port = 27440 + (NEXT.fetch_add(1, Ordering::Relaxed) % 10) as u16;
        if std::net::TcpListener::bind(("0.0.0.0", port)).is_ok() {
            return port;
        }
    }
}

pub fn random(length: usize) -> Vec<u8> {
    let mut bytes = vec![0; length];
    SystemRandom::new().fill(&mut bytes).unwrap();
    bytes
}

pub fn sha1(data: &[u8]) -> Vec<u8> {
    digest(&SHA1_FOR_LEGACY_USE_ONLY, data).as_ref().to_vec()
}

/// The `.torrent` around an info dictionary, and the info hash.
pub fn whole(info: &[u8]) -> (Vec<u8>, String) {
    let hash = sha1(info).iter().map(|b| format!("{b:02x}")).collect();
    ([b"d4:info", info, b"e"].concat(), hash)
}

/// A torrent of these files below a folder, and its info hash.
pub fn torrent_with(
    name: &str,
    files: &[(&str, &[u8])],
    announce: &str,
    piece: usize,
) -> (Vec<u8>, String) {
    let text = |text: &str| format!("{}:{text}", text.len());
    let (mut list, mut all) = (String::new(), Vec::new());
    for (path, data) in files {
        let path: String = path.split('/').map(text).collect();
        list += &format!("d6:lengthi{}e4:pathl{path}ee", data.len());
        all.extend_from_slice(data);
    }
    let sums: Vec<u8> = all.chunks(piece).flat_map(sha1).collect();
    let info = format!(
        "d5:filesl{list}e4:name{}12:piece lengthi{piece}e6:pieces{}:",
        text(name),
        sums.len()
    );
    let (torrent, hash) = whole(&[info.as_bytes(), &sums, b"e"].concat());
    if announce.is_empty() {
        return (torrent, hash);
    }
    let head = format!("d8:announce{}", text(announce));
    ([head.as_bytes(), &torrent[1..]].concat(), hash)
}
