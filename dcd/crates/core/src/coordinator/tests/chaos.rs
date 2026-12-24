//! Long sequences of whatever can happen, and a daemon that is killed at any
//! moment. In the end everything has to be as if it never was.
//!
//! `DCD_ROUNDS` runs more of them, `DCD_SEED` only the one with that number. It
//! is never quite the same again: threads take part.

use std::collections::BTreeSet;

use dcd_store::TaskRow;

use super::disk::Disk;
use super::engine::FakeEngine;
use super::{Time, World, hash, pause, remove, resume, yields};
use crate::options::Options;
use crate::queue::Place;
use crate::state::{Kind, State};
use crate::step::Command;
use crate::tests::vectors::Random;

const TASKS: usize = 9;

struct Chaos {
    world: World,
    random: Random,
}

impl Chaos {
    fn tell(&self, text: &str) {
        let now = self.world.time.now().steady;
        self.world.disk().tell(&format!("{now}: {text}"));
    }

    fn engine(&mut self) -> &FakeEngine {
        match self.random.below(2) {
            0 => &self.world.urls,
            _ => &self.world.bt,
        }
    }

    async fn turn(&mut self) {
        let number = self.random.below(TASKS) + 1;
        let id = hash(number);
        let handle = self.world.handle().clone();
        // Nobody waits for the answer, which may never come
        let command = |command: Command| {
            tokio::spawn(handle.command(&id, command));
        };
        match self.random.below(60) {
            0..=7 => {
                self.tell(&format!("add {number}"));
                let kind = Kind::ALL[number % 3];
                let new = self.world.new_task(&id, kind);
                let handle = handle.clone();
                tokio::spawn(async move { handle.add(new).await.map(drop) });
                // Another one a second later, or they cannot be told apart
                self.world.time.pass(1);
            }
            8 | 9 => {
                self.tell(&format!("pause {number}"));
                command(pause());
            }
            10..=12 => {
                self.tell(&format!("resume {number}"));
                command(resume());
            }
            13..=16 => {
                let with_data = self.random.below(2) == 0;
                self.tell(&format!("remove {number}, data {with_data}"));
                command(remove(with_data));
            }
            17 | 18 => {
                self.tell(&format!("undo {number}"));
                let (handle, id) = (handle.clone(), id.clone());
                tokio::spawn(async move { handle.undo(&id, None).await });
            }
            19 => {
                let (handle, id) = (handle.clone(), id.clone());
                tokio::spawn(async move { handle.arrange(&id, Place::Top, None).await });
            }
            20 | 21 => {
                let heard = self.random.below(4);
                let engine = self.engine();
                if engine.is_up() {
                    engine.disconnect("it crashed", heard);
                }
                self.tell("an engine is gone");
            }
            22..=25 => {
                let engine = self.engine();
                if !engine.is_up() {
                    engine.connect();
                }
            }
            26 => self.engine().state().holds = true,
            27 => self.engine().state().holds_listings = true,
            28..=31 => {
                let count = self.random.below(4);
                self.engine().answer(count);
            }
            32 | 33 => self.engine().let_go(),
            34 => self.engine().state().refusals = 2,
            35 => self.world.gate.close(Some(&id)),
            36..=38 => self.world.gate.open(),
            39 => self.world.faults.fail_batches(1 + self.random.below(3)),
            40 => self.world.faults.fail_commits(1),
            41 => {
                let loses = self.random.below(2) == 0;
                self.tell(&format!(
                    "the daemon is killed, and loses something: {loses}"
                ));
                drop(handle);
                let heard = self.random.below(4);
                self.world.crash(loses, heard).await;
                self.world.start().await;
                return;
            }
            42 => {
                let quiet = self.random.below(2) == 0;
                self.engine().state().loses = Some(quiet);
            }
            43 | 44 => self.engine().state().loses = None,
            _ => {}
        }
        let seconds = self.random.below(4) as i64;
        self.world.urls.pass(seconds);
        self.world.bt.pass(seconds);
        self.world.time.pass(seconds);
        // Not until everything has come to rest
        yields(self.random.below(12)).await;
        if self.random.below(4) == 0 {
            self.world.settle_unless_held().await;
        }
    }
}

