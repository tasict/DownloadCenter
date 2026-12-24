//! What went wrong in the 1.x daemon, and two long stories.

use std::collections::BTreeMap;
use std::sync::Arc;

use dcd_engine::{Command as Asked, Error as EngineError, State as EngineState, Status};
use dcd_net::{Profile, ProxyKind};
use dcd_store::FileRow;

use super::driver::{
    BACK, DOWNLOAD, GONE, HASH, One, WORK, active, failed, handed, pause, resume, seeding,
};
use super::{NOW, at};
use crate::event::Notice;
use crate::plan::{Carry, KindRules, Rules, plan};
use crate::queue::{Near, move_near};
use crate::state::{Grant, Hold, Kind, Leaving, Link, State, Ticket, Wait};
use crate::step::{Answer, Command, Event, Job, Outcome, Places, Save};
use crate::task::{AutoRemove, Removal, Task};
use crate::timetable::{Mode, Phase};
use crate::watches::Presence;

/// Files of 10 bytes each, with these priorities.
pub fn rows(priorities: &[i64]) -> Arc<[FileRow]> {
    let row = |(index, priority): (usize, &i64)| FileRow {
        index: index as i64,
        path: format!("movie/{index}.bin"),
        size: 10,
        done: 0,
        priority: *priority,
    };
    priorities.iter().enumerate().map(row).collect()
}

/// Chooses a file of a torrent that has only the other one.
pub fn add_file(one: &mut One) {
    let priorities = BTreeMap::from([(1, 1)]);
    one.task.size = 10;
    one.task.done = 10;
    one.command(Command::SetFiles {
        priorities,
        files: rows(&[1, 0]),
    })
    .unwrap();
    let asked = Asked::SetFiles {
        select: vec![0, 1],
        priorities: BTreeMap::from([(0, 1), (1, 1)]),
    };
    assert_eq!(one.confirm(), [asked]);
}

/// What was chosen later has arrived where the rest is.
fn it_follows(one: &mut One) {
    let (ticket, job) = one.job();
    assert_eq!(job, Job::HandOver { was_begun: false });
    one.done(ticket, Outcome::HandedOver(Ok(handed("movie"))));
}

pub fn use_proxy(one: &mut One) {
    one.proxies.profiles = vec![Profile {
        id: "a".into(),
        name: String::new(),
        kind: ProxyKind::Http,
        host: "proxy.example".into(),
        port: 3128,
        user: String::new(),
        password: String::new(),
        sites: String::new(),
        no_proxy: String::new(),
        for_users: true,
    }];
    one.proxies.default = "a".into();
}

/// Into the engine, and downloading.
fn start(one: &mut One, status: Status) {
    one.enter();
    one.run();
    one.confirm();
    one.report(status);
}

