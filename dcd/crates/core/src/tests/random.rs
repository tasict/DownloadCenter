//! Long sequences of whatever can happen, in any order, against a small model
//! of the engines, the disk and the database.
//!
//! `DCD_ROUNDS` runs more of them, `DCD_SEED` only the one with that number,
//! and tells what happens.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use dcd_engine::{Added, Command as Asked, Error as EngineError, State as EngineState, Status};
use dcd_net::Proxies;
use dcd_store::TaskRow;

use super::driver::{DOWNLOAD, caps, handed};
use super::vectors::Random;
use super::{at, some_task};
use crate::event::Notice;
use crate::health::Limits;
use crate::options::Options;
use crate::plan::{Carry, KindRules, Rules, plan};
use crate::state::{Clock, Grant, Kind, Leaving, Link, Mover, State, Ticket};
use crate::step::{
    Action, Command, Context, Event, Job, Joined, MoveError, NotHandedOver, Outcome, Resolved,
    Save, Step, TakenOver, Unprepared, step,
};
use crate::task::{AutoRemove, Removal, Task};
use crate::timetable::{Mode, Phase};
use crate::writes::Written;

const MIB: i64 = 1 << 20;
/// Every task has two files. A URL is one that has both.
const SIZES: [i64; 2] = [60 * MIB, 40 * MIB];
const TASKS: usize = 8;

/// A task in an engine.
#[derive(Clone, Debug, Default)]
struct Held {
    running: bool,
    /// Seconds until the file list of a magnet link is there.
    metadata: i64,
    chosen: [bool; 2],
    done: [i64; 2],
    /// Seconds until all of a torrent that is complete is on the disk.
    unwritten: i64,
    failed: Option<(&'static str, &'static str)>,
    seeded: i64,
    /// It counts what was chosen before for a moment longer.
    old: Option<(i64, [bool; 2])>,
    /// What it was told last, to see that nothing is said twice.
    switched: Option<bool>,
    limits: Option<(i64, i64)>,
}

impl Held {
    fn sum(&self, of: [i64; 2]) -> i64 {
        of.iter()
            .zip(self.chosen)
            .filter(|(_, chosen)| *chosen)
            .map(|(size, _)| size)
            .sum()
    }

    fn is_complete(&self) -> bool {
        self.metadata == 0 && self.sum(self.done) == self.sum(SIZES)
    }

    /// Nothing is left to do for the engine: a torrent has seeded enough.
    fn is_over(&self, kind: Kind) -> bool {
        self.is_complete() && (kind != Kind::Bt || self.seeded > 40)
    }

    fn status(&self, kind: Kind) -> Status {
        if let Some((_, chosen)) = self.old {
            return Held {
                chosen,
                old: None,
                ..self.clone()
            }
            .status(kind);
        }
        let torrent = kind == Kind::Bt;
        let state = match self.failed {
            Some(_) => EngineState::Error,
            None if self.is_over(kind) => EngineState::Complete,
            None if self.running => EngineState::Active,
            None => EngineState::Paused,
        };
        let (code, message) = self.failed.unwrap_or_default();
        let known = self.metadata == 0;
        Status {
            state,
            name: if known { "movie".into() } else { String::new() },
            total: if known { self.sum(SIZES) } else { 0 },
            completed: if known { self.sum(self.done) } else { 0 },
            down_rate: if self.running && !self.is_complete() {
                MIB
            } else {
                0
            },
            connections: 1,
            availability: -1.0,
            is_metadata: !known,
            seeding: torrent && self.is_complete(),
            written: torrent && self.is_complete() && self.unwritten == 0,
            error_code: code.into(),
            error_message: message.into(),
            ..Status::default()
        }
    }
}

enum Message {
    Answer {
        hash: String,
        ticket: Ticket,
        result: Result<bool, EngineError>,
    },
    Report {
        hash: String,
        seen: Ticket,
        status: Box<Status>,
    },
}

/// An engine and the connection to it.
#[derive(Default)]
struct Engine {
    up: bool,
    has: BTreeMap<String, Held>,
    /// What it has saved of tasks it does not have, to go on from.
    saved: BTreeSet<String>,
    /// Requests on their way to it, and what it says on its way back.
    asked: VecDeque<(String, Ticket, Asked)>,
    said: VecDeque<Message>,
    /// The last request it has carried out.
    handled: Ticket,
}

impl Engine {
    fn owes_answer(&self, hash: &str) -> bool {
        let is_about =
            |message: &Message| matches!(message, Message::Answer { hash: of, .. } if of == hash);
        self.asked.iter().any(|(of, ..)| of == hash) || self.said.iter().any(is_about)
    }
}

/// What is on the disk of a task.
#[derive(Clone, Debug, Default)]
struct Files {
    /// In the private folder.
    work: [i64; 2],
    delivered: bool,
    /// Which files the daemon has given to the destination, or found there.
    given: [bool; 2],
    /// Those that were complete when it began to give them.
    giving: [bool; 2],
    /// What its engine knows of the choice of files.
    chosen: [bool; 2],
    /// The daemon has the list of files, and the `.torrent`, of a magnet link.
    listed: bool,
}

/// How often things happened to a task, by what was stored.
#[derive(Clone, Debug, Default)]
struct Count {
    started: i64,
    completed: i64,
    /// Files were chosen when it was complete: handed over, seeding or paused.
    extended: i64,
    seeded: i64,
    failed: i64,
    retried: i64,
    removed: i64,
    removals: i64,
    /// Tries since there was progress.
    tries: i64,
    had: i64,
}

