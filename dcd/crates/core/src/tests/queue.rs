use serde_json::{Value, json};

use super::vectors::{Random, cases};
use super::{NOW, at, number, some_task, state, text};
use crate::plan::{Carry, KindRules, Rules, in_order, plan};
use crate::queue::ranks;
use crate::state::{Clock, Kind, Link, Seat, Ticket};
use crate::step::{Action, Context, Event, step};
use crate::task::Task;
use crate::timetable::{Mode, Phase, Timetable};
use dcd_engine::{Caps, Command};

/// Days since 1970 of a date.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let month = (month + 9) % 12;
    let of_era = year.rem_euclid(400);
    let of_year = (153 * month + 2) / 5 + day - 1;
    year.div_euclid(400) * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The first Sunday of a month from that day on.
fn sunday(year: i64, month: i64, from: i64) -> i64 {
    (from..from + 7)
        .map(|day| days(year, month, day))
        .find(|day| (day + 4) % 7 == 0)
        .unwrap()
}

/// Seconds a zone is ahead of UTC, with the rules that hold in 2026.
fn offset(zone: &str, unix: i64) -> i64 {
    let year = 1970 + unix.div_euclid(86400) * 400 / 146_097;
    let summer = |from: i64, to: i64| (from..to).contains(&unix);
    match zone {
        "UTC" => 0,
        "Asia/Taipei" => 8 * 3600,
        "Asia/Kolkata" => 5 * 3600 + 1800,
        "Asia/Kathmandu" => 5 * 3600 + 2700,
        "America/New_York" => {
            let (from, to) = (
                sunday(year, 3, 8) * 86400 + 7 * 3600,
                sunday(year, 11, 1) * 86400 + 6 * 3600,
            );
            if summer(from, to) {
                -4 * 3600
            } else {
                -5 * 3600
            }
        }
        "Europe/Berlin" => {
            let (from, to) = (
                sunday(year, 3, 25) * 86400 + 3600,
                sunday(year, 10, 25) * 86400 + 3600,
            );
            if summer(from, to) { 2 * 3600 } else { 3600 }
        }
        "Australia/Adelaide" => {
            let (to, from) = (
                sunday(year, 4, 1) * 86400 - 27000,
                sunday(year, 10, 1) * 86400 - 27000,
            );
            9 * 3600 + 1800 + if summer(to, from) { 0 } else { 3600 }
        }
        // Summer time is half an hour here
        "Australia/Lord_Howe" => {
            let (to, from) = (
                sunday(year, 4, 1) * 86400 - 9 * 3600,
                sunday(year, 10, 1) * 86400 - 8 * 3600 - 1800,
            );
            10 * 3600 + 1800 + if summer(to, from) { 0 } else { 1800 }
        }
        // It begins and ends at a quarter to the hour here
        "Pacific/Chatham" => {
            let (to, from) = (
                sunday(year, 4, 1) * 86400 - 10 * 3600,
                sunday(year, 9, 24) * 86400 - 10 * 3600,
            );
            12 * 3600 + 2700 + if summer(to, from) { 0 } else { 3600 }
        }
        other => panic!("no zone: {other}"),
    }
}

/// The seconds of `2026-09-28 03:30:00`, as if it was UTC.
fn wall(text: &str) -> i64 {
    let part = |range: std::ops::Range<usize>| text[range].parse::<i64>().unwrap();
    days(part(0..4), part(5..7), part(8..10)) * 86400
        + part(11..13) * 3600
        + part(14..16) * 60
        + part(17..19)
}