/// A long download used up its tries over the weeks, and the
/// next interruption was its end.
#[test]
fn progress_gives_all_tries_back() {
    const MIB: i64 = 1 << 20;
    let mut one = One::at("downloading", Kind::Http);
    one.report(active(1000 * MIB, 10));
    let fail = |one: &mut One| {
        one.report(Status {
            state: EngineState::Error,
            error_code: "6".into(),
            ..active(1000 * MIB, one.task.done)
        });
        one.confirm();
        let retry = one.task.options.retry_at - at(one.seconds).unix;
        one.wait(retry.max(0));
    };
    for round in 1..50 {
        for _ in 0..6 {
            fail(&mut one);
            assert_eq!(one.state(), "queued");
            // The first bytes again are none that were missing
            start(&mut one, active(1000 * MIB, (round - 1) * MIB + 20));
        }
        assert_eq!(one.task.options.auto_retries, 6);
        one.report(active(1000 * MIB, round * MIB + 20));
        assert_eq!(one.task.options.auto_retries, 0);
    }
    for _ in 0..6 {
        fail(&mut one);
        start(&mut one, active(1000 * MIB, 49 * MIB + 20));
    }
    fail(&mut one);
    assert_eq!(one.state(), "error", "without progress there is an end");
    // The same for links that expire
    let mut one = One::at("downloading", Kind::Http);
    one.task.options.hoster = "example".into();
    one.task.options.direct = "https://cdn.example/1".into();
    one.task.options.retries = 3;
    one.task.failed_at = 10;
    one.report(active(1000 * MIB, 2 * MIB));
    assert_eq!(one.task.options.retries, 0);
    // What was there before a restart is no progress either
    let mut row = one.task.row();
    row.options = row.options.replace("{", r#"{"auto_retries":4,"#);
    one.task = Task::from_row(row, None);
    one.hear(Event::Up(Some(Box::new(active(1000 * MIB, 2 * MIB)))));
    assert_eq!(one.task.options.auto_retries, 4);
}

/// A failed task that was paused became a paused one that had
/// forgotten why it failed, and failed again when it went on.
#[test]
fn a_failed_task_stays_failed_when_it_is_paused() {
    let mut one = One::at("error", Kind::Http);
    let before = one.task.clone();
    assert_eq!(one.command(pause()), Ok(Answer::Done));
    assert_eq!(one.task, before);
    assert_eq!((one.events().as_str(), one.save), ("", Save::Later));
    one.report(failed("3", ""));
    assert_eq!((one.state(), one.events().as_str()), ("error", ""));
}

/// Speeds stayed while the engine was away, and a check went
/// on being shown for a task that was out of its turn.
#[test]
fn nothing_moves_while_the_engine_is_away() {
    for (state, kind) in [
        ("downloading", Kind::Http),
        ("seeding", Kind::Bt),
        ("checking", Kind::Bt),
    ] {
        let mut one = One::at(state, kind);
        one.task.live.down_rate = 5;
        one.task.live.up_rate = 6;
        one.hear(Event::Down);
        assert_eq!((one.task.live.down_rate, one.task.live.up_rate), (0, 0));
        // Its state is as it was, and it is not added anew
        assert_eq!((one.state(), one.events().as_str()), (state, ""));
        assert!(!one.has_job() && one.requests().is_empty());
    }
    // Whoever heard that it is gone hears that it is back
    let mut engine = Presence::default();
    assert_eq!(engine.lost("libtorrent", "restart", true), None);
    assert_eq!(engine.back("libtorrent"), None);
    let down = engine.lost("libtorrent", "crash", false);
    assert_eq!(down.unwrap().name(), "engine.down");
    // It is started again for new settings before it was back
    assert_eq!(engine.lost("libtorrent", "crash", false), None);
    assert_eq!(engine.lost("libtorrent", "restart", true), None);
    assert_eq!(engine.back("libtorrent").unwrap().name(), "engine.up");
    assert_eq!(engine.back("libtorrent"), None);
}

/// While the engine checked data at the destination, or a link
/// was looked up, all of it was asked for again every second.
#[test]
fn what_takes_long_is_asked_for_once() {
    let mut one = One::new(Kind::Bt);
    one.task.options.adopt_from = DOWNLOAD.into();
    one.hear(Event::Due);
    let (ticket, _) = one.job();
    let places = Places {
        work_dir: WORK.into(),
        take_over: true,
        ..one.task.places()
    };
    one.done(ticket, Outcome::Prepared(Ok(places)));
    for _ in 0..100 {
        one.wait(60);
        one.run();
    }
    assert_eq!(one.job().1, Job::TakeOver);
    assert_eq!(one.open, []);
    assert_eq!(
        one.logged("Checking the files already in the destination folder"),
        1
    );
    assert_eq!(one.task.waits_for(NOW), Some(Wait::Adoption));
    assert!(!one.task.is_scheduled(NOW), "it is in nobody's way");

    let mut one = One::new(Kind::Http);
    one.task.options.hoster = "example".into();
    for _ in 0..100 {
        one.wait(60);
    }
    assert_eq!(one.job().1, Job::Resolve);
    assert_eq!(one.open, []);
}

/// Files that were chosen after seeding had ended were only
/// written down, and a status from before the choice ended it at once.
#[test]
fn files_added_to_a_complete_torrent_are_downloaded() {
    let mut one = One::at("done", Kind::Bt);
    one.task.finished_at = NOW;
    let before = one.task.clone();
    let choice = Command::SetFiles {
        priorities: BTreeMap::from([(1, 1)]),
        files: rows(&[1, 0]),
    };
    assert_eq!(one.command(choice).unwrap_err().code(), "unsupported");
    assert_eq!(one.task, before);

    let mut one = One::at("seeding", Kind::Bt);
    let seen = Ticket(one.next.0 - 1);
    add_file(&mut one);
    // From before, and what the engine says until it has counted
    let old = Status {
        total: 10,
        completed: 10,
        ..seeding()
    };
    one.hear(Event::Report {
        seen,
        status: Box::new(old.clone()),
    });
    assert_eq!((one.state(), one.events().as_str()), ("downloading", ""));
    one.report(old);
    assert_eq!((one.state(), one.events().as_str()), ("downloading", ""));
    one.report(active(20, 10));
    assert_eq!(one.state(), "downloading");
    one.report(Status {
        total: 20,
        completed: 20,
        ..seeding()
    });
    it_follows(&mut one);
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("seeding", "task.completed")
    );
}