struct World {
    random: Random,
    tells: bool,
    seconds: i64,
    next: Ticket,
    tasks: BTreeMap<String, Task>,
    written: BTreeMap<String, Written>,
    /// The database: the rows, and the removals the engines owe.
    rows: BTreeMap<String, TaskRow>,
    owed: BTreeMap<String, Ticket>,
    /// One for URLs and one for torrents.
    engines: [Engine; 2],
    jobs: Vec<(String, Ticket, Job)>,
    files: BTreeMap<String, Files>,
    counts: BTreeMap<String, Count>,
    carry: Carry,
    rules: Rules,
    mode: Mode,
    names: usize,
    /// How often the daemon was started again.
    starts: usize,
    /// Nothing goes wrong any more, and nobody interferes.
    calm: bool,
}

fn of(kind: Kind) -> usize {
    usize::from(kind == Kind::Bt)
}

/// Every third task goes to another volume.
fn is_far(hash: &str) -> bool {
    hash.ends_with(['3', '6', '9', 'c', 'f'])
}

fn work(hash: &str) -> String {
    format!("/share/@DownloadCenterTemp/{hash}")
}

impl World {
    fn new(seed: u64, tells: bool) -> World {
        let slots = |downloads| KindRules {
            downloads,
            ..KindRules::default()
        };
        World {
            random: Random::new(seed),
            tells,
            seconds: 0,
            next: Ticket(1),
            tasks: BTreeMap::new(),
            written: BTreeMap::new(),
            rows: BTreeMap::new(),
            owed: BTreeMap::new(),
            engines: Default::default(),
            jobs: Vec::new(),
            files: BTreeMap::new(),
            counts: BTreeMap::new(),
            carry: Carry::default(),
            rules: Rules {
                http: slots(2),
                ftp: slots(1),
                bt: KindRules {
                    down: 900,
                    ..slots(2)
                },
                seeding: 1,
                torrent_up: 0,
            },
            mode: Mode::Full,
            names: 0,
            starts: 0,
            calm: false,
        }
    }

    fn clock(&self) -> Clock {
        at(self.seconds)
    }

    /// True once in so many times, and never when nothing goes wrong.
    fn mishap(&mut self, times: usize) -> bool {
        !self.calm && self.random.below(times) == 0
    }

    fn tell(&self, text: impl FnOnce() -> String) {
        if self.tells {
            println!("{:6} {}", self.seconds, text());
        }
    }

    fn add_task(&mut self) {
        self.names += 1;
        let hash = format!("{:040x}", self.names);
        let kind = Kind::ALL[self.random.below(3)];
        let mut task = some_task(&hash, kind);
        task.temp_dir = DOWNLOAD.into();
        task.position = self.names as i64;
        task.user_paused = self.random.below(8) == 0;
        task.files_total = 2;
        match kind {
            Kind::Bt if self.random.below(3) == 0 => {
                task.source = format!("magnet:?xt=urn:btih:{hash}");
                task.state = State::Metadata;
            }
            Kind::Bt if self.random.below(3) == 0 => task.options.select = vec![0],
            // One goes first, and all are chosen
            Kind::Bt => task.options.priorities = [("0".to_owned(), 7)].into(),
            Kind::Http if self.random.below(3) == 0 => task.options.hoster = "example".into(),
            _ => {}
        }
        if self.random.below(10) == 0 {
            // Imported, and it had only waited there
            task.options.official = true;
            task.work_dir = format!("{DOWNLOAD}/@DownloadStationTempFiles/{hash}");
        }
        let mut files = Files::default();
        if kind == Kind::Bt && !task.is_magnet() && self.random.below(3) == 0 {
            // Something of its name is at the destination
            task.options.adopt_from = DOWNLOAD.into();
            files.given = [self.random.below(3) > 0, self.random.below(3) > 0];
        }
        let auto_remove = ["", "", "", "completed", "seeded"][self.random.below(5)];
        task.auto_remove = AutoRemove::from_name(auto_remove).unwrap();
        self.store(&task);
        self.counts.insert(hash.clone(), Count::default());
        self.files.insert(hash.clone(), files);
        self.tasks.insert(hash.clone(), task);
        self.event(&hash, Event::Due);
    }

    fn store(&mut self, task: &Task) {
        self.rows.insert(task.hash.clone(), task.row());
        self.written
            .insert(task.hash.clone(), Written::new(task, self.clock()));
    }

    fn event(&mut self, hash: &str, event: Event) -> bool {
        let Some(task) = self.tasks.get(hash).cloned() else {
            return false;
        };
        self.tell(|| format!("{} {}", &hash[36..], brief(&event)));
        if let Event::Report { status, .. } | Event::Up(Some(status)) = &event {
            self.files.get_mut(hash).unwrap().listed |= !status.is_metadata;
        }
        let proxies = Proxies::default();
        let context = Context {
            clock: self.clock(),
            ticket: self.next,
            engine: self.engines[of(task.kind)].up.then(caps),
            admin: true,
            proxies: &proxies,
            health: Limits::new(6, 3),
            seeding: (1.5, 0),
            trackers: &[],
            private: false,
        };
        let done = step(task.clone(), event.clone(), &context);
        self.tell(|| {
            let Step {
                task:
                    Task {
                        state,
                        link,
                        grant,
                        removal,
                        ..
                    },
                effects,
                ..
            } = &done;
            format!("  -> {state:?} {link:?} {grant:?} {removal:?}\n  -> {effects:?}")
        });
        check(&task, &event, &done, &context);
        let accepted = done.answer.is_ok();
        self.next = done.ticket;
        // The daemon may end between any two things it does
        let (early, late) = (self.mishap(3000), self.mishap(3000));
        if done.effects.save != Save::First && early {
            // What it was going to write down, and to tell, never happened
            self.act(hash, done.effects.actions);
            self.restart();
            return accepted;
        }
        self.count(&task, &event, &done);
        let Step { task, effects, .. } = done;
        if effects.save != Save::Later {
            self.store(&task);
            for action in &effects.actions {
                if let Action::Engine {
                    ticket,
                    reference,
                    command: Asked::Remove { .. },
                } = action
                {
                    self.owed.insert(reference.clone(), *ticket);
                }
            }
        }
        self.tasks.insert(hash.to_owned(), task);
        if late {
            self.restart();
            return accepted;
        }
        self.act(hash, effects.actions);
        accepted
    }

