//! Torrents without sources over hours and days: when peers are looked for,
//! who gives its slot away, and when a torrent counts as dead.

use dcd_engine::{Command as Asked, File, State as EngineState, Status, Tracker};

use super::driver::{HASH, One, active, metadata, seeding};
use super::{NOW, at};
use crate::event::Notice;
use crate::health::{HealthReport, Level, Limits, Seen};
use crate::request::Inputs;
use crate::state::{Grant, Kind};
use crate::step::{Action, Answer, Command, Event, Outcome};
use crate::task::Task;
use crate::watch::NoSearch;

const HOUR: i64 = 60;

/// How often it looked for peers, which the engine did each time.
fn searches(one: &mut One) -> usize {
    one.confirm()
        .iter()
        .filter(|asked| **asked == Asked::RefreshPeers)
        .count()
}

/// A magnet link that runs, before its first status.
fn magnet() -> One {
    let mut one = One::at("metadata", Kind::Bt);
    one.task.watch = Default::default();
    one.task.live.seen_at = None;
    one.task.options.health = None;
    one
}

fn connected() -> Status {
    Status {
        connections: 1,
        ..metadata()
    }
}

fn paused() -> Status {
    Status {
        state: EngineState::Paused,
        ..metadata()
    }
}

#[test]
fn peers_are_looked_for_again() {
    let mut one = magnet();
    let after = |one: &mut One, seconds: i64, status: Status| {
        one.seconds += seconds;
        one.report(status);
        searches(one)
    };
    assert_eq!(after(&mut one, 0, metadata()), 0);
    assert_eq!(
        (one.task.options.meta_since, one.task.live.no_peers_since),
        (NOW, NOW)
    );
    assert_eq!(after(&mut one, 14 * 60, metadata()), 0);
    assert_eq!(after(&mut one, 60, metadata()), 1);
    assert_eq!(
        one.logged("No peers for 15 minutes; looking for peers again"),
        1
    );
    assert_eq!(after(&mut one, 29 * 60, metadata()), 0);
    assert_eq!(one.task.live.peer_searches, 1);
    assert_eq!(after(&mut one, 60, metadata()), 1);
    // A connection that lasts a minute starts over; a moment's does not
    assert_eq!(after(&mut one, 1, connected()), 0);
    assert_ne!(one.task.live.no_peers_since, 0);
    after(&mut one, 60, connected());
    assert_eq!(
        (one.task.live.no_peers_since, one.task.live.peer_searches),
        (0, 0)
    );
    after(&mut one, 60, metadata());
    assert_eq!(after(&mut one, 14 * 60, metadata()), 0);
    assert_eq!(after(&mut one, 60, metadata()), 1);
    // The time of a pause does not count, nor does what was before
    after(&mut one, 600, paused());
    after(&mut one, 3600, paused());
    after(&mut one, 60, metadata());
    assert_eq!(after(&mut one, 14 * 60, metadata()), 0);
    assert_eq!(after(&mut one, 60, metadata()), 1);
    // The engine has found somebody meanwhile and does not look: that is no
    // search, and the next one waits as long again
    one.seconds += 30 * 60;
    one.report(metadata());
    let (ticket, command) = one.requests().remove(0);
    assert_eq!(command, Asked::RefreshPeers);
    one.done(ticket, Outcome::Engine(Ok(false)));
    assert_eq!(after(&mut one, 1, metadata()), 0);
    assert_eq!(one.task.live.peer_searches, 1);
    // Connected without data, or nobody who wants it: left alone
    for _ in 0..60 {
        let status = Status {
            connections: 2,
            availability: 0.5,
            ..active(100, 0)
        };
        assert_eq!(after(&mut one, 60, status), 0);
    }
    let mut one = One::at("seeding", Kind::Bt);
    for _ in 0..60 {
        assert_eq!(after(&mut one, 60, seeding()), 0);
    }
}

