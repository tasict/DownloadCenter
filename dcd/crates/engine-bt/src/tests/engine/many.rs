//! Many torrents, and a dc-bt that is killed again and again.

use std::fs;
use std::time::Duration;

use dcd_engine::{Add, Connection, State};
use tokio::time::{Instant, sleep};

use super::super::real::dcbt;
use super::super::swarm::Seeder;
use super::super::world::{PIECE, Scratch, random, run_for, torrent_with, within};
use super::{Bt, SOON, TEST, admin, data, kill, request};

/// All at once after a start, as the core does it.
#[test]
fn five_hundred() {
    const COUNT: usize = 500;
    let program = dcbt!();
    run_for(TEST * 2, async {
        let (data, place) = (data(), Scratch::new());
        let mut all: Vec<Add> = Vec::new();
        for at in 0..COUNT {
            let content = random(PIECE + at);
            let name = format!("T{at}");
            let torrent = torrent_with(&name, &[("a", &content)], "", PIECE);
            let dir = place.join(format!("work{at}"));
            let add = request(&torrent, &dir);
            fs::create_dir(dir.join(&name)).unwrap();
            fs::write(dir.join(&name).join("a"), &content).unwrap();
            all.push(add);
        }
        // Its own start counts as well: the process, and what is said first
        let mut started = Instant::now();
        let mut bt = Bt::new(&program, &data).await;
        for round in 0..4 {
            let begun = Instant::now();
            let adds: Vec<_> = all
                .iter()
                .map(|add| {
                    let check = round == 0;
                    bt.session.add(
                        Add {
                            check,
                            ..add.clone()
                        },
                        admin(),
                    )
                })
                .collect();
            for add in adds {
                add.await.unwrap();
            }
            let (added, since) = (begun.elapsed(), started.elapsed());
            let there = bt.session.statuses(true).await.unwrap();
            assert_eq!(there.len(), COUNT);
            eprintln!(
                "round {round}: {COUNT} torrents added after {added:?}, {since:?} after the start; their files known after {:?}",
                begun.elapsed()
            );
            if round == 0 {
                for add in &all {
                    let resume = dcd_engine::Command::Resume;
                    bt.ask(&add.hash, resume).await;
                }
            }
            within(SOON * 2, "all are written", async || {
                let all = bt.session.statuses(false).await.unwrap();
                all.values().all(|status| status.written)
            })
            .await;
            let begun = Instant::now();
            bt.engine.stop().await;
            eprintln!("  ended after {:?}", begun.elapsed());
            started = Instant::now();
            bt = Bt::new(&program, &data).await;
        }
        bt.stop().await;
    });
}

/// It downloads, is killed at any moment, and goes on. What it said is written
/// was so each time.
#[test]
fn killed_again_and_again() {
    let program = dcbt!();
    run_for(TEST * 3, async {
        let (data, place) = (data(), Scratch::new());
        let mut bt = Bt::new(&program, &data).await;
        let mut written = 0;
        for round in 0..24u64 {
            let content = random(PIECE * 64);
            let seeder = Seeder::new(content.clone()).await;
            let (a, b) = content.split_at(PIECE * 40);
            let name = format!("R{round}");
            let torrent = torrent_with(&name, &[("a", a), ("b", b)], &seeder.url(), PIECE);
            let hash = &torrent.1;
            let dir = place.join(&name);
            let add = request(&torrent, &dir);
            bt.run(add.clone()).await;
            // Now before the end, now in it, now at once when it is said
            if round % 4 == 3 {
                bt.written(hash).await;
            } else {
                sleep(Duration::from_millis(37 * (round % 12))).await;
            }
            let last = bt.status(hash).await;
            kill(Bt::pid(&data));
            let right = |status: &dcd_engine::Status| {
                let files = [(a, "a"), (b, "b")];
                if status.written {
                    for (content, file) in files {
                        assert!(fs::read(dir.join(&name).join(file)).unwrap() == content);
                    }
                }
                let named = i64::from(
                    u64::from_str_radix(&status.bitfield, 16)
                        .unwrap()
                        .count_ones(),
                );
                assert!(status.completed >= named * PIECE as i64);
                // Each piece it names can be read
                for piece in 0..64 {
                    if u64::from_str_radix(&status.bitfield, 16).unwrap() << piece >> 63 == 1 {
                        let (file, from) = if piece < 40 {
                            ("a", piece)
                        } else {
                            ("b", piece - 40)
                        };
                        let there = fs::read(dir.join(&name).join(file)).unwrap();
                        let from = from * PIECE;
                        let part = there.get(from..from + PIECE).unwrap_or_default();
                        let whole = if piece < 40 { a } else { b };
                        assert!(
                            part == &whole[from..from + PIECE],
                            "piece {piece} is not there"
                        );
                    }
                }
            };
            right(&last);
            written += u32::from(last.written);
            bt.next().await;
            let back = bt.add(add).await.unwrap();
            assert_eq!(back.reference, *hash);
            let status = bt.status(hash).await;
            assert_eq!(status.state, State::Paused);
            right(&status);
            bt.ask(hash, dcd_engine::Command::Resume).await;
            right(&*bt.written(hash).await);
            assert_eq!(bt.remove(hash, round % 2 == 0).await, Ok(true));
        }
        eprintln!("killed 24 times, {written} of them after all was written");
        bt.stop().await;
    });
}