    fn count(&mut self, before: &Task, event: &Event, done: &Step) {
        let count = self.counts.get_mut(&before.hash).unwrap();
        for notice in &done.effects.notices {
            match notice {
                Notice::Started => count.started += 1,
                Notice::Completed => count.completed += 1,
                Notice::SeedingFinished { .. } => count.seeded += 1,
                Notice::Failed { .. } => count.failed += 1,
                Notice::Removed { .. } => count.removed += 1,
                _ => {}
            }
        }
        let after = &done.task;
        if before.removed_at == 0 && after.removed_at != 0 {
            count.removals += 1;
        }
        if matches!(before.state, State::Failed(_)) && !matches!(after.state, State::Failed(_)) {
            assert!(
                matches!(event, Event::Command(_)),
                "only a user tries again"
            );
            count.retried += 1;
            count.tries = 0;
        }
        let chooses = matches!(event, Event::Command(Command::SetFiles { .. }));
        let had_all = count.completed > 0 || matches!(before.state, State::Moving(_));
        if chooses && done.answer.is_ok() && had_all {
            count.extended += 1;
        }
        let goes_back = before.state == State::Seeding && after.state == State::Downloading;
        assert!(
            !goes_back || chooses,
            "only new files make it download again: {event:?}"
        );
        if after.options.auto_retries > before.options.auto_retries {
            count.tries += 1;
            count.had = after.down_total;
        } else if after.down_total - count.had >= MIB {
            count.tries = 0;
        }
        assert!(
            count.tries <= 6 && after.options.retries <= 3,
            "no try without end: {count:?}"
        );
        assert!(count.started <= 1, "{count:?}");
        assert!(count.completed <= 1 + count.extended, "{count:?}");
        assert!(count.seeded <= 1, "{count:?}");
        assert!(count.failed <= 1 + count.retried, "{count:?}");
        assert_eq!(count.removed, count.removals);
    }

    /// Carries out what a step asked for.
    fn act(&mut self, hash: &str, actions: Vec<Action>) {
        let kind = Kind::from_name(&self.rows[hash].kind);
        for action in actions {
            match action {
                Action::Engine {
                    ticket,
                    reference,
                    command,
                } => {
                    let engine = &mut self.engines[of(kind)];
                    // What it owes is asked for when it is back
                    assert!(engine.up || command.is_removal());
                    if engine.up {
                        engine.asked.push_back((reference, ticket, command));
                    }
                }
                Action::Start { ticket, job } => {
                    let engine = &self.engines[of(kind)];
                    let has_it = engine.up && engine.has.contains_key(hash);
                    let deletes = matches!(job, Job::MoveFiles | Job::CleanUp);
                    assert!(!deletes || !has_it, "{hash}: the engine still has it");
                    if matches!(job, Job::HandOver { .. }) {
                        let files = self.files.get_mut(hash).unwrap();
                        files.giving = [0, 1].map(|n| files.chosen[n] && files.work[n] == SIZES[n]);
                    }
                    let cancels = self.random.below(2) == 0;
                    self.jobs.retain(|(other, _, before)| {
                        // The one before comes to its end first
                        let waits = matches!(before, Job::HandOver { .. } | Job::TakeOver);
                        assert!(
                            other != hash || *before == Job::Resolve || waits,
                            "{hash}: two jobs at a time"
                        );
                        // Or it comes too late
                        other != hash || waits || !cancels
                    });
                    self.jobs.push((hash.to_owned(), ticket, job));
                }
                Action::Cancel(ticket) => {
                    let of = |(_, asked, job): &(String, Ticket, Job)| {
                        assert!(*asked != ticket || *job == Job::TakeOver);
                        *asked == ticket
                    };
                    // Or it comes too late
                    if self.random.below(2) == 0 {
                        self.jobs.retain(|job| !of(job));
                    }
                }
                Action::Tidy(_) => {}
            }
        }
    }

    /// The daemon ends and starts again: only the database is left.
    fn restart(&mut self) {
        self.tell(|| "the daemon starts again".to_owned());
        self.starts += 1;
        for (hash, _, job) in std::mem::take(&mut self.jobs) {
            // It may have been done, and nobody heard of it
            if self.random.below(2) == 0 {
                self.work(&hash, &job);
            }
        }
        for engine in &mut self.engines {
            *engine = Engine {
                has: std::mem::take(&mut engine.has),
                saved: std::mem::take(&mut engine.saved),
                ..Engine::default()
            };
        }
        for ticket in self.owed.values_mut() {
            *ticket = self.next;
            self.next = Ticket(self.next.0 + 1);
        }
        self.tasks.clear();
        self.carry = Carry::default();
        for (hash, row) in self.rows.clone() {
            let cleanup = Options::parse(&row.options).cleanup;
            if row.removed_at == 0 || cleanup {
                let owed = self.owed.get(&hash).map(|ticket| Leaving {
                    ticket: *ticket,
                    reference: hash.clone(),
                    comes_back: row.removed_at == 0 && row.state != "done",
                });
                let task = Task::from_row(row, owed);
                let count = self.counts.get_mut(&hash).unwrap();
                count.had = task.down_total;
                self.written
                    .insert(hash.clone(), Written::new(&task, self.clock()));
                self.tasks.insert(hash, task);
            }
        }
    }