/// One that has not answered yet is not asked again.
#[test]
fn a_search_is_asked_for_once() {
    let mut one = magnet();
    one.report(metadata());
    for _ in 0..HOUR {
        one.seconds += 60;
        one.report(metadata());
    }
    assert_eq!(one.requests().len(), 1);
    // Its answer is lost with the engine
    one.hear(Event::Down);
    one.hear(Event::Up(Some(Box::new(metadata()))));
    one.report_for(16, metadata);
    assert_eq!(one.logged("No peers for"), 1);
}

/// Twelve hours without peers: 8 searches and 2 lines in the log.
#[test]
fn a_long_search_is_quiet() {
    let mut one = magnet();
    let mut count = 0;
    for _ in 0..=12 * HOUR {
        one.report(metadata());
        count += searches(&mut one);
        one.seconds += 60;
    }
    assert_eq!((count, one.logged("No peers for")), (8, 2));
}

#[test]
fn a_user_looks_for_peers() {
    let mut one = magnet();
    one.report(metadata());
    one.report_for(30, metadata);
    one.seconds += 120;
    let before = one.task.live.peer_searches;
    let Ok(Answer::Asked(ticket)) = one.command(Command::FindPeers) else {
        panic!()
    };
    assert_eq!(one.requests().len(), 1);
    one.done(ticket, Outcome::Engine(Ok(true)));
    one.report(metadata());
    assert_eq!(one.task.live.peer_searches, before + 1);
    assert_eq!(one.logged("Looked for peers again"), 1);
    one.seconds += 10;
    let why = |one: &mut One| match one.command(Command::FindPeers) {
        Ok(Answer::NoSearch(why)) => why,
        other => panic!("{other:?}"),
    };
    assert_eq!(why(&mut one), NoSearch::TooSoon(50));
    one.report(connected());
    one.seconds += 60;
    one.report(connected());
    assert_eq!(why(&mut one), NoSearch::Connected);
    // The engine had found one already: that costs no waiting time
    let mut one = magnet();
    one.report(metadata());
    for _ in 0..2 {
        let Ok(Answer::Asked(ticket)) = one.command(Command::FindPeers) else {
            panic!()
        };
        one.done(ticket, Outcome::Engine(Ok(false)));
    }
}

#[test]
fn only_time_that_it_ran_counts() {
    let mut one = magnet();
    one.report(metadata());
    one.report_for(2 * HOUR, metadata);
    one.report_for(3 * 24 * HOUR, paused);
    let waited = |one: &One| one.task.options.health.as_ref().unwrap().stalled_secs;
    assert_eq!(
        (waited(&one), one.task.live.health),
        (2 * 3600, Some(Level::Searching))
    );
    // Two days, then the daemon starts again and it runs another day
    one.report(metadata());
    one.report_for(46 * HOUR, metadata);
    assert_eq!(waited(&one), 2 * 86400);
    one.task = Task::from_row(one.task.row(), None);
    one.hear(Event::Up(Some(Box::new(metadata()))));
    one.run();
    one.confirm();
    one.report_for(24 * HOUR, metadata);
    assert_eq!(waited(&one), 3 * 86400);
    assert!(matches!(one.task.live.health, Some(Level::LikelyDead(_))));
    // Nor does the time nobody heard of
    one.seconds += 7200;
    one.report(metadata());
    assert_eq!(waited(&one), 3 * 86400);
}

