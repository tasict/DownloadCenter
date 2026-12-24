//! Who may change a task in which state: a test for every command, with every
//! state.

use std::collections::BTreeMap;

use dcd_engine::{Command as Asked, State as EngineState, Status};

use super::driver::{BACK, GONE, HASH, One, active, metadata, pause, resume, seeding};
use super::findings::rows;
use crate::error::Error;
use crate::state::Kind;
use crate::step::{Answer, Command, Event};
use crate::watch::NoSearch;

const STATES: [&str; 9] = [
    "queued",
    "metadata",
    "downloading",
    "checking",
    "paused",
    "seeding",
    "moving",
    "done",
    "error",
];

/// What a command does to a torrent in every state: the state it is in then,
/// the events, and whether the engine heard of it.
fn torrents(command: impl Fn() -> Command) -> Vec<(&'static str, String)> {
    let effect = |state| {
        let mut one = One::at(state, Kind::Bt);
        one.requests();
        let answer = one.command(command());
        let shown = match answer {
            Ok(_) => {
                let asked = one
                    .requests()
                    .iter()
                    .map(|(_, asked)| name(asked))
                    .collect::<Vec<_>>();
                [one.state(), &one.events(), &asked.join(",")].join(" ")
            }
            Err(error) => {
                assert_eq!((one.state(), one.events().as_str()), (state, ""));
                assert_eq!(one.requests(), []);
                error.code().to_owned()
            }
        };
        (state, shown.trim_end().to_owned())
    };
    STATES.map(effect).to_vec()
}

fn name(command: &Asked) -> String {
    let text = format!("{command:?}");
    text.split([' ', '(']).next().unwrap().to_owned()
}

fn expect(command: impl Fn() -> Command, expected: [&str; 9]) {
    let expected: Vec<_> = STATES
        .iter()
        .copied()
        .zip(expected.map(str::to_owned))
        .collect();
    assert_eq!(torrents(&command), expected, "{:?}", command());
}

#[test]
fn pausing() {
    expect(
        pause,
        [
            "paused task.paused",
            "paused task.paused Pause",
            "paused task.paused Pause",
            "paused task.paused Pause",
            "paused task.paused",
            "paused task.paused Pause",
            // What is over, or moves, is left alone, and that is no error
            "moving",
            "done",
            "error",
        ],
    );
}

#[test]
fn going_on() {
    expect(
        resume,
        [
            "queued",
            "metadata",
            "downloading",
            "checking",
            // It runs when the scheduler says so
            "queued task.resumed",
            "seeding",
            "moving",
            "done",
            "queued  Remove",
        ],
    );
}

#[test]
fn trying_again() {
    let same = STATES.map(|state| {
        if state == "error" {
            "queued  Remove"
        } else {
            state
        }
    });
    expect(|| Command::Retry, same);
}

#[test]
fn removing() {
    let removed = |state: &str| format!("{state} task.removed Remove");
    let expected = STATES.map(|state| match state {
        "moving" => "task_moving".to_owned(),
        // Also what is done: the engine may have kept something of it
        state => removed(state),
    });
    expect(
        || Command::Remove { delete_data: false },
        std::array::from_fn(|at| expected[at].as_str()),
    );
    // A second time it is not there any more, whatever is asked
    let mut one = One::at("queued", Kind::Bt);
    one.command(Command::Remove { delete_data: false }).unwrap();
    for command in [
        pause(),
        resume(),
        Command::Remove { delete_data: true },
        Command::Retry,
    ] {
        assert_eq!(one.command(command), Err(Error::NotFound));
    }
    assert!(!one.task.options.data_deleted);
}

#[test]
fn choosing_files() {
    let choose = || Command::SetFiles {
        priorities: BTreeMap::from([(1, 0)]),
        files: rows(&[1, 1]),
    };
    expect(
        choose,
        [
            "queued  SetFiles",
            // Only written down, as before
            "metadata",
            "downloading  SetFiles",
            "checking  SetFiles",
            "paused  SetFiles",
            // Seeded again, and reported again, once it has what was chosen
            "downloading  SetFiles",
            "moving  SetFiles",
            // Nothing would download them
            "unsupported",
            "error  SetFiles",
        ],
    );
    let mut one = One::at("done", Kind::Bt);
    let same = Command::SetFiles {
        priorities: BTreeMap::from([(1, 1)]),
        files: rows(&[1, 1]),
    };
    assert_eq!(one.command(same), Ok(Answer::Done), "nothing changes");
    let none = Command::SetFiles {
        priorities: BTreeMap::from([(0, 0)]),
        files: rows(&[1, 0]),
    };
    assert_eq!(
        One::at("queued", Kind::Bt).command(none),
        Err(Error::NothingSelected)
    );
    assert_eq!(
        One::at("queued", Kind::Http).command(choose()),
        Err(Error::Unsupported)
    );
}

