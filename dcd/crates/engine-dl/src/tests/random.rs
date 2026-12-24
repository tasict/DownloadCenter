//! Servers that cut, stall and lie, and a daemon that is stopped in the middle
//! of it, again and again: in the end the file is the right one, or the task
//! says that there is none. The same in every run, but for the order in which
//! things happen at the same time.

use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dcd_engine::{Add, State};
use tokio::time::sleep;

use super::vectors::Random;
use super::world::{Answer, Asked, File, Rig, Scratch, Server, Setup, add, noise, run};
use crate::control::SHORT;
use crate::engine::Patience;

/// What is on the server at the moment, and how it misbehaves.
struct Moods {
    file: File,
    random: Random,
    /// One of so many answers is a bad one.
    trouble: usize,
    /// How often the file will still change.
    changes: usize,
    versions: Vec<Arc<Vec<u8>>>,
    told: Vec<&'static str>,
}

impl Moods {
    fn answer(&mut self, asked: &Asked) -> Answer {
        if self.changes > 0 && self.random.below(12) == 0 {
            self.changes -= 1;
            let seed = self.random.below(1 << 30) as u64;
            // Half of them are as long as the one before: only the tag tells
            let mut size = self.file.data.len();
            if self.random.below(2) == 0 {
                size = 1 + self.random.below(14 << 20);
            }
            self.file.data = noise(size, seed);
            self.file.etag = format!("\"{seed}\"");
            self.versions.push(self.file.data.clone());
            self.told.push("change");
        }
        let mut answer = self.file.answer(asked);
        if self.random.below(self.trouble) != 0 {
            return answer;
        }
        let length = answer.to - answer.from;
        let part = answer.status == 206;
        let kind = self.random.below(9);
        self.told.push(
            [
                "cut",
                "stall",
                "busy",
                "ignored",
                "wrong start",
                "wrong size",
                "short",
                "refused",
                "gone",
            ][kind],
        );
        match kind {
            0 | 1 => {
                let at = Some(self.random.below(length + 1));
                if kind == 0 {
                    answer.cut = at;
                } else {
                    answer.stall = at;
                }
                answer
            }
            2 => Answer::new([429, 500, 502, 503, 504][self.random.below(5)], "busy"),
            // The whole file, whatever was asked for
            3 => {
                let whole = File {
                    ranges: false,
                    ..self.file.clone()
                };
                whole.answer(asked)
            }
            4 if part && answer.from > 0 => {
                let size = answer.data.len();
                answer.from -= 1 + self.random.below(answer.from);
                answer.headers.retain(|(name, _)| name != "Content-Range");
                let range = format!("bytes {}-{}/{size}", answer.from, answer.to - 1);
                answer.with("Content-Range", range)
            }
            5 if part && length > 0 => {
                let size = answer.data.len() + 1 + self.random.below(1000);
                let range = format!("bytes {}-{}/{size}", answer.from, answer.to - 1);
                answer.headers.retain(|(name, _)| name != "Content-Range");
                answer.with("Content-Range", range)
            }
            // Less than what the range says, and an end that looks good
            6 if part => {
                answer.to = answer.from + self.random.below(length + 1);
                answer
            }
            7 if part => Answer::new(416, ""),
            8 if self.random.below(8) == 0 => Answer::new(404, ""),
            _ => answer,
        }
    }
}

struct Outcome {
    done: bool,
    stops: usize,
    told: Vec<&'static str>,
    error: String,
}