#[test]
fn an_answer_of_dht_counts_once() {
    let reply = |at: i64, peers| {
        move || Status {
            dht_up: true,
            dht_reply_at: at,
            dht_peers: peers,
            ..metadata()
        }
    };
    let found = |one: &One| {
        let health = one.task.options.health.as_ref().unwrap();
        (health.dht_found, health.dht_secs)
    };
    let mut one = magnet();
    one.report(reply(NOW, 5)());
    one.report_for(HOUR, reply(NOW, 5));
    assert_eq!(found(&one), (5, 3600));
    one.seconds += 1;
    one.report(connected());
    one.seconds += 60;
    one.report(connected());
    assert_eq!(found(&one), (0, 0));
    let health = one.task.options.health.clone().unwrap();
    assert!(health.ever_connected);
    assert_eq!(health.last_connected_at, at(one.seconds).unix);
    // The engine started again: at first it has no answer, and then the old one
    one.report_for(HOUR, reply(0, 0));
    one.report_for(HOUR, reply(NOW, 5));
    assert_eq!(found(&one).0, 0);
    one.report_for(10, reply(NOW + 1000, 2));
    assert_eq!(found(&one).0, 2);
}

#[test]
fn what_a_check_counts_is_no_progress() {
    let mut one = One::at("downloading", Kind::Bt);
    one.report(active(100, 10));
    one.report_for(HOUR, || active(100, 10));
    one.report(Status {
        verifying: true,
        ..active(100, 0)
    });
    one.report(active(100, 10));
    let health = |one: &One| one.task.options.health.clone().unwrap();
    assert!(health(&one).stalled_secs >= 3600);
    one.seconds += 1;
    one.report(active(100, 20));
    assert_eq!(
        (health(&one).stalled_secs, health(&one).last_data_at),
        (0, NOW + one.seconds)
    );
    // Peers that all lack the same pieces
    let lacking = || Status {
        connections: 3,
        availability: 0.82,
        ..active(100, 20)
    };
    one.report(lacking());
    one.report_for(6 * HOUR + 1, lacking);
    assert!(
        matches!(one.task.live.health, Some(Level::NoSharing(_))),
        "{:?}",
        health(&one)
    );
    // Nothing of it is left once it is complete
    one.report(seeding());
    assert_eq!(
        (&one.task.options.health, one.task.live.health),
        (&None, None)
    );
}

#[test]
fn a_dead_torrent_is_told_about_once() {
    let mut one = magnet();
    one.report(metadata());
    one.report_for(4 * 24 * HOUR, metadata);
    assert_eq!(one.events(), "task.likely_dead");
    assert_eq!(one.logged("No sources for 72 hours"), 1);
    one.task = Task::from_row(one.task.row(), None);
    one.hear(Event::Up(Some(Box::new(metadata()))));
    one.run();
    one.confirm();
    one.report_for(HOUR, metadata);
    assert_eq!(one.events(), "");
    // Well again, and dead again
    one.report(connected());
    one.report_for(1, connected);
    assert_eq!(one.task.live.health, Some(Level::Ok));
    one.report(metadata());
    one.report_for(3 * 24 * HOUR, metadata);
    let expected = Notice::LikelyDead {
        waiting_secs: 3 * 86400,
        ever_connected: true,
        reason: "no_seeders",
    };
    assert_eq!(one.sent, [expected]);
}

#[test]
fn new_thresholds_count_at_once() {
    let mut one = magnet();
    let dht = || Status {
        dht_up: true,
        ..metadata()
    };
    one.report(dht());
    one.report_for(3 * HOUR, dht);
    assert_eq!(one.task.live.health, Some(Level::Searching));
    one.health = Limits::new(2, 1);
    one.report(dht());
    assert!(matches!(one.task.live.health, Some(Level::NoSharing(_))));
}