#[test]
fn limits_order_and_automatic_removal_work_in_every_state() {
    let same = STATES;
    expect(|| Command::SetPosition(9), same);
    expect(|| Command::SetAutoRemove("completed".into()), same);
    expect(|| Command::SetLimits { down: 1000, up: 0 }, same);
    expect(|| Command::SetAutoRemove("soon".into()), ["failed"; 9]);
    let mut one = One::at("moving", Kind::Http);
    one.command(Command::SetPosition(9)).unwrap();
    one.command(Command::SetLimits { down: 1000, up: 5 })
        .unwrap();
    one.command(Command::SetAutoRemove("completed".into()))
        .unwrap();
    let options = &one.task.options;
    assert_eq!(
        (one.task.position, options.max_down, options.max_up),
        (9, 1000, 5)
    );
    assert_eq!(one.task.auto_remove.name(), "completed");
}

#[test]
fn downloading_in_order() {
    let told = STATES.map(|state| match state {
        "done" => state.to_owned(),
        _ => format!("{state}  SetSequential"),
    });
    expect(
        || Command::SetSequential(true),
        std::array::from_fn(|at| told[at].as_str()),
    );
    let mut one = One::at("queued", Kind::Http);
    assert_eq!(
        one.command(Command::SetSequential(true)),
        Err(Error::Unsupported)
    );
}

#[test]
fn proxies_and_certificates_are_for_urls() {
    for (command, line) in [
        (Command::SetProxy("none".into()), "Proxy setting changed"),
        (
            Command::SkipCertificateCheck(true),
            "Certificate check turned off for this task",
        ),
    ] {
        expect(|| command.clone(), ["unsupported"; 9]);
        for (state, after, asked) in [
            // It connects again, from where it is
            ("queued", "queued", "Remove"),
            ("downloading", "downloading", "Remove"),
            ("paused", "paused", "Remove"),
            // For the next time
            ("moving", "moving", ""),
            ("done", "done", ""),
            ("error", "queued", "Remove"),
        ] {
            let mut one = One::at(state, Kind::Http);
            one.command(command.clone()).unwrap();
            let requests: Vec<_> = one
                .requests()
                .iter()
                .map(|(_, asked)| name(asked))
                .collect();
            assert_eq!(
                (one.state(), requests.join(",").as_str()),
                (after, asked),
                "{state}"
            );
            assert_eq!(
                one.logged(line),
                usize::from(!matches!(state, "moving" | "done")).max(1)
            );
        }
        // The same again changes nothing
        let mut one = One::at("downloading", Kind::Http);
        one.command(command.clone()).unwrap();
        one.confirm();
        one.enter();
        one.confirm();
        one.log.clear();
        one.command(command).unwrap();
        assert_eq!((one.requests(), one.log.len()), (vec![], 0));
    }
}

#[test]
fn adding_trackers() {
    let add = || Command::AddTrackers {
        manual: vec!["udp://new.example:1/announce".into()],
        public: Vec::new(),
        guard: false,
    };
    let told = STATES.map(|state| match state {
        "done" => state.to_owned(),
        _ => format!("{state}  AddTrackers"),
    });
    expect(add, std::array::from_fn(|at| told[at].as_str()));
    assert_eq!(
        One::at("queued", Kind::Http).command(add()),
        Err(Error::Unsupported)
    );
    let mut one = One::at("queued", Kind::Bt);
    one.private = true;
    assert_eq!(one.command(add()), Err(Error::PrivateTrackers));
}