    fn engine_down(&mut self, which: usize) {
        self.tell(|| format!("engine {which} is gone"));
        let engine = &mut self.engines[which];
        engine.up = false;
        // Some of what it was asked for was done, and nobody heard of it
        let heard = self.random.below(engine.asked.len() + 1);
        for _ in 0..heard {
            self.carry_out(which);
        }
        let engine = &mut self.engines[which];
        engine.asked.clear();
        engine.said.clear();
        for held in engine.has.values_mut() {
            held.running = false;
            held.old = None;
        }
        if self.random.below(3) == 0 {
            // It has forgotten some
            for (hash, _) in engine.has.extract_if(.., |_, _| self.random.below(2) != 0) {
                engine.saved.insert(hash);
            }
        }
        let adds: Vec<_> = (self.jobs.iter())
            .filter(|(hash, _, job)| *job == Job::Add && of(self.tasks[hash].kind) == which)
            .cloned()
            .collect();
        self.jobs.retain(|job| !adds.contains(job));
        for (hash, ticket, job) in adds {
            match self.random.below(3) {
                0 => {
                    let error = Outcome::Added(Err(EngineError::Unreachable));
                    self.event(
                        &hash,
                        Event::Done {
                            ticket,
                            outcome: error,
                        },
                    );
                }
                1 => drop(self.work(&hash, &job)),
                _ => {}
            }
        }
        self.each(which, |_| Event::Down);
    }

    fn engine_up(&mut self, which: usize) {
        self.tell(|| format!("engine {which} is back"));
        self.engines[which].up = true;
        // First what it owes
        let owed: Vec<_> = self.owed.keys().cloned().collect();
        for hash in owed {
            if of(Kind::from_name(&self.rows[&hash].kind)) == which {
                // The daemon may have started again since, and ask anew
                if !self.engines[which].up {
                    return;
                }
                let Some(ticket) = self.owed.remove(&hash) else {
                    continue;
                };
                let engine = &mut self.engines[which];
                engine.has.remove(&hash);
                let link = self.tasks.get(&hash).map(|task| &task.link);
                match link {
                    Some(Link::Leaving(leaving)) if leaving.comes_back => {
                        engine.saved.insert(hash.clone())
                    }
                    _ => engine.saved.remove(&hash),
                };
                self.event(
                    &hash,
                    Event::Done {
                        ticket,
                        outcome: Outcome::Engine(Ok(true)),
                    },
                );
            }
        }
        let engine = &mut self.engines[which];
        // And what nobody knows any more
        engine.has.retain(|hash, _| self.tasks.contains_key(hash));
        engine.handled = Ticket(self.next.0 - 1);
        for held in engine.has.values_mut() {
            // Whoever connects does not know what it was told before
            (held.switched, held.limits) = (None, None);
        }
        self.each(which, |world| {
            let status = |held: &Held| Box::new(held.status(world.1));
            Event::Up(world.0.has.get(world.2).map(status))
        });
    }

    fn each(&mut self, which: usize, event: impl Fn((&Engine, Kind, &str)) -> Event) {
        for hash in self.tasks.keys().cloned().collect::<Vec<_>>() {
            let Some(task) = self.tasks.get(&hash) else {
                continue;
            };
            if of(task.kind) == which
                && self.engines[which].up
                    == matches!(
                        event((&self.engines[which], task.kind, &hash)),
                        Event::Up(_)
                    )
            {
                let event = event((&self.engines[which], task.kind, &hash));
                self.event(&hash, event);
            }
        }
    }

    /// The engine does the first thing it was asked for.
    fn carry_out(&mut self, which: usize) {
        let refuses = self.mishap(60);
        let steps = self.random.below(4) as i64;
        let seconds = self.seconds;
        let engine = &mut self.engines[which];
        let Some((hash, ticket, command)) = engine.asked.pop_front() else {
            return;
        };
        // One that was asked for later may have been quicker
        engine.handled = engine.handled.max(ticket);
        let answer = match (command, engine.has.get_mut(&hash)) {
            (Asked::Remove { comes_back }, _) => {
                engine.has.remove(&hash);
                match comes_back {
                    true => engine.saved.insert(hash.clone()),
                    false => engine.saved.remove(&hash),
                };
                // That also ends the check it began for it
                self.jobs
                    .retain(|(of, _, job)| !(*of == hash && *job == Job::Add));
                Ok(true)
            }
            (_, None) => Err(EngineError::NotFound),
            (command, Some(held)) => {
                let refuses = refuses && !matches!(command, Asked::SetFiles { .. });
                match command {
                    Asked::Resume | Asked::Pause => {
                        let run = command == Asked::Resume;
                        assert_ne!(held.switched, Some(run), "{hash} hears {command:?} again");
                        held.switched = (!refuses).then_some(run);
                        if !refuses {
                            held.running = run;
                        }
                    }
                    Asked::SetLimits { down, up } => {
                        assert_ne!(
                            held.limits,
                            Some((down, up)),
                            "{hash} hears {command:?} again"
                        );
                        held.limits = (!refuses).then_some((down, up));
                    }
                    Asked::SetFiles { select, .. } => {
                        if steps > 0 {
                            held.old = Some((seconds + steps, held.chosen));
                        }
                        held.chosen = [select.contains(&0), select.contains(&1)];
                        self.files.get_mut(&hash).unwrap().chosen = held.chosen;
                    }
                    _ => {}
                }
                if refuses {
                    Err(EngineError::Other("busy".into()))
                } else {
                    Ok(true)
                }
            }
        };
        engine.said.push_back(Message::Answer {
            hash,
            ticket,
            result: answer,
        });
    }