/// While it was paused, and it goes on before the engine has counted them: it
/// needs a slot for downloading, not one for seeding.
#[test]
fn files_added_during_a_pause_are_downloaded() {
    let mut one = One::at("seeding", Kind::Bt);
    one.command(pause()).unwrap();
    one.confirm();
    add_file(&mut one);
    one.report(Status {
        state: EngineState::Paused,
        total: 10,
        completed: 10,
        ..seeding()
    });
    one.command(resume()).unwrap();
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("queued", "task.paused,task.resumed")
    );
    one.run();
    one.confirm();
    one.report(active(20, 10));
    assert_eq!(one.state(), "downloading");
    one.report(Status {
        total: 20,
        completed: 20,
        ..seeding()
    });
    it_follows(&mut one);
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("seeding", "task.completed")
    );
}

/// The same while the data is being handed over: it was seeding, and a task
/// that removes itself when it is complete went without them.
#[test]
fn files_added_during_the_hand_over_are_downloaded() {
    let mut one = One::at("moving", Kind::Bt);
    one.task.auto_remove = AutoRemove::Completed;
    add_file(&mut one);
    it_follows(&mut one);
    // What was there is reported, as before
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("downloading", "task.completed")
    );
    assert_eq!(one.task.data_path, format!("{DOWNLOAD}/movie"));
    one.wait(60);
    assert!(!one.task.is_removed());
    one.report(Status {
        total: 20,
        completed: 20,
        ..seeding()
    });
    it_follows(&mut one);
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("seeding", "task.completed")
    );
    one.wait(1);
    assert_eq!(
        (one.task.is_removed(), one.events().as_str()),
        (true, "task.removed")
    );
}

/// Files were chosen while the engine was away, and the daemon ended before it
/// was back: the choice was stored, and the engine never heard of it.
#[test]
fn the_engine_hears_of_a_choice_after_a_restart() {
    let mut one = One::at("seeding", Kind::Bt);
    one.engine = None;
    one.hear(Event::Down);
    (one.task.size, one.task.done, one.task.files_total) = (10, 10, 2);
    let priorities = BTreeMap::from([(1, 3)]);
    one.command(Command::SetFiles {
        priorities,
        files: rows(&[1, 0]),
    })
    .unwrap();
    one.task = Task::from_row(one.task.row(), None);
    // Nothing that happens before the engine is back makes it forget that
    one.hear(Event::Due);
    one.task = Task::from_row(one.task.row(), None);
    one.engine = Some(super::driver::caps());
    let old = Status {
        total: 10,
        completed: 10,
        ..seeding()
    };
    one.hear(Event::Up(Some(Box::new(old.clone()))));
    let choice = Asked::SetFiles {
        select: vec![0, 1],
        priorities: BTreeMap::from([(0, 1), (1, 3)]),
    };
    assert!(one.confirm().contains(&choice));
    one.report(Status {
        total: 20,
        completed: 10,
        ..active(20, 10)
    });
    assert_eq!(one.state(), "downloading");
    // It knows now: the next start tells it nothing
    one.task = Task::from_row(one.task.row(), None);
    one.hear(Event::Up(Some(Box::new(active(20, 11)))));
    assert!(!one.confirm().contains(&choice));

    // A priority for one file is no choice: the others stay
    let mut one = One::at("downloading", Kind::Bt);
    one.task.options.priorities = [("1".to_owned(), 7)].into();
    one.task.files_total = 2;
    one.engine = None;
    one.hear(Event::Down);
    one.command(Command::SetSequential(true)).unwrap();
    one.task = Task::from_row(one.task.row(), None);
    one.engine = Some(super::driver::caps());
    one.hear(Event::Up(Some(Box::new(active(20, 11)))));
    let asked = one.confirm();
    assert!(asked.contains(&Asked::SetSequential(true)), "{asked:?}");
    assert!(
        !asked
            .iter()
            .any(|asked| matches!(asked, Asked::SetFiles { .. })),
        "{asked:?}"
    );
}