#[test]
fn merging_another_link_of_the_same_torrent() {
    let merge = || Command::Merge {
        source: "magnet".into(),
        trackers: vec!["udp://new.example:1/announce".into()],
        guard: false,
    };
    let told = STATES.map(|state| match state {
        "done" => "done task.merged".to_owned(),
        _ => format!("{state} task.merged AddTrackers"),
    });
    expect(merge, std::array::from_fn(|at| told[at].as_str()));
    // Known trackers are none that were added
    let mut one = One::at("queued", Kind::Bt);
    one.command(merge()).unwrap();
    one.requests();
    one.command(merge()).unwrap();
    assert_eq!(one.requests(), []);
    assert_eq!(
        one.logged("Merged another source of the same torrent (0 trackers added)"),
        1
    );
}

#[test]
fn looking_for_peers() {
    for (state, expected) in [
        ("queued", Some(NoSearch::NotRunning)),
        ("metadata", None),
        ("downloading", None),
        ("paused", Some(NoSearch::NotRunning)),
        ("seeding", None),
        ("done", Some(NoSearch::NotRunning)),
        ("error", Some(NoSearch::NotRunning)),
    ] {
        let mut one = One::at(state, Kind::Bt);
        let answer = one.command(Command::FindPeers).unwrap();
        match expected {
            Some(why) => assert_eq!(answer, Answer::NoSearch(why), "{state}"),
            None => {
                let (ticket, asked) = one.requests().remove(0);
                assert_eq!(
                    (answer, asked),
                    (Answer::Asked(ticket), Asked::RefreshPeers)
                );
            }
        }
    }
    let mut one = One::at("queued", Kind::Http);
    assert_eq!(one.command(Command::FindPeers), Err(Error::Unsupported));
}

#[test]
fn switching_to_another_source() {
    let mut one = One::at("downloading", Kind::Bt);
    let switch = Command::SwitchSource {
        from: HASH.into(),
        to: "2222".into(),
    };
    one.command(switch).unwrap();
    assert_eq!(one.events(), "task.source_switched");
    assert_eq!(one.confirm(), [GONE]);
    assert!(one.task.options.check);
    one.enter();
}

/// The engine only changes figures of a task that is over, and nothing at all
/// of one that is not there any more.
#[test]
fn what_the_engine_may_change() {
    let mut one = One::at("error", Kind::Http);
    one.report(Status {
        down_rate: 9,
        ..active(200, 20)
    });
    assert_eq!(
        (one.state(), one.task.done, one.task.live.down_rate),
        ("error", 20, 0)
    );
    for status in [active(200, 20), metadata(), seeding()] {
        for state in ["done", "moving"] {
            let mut one = One::at(state, Kind::Http);
            let before = one.task.clone();
            one.report(status.clone());
            assert_eq!(one.task, before);
        }
        let mut one = One::at("downloading", Kind::Http);
        one.command(Command::Remove { delete_data: false }).unwrap();
        let before = one.task.clone();
        one.report(status.clone());
        assert_eq!(one.task, before);
    }
    // One that is held changes its figures, too, and not its state
    for state in ["queued", "paused"] {
        let mut one = One::at(state, Kind::Bt);
        for status in [active(200, 20), metadata(), seeding()] {
            one.report(status);
            assert_eq!(one.state(), state);
        }
    }
    let mut one = One::at("paused", Kind::Http);
    one.report(Status {
        state: EngineState::Paused,
        ..active(200, 30)
    });
    assert_eq!((one.state(), one.task.done), ("paused", 30));
}

/// The settings say what is told to the engine, whatever the state is.
#[test]
fn what_new_settings_change() {
    let mut one = One::at("seeding", Kind::Bt);
    one.hear(Event::Settings { seeding: false });
    assert_eq!(one.confirm(), []);
    one.hear(Event::Settings { seeding: true });
    assert_eq!(
        one.confirm(),
        [Asked::SetSeeding {
            ratio: 1.5,
            minutes: 0
        }]
    );
    // A URL goes on over the new proxy, and one that has the right one is left
    // alone
    let mut one = One::at("downloading", Kind::Http);
    one.hear(Event::Settings { seeding: true });
    assert_eq!(one.confirm(), []);
    super::findings::use_proxy(&mut one);
    one.hear(Event::Settings { seeding: false });
    assert_eq!((one.state(), one.confirm()), ("downloading", vec![BACK]));
    one.enter();
    assert_eq!(one.task.live.proxy, "http://proxy.example:3128");
}
