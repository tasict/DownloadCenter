//! The scheduler over time, the queue, and how long it takes.

use std::hint::black_box;
use std::time::{Duration, Instant};

use super::driver::{One, seeding};
use super::{NOW, at, some_task};
use crate::error::Error;
use crate::event::Notice;
use crate::options::Options;
use crate::plan::{Carry, KindRules, Plan, Rules, in_order, plan};
use crate::queue::{Moved, Near, Place, Positions, move_near, ranks, rearrange};
use crate::state::{Adding, Grant, Hold, Kind, Link, Seat, State};
use crate::step::Event;
use crate::task::Task;
use crate::timetable::{Mode, Phase};

const FULL: Phase = Phase {
    mode: Mode::Full,
    next: None,
};

fn slots(downloads: i64) -> KindRules {
    KindRules {
        downloads,
        ..KindRules::default()
    }
}

/// A task its engine has.
fn known(hash: &str, kind: Kind, state: State, position: i64) -> Task {
    Task {
        state,
        position,
        created_at: position,
        link: Link::In(Seat {
            reference: hash.into(),
            guard: Some(true),
            ..Seat::default()
        }),
        ..some_task(hash, kind)
    }
}

/// Torrents that are complete and seed.
fn seeds(count: i64) -> Vec<Task> {
    let seed = |n: i64| Task {
        size: 100,
        done: 100,
        finished_at: 1,
        ..known(&n.to_string(), Kind::Bt, State::Seeding, n)
    };
    (1..=count).map(seed).collect()
}

fn decide(tasks: &mut [Task], rules: &Rules, seconds: i64) -> Plan {
    let list: Vec<&Task> = tasks.iter().collect();
    let out = plan(&list, FULL, rules, Carry::default(), at(seconds));
    for (place, decision) in &out.decisions {
        apply(&mut tasks[*place], Event::Decided(*decision), seconds);
    }
    out
}

fn apply(task: &mut Task, event: Event, seconds: i64) {
    let mut one = One::new(task.kind);
    one.seconds = seconds;
    one.task = std::mem::take(task);
    one.hear(event);
    one.confirm();
    *task = one.task;
}

/// Which seeds run, and which wait for a slot.
fn who(tasks: &[Task]) -> (String, String) {
    let runs = |task: &&Task| matches!(task.grant, Some(Grant::Run { .. }));
    let names = |tasks: Vec<&Task>| tasks.iter().map(|task| task.hash.as_str()).collect();
    (
        names(tasks.iter().filter(runs).collect()),
        names(tasks.iter().filter(|task| task.seed_waiting()).collect()),
    )
}

fn pair(runs: &str, waits: &str) -> (String, String) {
    (runs.to_owned(), waits.to_owned())
}

#[test]
fn seeds_have_slots_of_their_own() {
    let mut rules = Rules {
        bt: slots(5),
        seeding: 3,
        ..Rules::default()
    };
    let mut tasks = seeds(4);
    decide(&mut tasks, &rules, 0);
    assert_eq!(who(&tasks), pair("123", "4"));
    tasks[0].state = State::Done;
    tasks[0].link = Link::Out;
    decide(&mut tasks, &rules, 0);
    assert_eq!(who(&tasks[1..]), pair("234", ""));
    let mut tasks = seeds(5);
    for (limit, runs, waits) in [(0, "12345", ""), (3, "123", "45"), (10, "12345", "")] {
        rules.seeding = limit;
        let out = decide(&mut tasks, &rules, 0);
        assert_eq!(who(&tasks), pair(runs, waits));
        assert_eq!(out.notices, [], "waiting for a slot is nothing to tell");
    }
    // One that its user paused takes none, and does not wait either
    rules.seeding = 1;
    tasks[0].user_paused = true;
    decide(&mut tasks, &rules, 0);
    assert_eq!(tasks[0].state, State::Paused);
    assert_eq!(who(&tasks), pair("2", "345"));
    // What is over, or moves, does not wait
    let failed = State::Failed(crate::state::Failure::default());
    for (task, state) in tasks[2..].iter_mut().zip([State::Done, failed]) {
        task.state = state;
        assert!(!task.seed_waiting());
    }
}