async fn story(seed: u64) -> Option<Outcome> {
    let mut random = Random::new(seed);
    // Now and then one that is empty, or as long as whole pieces
    let size = match random.below(8) {
        0 => 0,
        1 => 1 << 20,
        2 => (1 + random.below(12)) << 20,
        _ => 1 + random.below(14 << 20),
    };
    let first = noise(size, seed);
    let moods = Arc::new(Mutex::new(Moods {
        file: File {
            data: first.clone(),
            etag: format!("\"first {seed}\""),
            ranges: random.below(4) != 0,
            no_length: random.below(6) == 0,
            delay: Duration::from_millis([0, 1, 4][random.below(3)]),
            ..File::default()
        },
        trouble: 1 + random.below(5),
        changes: random.below(3),
        versions: vec![first],
        told: Vec::new(),
        random: Random::new(seed ^ 0x5eed),
    }));
    let shared = moods.clone();
    let server = Server::start(move |asked| shared.lock().unwrap().answer(asked)).await;
    let (home, dir) = (Scratch::new(), Scratch::new());
    let long = random.below(4) == 0;
    let name = if long {
        "l".repeat(250)
    } else {
        "f.bin".into()
    };
    let there = dir.join(if long { SHORT } else { &name });
    let mut stops = 0;
    let mut errors = 0;
    let (done, error) = loop {
        // A runtime of its own: when the daemon is killed nothing goes on
        let daemon = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let task = Add {
            out: name.clone(),
            ..add("r", server.url("/f"), &dir)
        };
        // Which ends what the one before left
        let home = Scratch::at(&*home);
        let rig = daemon.spawn(async {
            let rig = Rig::start(Setup {
                home: Some(home),
                patience: Some(Patience {
                    idle: Duration::from_millis(300),
                    answer: Duration::from_secs(5),
                    reconnect: Duration::from_millis(5),
                    record: Duration::from_millis(40),
                    tick: Duration::from_millis(10),
                    ..Patience::default()
                }),
                ..Setup::default()
            })
            .await?;
            rig.run(task).await;
            Some(rig)
        });
        let rig = rig.await.unwrap()?;
        // Each life of the daemon is longer than the one before, so that all
        // of them end
        let life = Duration::from_millis((random.below(400) * (stops + 1)) as u64);
        let mut lived = Duration::ZERO;
        let status = loop {
            let status = rig.status("r");
            let is_over = matches!(status.state, State::Complete | State::Error);
            if is_over || lived > life && stops < 12 {
                break status;
            }
            sleep(Duration::from_millis(5)).await;
            lived += Duration::from_millis(5);
        };
        let killed = random.below(3) == 0;
        if !killed {
            let stopping = daemon.spawn(async move { rig.engine.stop().await });
            stopping.await.unwrap();
        }
        let end = move || daemon.shutdown_timeout(Duration::from_secs(20));
        tokio::task::spawn_blocking(end).await.unwrap();
        match status.state {
            State::Complete => break (true, String::new()),
            State::Error => {
                // What the core does: a new try, as with a new daemon
                errors += 1;
                if errors == 4 {
                    break (false, status.error_message);
                }
            }
            _ => stops += 1,
        }
    };
    let moods = moods.lock().unwrap();
    if done {
        let got = fs::read(&there).unwrap();
        let version = moods.versions.iter().position(|v| **v == got);
        assert!(
            version.is_some(),
            "seed {seed}: {} wrong bytes, {:?}",
            got.len(),
            moods.told
        );
        assert_eq!(dir.names().len(), 1, "seed {seed}: {:?}", dir.names());
    } else {
        assert!(!error.is_empty(), "seed {seed}");
    }
    Some(Outcome {
        done,
        stops,
        told: moods.told.clone(),
        error,
    })
}

#[test]
fn hostile_servers_and_restarts() {
    run(async {
        super::world::dcdl()?;
        let number = |name: &str, or: u64| {
            std::env::var(name)
                .ok()
                .and_then(|n| n.parse().ok())
                .unwrap_or(or)
        };
        let (first, count) = (number("SEED", 1), number("ROUNDS", 60));
        let mut outcomes = Vec::new();
        // A few at a time: they mostly wait
        for seeds in (first..first + count).collect::<Vec<_>>().chunks(6) {
            let mut stories: tokio::task::JoinSet<_> = seeds.iter().map(|s| story(*s)).collect();
            while let Some(outcome) = stories.join_next().await {
                outcomes.push(outcome.unwrap()?);
            }
        }
        let done = outcomes.iter().filter(|o| o.done).count();
        let stops: usize = outcomes.iter().map(|o| o.stops).sum();
        let mut told: Vec<&str> = outcomes.iter().flat_map(|o| o.told.clone()).collect();
        told.sort_unstable();
        let kinds: Vec<_> = told
            .chunk_by(|a, b| a == b)
            .map(|c| (c[0], c.len()))
            .collect();
        println!("{done} of {count} files, {stops} stops, {kinds:?}");
        for error in outcomes.iter().filter(|o| !o.done).map(|o| &o.error) {
            println!("  {error}");
        }
        assert!(done as u64 * 10 > count * 5, "too few files to say much");
        Some(())
    });
}
