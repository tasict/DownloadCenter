//! What dc-bt needs: memory, and threads.

use std::fs;
use std::net::UdpSocket;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use dcd_engine::{Add, Connection};
use tokio::time::{Instant, sleep};

use super::super::real::{dcbt, needs};
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, whole};
use super::{Bt, TEST, data, request};

/// A DNS server that hears everything and answers nothing.
pub struct Dns(Mutex<Vec<u8>>);

impl Dns {
    pub fn was_asked_for(&self, name: &str) -> bool {
        // As it is written in a question: each part after its length
        let parts = name.split('.');
        let name: Vec<u8> = parts
            .flat_map(|part| [&[part.len() as u8], part.as_bytes()].concat())
            .collect();
        let heard = self.0.lock().unwrap();
        heard.windows(name.len()).any(|part| part == name)
    }
}

/// The only DNS server of this machine from now on, when it is a container made
/// for these tests. Its own name is in `/etc/hosts`.
pub fn dns() -> Option<&'static Dns> {
    static DNS: OnceLock<Option<Dns>> = OnceLock::new();
    static BEGUN: OnceLock<()> = OnceLock::new();
    let dns = DNS.get_or_init(|| {
        std::env::var_os("DC_TEST_NAS")?;
        Some(Dns(Mutex::default()))
    });
    let dns = dns.as_ref()?;
    BEGUN.get_or_init(|| {
        let socket = UdpSocket::bind("127.0.0.53:53").unwrap();
        fs::write("/etc/resolv.conf", "nameserver 127.0.0.53\n").unwrap();
        std::thread::spawn(move || {
            let mut packet = [0; 1500];
            while let Ok(length) = socket.recv(&mut packet) {
                dns.0.lock().unwrap().extend(&packet[..length]);
            }
        });
    });
    Some(dns)
}

fn number(pid: i32, name: &str) -> usize {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix(name));
    let number = line.unwrap().trim().trim_end_matches(" kB");
    number.parse().unwrap()
}

/// A torrent of 7.5 GB in pieces of 16 KiB: 9 MiB. It is not held three times.
#[test]
fn memory_for_a_large_torrent() {
    let program = dcbt!();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let bt = Bt::new(&program, &data).await;
        let pid = Bt::pid(&data);
        let count = (9 << 20) / 20;
        let info = format!(
            "d6:lengthi{}e4:name1:L12:piece lengthi{PIECE}e6:pieces{}:",
            count * PIECE,
            count * 20
        );
        let torrent = whole(&[info.as_bytes(), &random(count * 20), b"e"].concat());
        let before = number(pid, "VmHWM:");
        bt.add(request(&torrent, &place.join("work")))
            .await
            .unwrap();
        let status = bt.status(&torrent.1).await;
        assert_eq!(status.bitfield.len(), count.div_ceil(4));
        // What is saved of it is part of it
        assert_eq!(bt.remove(&torrent.1, true).await, Ok(true));
        let most = number(pid, "VmHWM:");
        eprintln!("{before} kB before, {most} kB at most");
        assert!(most < 60 << 10, "{most} kB");
        bt.stop().await;
    });
}

/// Without a DNS server every lookup takes many seconds. Two hundred torrents
/// whose web seeds have to be looked up do not become as many threads; and
/// dc-bt still answers, and ends at once.
#[test]
fn threads_that_look_names_up() {
    let program = dcbt!();
    let _an_etc_of_its_own = needs!("DC_TEST_NAS");
    let dns = dns().unwrap();
    run_for(TEST, async {
        let (data, place) = (data(), Scratch::new());
        let bt = Bt::new(&program, &data).await;
        let pid = Bt::pid(&data);
        for i in 0..200 {
            let mut torrent = torrent_with(&format!("D{i}"), &[("f", b"x")], "", PIECE);
            let seed = format!("http://seed-{i}.example/");
            torrent.0.pop();
            let seeds = format!("8:url-list{}:{seed}e", seed.len());
            torrent.0.extend(seeds.bytes());
            let add = Add {
                guard: true,
                ..request(&torrent, &place.join(format!("{i}")))
            };
            bt.add(add).await.unwrap();
        }
        let (mut all, mut lookups) = (0, 0);
        for _ in 0..30 {
            let threads = fs::read_dir(format!("/proc/{pid}/task")).unwrap();
            let names: Vec<String> = threads
                .filter_map(|t| fs::read_to_string(t.ok()?.path().join("comm")).ok())
                .collect();
            all = all.max(names.len());
            lookups = lookups.max(names.iter().filter(|n| n.trim() == "dc-bt lookup").count());
            let asked = Instant::now();
            bt.session.look().await;
            assert!(asked.elapsed() < Duration::from_secs(1));
            sleep(Duration::from_millis(50)).await;
        }
        eprintln!("{all} threads, {lookups} of them look names up");
        assert!(all <= 40 && (1..=4).contains(&lookups));
        assert!(dns.was_asked_for("seed-0.example"));
        assert_eq!(bt.session.statuses(false).await.unwrap().len(), 200);
        let ends = Instant::now();
        bt.stop().await;
        eprintln!("ended after {:?}", ends.elapsed());
        // It saves them all, on a disk others use as well
        assert!(ends.elapsed() < Duration::from_secs(25));
    });
}

/// What is only written while the program is loaded cannot be written after
/// that.
#[test]
fn relocated_data_is_read_only() {
    let program = dcbt!();
    run_for(TEST, async {
        let data = data();
        let bt = Bt::new(&program, &data).await;
        let file = fs::read(&program).unwrap();
        assert_eq!(file[4..6], [2, 1], "64 bits, little endian");
        let number = |at: usize, size: usize| {
            let bytes = file[at..at + size].iter().rev();
            bytes.fold(0, |n, byte| n << 8 | usize::from(*byte))
        };
        let (headers, size, count) = (number(32, 8), number(54, 2), number(56, 2));
        // PT_GNU_RELRO
        let mut segments = (0..count).map(|i| headers + i * size);
        let relro = segments.find(|at| number(*at, 4) == 0x6474_e552).unwrap();
        let (start, length) = (number(relro + 16, 8), number(relro + 40, 8));
        let maps = super::seen(Bt::pid(&data), "maps");
        // The heap can come before the program
        let maps: Vec<(usize, usize, &str)> = maps
            .lines()
            .skip_while(|line| !line.contains('/'))
            .map(|line| {
                let (range, rest) = line.split_once(' ').unwrap();
                let (from, to) = range.split_once('-').unwrap();
                let hex = |text| usize::from_str_radix(text, 16).unwrap();
                (hex(from), hex(to), &rest[..4])
            })
            .collect();
        let down = |at: usize| at / 4096 * 4096;
        let base = maps[0].0;
        let (from, to) = (down(base + start), down(base + start + length));
        assert!(from < to);
        let parts: Vec<_> = maps.iter().filter(|m| m.0 < to && from < m.1).collect();
        eprintln!("{from:x}-{to:x}: {parts:x?}");
        assert!(!parts.is_empty() && parts.iter().all(|m| m.2 == "r--p"));
        assert!(!super::log_of(&data).contains("stays writable"));
        bt.stop().await;
    });
}