impl World {
    /// Nothing goes wrong any more, and everything comes to its end.
    pub async fn come_to_rest(&self) {
        let world = self;
        world.gate.open();
        world.faults.fail_batches(0);
        world.faults.fail_commits(0);
        for engine in [&world.urls, &world.bt] {
            if !engine.is_up() {
                engine.connect();
            }
            engine.state().loses = None;
            engine.let_go();
        }
        world.settle().await;
        for task in world.snapshot().tasks() {
            world.command(&task.hash, resume()).await;
        }
        for _ in 0..600 {
            world.pass(4).await;
            if world
                .snapshot()
                .tasks()
                .all(|task| task.state == State::Done)
            {
                break;
            }
        }
        for task in world.snapshot().tasks() {
            assert_eq!(
                task.state,
                State::Done,
                "{} never ends: {task:?}",
                task.hash
            );
        }
        // One that is done may not have left its engine, which refused that
        let engines = [&world.urls, &world.bt];
        for _ in 0..20 {
            if engines.iter().all(|engine| engine.state().has.is_empty()) {
                break;
            }
            world.pass(60).await;
        }
        // What can still be brought back, and what is only done once a day
        world.time.pass(61);
        world.settle().await;
        // One that was made just before the daemon ended may be left, empty, when
        // its task was removed since
        let left = world.disk().work.clone();
        let is_empty = left.values().all(|folder| folder.done == 0);
        assert!(is_empty, "left behind: {left:?}");
        world.time.pass(86_400);
        world.settle().await;
        self.check_end().await;
    }

    async fn check_end(&self) {
        let world = self;
        world.check();
        for engine in [&world.urls, &world.bt] {
            let left: Vec<String> = engine.state().has.keys().cloned().collect();
            assert!(left.is_empty(), "nobody knows {left:?}");
            let kept = engine.state().kept.clone();
            assert!(kept.is_empty(), "still kept: {kept:?}");
        }
        let read = world.store().read(|db| {
            let removed = db.removed_tasks(None, 1000)?;
            Ok((db.tasks()?, removed, db.engine_ops()?))
        });
        let (tasks, removed, owed) = read.await.unwrap();
        assert!(owed.is_empty(), "{owed:?}");
        let snapshot = world.snapshot();
        let listed: BTreeSet<&str> = tasks.iter().map(|row| row.hash.as_str()).collect();
        let shown: BTreeSet<&str> = snapshot.tasks().map(|task| task.hash.as_str()).collect();
        assert_eq!(listed, shown);

        world.disk().check(&tasks, &removed);
        let ids = listed
            .iter()
            .copied()
            .chain(removed.iter().map(|row| row.hash.as_str()));
        for id in ids {
            let told = world.told(id).await;
            let mut lives = told.split(|name| name == "task.added");
            assert_eq!(lives.next(), Some(&[][..]), "it begins with that: {told:?}");
            let lives: Vec<&[String]> = lives.collect();
            let times = |life: &[String], name: &str| life.iter().filter(|n| *n == name).count();
            for life in &lives {
                assert!(times(life, "task.completed") <= 1, "{told:?}");
                // None when the engine did all of it while nobody looked
                assert!(times(life, "task.started") <= 1, "{told:?}");
            }
            if listed.contains(id) {
                let life = lives.last().expect("somebody was told of it");
                assert_eq!(times(life, "task.completed"), 1, "{told:?}");
            }
        }
    }
}

#[tokio::test]
async fn a_daemon_that_is_killed_comes_to_the_same_end() {
    let number = |name: &str| {
        let text = std::env::var(name).ok();
        text.and_then(|text| text.parse::<u64>().ok())
    };
    let only = number("DCD_SEED");
    let rounds = number("DCD_ROUNDS").unwrap_or(10);
    let seeds = only.map_or(1..rounds + 1, |seed| seed..seed + 1);
    for seed in seeds {
        // Shown when this one fails
        println!("DCD_SEED={seed}");
        let mut chaos = Chaos {
            world: World::new().await,
            random: Random::new(seed),
        };
        for _ in 0..400 {
            chaos.turn().await;
        }
        chaos.tell("calm");
        chaos.world.come_to_rest().await;
    }
}

impl Disk {
    /// Exactly the data that belongs there is there.
    fn check(&self, tasks: &[TaskRow], removed: &[TaskRow]) {
        assert!(self.work.is_empty(), "left behind: {:?}", self.work);
        for row in tasks {
            let arrived = self.arrived.get(&row.hash);
            assert_eq!(arrived, Some(&row.created_at), "its data is lost: {row:?}");
        }
        for row in removed {
            let options = Options::parse(&row.options);
            assert!(!options.cleanup, "{row:?}");
            let is_there = self.arrived.get(&row.hash) == Some(&row.created_at);
            let is_kept = row.finished_at > 0 && !options.data_deleted;
            assert_eq!(is_there, is_kept, "{row:?}");
        }
    }
}