    /// Time passes for the engines.
    fn work_on(&mut self, passed: i64) {
        for which in 0..2 {
            let trouble = self.mishap(30);
            let bad = self.random.below(5);
            let at = self.random.below(TASKS);
            let engine = &mut self.engines[which];
            if !engine.up {
                continue;
            }
            for (place, (hash, held)) in engine.has.iter_mut().enumerate() {
                held.old.take_if(|(until, _)| *until <= self.seconds);
                if held.unwritten > 0 {
                    held.unwritten = (held.unwritten - passed).max(0);
                    if held.unwritten == 0 {
                        self.files.get_mut(hash).unwrap().work = held.done;
                    }
                }
                if !held.running || held.failed.is_some() {
                    continue;
                }
                if held.metadata > 0 {
                    held.metadata = (held.metadata - passed).max(0);
                } else if held.is_complete() {
                    held.seeded += passed;
                    if held.is_over(if which == 1 { Kind::Bt } else { Kind::Http }) {
                        // It stops by itself
                        (held.running, held.switched) = (false, None);
                    }
                } else {
                    let mut share = passed * MIB;
                    for ((done, size), chosen) in held.done.iter_mut().zip(SIZES).zip(held.chosen) {
                        if chosen {
                            let more = share.min(size - *done);
                            *done += more;
                            share -= more;
                        }
                    }
                    if which == 1 && held.is_complete() {
                        held.unwritten = bad as i64;
                    }
                    if held.unwritten == 0 {
                        self.files.get_mut(hash).unwrap().work = held.done;
                    }
                }
                if trouble && place == at && !held.is_complete() {
                    held.running = false;
                    held.switched = None;
                    held.failed = Some(match (which, bad) {
                        (_, 0) => ("3", ""),
                        (0, 1 | 2) => ("22", "status=410"),
                        (0, _) => ("6", "connection reset"),
                        _ => ("9", "disk full"),
                    });
                }
            }
        }
    }

    /// Does a job, and gives what comes of it.
    fn work(&mut self, hash: &str, job: &Job) -> Option<Outcome> {
        let (fails, denies) = (self.mishap(40), self.mishap(20));
        let which = of(Kind::from_name(&self.rows[hash].kind));
        let there = self.engines[which].has.contains_key(hash);
        let files = self.files.get_mut(hash).unwrap();
        let task = self.tasks.get(hash);
        Some(match job {
            Job::Resolve if fails => Outcome::Resolved(Err("It was deleted".into())),
            Job::Resolve => Outcome::Resolved(Ok(Resolved {
                url: "https://cdn.example/1".into(),
                ..Resolved::default()
            })),
            Job::Prepare if fails => {
                Outcome::Prepared(Err(Unprepared::Other("The folder is read-only".into())))
            }
            Job::Prepare if task?.options.official => {
                Outcome::Prepared(Err(Unprepared::NoOfficialFolder))
            }
            Job::Prepare => {
                let task = task?;
                let mut places = task.places();
                if places.data_path.is_empty() && places.work_dir.is_empty() {
                    places.work_dir = work(hash);
                }
                if which == 1 {
                    let is_moving = matches!(task.state, State::Moving(_));
                    if is_moving && is_far(hash) && places.work_dir == work(hash) {
                        places.work_dir = format!("/share/B{}", &work(hash)[6..]);
                        places.check = true;
                    }
                    places.take_over = match places.data_path.is_empty() {
                        true => !places.adopt_from.is_empty(),
                        // It was deleted, and the task was brought back
                        false => files.work == [0, 0],
                    };
                }
                Outcome::Prepared(Ok(places))
            }
            Job::Add => {
                let task = task?;
                if fails && !there {
                    let why = EngineError::Other("no such protocol".into());
                    return Some(Outcome::Added(Err(why)));
                }
                let select = &task.options.select;
                let chosen = |index| select.is_empty() || select.contains(&index);
                let is_new = task.is_magnet() && !files.listed;
                let held = Held {
                    metadata: if is_new { 5 } else { 0 },
                    chosen: [chosen(0), chosen(1)],
                    done: files.work,
                    ..Held::default()
                };
                files.chosen = held.chosen;
                // Or it takes the task, and does not have it then
                if !denies {
                    let engine = &mut self.engines[which];
                    engine.has.entry(hash.to_owned()).or_insert(held);
                    engine.saved.remove(hash);
                }
                let added = Added {
                    reference: hash.to_owned(),
                    uploaded: 0,
                };
                let joined = Joined {
                    added,
                    engine: "engine".into(),
                    ..Joined::default()
                };
                Outcome::Added(Ok(joined))
            }
            Job::TakeOver => {
                let task = task?;
                let mut is_new = false;
                for ((given, work), size) in files.given.iter().zip(&mut files.work).zip(SIZES) {
                    if *given && *work == 0 {
                        (*work, is_new) = (size, true);
                    }
                }
                Outcome::TakenOver(match files.work {
                    [0, 0] => Err("nothing of it is there".into()),
                    _ if is_new || task.in_temp() => Ok(TakenOver::New),
                    _ => Ok(TakenOver::Kept),
                })
            }
            Job::HandOver { .. } if fails => {
                Outcome::HandedOver(Err(NotHandedOver::Failed("read-only".into())))
            }
            Job::HandOver { .. } => {
                let task = task?;
                if is_far(hash) && task.work_dir == work(hash) && task.in_temp() {
                    return Some(Outcome::HandedOver(Err(NotHandedOver::OtherVolume)));
                }
                for n in 0..2 {
                    files.given[n] |= files.giving[n];
                }
                assert!(files.given != [false, false], "nothing is handed over");
                files.delivered = true;
                Outcome::HandedOver(Ok(handed("movie")))
            }
            Job::MoveFiles => {
                assert!(!there, "the engine still has what is moved");
                if fails {
                    let error = MoveError {
                        missing: false,
                        text: "disk full".into(),
                    };
                    return Some(Outcome::FilesMoved(Err(error)));
                }
                if files.work == SIZES {
                    *files = Files {
                        delivered: true,
                        ..files.clone()
                    };
                    files.work = [0, 0];
                }
                let path = format!("{DOWNLOAD}/movie");
                let missing = || MoveError {
                    missing: true,
                    text: "nothing there".into(),
                };
                Outcome::FilesMoved(files.delivered.then_some(path).ok_or_else(missing))
            }
            Job::CleanUp => {
                files.work = [0, 0];
                if task.is_some_and(|task| task.options.data_deleted) {
                    files.given = [false, false];
                }
                Outcome::CleanedUp
            }
        })
    }

