//! The program as the service script runs it. `DCD` names another program to
//! try, for example one that was built elsewhere.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::thread::sleep;
use std::time::{Duration, Instant};

const SOON: Duration = Duration::from_millis(50);

fn dcd() -> Command {
    let built = env!("CARGO_BIN_EXE_dcd").to_owned();
    let mut command = Command::new(std::env::var("DCD").unwrap_or(built));
    command.stdin(Stdio::null());
    command
}

/// A package folder of its own, and a port nobody uses.
struct Place {
    root: PathBuf,
    port: u16,
}

impl Place {
    fn new() -> Place {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, SeqCst);
        let name = format!("dcd-process-{}-{number}", std::process::id());
        let root = std::env::temp_dir().join(name);
        fs::create_dir_all(root.join("web")).unwrap();
        fs::write(root.join("web/index.html"), "the page").unwrap();
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        Place { root, port }
    }

    /// Always as a development instance, which leaves this machine alone.
    fn start(&self) -> Child {
        let log = fs::File::options()
            .create(true)
            .append(true)
            .open(self.root.join("log"))
            .unwrap();
        dcd()
            .args(["serve", "-root", self.root.to_str().unwrap()])
            .args([format!("-port={}", self.port), "-dev-user=admin".into()])
            .stderr(log)
            .spawn()
            .unwrap()
    }

    fn get(&self, path: &str) -> Option<String> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).ok()?;
        let ask = format!("GET {path} HTTP/1.1\r\nHost: nas\r\nConnection: close\r\n\r\n");
        stream.write_all(ask.as_bytes()).ok()?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).ok()?;
        Some(answer)
    }

    fn wait(&self) {
        let ready = || {
            let health = self.get("/DownloadCenter/healthz").unwrap_or_default();
            health.contains(r#""ok":true"#)
        };
        until(ready, "no answer");
    }

    fn pid(&self) -> u32 {
        let pid = fs::read_to_string(self.root.join("data/run/dcd.pid")).unwrap_or_default();
        pid.trim().parse().unwrap_or(0)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn until(what: impl Fn() -> bool, otherwise: &str) {
    let began = Instant::now();
    while !what() {
        assert!(began.elapsed() < Duration::from_secs(20), "{otherwise}");
        sleep(SOON);
    }
}

fn ask_to_stop(child: &Child) {
    let pid = child.id().to_string();
    let done = Command::new("sh").args(["-c", "kill $0", &pid]).status();
    assert!(done.unwrap().success());
}

fn stop(mut child: Child) -> ExitStatus {
    ask_to_stop(&child);
    child.wait().unwrap()
}

#[test]
fn it_runs_and_stops() {
    let place = Place::new();
    let child = place.start();
    place.wait();
    assert_eq!(place.pid(), child.id());
    let me = place.get("/DownloadCenter/api/v1/me").unwrap();
    assert!(me.contains(r#""user":"admin""#), "{me}");
    let page = place.get("/DownloadCenter/").unwrap();
    assert!(page.ends_with("the page"), "{page}");
    let data = place.root.join("data");
    for (path, mode) in [
        ("", 0o700),
        ("dc.db", 0o600),
        ("proxy_auth", 0o600),
        ("tmp", 0o700),
    ] {
        let found = fs::metadata(data.join(path)).unwrap().permissions().mode();
        assert_eq!(found & 0o777, mode, "{path}");
    }

    // Somebody who is connected does not hold it up
    let _idle = TcpStream::connect(("127.0.0.1", place.port)).unwrap();
    let began = Instant::now();
    assert!(stop(child).success());
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    let log = fs::read_to_string(place.root.join("log")).unwrap();
    assert!(
        log.contains(" dcd ready\n") && log.ends_with(" dcd stopped\n"),
        "{log}"
    );
    let secret = fs::read_to_string(data.join("proxy_auth")).unwrap();
    assert!(!log.contains(secret.trim()));
}

/// The service script knows what 3 means.
#[test]
fn there_is_only_one() {
    let place = Place::new();
    let first = place.start();
    place.wait();
    let began = Instant::now();
    let second = place.start().wait().unwrap();
    assert_eq!(second.code(), Some(3));
    let waited = began.elapsed();
    assert!((4..10).contains(&waited.as_secs()), "{waited:?}");
    let log = fs::read_to_string(place.root.join("log")).unwrap();
    let why = format!(" another dcd is running (pid {}); exiting\n", first.id());
    assert!(log.contains(&why), "{log}");
    // The first one did not notice
    place.wait();
    assert_eq!(place.pid(), first.id());
    assert!(stop(first).success());
}

/// A restart: the next one comes while the last one is still there.
#[test]
fn the_next_one_waits_for_the_last() {
    let place = Place::new();
    let mut first = place.start();
    place.wait();
    let next = place.start();
    sleep(Duration::from_secs(1));
    ask_to_stop(&first);
    assert!(first.wait().unwrap().success());
    until(
        || place.pid() == next.id(),
        "the next one did not take over",
    );
    place.wait();
    assert!(stop(next).success());
}

/// The web server passes what it was asked on as arguments and variables:
/// nothing of that may start anything.
#[test]
fn a_web_request_starts_nothing() {
    let place = Place::new();
    let root = place.root.join("never");
    for args in [
        vec!["serve", "-root", root.to_str().unwrap()],
        vec!["__phpbox"],
        vec!["version"],
        vec![],
    ] {
        let output = dcd()
            .args(&args)
            .env("GATEWAY_INTERFACE", "CGI/1.1")
            .env("QUERY_STRING", "version")
            .output()
            .unwrap();
        let answer = String::from_utf8(output.stdout).unwrap();
        assert!(
            answer.starts_with("Status: 404 Not Found\r\n"),
            "{args:?}: {answer}"
        );
        assert!(
            output.stderr.is_empty() && output.status.success(),
            "{args:?}"
        );
    }
    assert!(!root.exists());
}

#[test]
fn commands() {
    let version = dcd().arg("version").output().unwrap();
    let version = String::from_utf8(version.stdout).unwrap();
    assert!(version.starts_with(|c: char| c.is_ascii_digit()) && version.ends_with('\n'));
    for (args, code) in [
        (vec![], 2),
        (vec!["serve"], 2),
        (vec!["serve", "-port", "x", "-root", "/x"], 2),
        (vec!["check-sid"], 2),
        // Nothing runs in the sandbox before there is one
        (vec!["__phpbox"], 126),
        (vec!["__phpbox", "more"], 2),
    ] {
        let output = dcd().args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}