#[test]
fn the_timetable_as_before() {
    let mut late = 0;
    for case in cases("schedule") {
        let zone = text(&case.input["zone"]);
        let offset = |unix| offset(&zone, unix);
        let local = wall(case.input["at"].as_str().unwrap());
        // As the 1.x daemon read a time that comes twice or not at all
        let ahead = offset(local);
        let ahead = if offset(local - ahead) == ahead {
            ahead
        } else {
            offset(local - ahead)
        };
        let schedule = &case.input["schedule"];
        let mut days = schedule["days"].as_array().unwrap().iter().map(text);
        let days = std::array::from_fn(|_| days.next().unwrap());
        let table = Timetable::new(schedule["enabled"].as_bool().unwrap(), &days);
        let phase = table.phase(local - ahead, offset);
        let next = phase.next.map(|(at, _)| {
            let (shown, ahead) = (at + offset(at), offset(at));
            (shown, ahead)
        });
        let wanted = case.output.unwrap();
        let wanted_next = wanted["next"]
            .as_str()
            .filter(|next| !next.is_empty())
            .map(|next| {
                let ahead = match &next[19..] {
                    "Z" => 0,
                    zone => {
                        let part =
                            |range: std::ops::Range<usize>| zone[range].parse::<i64>().unwrap();
                        let sign = if zone.starts_with('-') { -1 } else { 1 };
                        sign * (part(1..3) * 3600 + part(4..6) * 60)
                    }
                };
                (wall(&next[..19]), ahead)
            });
        // Where local time is not whole hours ahead, 1.5.1 showed the first
        // full hour of UTC after the change: up to 45 minutes late
        let wanted_next = wanted_next.map(|(shown, ahead): (i64, i64)| {
            if ahead % 3600 != 0 {
                late += 1;
                assert_ne!(shown % 3600, 0, "{}", case.name);
            }
            (shown - shown % 3600, ahead)
        });
        assert_eq!(phase.mode.name(), wanted["mode"], "{}", case.name);
        assert_eq!(next, wanted_next, "{}", case.name);
        let next_mode = phase.next.map_or("", |(_, mode)| mode.name());
        assert_eq!(next_mode, wanted["next_mode"], "{}", case.name);
    }
    assert!(late > 0);
}

/// Nobody has to ask before the next change, nor again after it.
#[test]
fn a_change_of_the_timetable_comes_when_it_is_announced() {
    const MINUTE: i64 = 60;
    let mut random = Random::new(7);
    // The weeks around both changes of the clocks, north and south
    let weeks = [
        (3, 5),
        (3, 26),
        (4, 1),
        (9, 24),
        (10, 1),
        (10, 22),
        (10, 29),
    ];
    for zone in [
        "UTC",
        "Asia/Kolkata",
        "Asia/Kathmandu",
        "Europe/Berlin",
        "America/New_York",
        "Australia/Adelaide",
        "Australia/Lord_Howe",
        "Pacific/Chatham",
    ] {
        let offset = |unix| offset(zone, unix);
        for (month, day) in weeks {
            let hours: [String; 7] = std::array::from_fn(|_| {
                let hour = |_| ["0", "1", "2"][random.below(3)];
                (0..24).map(hour).collect()
            });
            let table = Timetable::new(true, &hours);
            let start = days(2026, month, day) * 86400 + random.below(1440) as i64 * MINUTE;
            let mut now = start;
            while now < start + 9 * 86400 {
                let phase = table.phase(now, offset);
                let (at, next) = phase.next.unwrap();
                for minute in (now..at).step_by(MINUTE as usize) {
                    let between = table.phase(minute, offset);
                    assert_eq!(between, phase, "{zone}: {minute}");
                }
                assert_ne!(next, phase.mode);
                assert_eq!(table.phase(at, offset).mode, next, "{zone}: {at}");
                now = at;
            }
        }
    }
}

/// An hour of its own is found from anywhere, also the one that the beginning
/// of summer time skips. A table that is the same all week has no next change.
#[test]
fn a_change_of_the_timetable_is_never_missed() {
    let offset = |unix| offset("Europe/Berlin", unix);
    let from = days(2026, 3, 27) * 86400;
    for hour in 0..168 {
        let mut hours = [b'1'; 168];
        hours[hour] = b'0';
        let day = |day: usize| String::from_utf8(hours[day * 24..][..24].to_vec()).unwrap();
        let table = Timetable::new(true, &std::array::from_fn(day));
        for now in (from..from + 4 * 86400).step_by(3600) {
            let phase = table.phase(now, offset);
            let (at, _) = phase.next.unwrap_or_else(|| panic!("{hour} {now}"));
            assert!(at > now && at <= now + 14 * 86400 + 3600, "{hour} {now}");
        }
    }
    let same = std::array::from_fn(|_| "2".repeat(24));
    let phase = Timetable::new(true, &same).phase(from, offset);
    assert_eq!((phase.mode, phase.next), (Mode::Limited, None));
}

fn kind_rules(value: &Value) -> KindRules {
    KindRules {
        downloads: number(&value["max_num"]),
        down: number(&value["max_down"]),
        up: number(&value["max_up"]),
        limited_down: number(&value["limited_down"]),
        limited_up: number(&value["limited_up"]),
    }
}