    fn finish_jobs(&mut self) {
        let mut at = 0;
        while at < self.jobs.len() {
            if self.random.below(3) != 0 {
                at += 1;
                continue;
            }
            let (hash, ticket, job) = self.jobs[at].clone();
            if self.jobs[..at].iter().any(|(before, ..)| *before == hash) {
                at += 1;
                continue;
            }
            let which = of(self.tasks[&hash].kind);
            if job == Job::Add && !self.engines[which].up {
                self.jobs.remove(at);
                continue;
            }
            if job == Job::Add && self.engines[which].owes_answer(&hash) {
                // It does one thing after the other for a task
                at += 1;
                continue;
            }
            self.jobs.remove(at);
            if job == Job::Add {
                self.engines[which].handled = self.engines[which].handled.max(ticket);
            }
            if let Some(outcome) = self.work(&hash, &job) {
                self.event(&hash, Event::Done { ticket, outcome });
            }
        }
    }

    fn hear_engines(&mut self) {
        for which in 0..2 {
            while self.engines[which].up && self.random.below(3) != 0 {
                self.carry_out(which);
            }
            if self.engines[which].up && self.random.below(2) == 0 {
                let engine = &mut self.engines[which];
                // What it should have and does not name is gone, which answers no
                // request
                for task in self.tasks.values() {
                    let hash = &task.hash;
                    if of(task.kind) == which
                        && matches!(task.link, Link::In(_))
                        && !engine.has.contains_key(hash)
                        && !engine.owes_answer(hash)
                    {
                        engine.said.push_back(Message::Answer {
                            hash: hash.clone(),
                            ticket: Ticket::default(),
                            result: Err(EngineError::NotFound),
                        });
                    }
                }
                for (hash, held) in &engine.has {
                    let kind = Kind::from_name(&self.rows[hash].kind);
                    let status = held.status(kind);
                    // Only its own requests matter: others may take hours
                    let open = engine.asked.iter().find(|(other, ..)| other == hash);
                    let seen = open.map_or(engine.handled, |(_, ticket, _)| Ticket(ticket.0 - 1));
                    engine.said.push_back(Message::Report {
                        hash: hash.clone(),
                        seen,
                        status: Box::new(status),
                    });
                }
            }
            while self.random.below(8) != 0 {
                let Some(message) = self.engines[which].said.pop_front() else {
                    break;
                };
                match message {
                    Message::Answer {
                        hash,
                        ticket,
                        result,
                    } => {
                        if self.owed.get(&hash) == Some(&ticket) {
                            self.owed.remove(&hash);
                        }
                        let outcome = Outcome::Engine(result);
                        self.event(&hash, Event::Done { ticket, outcome });
                    }
                    Message::Report { hash, seen, status } => {
                        self.event(&hash, Event::Report { seen, status });
                    }
                }
            }
        }
    }

    fn schedule(&mut self) {
        let hashes: Vec<String> = self.tasks.keys().cloned().collect();
        let phase = Phase {
            mode: self.mode,
            next: None,
        };
        let clock = self.clock();
        let look = |world: &World| {
            let list: Vec<&Task> = hashes.iter().map(|hash| &world.tasks[hash]).collect();
            let plan = plan(&list, phase, &world.rules, world.carry, clock);
            for (kind, most) in [(Kind::Http, 2), (Kind::Ftp, 1), (Kind::Bt, 2)] {
                let decided = |at: usize| {
                    let new = plan.decisions.iter().find(|(place, _)| *place == at);
                    new.map(|(_, decision)| decision.grant).or(list[at].grant)
                };
                let holds = |at: &usize| {
                    let task = list[*at];
                    task.kind == kind
                        && task.is_scheduled(clock.unix)
                        && task.state != State::Seeding
                        && !task.is_complete_torrent()
                        && decided(*at) == Some(Grant::Run { slot: true })
                };
                assert!(
                    (0..list.len()).filter(holds).count() <= most,
                    "too many {kind:?}"
                );
            }
            plan
        };
        let plan = look(self);
        self.carry = plan.carry;
        let starts = self.starts;
        let wakes = plan.wakes.into_iter().map(|at| (at, Event::Wake));
        let decisions = plan
            .decisions
            .into_iter()
            .map(|(at, new)| (at, Event::Decided(new)));
        for (at, event) in wakes.chain(decisions) {
            self.event(&hashes[at], event);
            if self.starts != starts {
                // Nobody is left who would go on with it
                return;
            }
        }
        let again = look(self);
        assert!(
            again.wakes.is_empty() && again.decisions.is_empty(),
            "{:?}",
            again.decisions
        );
    }

    /// A user does something.
    fn interfere(&mut self) {
        let hashes: Vec<String> = self.tasks.keys().cloned().collect();
        let Some(hash) = hashes.get(self.random.below(TASKS)) else {
            return;
        };
        let by = || "bob".to_owned();
        let command = match self.random.below(24) {
            0..=2 => Command::Pause {
                minutes: self.random.below(3) as i64,
                by: by(),
            },
            3..=6 => Command::Resume { by: by() },
            7 | 8 => Command::Retry,
            9 | 10 => Command::Remove {
                delete_data: self.random.below(3) == 0,
            },
            11..=13 => Command::Undo,
            14..=16 => {
                let both = i64::from(self.random.below(2) == 0);
                let file = |index: i64| dcd_store::FileRow {
                    index,
                    size: SIZES[index as usize],
                    priority: 1,
                    ..dcd_store::FileRow::default()
                };
                let priorities = [(0, 1), (1, both)].into();
                // Nobody can choose from a list the daemon does not have
                let is_listed = !self.tasks[hash].is_magnet() || self.files[hash].listed;
                let count = if is_listed { 2 } else { 0 };
                Command::SetFiles {
                    priorities,
                    files: (0..count).map(file).collect(),
                }
            }
            17 => Command::SetLimits {
                down: self.random.below(9) as i64,
                up: 0,
            },
            18 => {
                let proxy = ["auto", "none"][self.random.below(2)];
                Command::SetProxy(proxy.to_owned())
            }
            19 => Command::SkipCertificateCheck(self.random.below(2) == 0),
            20 => Command::SetPosition(self.random.below(10) as i64),
            21 => Command::FindPeers,
            22 => {
                let tracker = format!("udp://t{}.example:1", self.random.below(9));
                Command::AddTrackers {
                    manual: vec![tracker],
                    public: vec![],
                    guard: self.random.below(2) == 0,
                }
            }
            _ => {
                self.event(hash, Event::LowSpace);
                return;
            }
        };
        self.event(hash, Event::Command(command));
    }

