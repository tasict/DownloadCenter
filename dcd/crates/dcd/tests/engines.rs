//! The daemon with the real engine for torrents, when that one is in trouble.
//!
//! `DC_BT` names the engine. This writes what stands for the settings of QTS,
//! so it only runs in a container made for it (`DC_TEST_NAS=1`, as root);
//! otherwise nothing is tested here.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};

const SHARE: &str = "/share/CACHEDEV1_DATA/Public";
/// Every so often all tasks are compared with what the engine has.
const COMPARED: Duration = Duration::from_secs(60);

struct Nas {
    root: PathBuf,
    port: u16,
    dcd: Option<Child>,
    /// One at a time: they share the settings of QTS.
    _alone: MutexGuard<'static, ()>,
}

impl Nas {
    fn new(name: &str) -> Option<Nas> {
        static ALONE: Mutex<()> = Mutex::new(());
        let engine = std::env::var("DC_BT").ok()?;
        std::env::var_os("DC_TEST_NAS")?;
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        fs::create_dir_all("/etc/config").unwrap();
        fs::create_dir_all(SHARE).unwrap();
        fs::write(
            "/etc/config/smb.conf",
            format!("[Public]\npath = {SHARE}\n"),
        )
        .unwrap();
        let root = std::env::temp_dir().join(format!("dcd-{name}-{}", std::process::id()));
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("data")).unwrap();
        fs::copy(engine, root.join("bin/dc-bt")).unwrap();
        fs::write(root.join("data/update_feed"), "file:///none\n").unwrap();
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let mut nas = Nas {
            root,
            port,
            dcd: None,
            _alone: alone,
        };
        nas.start();
        let quiet = json!({
            "temp_dir": SHARE, "move_dir": "", "bt": {"max_num": 30},
            "torrent": {"lt_port_from": 27401, "lt_port_to": 27409, "dht": false, "lsd": false,
                "pex": false, "upnp": false, "public_trackers": false},
        });
        let (status, answer) = nas.ask("PUT", "/settings", &quiet);
        assert_eq!(status, 200, "{answer}");
        nas.until("the engine runs", || nas.engine().is_some());
        Some(nas)
    }

    fn start(&mut self) {
        let log = fs::File::options()
            .create(true)
            .append(true)
            .open(self.root.join("log"))
            .unwrap();
        let program = std::env::var("DCD").unwrap_or(env!("CARGO_BIN_EXE_dcd").to_owned());
        let mut command = Command::new(program);
        command.args(["serve", "-root", self.root.to_str().unwrap()]);
        command.args([format!("-port={}", self.port), "-dev-user=admin".into()]);
        command.stdin(Stdio::null()).stderr(log);
        self.dcd = Some(command.spawn().unwrap());
        self.until("the daemon answers", || {
            self.try_ask("GET", "/me", &Value::Null).is_some()
        });
    }

    fn try_ask(&self, method: &str, path: &str, body: &Value) -> Option<(u16, Value)> {
        let body = match body {
            Value::Null => String::new(),
            body => body.to_string(),
        };
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).ok()?;
        let ask = format!(
            "{method} /DownloadCenter/api/v1{path} HTTP/1.0\r\nHost: nas\r\n\
             X-Requested-With: XMLHttpRequest\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len(),
        );
        stream.write_all(ask.as_bytes()).ok()?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).ok()?;
        let (head, body) = answer.split_once("\r\n\r\n")?;
        let status = head.split(' ').nth(1)?.parse().ok()?;
        Some((status, serde_json::from_str(body).ok()?))
    }

    fn ask(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        self.try_ask(method, path, body).expect("no answer")
    }

    /// Adds a torrent nobody has, so that it stays what it is.
    fn add(&self, number: u32) -> String {
        let sources = json!({"sources": [magnet(number)]});
        let (status, answer) = self.ask("POST", "/tasks", &sources);
        assert_eq!(status, 200, "{answer}");
        infohash(number)
    }

    /// The states of all tasks, by id.
    fn states(&self) -> Vec<(String, String)> {
        let (_, answer) = self.ask("GET", "/tasks", &Value::Null);
        let tasks = answer["tasks"].as_array().unwrap().iter();
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        tasks
            .map(|task| (text(&task["id"]), text(&task["state"])))
            .collect()
    }

    /// The process of the engine. No other test here has one meanwhile.
    fn engine(&self) -> Option<Pid> {
        let mut running = fs::read_dir("/proc").unwrap().filter_map(|entry| {
            let entry = entry.ok()?;
            let line = fs::read(entry.path().join("cmdline")).ok()?;
            let first = line.split(|b| *b == 0).next()?;
            let pid = entry.file_name().to_str()?.parse().ok()?;
            (first == b"dc-bt").then_some(pid)
        });
        Pid::from_raw(running.next()?)
    }

    fn until(&self, what: &str, mut is_so: impl FnMut() -> bool) {
        let began = Instant::now();
        while !is_so() {
            if began.elapsed() > 2 * COMPARED || self.has_ended() {
                panic!("not true: {what}\n{}", self.log());
            }
            sleep(Duration::from_millis(100));
        }
    }

    fn log(&self) -> String {
        fs::read_to_string(self.root.join("log")).unwrap_or_default()
    }

    /// The daemon is not running, though nobody ended it.
    fn has_ended(&self) -> bool {
        let pid = self.dcd.as_ref().map(Child::id);
        let stat = pid.map(|pid| fs::read_to_string(format!("/proc/{pid}/stat")));
        stat.is_some_and(|stat| !stat.is_ok_and(|stat| !stat.contains(") Z ")))
    }

    /// The torrents the engine has: it saves the state of each when it gets it,
    /// and deletes that when the torrent is removed.
    fn torrents(&self) -> Vec<String> {
        let names = fs::read_dir(self.root.join("data/bt2")).unwrap();
        let names = names.map(|name| name.unwrap().file_name().into_string().unwrap());
        let ids = names.filter_map(|name| Some(name.strip_suffix(".resume")?.to_owned()));
        ids.collect()
    }

    fn is_kept(&self, id: &str) -> bool {
        self.torrents().iter().any(|kept| kept == id)
    }

    /// Nothing of a torrent is on the disk.
    fn is_gone(&self, id: &str) -> bool {
        let folders = ["data/bt2", "data/torrents"].map(|folder| self.root.join(folder));
        let temp = Path::new(SHARE).with_file_name("@DownloadCenterTemp");
        !folders.iter().chain([&temp]).any(|folder| {
            let mut entries = fs::read_dir(folder).into_iter().flatten().flatten();
            entries.any(|entry| entry.file_name().to_string_lossy().starts_with(id))
        })
    }

    fn kill_dcd(&mut self) {
        let mut dcd = self.dcd.take().unwrap();
        dcd.kill().unwrap();
        dcd.wait().unwrap();
    }
}

