//! What it costs to look after torrents nobody wants, whether a disk can sleep
//! meanwhile, and what a download costs. With `--ignored`, and `--release` for
//! the time.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dcd_engine::{Add, Connection};
use serde_json::json;
use tokio::time::sleep;

use super::super::real::{dcbt, needs};
use super::super::swarm::Tracker;
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, within};
use super::back::Old;
use super::{Bt, data, put, request};

/// What the threads of a process cost. A thread that ends takes its numbers
/// along, so whoever wants to know looks often.
struct Cost {
    pid: i32,
    /// By thread: nanoseconds, and how often it was woken up.
    last: BTreeMap<OsString, (u64, u64)>,
    all: (u64, u64),
}

impl Cost {
    fn of(pid: i32) -> Cost {
        let mut cost = Cost {
            pid,
            last: BTreeMap::new(),
            all: (0, 0),
        };
        cost.look();
        cost.all = (0, 0);
        cost
    }

    fn look(&mut self) {
        let threads = fs::read_dir(format!("/proc/{}/task", self.pid)).unwrap();
        let mut now = BTreeMap::new();
        for thread in threads.flatten() {
            let read = |name: &str| fs::read_to_string(thread.path().join(name));
            let (Ok(time), Ok(status)) = (read("schedstat"), read("status")) else {
                continue;
            };
            let time = time.split(' ').next().unwrap().parse().unwrap();
            let line = |line: &str| {
                line.strip_prefix("voluntary_ctxt_switches:")?
                    .trim()
                    .parse()
                    .ok()
            };
            let woken: u64 = status.lines().find_map(line).unwrap();
            let was = self.last.get(&thread.file_name()).copied();
            // The number may belong to another thread by now
            let was = was.filter(|was| was.0 <= time && was.1 <= woken);
            let was = was.unwrap_or_default();
            self.all.0 += time - was.0;
            self.all.1 += woken - was.1;
            now.insert(thread.file_name(), (time, woken));
        }
        self.last = now;
    }
}

/// Bytes this process has written, to files of any kind and to disks. Only its
/// own account may know, or root when it runs as that.
fn written(pid: i32) -> (u64, u64) {
    let io = super::seen(pid, "io");
    let line = |name: &str| {
        let line = io.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap().trim().parse::<u64>().unwrap()
    };
    (line("wchar:"), line("write_bytes:"))
}

/// Megabytes of memory: all it uses, and what is its own.
fn memory(pid: i32) -> [f64; 2] {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    ["VmRSS:", "RssAnon:"].map(|name| {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        let kilobytes = line.unwrap().trim().trim_end_matches(" kB");
        kilobytes.parse::<f64>().unwrap() / 1024.0
    })
}

/// Looks for so long at both sides, and says how often dc-bt was woken up in a
/// second.
async fn measured(what: &str, pid: i32, seconds: u64) -> f64 {
    let own = std::process::id().cast_signed();
    let mut costs = [own, pid].map(Cost::of);
    for _ in 0..seconds {
        sleep(Duration::from_secs(1)).await;
        costs.iter_mut().for_each(Cost::look);
    }
    let [ours, theirs] = costs.map(|cost| {
        let (time, woken) = cost.all;
        let share = time as f64 / seconds as f64 / 1e7;
        (share, woken as f64 / seconds as f64)
    });
    let load = fs::read_to_string("/proc/loadavg").unwrap();
    let [all, anon] = memory(pid);
    eprintln!(
        "{what}: dc-bt {:.3} % of a core, {:.1} wake-ups a second, {all:.1} MB with {anon:.1} of \
         its own; this side with its test {:.3} %, {:.1}; load {}",
        theirs.0,
        theirs.1,
        ours.0,
        ours.1,
        load.trim()
    );
    theirs.1
}

#[test]
#[ignore = "measures for thirteen minutes"]
fn nothing_to_do() {
    let program = dcbt!();
    run_for(Duration::from_secs(1200), async {
        let (data, place) = (data(), Scratch::new());
        let bt = Bt::new(&program, &data).await;
        let pid = Bt::pid(&data);
        sleep(Duration::from_secs(15)).await;
        let empty = measured("no torrents", pid, 60).await;
        for i in 0..50 {
            let content = random(3 * PIECE);
            let name = format!("I{i}");
            let torrent = torrent_with(&name, &[("f", &content)], "", PIECE);
            let dir = place.join(&name);
            let add = Add {
                check: true,
                ..request(&torrent, &dir)
            };
            put(&dir.join(name).join("f"), &content);
            bt.run(add).await;
        }
        within(Duration::from_secs(60), "all seed", async || {
            let all = bt.session.statuses(false).await.unwrap();
            all.values().filter(|status| status.written).count() == 50
        })
        .await;
        // Their state is saved within five minutes, and nothing after that
        sleep(Duration::from_secs(10)).await;
        let full = measured("50 seeds", pid, 300).await;
        let before = written(pid);
        measured("50 seeds, later", pid, 300).await;
        let after = written(pid);
        eprintln!("written: {before:?} and {after:?} five minutes later");
        assert_eq!(after.1, before.1);
        assert!(empty <= 5.0 && full <= 20.0, "{empty} {full}");
        bt.stop().await;
    });
}