/// The engine heard of the choice and has not counted the new file yet when the
/// daemon starts again. What it had before is no news.
#[test]
fn a_choice_is_waited_for_after_a_restart() {
    let mut one = One::at("seeding", Kind::Bt);
    (one.task.size, one.task.done, one.task.files_total) = (10, 10, 2);
    let priorities = BTreeMap::from([(1, 1)]);
    one.command(Command::SetFiles {
        priorities,
        files: rows(&[1, 0]),
    })
    .unwrap();
    one.confirm();
    let old = || Status {
        total: 10,
        completed: 10,
        ..seeding()
    };
    one.report(old());
    one.events();
    one.task = Task::from_row(one.task.row(), None);
    one.hear(Event::Up(Some(Box::new(old()))));
    one.confirm();
    one.report(old());
    assert_eq!((one.state(), one.events().as_str()), ("downloading", ""));
    one.report(active(20, 15));
    one.report(Status {
        total: 20,
        completed: 20,
        ..seeding()
    });
    it_follows(&mut one);
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("seeding", "task.completed")
    );
    assert!(!one.task.row().options.contains("wanted"));
}

/// The engine is away while the data is handed over, and other files are chosen
/// then. Handing it over again would give the user a second copy of it.
#[test]
fn data_that_has_arrived_is_not_handed_over_again() {
    let mut one = One::at("moving", Kind::Bt);
    let (ticket, _) = one.job();
    one.engine = None;
    one.hear(Event::Down);
    let priorities = BTreeMap::from([(1, 1)]);
    one.command(Command::SetFiles {
        priorities,
        files: rows(&[1, 0]),
    })
    .unwrap();
    one.done(ticket, Outcome::HandedOver(Ok(handed("movie"))));
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("downloading", "task.completed")
    );
    one.engine = Some(super::driver::caps());
    let has = |completed| Status {
        total: 200,
        completed,
        ..active(200, 100)
    };
    one.hear(Event::Up(Some(Box::new(has(100)))));
    let asked = one.confirm();
    let of_files = |asked: &Asked| matches!(asked, Asked::SetFiles { .. });
    assert!(asked.iter().any(of_files), "{asked:?}");
    one.report(has(150));
    assert!(!one.has_job());
    // Only what is new
    one.report(Status {
        total: 200,
        completed: 200,
        ..seeding()
    });
    assert_eq!(one.job().1, Job::HandOver { was_begun: false });
}

/// A task that is complete does not say so again after a
/// pause, a restart of the engine or one of the daemon.
#[test]
fn completion_is_told_once() {
    let mut one = One::at("seeding", Kind::Bt);
    one.command(pause()).unwrap();
    one.command(resume()).unwrap();
    one.run();
    one.confirm();
    one.report(seeding());
    one.hear(Event::Down);
    one.hear(Event::Up(None));
    one.enter();
    one.run();
    one.confirm();
    one.report(Status {
        verifying: true,
        ..active(100, 50)
    });
    assert_eq!(one.state(), "checking");
    one.report(active(100, 100));
    one.report(seeding());
    assert_eq!(one.state(), "seeding");
    one.task = Task::from_row(one.task.row(), None);
    one.hear(Event::Up(Some(Box::new(seeding()))));
    one.report(seeding());
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("seeding", "task.paused,task.resumed")
    );
}