#[test]
fn a_seed_nobody_downloads_from_leaves_its_slot() {
    let rules = Rules {
        bt: slots(5),
        seeding: 1,
        ..Rules::default()
    };
    let mut tasks = seeds(2);
    let report = |task: &mut Task, up_rate, seconds| {
        let status = dcd_engine::Status {
            up_rate,
            ..seeding()
        };
        task.data_path = "/share/Download/movie".into();
        let seen = crate::state::Ticket(u64::MAX);
        apply(
            task,
            Event::Report {
                seen,
                status: Box::new(status),
            },
            seconds,
        );
    };
    decide(&mut tasks, &rules, 0);
    assert_eq!(who(&tasks), pair("1", "2"));
    report(&mut tasks[0], 0, 0);
    // The scheduler says when to look again
    assert_eq!(decide(&mut tasks, &rules, 0).next, Some(1800));
    report(&mut tasks[0], 0, 1799);
    assert_eq!(decide(&mut tasks, &rules, 1799).next, Some(1));
    assert_eq!(who(&tasks), pair("1", "2"));
    report(&mut tasks[0], 0, 1800);
    decide(&mut tasks, &rules, 1800);
    assert_eq!(who(&tasks), pair("12", ""));
    // It is first again as soon as somebody downloads from it
    report(&mut tasks[1], 500, 1800);
    report(&mut tasks[0], 1000, 1800);
    decide(&mut tasks, &rules, 1800);
    assert_eq!(who(&tasks), pair("1", "2"));
    // The time is not stored: it is counted again after a restart
    report(&mut tasks[0], 0, 3000);
    assert_eq!(Task::from_row(tasks[0].row(), None).idle_since, None);
}

#[test]
fn who_waits_to_seed_has_no_part_in_the_speed() {
    let bt = KindRules {
        up: 300,
        ..slots(5)
    };
    let rules = Rules {
        bt,
        seeding: 3,
        ..Rules::default()
    };
    let mut tasks = seeds(5);
    decide(&mut tasks, &rules, 0);
    assert_eq!(who(&tasks), pair("123", "45"));
    for task in &tasks[..3] {
        assert_eq!(task.limits, (0, 100 * 1024));
    }
    // One that downloads files that were added leaves the queue of the seeds
    tasks[4].state = State::Downloading;
    decide(&mut tasks, &rules, 0);
    assert!(!tasks[4].seed_waiting());
    assert_eq!(tasks[4].grant, Some(Grant::Run { slot: true }));
    assert_eq!(tasks[4].limits, (0, 75 * 1024));
}

#[test]
fn changes_of_the_timetable_are_told_once() {
    let rules = Rules {
        http: slots(1),
        ..Rules::default()
    };
    let one = One::at("downloading", Kind::Http);
    let run = |mode, carry, seconds| {
        let phase = Phase {
            mode,
            next: Some((NOW + 3600, Mode::Full)),
        };
        plan(&[&one.task], phase, &rules, carry, at(seconds))
    };
    // A daemon that has just started has seen no change
    let first = run(Mode::Full, Carry::default(), 0);
    assert_eq!((first.notices.len(), first.next), (0, Some(3600)));
    let off = run(Mode::Off, first.carry, 60);
    let changed = |mode, by| Notice::ScheduleChanged { mode, by };
    // Nothing downloads any more, which is the end of the queue
    assert_eq!(off.notices, [changed("off", "schedule"), Notice::QueueIdle]);
    assert_eq!(off.decisions[0].1.grant, Grant::Hold(Hold::Schedule));
    assert_eq!(run(Mode::Off, off.carry, 61).notices, []);
    // The settings tell for themselves
    let mut carry = off.carry;
    assert_eq!(
        carry.timetable_set(Mode::Limited),
        changed("limited", "settings")
    );
    assert_eq!(run(Mode::Limited, carry, 62).notices, []);
}

/// A torrent whose data is there already is added and then checked, for hours
/// maybe, before it is a download for a moment.
#[test]
fn adding_a_task_is_no_download_yet() {
    let rules = Rules {
        http: slots(2),
        ..Rules::default()
    };
    let idle = |task: &Task, carry| {
        let plan = plan(&[task], FULL, &rules, carry, at(0));
        (plan.notices.contains(&Notice::QueueIdle), plan.carry)
    };
    let running = One::at("downloading", Kind::Http).task;
    let mut adding = running.clone();
    adding.link = Link::Adding(Adding::default());
    let mut checked = running.clone();
    checked.link = Link::Adding(Adding {
        phase: crate::state::Phase::TakingOver { check: false },
        ..Adding::default()
    });

    let (_, none) = idle(&adding, Carry::default());
    assert_eq!(none, idle(&checked, none).1);
    assert!(!idle(&checked, none).0);
    // The next one that is about to start: the queue goes on
    let (_, busy) = idle(&running, none);
    assert_ne!(busy, none);
    assert_eq!(idle(&adding, busy), (false, busy));
    // The engine is busy with nothing but looking at the data
    assert_eq!(idle(&checked, busy), (true, none));
}