fn queued_task(value: &Value) -> Task {
    let id = text(&value["id"]);
    let kind = Kind::from_name(value["kind"].as_str().unwrap());
    let mut task = some_task(&id, kind);
    task.position = number(&value["position"]);
    task.created_at = number(&value["created_at"]);
    task.state = state(value["state"].as_str().unwrap(), kind);
    task.user_paused = value["user_paused"].as_bool().unwrap();
    task.wake_time = number(&value["wake_time"]);
    task.size = number(&value["size"]);
    task.done = number(&value["done"]);
    task.finished_at = number(&value["finished_at"]);
    task.live.up_rate = number(&value["up_rate"]);
    task.options.max_down = number(&value["max_down"]);
    task.options.max_up = number(&value["max_up"]);
    let running = value["running"].as_bool().unwrap();
    if value["in_engine"].as_bool().unwrap() {
        task.link = Link::In(Seat {
            reference: id,
            running,
            guard: Some(true),
            ..Seat::default()
        });
    }
    let clock = at(0);
    if let stalled @ 1.. = number(&value["stalled_s"]) {
        task.watch.stalled_since(clock.steady - stalled);
    }
    // The 1.x daemon forgets the time when the seed uploads or stops
    if let idle @ 1.. = number(&value["idle_s"])
        && running
        && task.live.up_rate == 0
    {
        task.idle_since = Some(clock.steady - idle);
    }
    task
}

/// One run of the scheduler, and what the engine is told after it.
#[test]
fn the_queue_as_before() {
    let caps = Caps {
        peer_refresh: true,
        move_while_seeding: true,
        ..Caps::default()
    };
    for case in cases("queue") {
        let input = &case.input;
        assert_eq!(number(&input["now"]), NOW);
        let rules = Rules {
            http: kind_rules(&input["http"]),
            ftp: kind_rules(&input["ftp"]),
            bt: kind_rules(&input["bt"]),
            seeding: number(&input["max_seeding"]),
            torrent_up: number(&input["torrent_max_up"]),
        };
        let mode = match input["mode"].as_str().unwrap() {
            "off" => Mode::Off,
            "limited" => Mode::Limited,
            _ => Mode::Full,
        };
        let clock = at(0);
        let mut tasks: Vec<Task> = input["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .map(queued_task)
            .collect();
        let phase = Phase { mode, next: None };
        let list: Vec<&Task> = tasks.iter().collect();
        let plan = plan(&list, phase, &rules, Carry::default(), clock);
        let mut told = vec![(String::new(), None); tasks.len()];
        let events = plan.wakes.iter().map(|at| (*at, Event::Wake));
        let decided = plan
            .decisions
            .iter()
            .map(|(at, new)| (*at, Event::Decided(*new)));
        for (place, event) in events.chain(decided) {
            let done = step(tasks[place].clone(), event, &context(clock, Some(caps)));
            tasks[place] = done.task;
            for action in done.effects.actions {
                match action {
                    Action::Engine {
                        command: Command::Resume,
                        ..
                    } => {
                        told[place].0 = "resume".to_owned();
                    }
                    Action::Engine {
                        command: Command::Pause,
                        ..
                    } => {
                        told[place].0 = "pause".to_owned();
                    }
                    Action::Engine {
                        command: Command::SetLimits { down, up },
                        ..
                    } => {
                        told[place].1 = Some(json!({ "down": down, "up": up }));
                    }
                    other => panic!("{}: {other:?}", case.name),
                }
            }
        }
        let order = in_order(&tasks);
        let after: Vec<Value> = order
            .iter()
            .map(|task| {
                let place = tasks
                    .iter()
                    .position(|other| other.hash == task.hash)
                    .unwrap();
                let (engine, limits) = &told[place];
                let mut shown = json!({
                    "id": task.hash,
                    "state": task.state.name(),
                    "user_paused": task.user_paused,
                    "wake_time": task.wake_time,
                    "sched_paused": task.sched_paused(),
                    "seed_waiting": task.seed_waiting(),
                    "engine": engine,
                });
                if let Some(limits) = limits {
                    shown["limits"] = limits.clone();
                }
                shown
            })
            .collect();
        let wanted = case.output.unwrap();
        assert_eq!(json!(after), wanted["tasks"], "{}", case.name);
        assert_eq!(json!(ranks(&order)), wanted["ranks"], "{}", case.name);
    }
}

fn context(clock: Clock, engine: Option<Caps>) -> Context<'static> {
    static PROXIES: dcd_net::Proxies = dcd_net::Proxies {
        profiles: Vec::new(),
        default: String::new(),
        notifications: String::new(),
        required_for_users: false,
    };
    Context {
        clock,
        ticket: Ticket(1),
        engine,
        admin: false,
        proxies: &PROXIES,
        health: crate::health::Limits::new(6, 3),
        seeding: (1.5, 0),
        trackers: &[],
        private: false,
    }
}