/// A torrent that was added while its engine started again had
/// failed for good.
#[test]
fn an_engine_that_is_not_there_is_no_failure() {
    for kind in Kind::ALL {
        let mut one = One::new(kind);
        let ticket = one.prepare();
        one.done(ticket, Outcome::Added(Err(EngineError::Unreachable)));
        assert_eq!((one.state(), one.events().as_str()), ("queued", ""));
        assert_eq!(one.task.waits_for(NOW), Some(Wait::Engine));
        one.engine = None;
        one.hear(Event::Down);
        one.wait(3600);
        assert_eq!(one.open, []);
        one.engine = Some(super::driver::caps());
        one.hear(Event::Up(None));
        start(&mut one, active(100, 1));
        assert_eq!(
            (one.state(), one.events().as_str()),
            ("downloading", "task.started")
        );
        // It got the request and could not say so
        let mut one = One::new(kind);
        one.prepare();
        one.engine = None;
        one.hear(Event::Down);
        assert_eq!(one.task.link, Link::Out);
    }
    // Even when nobody says that the connection is lost, it is not asked all
    // the time
    let mut one = One::new(Kind::Bt);
    let ticket = one.prepare();
    one.done(ticket, Outcome::Added(Err(EngineError::Unreachable)));
    assert!(!one.has_job());
    one.wait(1);
    assert!(one.has_job());
}

/// An engine that took a task and was lost before it could say so went on with
/// it for ever when the task was removed meanwhile.
#[test]
fn an_engine_drops_what_nobody_heard_it_took() {
    let has_it = || Event::Up(Some(Box::new(active(100, 1))));
    for kind in Kind::ALL {
        for restarted in [false, true] {
            let mut one = One::new(kind);
            one.prepare();
            one.engine = None;
            one.hear(Event::Down);
            if restarted {
                one.task = Task::from_row(one.task.row(), None);
            }
            // Removed while it is away, with its data
            let mut removed = copy(&one);
            removed
                .command(Command::Remove { delete_data: false })
                .unwrap();
            assert_eq!(removed.job().1, Job::CleanUp);
            removed.engine = Some(super::driver::caps());
            removed.hear(has_it());
            // For a torrent that was asked for, and stored, when it was removed
            let is_asked_now = kind != Kind::Bt;
            assert_eq!(removed.save == Save::Now, is_asked_now);
            assert_eq!(removed.confirm(), [GONE]);
            assert_eq!(removed.task.link, Link::Out);
            assert!(!removed.has_job());
            // Wanted: it is given to the engine again, as it is now
            one.engine = Some(super::driver::caps());
            one.hear(has_it());
            assert!(!one.has_job());
            assert_eq!(one.confirm(), [BACK]);
            start(&mut one, active(100, 1));
            assert_eq!(
                (one.state(), one.events().as_str()),
                ("downloading", "task.started")
            );
        }
    }
}

/// The engine is lost while it takes a task that is no longer to be added like
/// that. What it has to forget then is written down, or nobody would ask.
#[test]
fn a_removal_that_is_owed_is_stored() {
    let mut one = One::new(Kind::Http);
    one.prepare();
    one.command(Command::SkipCertificateCheck(true)).unwrap();
    one.engine = None;
    one.hear(Event::Down);
    assert!(matches!(one.task.link, Link::Leaving(_)));
    assert_eq!(one.save, Save::Now);
    assert_eq!(one.confirm(), [BACK]);
}