    /// Tasks that are gone make room for new ones.
    fn forget(&mut self) {
        let now = self.clock().unix;
        let gone = |task: &Task| task.removal == Removal::Gone && now - task.removed_at > 60;
        let old: Vec<String> = self
            .tasks
            .values()
            .filter(|t| gone(t))
            .map(|task| task.hash.clone())
            .collect();
        for hash in old {
            self.tasks.remove(&hash);
        }
        // And the first of those that are done
        if self.tasks.len() >= TASKS && self.random.below(20) == 0 {
            let done = self.tasks.values().find(|task| task.state == State::Done);
            if let Some(hash) = done.map(|task| task.hash.clone()) {
                self.event(
                    &hash,
                    Event::Command(Command::Remove { delete_data: false }),
                );
            }
        }
        while !self.calm && self.tasks.len() < TASKS {
            self.add_task();
        }
    }

    fn pass(&mut self, seconds: i64) {
        self.seconds += seconds;
        self.work_on(seconds);
        for hash in self.tasks.keys().cloned().collect::<Vec<_>>() {
            let clock = self.clock();
            let Some(task) = self.tasks.get(&hash) else {
                continue;
            };
            if self.written[&hash].due(task, clock) == Some(0) {
                let task = task.clone();
                self.store(&task);
            }
            let task = &self.tasks[&hash];
            let up = self.engines[of(task.kind)].up;
            if task.due_in(clock, up) == Some(0) {
                let starts = self.starts;
                self.event(&hash, Event::Due);
                if let Some(task) = self.tasks.get(&hash)
                    && self.starts == starts
                {
                    let due = task.due_in(clock, self.engines[of(task.kind)].up);
                    assert_ne!(due, Some(0), "it does not settle: {task:?}");
                }
            }
        }
    }

    fn turn(&mut self) {
        self.forget();
        for which in 0..2 {
            if !self.engines[which].up {
                if self.calm || self.random.below(12) == 0 {
                    self.engine_up(which);
                }
            } else if self.mishap(150) {
                self.engine_down(which);
            }
        }
        if self.mishap(3) {
            self.interfere();
        }
        if self.mishap(100) {
            self.mode = [Mode::Full, Mode::Limited, Mode::Off][self.random.below(3)];
        }
        if self.mishap(1000) {
            self.restart();
        }
        self.finish_jobs();
        self.hear_engines();
        self.schedule();
        let seconds = self.random.below(4) as i64;
        self.pass(seconds);
    }

    /// Everything goes well from now on: all there is comes to an end.
    fn come_to_rest(&mut self) {
        self.calm = true;
        self.mode = Mode::Full;
        for which in 0..2 {
            if !self.engines[which].up {
                self.engine_up(which);
            }
        }
        for hash in self.tasks.keys().cloned().collect::<Vec<_>>() {
            self.event(&hash, Event::Command(Command::Resume { by: "bob".into() }));
        }
        for _ in 0..20_000 {
            self.turn();
            // What failed before it was calm, and is only heard of now
            let failed =
                |task: &&Task| matches!(task.state, State::Failed(_)) && !task.is_removed();
            if let Some(hash) = self
                .tasks
                .values()
                .find(failed)
                .map(|task| task.hash.clone())
            {
                self.event(&hash, Event::Command(Command::Retry));
            }
            let quiet = |task: &Task| match task.removal {
                Removal::None => task.state == State::Done && task.link == Link::Out,
                removal => removal == Removal::Gone && task.link == Link::Out,
            };
            if self.tasks.values().all(quiet) && self.jobs.is_empty() {
                break;
            }
            // Nobody waits for tries that are an hour away
            if self.random.below(20) == 0 && self.engines.iter().all(|e| e.has.is_empty()) {
                let due = |task: &Task| task.due_in(self.clock(), true);
                let next = self.tasks.values().filter_map(due).min().unwrap_or(0);
                self.pass(next);
            }
        }
        for task in self.tasks.values() {
            assert!(
                task.is_removed() || task.state == State::Done,
                "it never ends: {task:?}"
            );
            let (count, files) = (&self.counts[&task.hash], &self.files[&task.hash]);
            if !task.is_removed() {
                assert!(files.delivered || task.kind == Kind::Bt, "{task:?}");
                if task.kind == Kind::Bt {
                    let select = &task.options.select;
                    let wanted = [0, 1].map(|n| select.is_empty() || select.contains(&n));
                    assert_eq!(
                        files.chosen, wanted,
                        "other files than were asked for: {task:?}"
                    );
                    let lacks = |n: usize| wanted[n] && !files.given[n];
                    assert!(
                        !(lacks(0) || lacks(1)),
                        "not all of it arrived: {files:?} {task:?}"
                    );
                }
                // Nothing had to be downloaded of what was all there
                let starts = count.started == 1 || task.options.adopted;
                assert!(starts && count.completed > 0, "{count:?} {task:?}");
                assert_eq!(count.seeded, i64::from(task.kind == Kind::Bt), "{count:?}");
            }
        }
        assert!(
            self.jobs.is_empty() && self.owed.is_empty(),
            "{:?} {:?}",
            self.jobs,
            self.owed
        );
        // Nothing is saved for downloads from URLs
        let saved = &self.engines[of(Kind::Bt)].saved;
        assert!(saved.is_empty(), "still saved: {saved:?}");
        for engine in &self.engines {
            assert!(
                engine.has.is_empty(),
                "left behind: {:?}",
                engine.has.keys()
            );
        }
        for (hash, row) in &self.rows {
            let count = &self.counts[hash];
            assert!(row.removed_at == 0 || count.removals > 0);
            if row.removed_at != 0 {
                let cleanup = Options::parse(&row.options).cleanup;
                assert!(
                    !cleanup && self.files[hash].work == [0, 0],
                    "{hash}: something is left of it"
                );
            }
        }
    }
}