#[test]
fn trackers_are_asked_about_when_nobody_is_there() {
    let tracker = |url: &str, contacted, fails, message: &str, seeds| Tracker {
        url: url.into(),
        contacted,
        fails,
        message: message.into(),
        seeds,
        leechers: seeds,
        ..Tracker::default()
    };
    let trackers = [
        tracker("http://a.example/announce", true, 0, "", 0),
        tracker(
            "udp://b.example:6969/announce",
            true,
            3,
            "Unregistered torrent",
            -1,
        ),
        tracker("udp://c.example:6969/announce", false, 0, "", -1),
    ];
    let mut one = magnet();
    one.report(metadata());
    one.report_for(9, metadata);
    assert!(!one.task.wants_trackers());
    one.hear(Event::Trackers(trackers.to_vec()));
    one.report_for(1, metadata);
    assert!(one.task.wants_trackers());
    one.hear(Event::Trackers(trackers.to_vec()));
    one.report(metadata());
    let dead = one.task.live.health.unwrap();
    assert_eq!(
        (dead.name(), dead.reason()),
        ("likely_dead", "unregistered")
    );
    one.task.options.public_trackers = vec![trackers[2].url.clone()];
    let status = metadata();
    let seen = Seen {
        limits: one.health,
        status: Some(&status),
        trackers: &trackers,
        public: &one.task.options.public_trackers,
        connections: 0,
        running: true,
        failed: false,
    };
    let report = HealthReport::new(one.task.options.health.as_ref(), &seen);
    let shown: Vec<_> = report
        .trackers
        .iter()
        .map(|t| (t.host.as_str(), t.state, t.public))
        .collect();
    assert_eq!(
        shown,
        [
            ("a.example", "working", false),
            ("b.example", "unregistered", false),
            ("c.example", "not_contacted", true),
        ]
    );
    assert_eq!(
        (report.level, report.reason),
        ("likely_dead", "unregistered")
    );
    // One that downloads is left alone, one whose peers lack pieces is not
    let mut one = One::at("downloading", Kind::Bt);
    one.report_for(20, || Status {
        connections: 4,
        down_rate: 9,
        ..active(100, 5)
    });
    assert!(!one.task.wants_trackers());
    one.report_for(2, || Status {
        connections: 2,
        availability: 0.5,
        ..active(100, 5)
    });
    assert!(one.task.wants_trackers());
}

/// Private torrents announce to their own trackers only.
#[test]
fn a_private_magnet_loses_the_trackers_it_was_given() {
    let own = "https://pt.example.com/announce";
    let private = || Status {
        private: true,
        ..active(100, 0)
    };
    let given = |trackers: &[&str], public: &[&str]| {
        let mut one = magnet();
        one.task.source.push_str(&format!("&tr={own}"));
        one.task.options.trackers = trackers.iter().map(|t| (*t).to_owned()).collect();
        one.task.options.public_trackers = public.iter().map(|t| (*t).to_owned()).collect();
        one.report(metadata());
        one.confirm();
        one
    };
    let mut one = given(
        &["udp://merged.example.org:1/announce"],
        &["udp://p.example.org:1/a"],
    );
    one.report(private());
    let asked = one.confirm();
    assert!(
        asked.contains(&Asked::SetTrackers(vec![own.to_owned()])),
        "{asked:?}"
    );
    let options = &one.task.options;
    assert_eq!((options.meta_since, options.trackers.len()), (0, 0));
    assert!(options.public_trackers.is_empty());
    one.report(private());
    assert_eq!(
        (one.confirm(), one.logged("This is a private torrent")),
        (vec![], 1)
    );
    // Its own are none that were added
    let mut one = given(&[own], &[]);
    one.report(private());
    assert_eq!((one.confirm(), one.log.len()), (vec![], 0));
    // A public one keeps them
    let mut one = given(&[], &["udp://p.example.org:1/a"]);
    one.report(active(100, 0));
    assert_eq!(
        (one.confirm(), one.task.options.public_trackers.len()),
        (vec![], 1)
    );
}