#[test]
fn it_says_when_it_has_to_look_again() {
    let rules = Rules {
        http: slots(1),
        bt: slots(1),
        ..Rules::default()
    };
    let next = |tasks: &[&Task], phase| plan(tasks, phase, &rules, Carry::default(), at(0)).next;
    let mut paused = known("p", Kind::Http, State::Paused, 1);
    paused.user_paused = true;
    assert_eq!(next(&[&paused], FULL), None);
    paused.wake_time = NOW + 90;
    assert_eq!(next(&[&paused], FULL), Some(90));
    let phase = Phase {
        mode: Mode::Full,
        next: Some((NOW + 40, Mode::Off)),
    };
    assert_eq!(next(&[&paused], phase), Some(40));
    let mut stalled = known("s", Kind::Bt, State::Metadata, 2);
    stalled.watch.stalled_since(at(0).steady - 600);
    assert_eq!(next(&[&paused, &stalled], FULL), Some(90));
    paused.wake_time = NOW + 9000;
    assert_eq!(next(&[&paused, &stalled], FULL), Some(300));
    // Its time has come: it goes on, and into the queue at once
    paused.wake_time = NOW;
    let out = plan(&[&paused], FULL, &rules, Carry::default(), at(0));
    assert_eq!((out.wakes.as_slice(), out.next), (&[0][..], None));
    assert_eq!(out.decisions[0].1.grant, Grant::Run { slot: true });
    // Nobody wakes what was removed
    paused.removed_at = NOW;
    let out = plan(&[&paused], FULL, &rules, Carry::default(), at(0));
    assert!(out.wakes.is_empty() && out.decisions.is_empty());
    paused.wake_time = NOW + 90;
    assert_eq!(next(&[&paused], FULL), None);
}

/// Three slots for torrents: a, b and bob's c have them, d and e wait. The one
/// slot for URLs is u's, behind p, which is paused.
fn queue() -> (Vec<Task>, Rules) {
    let mut tasks = vec![
        known("a", Kind::Bt, State::Downloading, 1),
        known("b", Kind::Bt, State::Downloading, 2),
        known("c", Kind::Bt, State::Downloading, 3),
        known("d", Kind::Bt, State::Queued, 4),
        known("p", Kind::Http, State::Paused, 5),
        known("e", Kind::Bt, State::Queued, 6),
        known("u", Kind::Http, State::Downloading, 7),
    ];
    tasks[2].owner = "bob".into();
    tasks[4].user_paused = true;
    (
        tasks,
        Rules {
            http: slots(1),
            bt: slots(3),
            ..Rules::default()
        },
    )
}

fn place(tasks: &mut [Task], positions: &Positions) -> String {
    for task in &mut *tasks {
        if let Some(position) = positions.get(&task.hash) {
            task.position = *position;
        }
    }
    in_order(&*tasks)
        .iter()
        .map(|task| task.hash.as_str())
        .collect()
}

fn near(
    tasks: &[Task],
    hashes: &[&str],
    anchor: &str,
    after: bool,
    sees: impl Fn(&Task) -> bool,
) -> Result<Moved, Error> {
    let hashes: Vec<String> = hashes.iter().map(|hash| (*hash).to_owned()).collect();
    let rules = queue().1;
    let near = Near { anchor, after };
    move_near(
        &in_order(tasks),
        &hashes,
        near,
        sees,
        (Mode::Full, &rules, at(0)),
    )
}

#[test]
fn a_block_of_tasks_is_moved() {
    let mut tasks = queue().0;
    let all = |_: &Task| true;
    let mut go = |hashes: &[&str], anchor, after| {
        let moved = near(&tasks, hashes, anchor, after, all).unwrap();
        let order = place(&mut tasks, &moved.positions);
        (order, moved.started.concat(), moved.stopped.concat())
    };
    let is = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
    // Before the last one that downloads: it takes its slot
    assert_eq!(go(&["e"], "c", false), is("abecdpu", "e", "c"));
    assert_eq!(go(&["e"], "d", true), is("abcdepu", "c", "e"));
    // A block keeps its order; tasks of another kind keep their slots
    assert_eq!(go(&["u", "a"], "e", true).0, "bcdeaup");
    assert_eq!(
        near(&tasks, &["a"], "a", true, all),
        Err(Error::BadPosition)
    );
    assert_eq!(near(&tasks, &["a"], "x", true, all), Err(Error::NotFound));
}

#[test]
fn others_tasks_are_nobodys_business() {
    let mut tasks = queue().0;
    let mine = |task: &Task| task.owner == "alice";
    assert_eq!(near(&tasks, &["d"], "c", false, mine), Err(Error::NotFound));
    // Bob's torrent loses its slot, and alice does not hear whose it was
    let moved = near(&tasks, &["e"], "a", false, mine).unwrap();
    assert_eq!(
        (moved.started.concat(), moved.stopped.concat()),
        ("e".into(), String::new())
    );
    assert_eq!(place(&mut tasks, &moved.positions), "eabcdpu");
}