/// The daemon ends before everything is deleted that a removed task leaves
/// behind. Nobody would ever delete the rest.
#[test]
fn what_a_removed_task_leaves_is_deleted_after_a_restart() {
    for (state, kind) in [
        ("downloading", Kind::Bt),
        ("seeding", Kind::Bt),
        ("done", Kind::Http),
    ] {
        let mut one = One::at(state, kind);
        one.command(Command::Remove { delete_data: true }).unwrap();
        assert_eq!(one.save, Save::First);
        // It ended before the engine answered, or while it deleted
        for answered in [false, true] {
            if answered {
                one.confirm();
                assert_eq!(one.job().1, Job::CleanUp);
            }
            let owed = match one.task.link.clone() {
                Link::Leaving(leaving) => Some(Leaving {
                    ticket: Ticket(90),
                    ..leaving
                }),
                _ => None,
            };
            let mut again = copy(&one);
            again.engine = None;
            again.task = Task::from_row(one.task.row(), owed);
            assert_eq!(again.task.due_in(at(again.seconds), false), Some(0));
            again.hear(Event::Due);
            assert_eq!(again.task.due_in(at(again.seconds), false), None);
            let (ticket, job) = again.job();
            assert_eq!((job, again.save), (Job::CleanUp, Save::First));
            assert!(again.task.options.data_deleted);
            again.done(ticket, Outcome::CleanedUp);
            assert_eq!(again.events(), "");
            // Nothing is left to do, and the next start knows that
            again.task = Task::from_row(again.task.row(), None);
            assert_eq!(again.task.removal, Removal::Gone);
            assert_eq!(again.task.due_in(at(again.seconds), true), None);
        }
    }

    // Brought back while it is deleted: whatever is left is checked
    let mut one = One::at("downloading", Kind::Bt);
    one.command(Command::Remove { delete_data: false }).unwrap();
    one.confirm();
    one.command(Command::Undo).unwrap();
    let back = Task::from_row(one.task.row(), None);
    assert_eq!(back.removal, Removal::None);
    assert!(back.options.check && !back.options.cleanup);
}

/// The database of an older version may still name what the engine called a
/// task that was removed.
#[test]
fn an_engine_drops_what_was_removed_before_the_start() {
    let mut one = One::at("seeding", Kind::Bt);
    let row = dcd_store::TaskRow {
        removed_at: NOW,
        ..one.task.row()
    };
    assert!(!row.engine_ref.is_empty());
    one.task = Task::from_row(row, None);
    one.hear(Event::Up(Some(Box::new(seeding()))));
    assert_eq!(one.confirm(), [GONE]);
    assert_eq!(one.task.link, Link::Out);
    assert!(!one.has_job());
}