fn brief(event: &Event) -> String {
    let status = |status: &Status| {
        let Status {
            state,
            total,
            completed,
            written,
            seeding,
            ..
        } = status;
        format!("{state:?} {completed}/{total} written {written} seeding {seeding}")
    };
    match event {
        Event::Report { seen, status: now } => format!("Report {seen} {}", status(now)),
        Event::Up(Some(now)) => format!("Up {}", status(now)),
        other => format!("{other:?}"),
    }
}

/// What holds after every step.
fn check(before: &Task, event: &Event, done: &Step, context: &Context<'_>) {
    let (task, effects) = (&done.task, &done.effects);
    let out = matches!(task.link, Link::Out | Link::Leaving(_));
    let why = || format!("{event:?}\n{before:?}\n{task:?}\n{effects:?}");
    match &task.state {
        State::Paused => assert!(task.user_paused, "{}", why()),
        State::Metadata => assert!(task.kind == Kind::Bt, "{}", why()),
        State::Seeding => assert!(task.kind == Kind::Bt && !task.in_temp(), "{}", why()),
        State::Done => assert!(
            out && task.finished_at > 0 && !task.data_path.is_empty(),
            "{}",
            why()
        ),
        State::Moving(Mover::Files(files)) => {
            assert!(
                out && (files.ticket.is_none() || task.link == Link::Out),
                "{}",
                why()
            );
            assert!(!task.options.move_src.is_empty() && !task.options.move_dst.is_empty());
        }
        State::Moving(Mover::Torrent(_)) => {
            assert!(task.is_staged() && task.in_temp(), "{}", why());
        }
        State::Queued | State::Downloading | State::Checking | State::Failed(_) => {}
    }
    let is_still = task.user_paused || task.state.is_over() || !matches!(task.link, Link::In(_));
    assert!(
        !is_still || (task.live.down_rate, task.live.up_rate) == (0, 0),
        "{}",
        why()
    );
    // A task is in the list or on its way out of it
    let removed = matches!(
        task.removal,
        Removal::Engine | Removal::Files(_) | Removal::Gone
    );
    let between = matches!(task.removal, Removal::Undone(_));
    assert!(between || task.is_removed() == removed, "{}", why());
    let on_its_way = matches!(task.link, Link::Adding(_));
    assert!(task.removal != Removal::Gone || out, "{}", why());
    assert!(
        !matches!(task.removal, Removal::Files(_)) || out && !on_its_way,
        "{}",
        why()
    );
    if before.is_removed() && task.is_removed() {
        assert!(
            effects.notices.is_empty() && effects.log.is_empty(),
            "{}",
            why()
        );
    }
    if task.is_removed() {
        let allowed = |action: &Action| {
            let leaves = matches!(
                action,
                Action::Engine {
                    command: Asked::Remove { .. },
                    ..
                } | Action::Cancel(_)
            );
            leaves
                || matches!(
                    action,
                    Action::Start {
                        job: Job::CleanUp,
                        ..
                    }
                )
        };
        assert!(effects.actions.iter().all(allowed), "{}", why());
    }
    let owes = |action: &Action| {
        matches!(
            action,
            Action::Engine {
                command: Asked::Remove { .. },
                ..
            }
        )
    };
    assert!(
        effects.save != Save::Later || !effects.actions.iter().any(owes),
        "{}",
        why()
    );
    // What cannot be taken back waits until it is written down
    let grave = |action: &Action| {
        matches!(
            action,
            Action::Start {
                job: Job::MoveFiles | Job::CleanUp,
                ..
            }
        )
    };
    assert!(
        effects.save == Save::First || !effects.actions.iter().any(grave),
        "{}",
        why()
    );
    // An engine that always answers that must not keep everybody busy
    let denies = matches!(
        event,
        Event::Done {
            outcome: Outcome::Engine(Err(EngineError::NotFound)),
            ..
        }
    );
    let enters = |action: &Action| {
        matches!(
            action,
            Action::Start {
                job: Job::Prepare | Job::Resolve,
                ..
            }
        )
    };
    assert!(
        !denies || matches!(before.link, Link::Leaving(_)) || !effects.actions.iter().any(enters),
        "{}",
        why()
    );
    // An event goes with the change it is about
    let told = !effects.notices.is_empty() || !effects.log.is_empty();
    assert!(!told || effects.save != Save::Later, "{}", why());
    // A refusal changes nothing; what was due anyway is done
    if done.answer.is_err() {
        let due = step(before.clone(), Event::Due, context);
        assert_eq!((&due.task, &due.effects), (task, effects), "{}", why());
    }
    // Every request has a number of its own
    let mut last = None;
    for action in &effects.actions {
        if let Action::Engine { ticket, .. } | Action::Start { ticket, .. } = action {
            assert!(last < Some(*ticket) && *ticket < done.ticket, "{}", why());
            last = Some(*ticket);
        }
    }
}

#[test]
fn whatever_happens_every_task_comes_to_its_end() {
    let number = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|text| text.parse::<u64>().ok())
    };
    let only = number("DCD_SEED");
    let rounds = number("DCD_ROUNDS").unwrap_or(20);
    let seeds = only.map_or(1..rounds + 1, |seed| seed..seed + 1);
    for seed in seeds {
        // Shown when this one fails
        println!("DCD_SEED={seed}");
        let mut world = World::new(seed, only.is_some());
        for _ in 0..1500 {
            world.turn();
        }
        world.come_to_rest();
    }
}