/// What a move announces is what the scheduler does then.
#[test]
fn a_move_tells_the_truth() {
    let mut random = super::vectors::Random::new(7);
    for _ in 0..300 {
        let (mut tasks, rules) = queue();
        decide(&mut tasks, &rules, 0);
        let running = |tasks: &[Task]| -> Vec<String> {
            let slot = |task: &&Task| task.grant == Some(Grant::Run { slot: true });
            tasks
                .iter()
                .filter(slot)
                .map(|task| task.hash.clone())
                .collect()
        };
        let before = running(&tasks);
        let mut pick = || tasks[random.below(7)].hash.clone();
        let (hash, anchor) = (pick(), pick());
        let after = pick() > anchor;
        let Ok(moved) = near(&tasks, &[&hash], &anchor, after, |_| true) else {
            continue;
        };
        place(&mut tasks, &moved.positions);
        decide(&mut tasks, &rules, 0);
        let after = running(&tasks);
        let missing = |a: &[String], b: &[String]| -> Vec<String> {
            let mut out: Vec<_> = a.iter().filter(|hash| !b.contains(hash)).cloned().collect();
            out.sort();
            out
        };
        let sorted = |mut list: Vec<String>| {
            list.sort();
            list
        };
        assert_eq!(sorted(moved.started), missing(&after, &before));
        assert_eq!(sorted(moved.stopped), missing(&before, &after));
    }
}

#[test]
fn one_task_is_moved() {
    let (tasks, _) = queue();
    let mine = |task: &Task| task.owner == "alice";
    for (hash, to, order) in [
        ("e", "top", "eabcdpu"),
        ("a", "bottom", "bcdpeua"),
        // Past those the user does not see
        ("d", "up", "adcbpeu"),
        ("b", "down", "adcbpeu"),
        ("a", "up", "abcdpeu"),
        ("u", "2", "aubcdpe"),
        ("a", "99", "bcdpeua"),
        ("u", " +3rd", "abucdpe"),
    ] {
        let mut tasks = tasks.clone();
        let to = Place::parse(to).unwrap();
        let positions = rearrange(&in_order(&tasks), hash, to, mine).unwrap();
        assert_eq!(place(&mut tasks, &positions), order, "{hash} {to:?}");
    }
    for wrong in ["0", "-1", "", "first"] {
        assert_eq!(Place::parse(wrong), Err(Error::BadPosition));
    }
    let order = in_order(&tasks);
    assert_eq!(
        rearrange(&order, "x", Place::Top, mine),
        Err(Error::NotFound)
    );
    assert_eq!(
        ranks(&order),
        [("d".to_owned(), 1), ("e".to_owned(), 2)].into()
    );
}

/// Tasks of every kind and state.
fn many(count: i64) -> Vec<Task> {
    let task = |n: i64| {
        let kind = Kind::ALL[n as usize % 3];
        let state = match n % 7 {
            0 | 1 => State::Queued,
            2 => State::Downloading,
            3 => State::Paused,
            4 => State::Done,
            _ if kind == Kind::Bt => State::Seeding,
            _ => State::Queued,
        };
        let done = matches!(state, State::Seeding);
        Task {
            user_paused: state == State::Paused,
            size: 100,
            done: if done { 100 } else { 10 },
            finished_at: i64::from(done),
            options: Options {
                max_down: n % 5,
                ..Options::default()
            },
            ..known(&format!("{n:040x}"), kind, state, n * 7919 % count)
        }
    };
    (0..count).map(task).collect()
}

/// The shortest of some runs: the others were interrupted.
fn time(count: i64) -> Duration {
    let rules = Rules {
        http: slots(50),
        ftp: slots(3),
        bt: KindRules {
            up: 900,
            down: 5000,
            ..slots(20)
        },
        seeding: 30,
        torrent_up: 100,
    };
    let tasks = many(count);
    let list: Vec<&Task> = tasks.iter().collect();
    let run = |_| {
        let start = Instant::now();
        let out = plan(black_box(&list), FULL, &rules, Carry::default(), at(0));
        assert!(!black_box(out).decisions.is_empty());
        start.elapsed()
    };
    (0..40).map(run).min().unwrap()
}

/// Ten times as many tasks take about ten times as long. The time itself is
/// only looked at in an optimised build. A machine that is busy with something
/// else gets a few chances.
#[test]
fn many_tasks_take_no_time() {
    let is_quick = |_| {
        let (few, more) = (time(500), time(5000));
        println!("500 tasks: {few:?}, 5000 tasks: {more:?}");
        more < few * 30 && (cfg!(debug_assertions) || few < Duration::from_millis(1))
    };
    assert!((0..5).any(is_quick));
}