/// Seconds of a processor, and megabytes of its own memory.
fn cost(pid: i32) -> (f64, f64) {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<&str> = stat.rsplit(") ").next().unwrap().split(' ').collect();
    let ticks = |at: usize| fields[at].parse::<f64>().unwrap();
    ((ticks(11) + ticks(12)) / 100.0, memory(pid)[1])
}

/// Either of the two versions, with one torrent.
struct One {
    pid: i32,
    runs: Runs,
    _data: Scratch,
}

enum Runs {
    New(Bt),
    Old(Box<Old>),
}

type Torrent = (Vec<u8>, String);

impl One {
    async fn run(program: &Path, is_new: bool, torrent: &Torrent, dir: &Path, has: bool) -> One {
        let data = data();
        let (pid, runs) = if is_new {
            let bt = Bt::new(program, &data).await;
            let add = Add {
                check: has,
                ..request(torrent, dir)
            };
            bt.run(add).await;
            (Bt::pid(&data), Runs::New(bt))
        } else {
            let mut old = Old::new(program, &data).await;
            old.add(torrent, dir, json!({"check": has})).await;
            old.ask("resume", &torrent.1).await;
            (old.pid(), Runs::Old(old.into()))
        };
        One {
            pid,
            runs,
            _data: data,
        }
    }

    async fn has_all(&mut self, torrent: &Torrent, size: usize) -> bool {
        match &mut self.runs {
            Runs::New(bt) => bt.status(&torrent.1).await.written,
            Runs::Old(old) => {
                let status = old.ask("status", &torrent.1).await;
                status["total_wanted_done"] == size && status["state"] == "seeding"
            }
        }
    }

    async fn stop(self) {
        match self.runs {
            Runs::New(bt) => bt.stop().await,
            Runs::Old(old) => old.stop().await,
        }
    }
}

/// From one to the other, with the same partner for both versions.
#[test]
#[ignore = "downloads eight gigabytes"]
fn a_gibibyte() {
    let program = dcbt!();
    let old = PathBuf::from(needs!("DC_BT_OLD"));
    const SIZE: usize = 1 << 30;
    run_for(Duration::from_secs(1500), async {
        let place = Scratch::new();
        let content = random(SIZE);
        // Whoever gives is there first, and so has the first of the ports. It is
        // not to hear of itself: it would connect, and then ban its address
        let giver = (std::net::Ipv4Addr::LOCALHOST, 27430);
        let tracker = Tracker::with_peers(&[giver]).await;
        let torrent = torrent_with("G", &[("f", &content)], &tracker.url(), 1 << 20);
        let silent = torrent_with("G", &[("f", &content)], "", 1 << 20);
        assert_eq!(torrent.1, silent.1);
        for round in 0..2 {
            for (gives, takes) in [(false, true), (false, false), (true, false), (true, true)] {
                let program = |is_new: bool| if is_new { &program } else { &old };
                let at = |what: &str| place.join(format!("{what}{round}"));
                let (from, to) = (at("from"), at("to"));
                drop(super::folder(&from));
                put(&from.join("G/f"), &content);
                let begun = tokio::time::Instant::now();
                let mut giver = One::run(program(gives), gives, &silent, &from, true).await;
                let minute = Duration::from_secs(120);
                let checked = async || giver.has_all(&torrent, SIZE).await;
                within(minute, "it is checked", checked).await;
                let (before, check) = (cost(giver.pid), begun.elapsed().as_secs_f64());
                drop(super::folder(&to));
                let begun = tokio::time::Instant::now();
                let mut taker = One::run(program(takes), takes, &torrent, &to, false).await;
                let mut most = [0.0f64; 2];
                loop {
                    let has_all = taker.has_all(&torrent, SIZE).await;
                    most[0] = most[0].max(cost(giver.pid).1);
                    most[1] = most[1].max(cost(taker.pid).1);
                    if has_all {
                        break;
                    }
                    assert!(begun.elapsed() < minute, "too slow");
                    sleep(Duration::from_millis(200)).await;
                }
                let took = begun.elapsed().as_secs_f64();
                let gave = cost(giver.pid).0 - before.0;
                let load = fs::read_to_string("/proc/loadavg").unwrap();
                let name = |is_new: bool| if is_new { "new" } else { "old" };
                eprintln!(
                    "{} checks: {:.2} s of a processor in {check:.1} s; gives: {gave:.2} s, \
                     {:.0} MB; {} takes: {:.2} s, {:.0} MB; in {took:.1} s, load {}",
                    name(gives),
                    before.0,
                    most[0],
                    name(takes),
                    cost(taker.pid).0,
                    most[1],
                    load.trim()
                );
                taker.stop().await;
                giver.stop().await;
                for folder in [&from, &to] {
                    fs::remove_dir_all(folder).unwrap();
                }
            }
        }
    });
}