/// The engine of a torrent restarts while its data is being handed over, and
/// the user removes it.
#[test]
fn a_torrent_is_removed_while_it_is_handed_over_and_its_engine_is_gone() {
    let mut one = One::at("moving", Kind::Bt);
    let remove = Command::Remove { delete_data: true };
    // Where the data goes was stored before anything was done
    assert_eq!(one.task.row().state, "moving");
    assert!(
        one.task
            .row()
            .options
            .contains(r#""move_dst":"/share/Download""#)
    );
    let (ticket, _) = one.job();
    one.engine = None;
    one.hear(Event::Down);
    // It would delete the half of it: it is not removed now, as before
    assert_eq!(
        one.command(remove.clone()).unwrap_err().code(),
        "task_moving"
    );
    assert_eq!((one.state(), one.events().as_str()), ("moving", ""));
    // It arrives before the engine is back, or after that, whether the engine
    // still has the torrent or not
    let is_there = Outcome::HandedOver(Ok(handed("movie")));
    let mut away = copy(&one);
    away.done(ticket, is_there.clone());
    away.engine = Some(super::driver::caps());
    away.hear(Event::Up(Some(Box::new(seeding()))));
    one.engine = Some(super::driver::caps());
    let mut has_it = copy(&one);
    has_it.hear(Event::Up(Some(Box::new(seeding()))));
    assert_eq!(has_it.state(), "moving");
    has_it.done(ticket, is_there.clone());
    let mut forgotten = copy(&one);
    forgotten.hear(Event::Up(None));
    assert!(!forgotten.has_job());
    forgotten.done(ticket, is_there);
    forgotten.enter();
    forgotten.report(seeding());
    for mut one in [away, has_it, forgotten] {
        assert_eq!(
            (one.state(), one.events().as_str()),
            ("seeding", "task.completed")
        );
        assert_eq!(one.task.data_path, format!("{DOWNLOAD}/movie"));
        // Now it can be removed, and what is deleted is where it is
        assert_eq!(one.command(remove.clone()), Ok(Answer::Done));
        assert_eq!(
            (one.events().as_str(), one.save),
            ("task.removed", Save::First)
        );
        // The engine is lost once more before it let go: it is asked again
        // for as long as it takes, and the files do not wait for that
        one.requests();
        one.engine = None;
        one.hear(Event::Down);
        assert_eq!(one.job().1, Job::CleanUp);
        let Link::Leaving(Leaving { ticket, .. }) = one.task.link else {
            panic!("{:?}", one.task.link)
        };
        one.done(ticket, Outcome::Engine(Ok(true)));
        assert_eq!(one.task.link, Link::Out);
    }
}

fn copy(one: &One) -> One {
    One {
        task: one.task.clone(),
        open: Vec::new(),
        log: Vec::new(),
        sent: Vec::new(),
        proxies: one.proxies.clone(),
        trackers: one.trackers.clone(),
        files: one.files.clone(),
        ..*one
    }
}

/// A URL fails, waits for its next try, and is paused, moved in the queue and
/// resumed meanwhile.
#[test]
fn a_task_that_waits_for_its_next_try_is_paused_moved_and_resumed() {
    let rules = Rules {
        http: KindRules {
            downloads: 1,
            ..KindRules::default()
        },
        ..Rules::default()
    };
    let phase = Phase {
        mode: Mode::Full,
        next: None,
    };
    let mut one = One::at("downloading", Kind::Http);
    one.task.position = 1;
    let mut other = One::new(Kind::Http);
    other.task.hash = "other".into();
    other.task.position = 2;
    other.enter();
    other.hold(Hold::Slot);
    one.report(failed("6", "connection reset"));
    assert_eq!(one.confirm(), [BACK]);
    let retry_at = one.task.options.retry_at;
    assert_eq!((one.state(), retry_at), ("queued", NOW + 30));
    // Its slot goes to the other one, and the scheduler has nothing to say
    // about it
    let decide = |one: &One, other: &One, seconds| {
        plan(
            &[&one.task, &other.task],
            phase,
            &rules,
            Carry::default(),
            at(seconds),
        )
        .decisions
    };
    let decisions = decide(&one, &other, 0);
    assert_eq!(decisions.len(), 1);
    assert_eq!(
        (decisions[0].0, decisions[0].1.grant),
        (1, Grant::Run { slot: true })
    );
    other.hear(Event::Decided(decisions[0].1));

    one.seconds = 10;
    one.command(pause()).unwrap();
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("paused", "task.paused")
    );
    assert_eq!(one.task.options.retry_at, retry_at);
    // Behind the other one: nothing starts and nothing stops by that
    let order = [&one.task, &other.task];
    let hash = [HASH.to_owned()];
    let near = Near {
        anchor: "other",
        after: true,
    };
    let moved = move_near(&order, &hash, near, |_| true, (Mode::Full, &rules, at(10))).unwrap();
    assert_eq!((moved.started.len(), moved.stopped.len()), (0, 0));
    let position = moved.positions[HASH];
    one.command(Command::SetPosition(position)).unwrap();
    assert!(one.task.position > 1);
    one.seconds = 20;
    one.command(resume()).unwrap();
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("queued", "task.resumed")
    );
    // Going on does not make the server answer sooner
    assert_eq!(one.task.waits_for(at(20).unix), Some(Wait::Retry(retry_at)));
    assert_eq!(one.task.due_in(at(20), true), Some(10));
    assert!(!one.has_job());
    one.wait(10);
    one.enter();
    // It is behind the other one now and waits for its slot
    other.task.position = one.task.position - 1;
    let decisions = decide(&one, &other, 30);
    assert_eq!(decisions.len(), 1);
    assert_eq!(
        (decisions[0].0, decisions[0].1.grant),
        (0, Grant::Hold(Hold::Slot))
    );
    one.hear(Event::Decided(decisions[0].1));
    assert_eq!(one.confirm(), []);
    assert_eq!(one.task.waits_for(at(30).unix), Some(Wait::Slot));
    // Until the other one is done
    other.task.state = State::Done;
    other.task.link = Link::Out;
    let decisions = decide(&one, &other, 40);
    assert_eq!(
        (decisions[0].0, decisions[0].1.grant),
        (0, Grant::Run { slot: true })
    );
    one.hear(Event::Decided(decisions[0].1));
    assert_eq!(one.confirm().last(), Some(&Asked::Resume));
    one.report(active(100, 20));
    assert_eq!((one.state(), one.events().as_str()), ("downloading", ""));
}