impl Drop for Nas {
    fn drop(&mut self) {
        if let Some(mut dcd) = self.dcd.take() {
            let pid = Pid::from_child(&dcd);
            let _ = kill_process(pid, Signal::TERM);
            let _ = dcd.wait();
        }
        if let Some(pid) = self.engine() {
            let _ = kill_process(pid, Signal::KILL);
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn infohash(number: u32) -> String {
    format!("{:040x}", 0x00c0_ffee_0000_0000_u64 + u64::from(number))
}

fn magnet(number: u32) -> String {
    format!("magnet:?xt=urn:btih:{}&dn=nobody+has+it", infohash(number))
}

/// A torrent is started while there is no engine, and others while it ends all
/// the time: none of them is to blame.
#[test]
fn tasks_wait_for_the_engine() {
    let Some(nas) = Nas::new("wait") else { return };
    let (program, away) = (nas.root.join("bin/dc-bt"), nas.root.join("away"));
    fs::rename(&program, &away).unwrap();
    kill_process(nas.engine().unwrap(), Signal::KILL).unwrap();
    let first = nas.add(100);
    // A link to a torrent begins with this, engine or not
    for _ in 0..30 {
        assert_eq!(nas.states(), [(first.clone(), "metadata".to_owned())]);
        sleep(Duration::from_millis(100));
    }
    assert!(!nas.is_kept(&first));
    fs::rename(&away, &program).unwrap();
    nas.until("the engine gets it", || nas.is_kept(&first));

    let mut seen = Vec::new();
    for number in 0..20 {
        nas.add(number);
        if number % 3 == 0
            && let Some(pid) = nas.engine()
        {
            kill_process(pid, Signal::KILL).unwrap();
        }
        if number == 10 {
            // This one needs another start as well
            let (status, answer) = nas.ask("PUT", "/settings", &json!({"torrent": {"pex": true}}));
            assert_eq!(status, 200, "{answer}");
        }
        for _ in 0..5 {
            seen.extend(nas.states().into_iter().map(|(_, state)| state));
            sleep(Duration::from_millis(100));
        }
    }
    nas.until("the engine has all of them", || {
        seen.extend(nas.states().into_iter().map(|(_, state)| state));
        let kept = (0..20).filter(|number| nas.is_kept(&infohash(*number)));
        kept.count() == 20 && nas.engine().is_some()
    });
    seen.sort_unstable();
    seen.dedup();
    assert!(!seen.iter().any(|state| state == "error"), "{seen:?}");
    let mut torrents = nas.torrents();
    torrents.sort_unstable();
    assert_eq!(torrents, Vec::from_iter((0..20).chain([100]).map(infohash)));
}

/// A task is removed while there is no engine, and perhaps the daemon ends
/// before there is one again. The engine remembers the torrent.
#[test]
fn a_removal_is_made_up_for() {
    let Some(mut nas) = Nas::new("removal") else {
        return;
    };
    let (program, away) = (nas.root.join("bin/dc-bt"), nas.root.join("away"));
    for (number, daemon_ends) in [(1, false), (2, true)] {
        let (id, stays) = (nas.add(number), nas.add(number + 10));
        for id in [&id, &stays] {
            nas.until("the engine has saved it", || nas.is_kept(id));
        }
        let pid = nas.engine().unwrap();
        fs::rename(&program, &away).unwrap();
        kill_process(pid, Signal::KILL).unwrap();
        let (status, answer) = nas.ask("DELETE", &format!("/tasks/{id}"), &Value::Null);
        assert_eq!(status, 200, "{answer}");
        assert!(!nas.states().iter().any(|(task, _)| *task == id));
        if daemon_ends {
            nas.kill_dcd();
        }
        assert!(nas.is_kept(&id));
        fs::rename(&away, &program).unwrap();
        if daemon_ends {
            nas.start();
        }
        nas.until("it is removed", || nas.is_gone(&id));
        nas.until("the other one runs", || {
            let states = nas.states();
            states.contains(&(stays.clone(), "metadata".to_owned()))
        });
        let torrents = nas.torrents();
        assert!(!torrents.contains(&id) && torrents.contains(&stays));
        assert!(!nas.states().iter().any(|(task, _)| *task == id));
    }
}