#[test]
fn trackers_are_added_once_and_not_without_end() {
    let list = |names: &[&str]| -> Vec<String> {
        names
            .iter()
            .map(|name| format!("udp://{name}.example.org:1/announce"))
            .collect()
    };
    let mut one = One::at("downloading", Kind::Bt);
    one.trackers = list(&["own"]);
    let add = |one: &mut One, manual: &[&str], public: &[&str]| {
        let command = Command::AddTrackers {
            manual: list(manual),
            public: list(public),
            guard: false,
        };
        match one.command(command) {
            Ok(Answer::Trackers { added, public }) => (added, public),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(add(&mut one, &["new", "own", "new"], &[]), (1, false));
    assert_eq!(
        one.confirm(),
        [Asked::AddTrackers {
            trackers: list(&["new"]),
            guard: false
        }]
    );
    assert_eq!(add(&mut one, &["new"], &[]), (0, false));
    assert_eq!(one.confirm(), []);
    // Whoever is on the public list is a stranger: the guard comes first
    assert_eq!(add(&mut one, &[], &["p1", "p2"]), (0, true));
    let expected = [
        Asked::SetGuard(true),
        Asked::AddTrackers {
            trackers: list(&["p1", "p2"]),
            guard: false,
        },
    ];
    assert_eq!(one.confirm(), expected);
    assert_eq!(add(&mut one, &[], &["p1", "p2"]), (0, false));
    assert_eq!(add(&mut one, &[], &["p1", "p2", "p3"]), (0, true));
    assert_eq!(one.task.options.public_trackers, list(&["p1", "p2", "p3"]));
    assert_eq!(
        (
            one.logged("Added 1 trackers"),
            one.logged("Added the public")
        ),
        (1, 2)
    );

    let many: Vec<String> = (0..199).map(|n| format!("t{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(add(&mut one, &many, &[]), (199, false));
    let more = Command::AddTrackers {
        manual: list(&["more"]),
        public: vec![],
        guard: false,
    };
    assert_eq!(one.command(more), Err(crate::error::Error::TooManyTrackers));
    let merge = Command::Merge {
        source: "magnet".into(),
        trackers: list(&["merged"]),
        guard: false,
    };
    one.command(merge).unwrap();
    assert_eq!(one.task.options.trackers.len(), 200);
}

/// What a program adds to an administrator's torrent does not lead the engine to
/// the NAS itself, whenever the engine hears of it.
#[test]
fn trackers_of_a_program() {
    let by = |program: &str, guard| Command::AddTrackers {
        manual: vec![program.to_owned()],
        public: Vec::new(),
        guard,
    };
    let told = |name: &str, guard| Asked::AddTrackers {
        trackers: vec![name.to_owned()],
        guard,
    };
    let mut one = One::at("downloading", Kind::Bt);
    one.command(by("t1", true)).unwrap();
    one.command(by("t2", false)).unwrap();
    // Before it hears of the tracker: only the engine sees where a name leads
    let guard = Asked::SetGuard(true);
    assert_eq!(one.confirm(), [guard, told("t1", true), told("t2", false)]);
    let merge = Command::Merge {
        source: "magnet".into(),
        trackers: vec!["t3".into()],
        guard: true,
    };
    one.command(merge).unwrap();
    assert_eq!(one.confirm(), [told("t3", true)]);
    assert_eq!(one.task.options.trackers, ["t1", "t2", "t3"]);

    // The engine gets the torrent again
    let inputs = Inputs {
        admin: true,
        torrent: vec![1],
        ..Inputs::default()
    };
    let add = one.task.request(inputs).unwrap();
    assert_eq!((add.guard, add.trackers), (true, vec!["t2".to_owned()]));
    let row = one.task.row();
    one.task = Task::from_row(row.clone(), None);
    one.hear(Event::Up(None));
    one.enter();
    let both = Asked::AddTrackers {
        trackers: vec!["t1".into(), "t3".into()],
        guard: true,
    };
    let asked = one.confirm();
    assert_eq!(asked.iter().filter(|what| **what == both).count(), 1);

    // It is just being added when the program comes
    let mut one = One::new(Kind::Bt);
    let ticket = one.prepare();
    let joined = one.joined();
    one.command(by("t4", true)).unwrap();
    assert_eq!(one.confirm(), []);
    one.done(ticket, Outcome::Added(Ok(joined)));
    assert_eq!(one.confirm(), [Asked::SetGuard(true), told("t4", true)]);

    // Or it has it still, and what it heard is not known
    let mut row = row;
    row.options.insert_str(1, "\"untold\":true,");
    one.task = Task::from_row(row, None);
    one.hear(Event::Up(Some(Box::new(active(100, 1)))));
    let asked = one.confirm();
    assert!(
        asked.contains(&both) && asked.contains(&told("t2", false)),
        "{asked:?}"
    );
}

/// A regular user's torrent does not reach the NAS itself, and one whose owner
/// lost the role does not any more.
#[test]
fn the_guard_follows_the_role() {
    let mut one = One::at("downloading", Kind::Bt);
    one.hear(Event::Due);
    assert_eq!(one.confirm(), []);
    one.admin = false;
    one.hear(Event::Due);
    assert_eq!(one.confirm(), [Asked::SetGuard(true)]);
    one.hear(Event::Due);
    assert_eq!(one.confirm(), []);
    // It could not be done: it is tried again
    one.admin = true;
    one.hear(Event::Due);
    let (ticket, _) = one.requests().remove(0);
    let error = dcd_engine::Error::Other("busy".into());
    one.done(ticket, Outcome::Engine(Err(error)));
    assert_eq!(one.open, []);
    one.wait(1);
    assert_eq!(one.confirm(), [Asked::SetGuard(false)]);
}

/// The main video of a magnet link goes first, unless the user chose.
#[test]
fn the_main_video_is_found_once() {
    let file = |index, name: &str, size, pad: bool| File {
        index,
        path: format!("Movie/{name}"),
        size,
        selected: !pad,
        pad,
        ..File::default()
    };
    let status = || Status {
        name: "Movie".into(),
        files: Some(vec![
            file(0, "movie.mkv", 3000, false),
            file(1, ".pad/24", 24, true),
            file(2, "sample.mkv", 100, false),
            file(3, "movie.srt", 10, false),
        ]),
        ..active(3110, 0)
    };
    let priorities = |one: &One| -> Vec<i64> {
        one.task
            .live
            .files
            .as_ref()
            .unwrap()
            .iter()
            .map(|file| file.priority)
            .collect()
    };
    let mut one = magnet();
    one.task.options.auto_prio = true;
    one.report(metadata());
    assert!(one.task.options.auto_prio && one.confirm().is_empty());
    one.report(status());
    let expected = [(0, 7), (2, 4), (3, 4)].into();
    let chosen = Asked::SetFiles {
        select: vec![0, 2, 3],
        priorities: expected,
    };
    assert_eq!(one.confirm(), [chosen]);
    assert_eq!(
        (priorities(&one), one.task.name.as_str()),
        (vec![7, 0, 4, 4], "Movie")
    );
    let line = "Set the largest video to high priority: Movie/movie.mkv";
    assert_eq!(one.logged(line), 1);
    one.report(status());
    assert_eq!((one.confirm(), one.lists), (vec![], 1));
    // What the user chooses stays
    let files = one.task.live.files.clone().unwrap();
    one.command(Command::SetFiles {
        priorities: [(0, 4)].into(),
        files,
    })
    .unwrap();
    assert_eq!(one.confirm().len(), 1);
    one.report(status());
    assert_eq!(
        (one.confirm(), priorities(&one)),
        (vec![], vec![4, 0, 4, 4])
    );
    // Chosen before there was a list: then nothing is decided for the user
    let mut one = magnet();
    one.report(status());
    assert_eq!(
        (one.confirm(), priorities(&one)),
        (vec![], vec![1, 0, 1, 1])
    );
}

/// A task without peers goes on while another one uses its slot.
#[test]
fn a_torrent_without_a_slot_runs_on() {
    let mut one = magnet();
    one.decide(Grant::Run { slot: false });
    assert_eq!((one.state(), one.confirm()), ("metadata", vec![]));
    assert!(
        !one.open
            .iter()
            .any(|action| matches!(action, Action::Start { .. }))
    );
    assert_eq!(one.task.hash, HASH);
}