/// The scheduler looked at the task, and then a user paused it.
#[test]
fn a_user_has_the_last_word() {
    let mut one = One::at("queued", Kind::Http);
    one.command(pause()).unwrap();
    one.run();
    assert_eq!((one.state(), one.confirm()), ("paused", vec![]));
    assert_eq!(one.task.removal, Removal::None);
    assert_eq!(
        one.sent,
        [Notice::Paused {
            by: "alice".into(),
            minutes: 0
        }]
    );
}

/// The engine counts what a torrent uploads from when this daemon first hears
/// of it, and goes on while it cannot be reached.
#[test]
fn the_upload_adds_up_after_a_restart() {
    let uploaded = |uploaded| Status {
        uploaded,
        ..seeding()
    };
    let mut one = One::at("seeding", Kind::Bt);
    one.report(uploaded(100));
    let before = one.task.up_total;
    one.hear(Event::Down);
    one.hear(Event::Up(Some(Box::new(uploaded(130)))));
    assert_eq!(one.task.up_total, before + 30);
    for _ in 0..2 {
        one.task = Task::from_row(one.task.row(), None);
        one.hear(Event::Up(Some(Box::new(uploaded(0)))));
        one.report(uploaded(5));
    }
    assert_eq!(one.task.up_total, before + 40);
}

/// Trackers that others chose are only asked by a torrent that is kept away
/// from the NAS.
#[test]
fn the_guard_comes_before_what_was_missed() {
    let mut one = One::at("downloading", Kind::Bt);
    one.hear(Event::Down);
    let command = Command::AddTrackers {
        manual: vec![],
        public: vec!["p1".into()],
        guard: false,
    };
    one.command(command).unwrap();
    one.hear(Event::Up(Some(Box::new(active(100, 1)))));
    let asked = one.confirm();
    let guard = Asked::SetGuard(true);
    let trackers = Asked::AddTrackers {
        trackers: vec!["p1".into()],
        guard: false,
    };
    let place = |what| asked.iter().position(|asked| asked == what);
    assert!(place(&trackers).is_some(), "{asked:?}");
    assert!(place(&guard) < place(&trackers) && place(&guard).is_some());
    let guards = asked
        .iter()
        .filter(|asked| matches!(asked, Asked::SetGuard(_)));
    assert_eq!(guards.count(), 1, "{asked:?}");
}

/// A task that was to be added again is removed before the engine let go of it,
/// or goes on with another torrent. What the engine kept to go on from would
/// count for whoever adds that torrent next.
#[test]
fn nothing_is_kept_of_a_task_that_does_not_come_back() {
    let begin = || {
        let mut one = One::new(Kind::Bt);
        one.enter();
        one.run();
        one.confirm();
        one.report(active(100, 10));
        one.report(failed("6", "connection reset"));
        let [(first, BACK)] = one.requests()[..] else {
            panic!("it does not come back");
        };
        (one, first)
    };
    let remove = Command::Remove { delete_data: false };
    let switch = Command::SwitchSource {
        from: HASH.to_owned(),
        to: "2222222222222222222222222222222222222222".to_owned(),
    };
    for command in [remove, switch] {
        let (mut one, first) = begin();
        one.command(command.clone()).unwrap();
        let [(second, GONE)] = one.requests()[..] else {
            panic!("it is still to be kept after {command:?}");
        };
        // Once is enough
        one.hear(Event::Due);
        assert_eq!(one.requests(), []);
        one.done(first, Outcome::Engine(Ok(true)));
        assert!(matches!(one.task.link, Link::Leaving(_)) && !one.has_job());
        one.done(second, Outcome::Engine(Err(EngineError::NotFound)));
        assert!(!matches!(one.task.link, Link::Leaving(_)), "{command:?}");
    }
}
