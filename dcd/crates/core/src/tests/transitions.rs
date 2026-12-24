//! From one state to the next: a test for every way there is.

use dcd_engine::{Command as Asked, Error, State as EngineState, Status};

use super::driver::{
    BACK, DOWNLOAD, GONE, HASH, One, WORK, active, failed, handed, metadata, pause, resume, seeding,
};
use super::{NOW, at};
use crate::create::New;
use crate::event::Notice;
use crate::state::{Cause, FileMove, Grant, Hold, Kind, Link, Mover, State, Wait};
use crate::step::{Command, Event, Job, MoveError, Outcome, Resolved, Save, Unprepared};
use crate::task::{AutoRemove, Task};

fn complete() -> Status {
    Status {
        state: EngineState::Complete,
        ..seeding()
    }
}

const RUNS: Asked = Asked::Resume;

fn no_limits() -> Asked {
    Asked::SetLimits { down: 0, up: 0 }
}

/// The states a task is in while the engine has it and may run it.
fn in_engine() -> Vec<One> {
    let mut all: Vec<One> = ["queued", "downloading", "checking", "paused"]
        .iter()
        .flat_map(|state| [One::at(state, Kind::Http), One::at(state, Kind::Bt)])
        .collect();
    all.push(One::at("metadata", Kind::Bt));
    all.push(One::at("seeding", Kind::Bt));
    all
}

#[test]
fn a_new_task_is_queued_or_waits_for_its_file_list() {
    let new = New {
        hash: HASH.into(),
        kind: Kind::Http,
        ..New::default()
    };
    let task = Task::new(new.clone(), AutoRemove::Never, 7, NOW);
    assert_eq!(
        (task.state.name(), task.position, task.created_at),
        ("queued", 7, NOW)
    );
    assert_eq!(task.waits_for(NOW), Some(Wait::Engine));
    assert_eq!(Task::added_notice("url").name(), "task.added");
    let magnet = Task::new(
        New {
            metadata: true,
            ..new
        },
        AutoRemove::Never,
        7,
        NOW,
    );
    assert_eq!(magnet.state.name(), "metadata");
}

#[test]
fn a_task_comes_back_from_the_history_as_it_was() {
    for state in ["queued", "downloading", "paused", "error", "done"] {
        // At once, when its data is still there; while that is being deleted;
        // and after
        for stage in 0..3 {
            let mut one = One::at(state, Kind::Bt);
            let done = one.task.done;
            one.command(Command::Remove { delete_data: false }).unwrap();
            one.sent.clear();
            let clean = |one: &mut One| {
                let (ticket, job) = one.job();
                assert_eq!(job, Job::CleanUp);
                one.done(ticket, Outcome::CleanedUp);
            };
            if stage > 0 {
                one.confirm();
            }
            if stage == 2 {
                clean(&mut one);
            }
            one.seconds += 60;
            one.command(Command::Undo).unwrap();
            if stage == 1 {
                // It is not added to its engine before that is through
                assert!(one.requests().is_empty());
                clean(&mut one);
            }
            assert_eq!((one.state(), one.events().as_str()), (state, ""));
            assert!(!one.task.is_removed());
            // What is there of it is checked, unless it was all delivered
            let left = if stage == 0 || state == "done" {
                done
            } else {
                0
            };
            assert_eq!(one.task.done, left, "{state} {stage}");
            assert_eq!(
                one.task.options.check,
                state != "done" && left > 0,
                "{state} {stage}"
            );
            one.confirm();
            assert_eq!(one.has_job(), !matches!(state, "done" | "error"));
        }
        // Too late, or the data is gone: it stays in the history
        for (delete_data, seconds) in [(true, 1), (false, 61)] {
            let mut one = One::at(state, Kind::Bt);
            one.command(Command::Remove { delete_data }).unwrap();
            one.seconds += seconds;
            assert_eq!(one.command(Command::Undo).unwrap_err().code(), "not_found");
            assert!(one.task.is_removed());
        }
    }
}

/// Removed, brought back, and removed with its data, while what it left behind
/// is still being deleted.
#[test]
fn a_task_is_cleaned_up_once_at_a_time() {
    let mut one = One::at("done", Kind::Bt);
    one.command(Command::Remove { delete_data: false }).unwrap();
    assert_eq!(one.confirm(), [GONE]);
    let (first, _) = one.job();
    one.command(Command::Undo).unwrap();
    one.command(Command::Remove { delete_data: true }).unwrap();
    assert_eq!(one.events(), "task.removed,task.removed");
    assert!(!one.has_job());
    one.done(first, Outcome::CleanedUp);
    assert_eq!(one.confirm(), [GONE]);
    let (second, job) = one.job();
    assert_eq!((job, one.save), (Job::CleanUp, Save::First));
    assert!(one.task.options.data_deleted);
    one.done(second, Outcome::CleanedUp);
    assert_eq!(one.task.removal, crate::task::Removal::Gone);
}

#[test]
fn what_the_engine_does_not_have_is_added_paused() {
    for kind in Kind::ALL {
        let mut one = One::new(kind);
        one.enter();
        assert_eq!(one.state(), "queued");
        // Nothing is said to the engine before the scheduler has decided
        assert_eq!(one.confirm(), []);
        one.hold(Hold::Slot);
        assert_eq!(one.confirm(), []);
        one.run();
        assert_eq!(one.confirm(), [no_limits(), RUNS]);
    }
    // Not while it waits for its next try
    let mut one = One::new(Kind::Http);
    one.task.options.retry_at = NOW + 30;
    one.hear(Event::Due);
    assert!(!one.has_job());
    assert_eq!(one.task.due_in(at(0), true), Some(30));
    one.seconds = 30;
    assert_eq!(one.task.due_in(at(30), true), Some(0));
    // Without its engine there is nothing it could do
    assert_eq!(one.task.due_in(at(30), false), None);
    one.hear(Event::Due);
    assert!(one.has_job());
    assert_eq!(one.task.due_in(at(30), true), None);
}

#[test]
fn what_cannot_be_added_has_failed() {
    let mut one = One::new(Kind::Http);
    let ticket = one.prepare();
    let why = Error::Other("no such protocol".to_owned());
    one.done(ticket, Outcome::Added(Err(why)));
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("error", "task.failed")
    );
    assert_eq!(one.log, ["Error: no such protocol"]);
    let mut one = One::new(Kind::Bt);
    one.hear(Event::Due);
    let (ticket, _) = one.job();
    one.done(
        ticket,
        Outcome::Prepared(Err(Unprepared::Other(
            "The destination folder is read-only".into(),
        ))),
    );
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("error", "task.failed")
    );
    assert_eq!(one.task.row().error_code, "add");
}

/// Versions up to 1.3 downloaded where others can change the data.
#[test]
fn what_was_downloaded_elsewhere_is_brought_and_the_log_says_so() {
    const LINE: &str = "Moved the partly downloaded files to a private temporary folder";
    let old = "/share/Download/@DownloadCenterTemp/x";
    for (kind, work_dir, done, finished_at, lines) in [
        (Kind::Http, old, 0, 0, 1),
        (Kind::Bt, old, 40, 0, 1),
        (Kind::Bt, "", 40, 0, 1),
        (Kind::Bt, old, 100, NOW, 1),
        // They get their first folder
        (Kind::Http, "", 0, 0, 0),
        (Kind::Bt, "", 0, 0, 0),
        // The engine did not have it any more
        (Kind::Bt, WORK, 40, 0, 0),
        // It only seeds from there
        (Kind::Bt, "", 100, NOW, 0),
    ] {
        let mut one = One::new(kind);
        one.task.work_dir = work_dir.into();
        (one.task.done, one.task.finished_at) = (done, finished_at);
        one.enter();
        let what = format!("{kind:?} {work_dir} {done}");
        assert_eq!(one.logged(LINE), lines, "{what}: {:?}", one.log);
        assert_eq!(one.task.work_dir, WORK, "{what}");
    }
}

/// It had only waited in the official package, which made no folder for it.
#[test]
fn an_imported_task_without_its_folder_gets_one_of_its_own() {
    for kind in Kind::ALL {
        let mut one = One::new(kind);
        let folder = format!("/share/Download/@DownloadStationTempFiles/{HASH}");
        one.task.options.official = true;
        one.task.options.resume_file = format!("{folder}/{HASH}.fastresume");
        one.task.work_dir = folder;
        one.hear(Event::Due);
        let (ticket, _) = one.job();
        one.done(ticket, Outcome::Prepared(Err(Unprepared::NoOfficialFolder)));
        assert_eq!(
            (one.state(), one.events().as_str(), one.save),
            ("queued", "", Save::Now)
        );
        assert!(!one.task.options.official);
        assert_eq!(one.task.options.resume_file, "");
        assert_eq!(one.task.work_dir, "");
        // At once, and without the engine having heard of the old folder
        one.enter();
        assert_eq!(one.task.work_dir, WORK);
        one.run();
        one.confirm();
        one.report(active(100, 1));
        assert_eq!(one.state(), "downloading");
    }
    // One that failed because of it in 1.5.1 only has to be tried again
    let mut one = One::at("error", Kind::Http);
    one.task.options.official = true;
    one.task.work_dir = "/share/Download/@DownloadStationTempFiles/x".into();
    one.command(Command::Retry).unwrap();
    one.confirm();
    let (ticket, job) = one.job();
    assert_eq!(job, Job::Prepare);
    one.done(ticket, Outcome::Prepared(Err(Unprepared::NoOfficialFolder)));
    one.enter();
    assert_eq!((one.state(), one.task.work_dir.as_str()), ("queued", WORK));
    // For any other task that is a mistake, and nothing is tried for ever
    let mut one = One::new(Kind::Http);
    one.hear(Event::Due);
    let (ticket, _) = one.job();
    one.done(ticket, Outcome::Prepared(Err(Unprepared::NoOfficialFolder)));
    assert_eq!(one.state(), "error");
    assert!(!one.has_job());
}

#[test]
fn it_downloads_when_the_engine_does() {
    for mut one in [One::at("queued", Kind::Http), One::at("metadata", Kind::Bt)] {
        one.task.started_at = 0;
        one.run();
        one.confirm();
        one.report(active(100, 1));
        assert_eq!(
            (one.state(), one.events().as_str()),
            ("downloading", "task.started")
        );
        assert_eq!(one.task.started_at, NOW);
        // Only the first time
        one.command(pause()).unwrap();
        one.command(resume()).unwrap();
        one.run();
        one.confirm();
        one.report(active(100, 2));
        assert_eq!(one.state(), "downloading");
        assert_eq!(one.events(), "task.paused,task.resumed");
    }
    let mut one = One::at("checking", Kind::Bt);
    one.report(active(100, 1));
    assert_eq!(one.state(), "downloading");
}

#[test]
fn it_is_checked_while_the_engine_checks() {
    for mut one in in_engine() {
        let before = one.state();
        one.report(Status {
            verifying: true,
            ..active(100, 0)
        });
        let paused = before == "paused";
        assert_eq!(
            one.state(),
            if paused { "paused" } else { "checking" },
            "{before}"
        );
        assert_eq!(one.events(), "");
    }
}

#[test]
fn it_gets_its_file_list_while_the_engine_does() {
    let mut one = One::at("queued", Kind::Bt);
    one.run();
    one.confirm();
    one.report(metadata());
    assert_eq!(one.state(), "metadata");
}

#[test]
fn without_a_slot_or_in_the_pause_of_the_timetable_it_is_queued() {
    for (hold, by_timetable) in [(Hold::Slot, false), (Hold::Schedule, true)] {
        for mut one in [
            One::at("downloading", Kind::Ftp),
            One::at("metadata", Kind::Bt),
        ] {
            one.task.live.down_rate = 5;
            one.hold(hold);
            assert_eq!(one.state(), "queued");
            assert_eq!(one.task.sched_paused(), by_timetable);
            assert_eq!(one.task.live.down_rate, 0);
            assert_eq!(one.confirm(), [Asked::Pause]);
            assert_eq!(one.events(), "");
            assert!(!one.task.user_paused);
        }
    }
}

#[test]
fn a_user_pauses() {
    for mut one in in_engine() {
        let before = one.state();
        let runs = !matches!(before, "queued" | "paused");
        one.command(Command::Pause {
            minutes: 5,
            by: "bob".into(),
        })
        .unwrap();
        assert_eq!(one.state(), "paused");
        assert_eq!(one.task.wake_time, NOW + 300);
        assert_eq!(
            one.sent,
            [Notice::Paused {
                by: "bob".into(),
                minutes: 5
            }]
        );
        assert_eq!(
            one.confirm(),
            if runs { vec![Asked::Pause] } else { vec![] },
            "{before}"
        );
    }
    // Added without being started
    let mut one = One::new(Kind::Http);
    one.task.user_paused = true;
    one.enter();
    one.hold(Hold::User);
    assert_eq!((one.state(), one.events().as_str()), ("paused", ""));
}

#[test]
fn it_is_paused_for_lack_of_space() {
    for (state, paused) in [
        ("queued", true),
        ("metadata", true),
        ("downloading", true),
        ("checking", false),
        ("seeding", false),
        ("moving", false),
        ("done", false),
        ("error", false),
    ] {
        let mut one = One::at(state, Kind::Bt);
        one.hear(Event::LowSpace);
        assert_eq!(one.state(), if paused { "paused" } else { state });
        assert_eq!(one.events(), if paused { "task.paused" } else { "" });
        if paused {
            assert_eq!(one.log, ["Not enough free space; paused"]);
            // It does not go on by itself
            assert!(one.task.user_paused && one.task.wake_time == 0);
        }
    }
    // One that a user paused keeps the time it goes on at
    let mut one = One::at("queued", Kind::Http);
    one.command(Command::Pause {
        minutes: 5,
        by: "bob".into(),
    })
    .unwrap();
    one.hear(Event::LowSpace);
    assert_eq!(one.task.wake_time, NOW + 300);
}

#[test]
fn it_goes_on_after_a_pause() {
    for (from, to) in [("downloading", "queued"), ("seeding", "seeding")] {
        let mut one = One::at(from, Kind::Bt);
        one.command(pause()).unwrap();
        one.sent.clear();
        one.command(resume()).unwrap();
        assert_eq!((one.state(), one.events().as_str()), (to, "task.resumed"));
        // It was not paused: nothing to tell
        one.command(resume()).unwrap();
        assert_eq!((one.state(), one.events().as_str()), (to, ""));
        // By itself, when its time has come and not before
        one.command(Command::Pause {
            minutes: 1,
            by: "bob".into(),
        })
        .unwrap();
        one.sent.clear();
        one.seconds += 59;
        one.hear(Event::Wake);
        assert_eq!(one.state(), "paused");
        one.seconds += 1;
        one.hear(Event::Wake);
        assert_eq!(one.state(), to);
        assert_eq!(one.sent, [Notice::Resumed { by: "timer".into() }]);
        assert_eq!(one.task.wake_time, 0);
    }
}

#[test]
fn what_may_pass_is_tried_again_later() {
    let mut one = One::at("downloading", Kind::Http);
    for (tries, wait) in [30, 60, 120, 240, 480, 960].into_iter().enumerate() {
        one.report(failed("6", "connection reset"));
        assert_eq!(one.state(), "queued");
        assert_eq!(one.task.options.auto_retries, tries as i64 + 1);
        assert_eq!(one.task.options.retry_at, at(one.seconds).unix + wait);
        let retry = one.task.options.retry_at;
        assert_eq!(one.task.waits_for(at(one.seconds).unix), Some(Wait::Engine));
        assert_eq!(one.confirm(), [BACK]);
        assert_eq!(
            one.task.waits_for(at(one.seconds).unix),
            Some(Wait::Retry(retry))
        );
        assert_eq!(one.events(), "");
        let line =
            format!("Temporarily unable to download (connection reset); retrying in {wait} s");
        assert_eq!(one.log.pop(), Some(line));
        one.wait(wait - 1);
        assert!(!one.has_job());
        one.wait(1);
        one.enter();
        one.run();
        one.confirm();
        one.report(active(100, 10));
    }
    // Enough
    one.report(failed("6", "connection reset"));
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("error", "task.failed")
    );
    assert_eq!(one.task.row().error_code, "dl_6");
}

#[test]
fn an_expired_link_is_looked_up_again() {
    let mut one = One::new(Kind::Http);
    one.task.options.hoster = "example".into();
    let found = |url: &str| Resolved {
        url: url.into(),
        ..Resolved::default()
    };
    let resolve = |one: &mut One, url: &str| {
        let (ticket, job) = one.job();
        assert_eq!(job, Job::Resolve);
        assert_eq!(one.task.waits_for(NOW), Some(Wait::Link));
        one.done(ticket, Outcome::Resolved(Ok(found(url))));
        assert_eq!(one.task.options.direct, url);
        one.enter();
        one.run();
        one.confirm();
        one.report(active(100, 10));
    };
    one.hear(Event::Due);
    resolve(&mut one, "https://cdn.example/1");
    for tries in 1..=3 {
        one.report(failed("22", "status=410"));
        assert_eq!(one.task.options.retries, tries);
        assert_eq!(one.confirm(), [GONE]);
        // The state does not change
        one.task.state = State::Queued;
        resolve(&mut one, "https://cdn.example/2");
    }
    one.report(failed("22", "status=410"));
    assert_eq!(one.state(), "error");
    // One that cannot be looked up has failed
    let mut one = One::new(Kind::Http);
    one.task.options.hoster = "example".into();
    one.hear(Event::Due);
    let (ticket, _) = one.job();
    one.done(
        ticket,
        Outcome::Resolved(Err("The file was deleted".into())),
    );
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("error", "task.failed")
    );
    assert_eq!(one.task.row().error_code, "hoster");
}

#[test]
fn an_unreachable_proxy_is_no_reason_to_go_without() {
    let mut one = One::at("downloading", Kind::Http);
    super::findings::use_proxy(&mut one);
    one.report(failed("1", "Failed to establish connection: refused"));
    assert_eq!(one.state(), "error");
    assert_eq!(one.task.row().error_code, "proxy_unreachable");
}

#[test]
fn what_failed_is_tried_again_when_a_user_says_so() {
    for command in [Command::Retry, resume()] {
        let mut one = One::at("error", Kind::Bt);
        one.task.options.auto_retries = 6;
        one.task.options.retries = 3;
        one.command(command).unwrap();
        assert_eq!((one.state(), one.events().as_str()), ("queued", ""));
        assert_eq!(
            (one.task.options.auto_retries, one.task.options.retries),
            (0, 0)
        );
        assert_eq!(one.task.row().error_code, "");
        assert!(one.task.options.check, "there is data to be checked");
        assert_eq!(one.log, ["Retry"]);
        // It is added again, as soon as the engine has let go of it
        assert_eq!(one.confirm(), [BACK]);
        one.enter();
        assert!(!one.task.options.check, "once");
    }
    let mut one = One::at("error", Kind::Http);
    one.command(Command::SkipCertificateCheck(true)).unwrap();
    assert_eq!(one.state(), "queued");
    let mut one = One::at("error", Kind::Http);
    one.command(Command::SetProxy("none".into())).unwrap();
    assert_eq!(one.state(), "queued");
}

#[test]
fn only_the_move_is_tried_again_when_only_that_failed() {
    let mut one = One::at("moving", Kind::Http);
    let (ticket, _) = one.job();
    let error = MoveError {
        missing: false,
        text: "disk full".into(),
    };
    one.done(ticket, Outcome::FilesMoved(Err(error)));
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("error", "task.failed")
    );
    assert_eq!(one.task.row().error_msg, "Failed to move files: disk full");
    one.command(Command::Retry).unwrap();
    assert_eq!(one.state(), "moving");
    let (ticket, job) = one.job();
    assert_eq!(job, Job::MoveFiles);
    assert_eq!(one.confirm(), []);
    // The folder is not there any more: it is downloaded again
    let error = MoveError {
        missing: true,
        text: "no such file".into(),
    };
    one.done(ticket, Outcome::FilesMoved(Err(error)));
    assert_eq!(one.state(), "queued");
    one.enter();
}

#[test]
fn a_downloaded_url_is_moved_and_then_done() {
    let mut one = One::at("downloading", Kind::Http);
    one.task.move_dir = "/share/Films".into();
    one.report(Status {
        state: EngineState::Complete,
        ..active(100, 100)
    });
    assert_eq!((one.state(), one.events().as_str()), ("moving", ""));
    // Its engine lets go of the file first
    assert!(!one.has_job());
    assert_eq!(one.save, Save::Now);
    let options = &one.task.options;
    assert_eq!(
        (options.move_src.as_str(), options.move_dst.as_str()),
        (WORK, "/share/Films")
    );
    assert_eq!(one.confirm(), [GONE]);
    let (ticket, job) = one.job();
    assert_eq!(job, Job::MoveFiles);
    let path = "/share/Films/movie";
    one.done(ticket, Outcome::FilesMoved(Ok(path.into())));
    assert_eq!((one.state(), one.task.finished_at), ("done", NOW));
    assert_eq!(
        one.sent,
        [Notice::Completed, Notice::Moved { path: path.into() }]
    );
    assert_eq!(one.task.data_path, path);
    assert_eq!(one.log, ["Done"]);
    assert_eq!(one.task.row().engine_ref, "");
    // Without a folder to be moved to there is nothing to tell about that
    let mut one = One::at("moving", Kind::Http);
    let (ticket, _) = one.job();
    one.done(ticket, Outcome::FilesMoved(Ok(path.into())));
    assert_eq!(one.events(), "task.completed");
}

#[test]
fn a_done_task_removes_itself_when_it_was_told_to() {
    for name in ["completed", "seeded"] {
        let mut one = One::at("moving", Kind::Http);
        one.task.auto_remove = AutoRemove::from_name(name).unwrap();
        let (ticket, _) = one.job();
        one.done(ticket, Outcome::FilesMoved(Ok("/share/x".into())));
        assert_eq!(
            (one.state(), one.events().as_str()),
            ("done", "task.completed")
        );
        let wait = one.task.due_in(at(0), true).unwrap();
        one.wait(wait);
        assert!(one.task.is_removed());
        assert_eq!(
            one.sent,
            [Notice::Removed {
                data_deleted: false,
                auto: true
            }]
        );
    }
}

#[test]
fn a_complete_torrent_is_handed_over_and_then_seeds() {
    let mut one = One::at("downloading", Kind::Bt);
    one.task.move_dir = DOWNLOAD.into();
    // The last of it is not on the disk yet
    one.report(Status {
        written: false,
        ..seeding()
    });
    assert_eq!((one.state(), one.has_job()), ("downloading", false));
    one.report(seeding());
    assert_eq!((one.state(), one.events().as_str()), ("moving", ""));
    assert_eq!(one.save, Save::First, "written down before anything moves");
    assert_eq!(one.task.options.move_dst, DOWNLOAD);
    assert_eq!(one.log, ["Download finished; moving files"]);
    let (ticket, job) = one.job();
    assert_eq!(job, Job::HandOver { was_begun: false });
    one.done(ticket, Outcome::HandedOver(Ok(handed("movie"))));
    assert_eq!((one.state(), one.task.finished_at), ("seeding", NOW));
    let path = format!("{DOWNLOAD}/movie");
    assert_eq!(
        one.sent,
        [Notice::Completed, Notice::Moved { path: path.clone() }]
    );
    assert_eq!(one.task.data_path, path);
    assert_eq!(
        (one.task.options.move_dst.as_str(), one.task.options.move_at),
        ("", 0)
    );
    // The engine goes on in the same folder, which has another name
    assert_eq!(one.confirm(), [Asked::SetPath(format!("{WORK}.seed"))]);
    // Once
    one.sent.clear();
    one.report(seeding());
    assert_eq!((one.state(), one.events().as_str()), ("seeding", ""));
}

/// The daemon ended while the data moved, and the engine lost it since: nobody
/// is told that it is complete.
#[test]
fn an_interrupted_hand_over_without_its_data_is_a_download() {
    let mut one = One::at("moving", Kind::Bt);
    one.task = Task::from_row(one.task.row(), None);
    one.open.clear();
    one.hear(Event::Up(Some(Box::new(active(100, 10)))));
    assert_eq!((one.state(), one.events().as_str()), ("downloading", ""));
    assert!(!one.has_job());
    one.report(seeding());
    assert_eq!(one.state(), "moving");
    assert_eq!(one.job().1, Job::HandOver { was_begun: true });
}

#[test]
fn a_torrent_that_is_downloaded_in_place_seeds_at_once() {
    let mut one = One::at("downloading", Kind::Bt);
    one.task.work_dir = String::new();
    one.report(seeding());
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("seeding", "task.completed")
    );
    assert_eq!(one.task.finished_at, NOW);
    assert_eq!(one.log, ["Download finished; seeding started"]);
    // It moves when seeding ends
    one.task.move_dir = "/share/Films".into();
    one.report(complete());
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("moving", "task.seeding_finished")
    );
    assert_eq!(one.confirm(), [GONE]);
    let (ticket, job) = one.job();
    assert_eq!(job, Job::MoveFiles);
    assert_eq!(one.task.options.move_src, format!("{DOWNLOAD}/movie"));
    one.done(ticket, Outcome::FilesMoved(Ok("/share/Films/movie".into())));
    assert_eq!((one.state(), one.events().as_str()), ("done", "task.moved"));
}

#[test]
fn seeding_ends() {
    let mut one = One::at("seeding", Kind::Bt);
    one.task.up_total = 150;
    one.report(complete());
    assert_eq!((one.state(), one.task.seeded_at), ("done", NOW));
    assert_eq!(one.sent, [Notice::SeedingFinished { ratio: 1.5 }]);
    assert_eq!(one.confirm(), [GONE]);
    // The engine does not seed from the folder of a user any more, nor when it
    // has other names than the files there
    for why in [Error::FolderNotPrivate, Error::Names] {
        let mut one = One::at("seeding", Kind::Bt);
        one.hear(Event::Down);
        one.hear(Event::Up(None));
        let ticket = one.prepare();
        one.done(ticket, Outcome::Added(Err(why)));
        assert_eq!((one.state(), one.events().as_str()), ("done", ""));
        assert_eq!(
            one.log,
            [
                "Seeding ended: the data is in its destination folder",
                "Done"
            ]
        );
        // It may have kept what it knew of it
        assert_eq!(one.confirm(), [GONE]);
        one.hear(Event::Due);
        assert_eq!((one.requests(), &one.task.link), (vec![], &Link::Out));
    }
    let mut one = One::at("downloading", Kind::Bt);
    one.hear(Event::Down);
    one.hear(Event::Up(None));
    let ticket = one.prepare();
    one.done(ticket, Outcome::Added(Err(Error::Names)));
    assert_eq!(one.state(), "error");
    let State::Failed(failure) = &one.task.state else {
        panic!("{:?}", one.task.state);
    };
    assert_eq!(failure.message, Error::Names.to_string());
}

#[test]
fn a_seed_downloads_when_files_are_added() {
    let mut one = One::at("seeding", Kind::Bt);
    super::findings::add_file(&mut one);
    assert_eq!((one.state(), one.events().as_str()), ("downloading", ""));
}

#[test]
fn a_task_is_removed_from_every_state_but_moving() {
    for state in [
        "queued",
        "metadata",
        "downloading",
        "checking",
        "paused",
        "seeding",
        "error",
    ] {
        for auto in [false, true] {
            let mut one = One::at(state, Kind::Bt);
            if auto {
                one.task.leaves_at = Some(at(0).steady);
                one.hear(Event::Due);
            } else {
                one.command(Command::Remove { delete_data: true }).unwrap();
            }
            assert_eq!(
                one.sent,
                [Notice::Removed {
                    data_deleted: !auto,
                    auto
                }]
            );
            assert_eq!((one.save, one.task.removed_at), (Save::First, NOW));
            // First out of the engine, then the files
            assert!(!one.has_job());
            assert_eq!(one.confirm(), [GONE]);
            let (ticket, job) = one.job();
            assert_eq!(job, Job::CleanUp);
            assert_eq!(one.task.options.data_deleted, !auto);
            one.done(ticket, Outcome::CleanedUp);
            assert_eq!(one.task.removal, crate::task::Removal::Gone);
        }
    }
    for kind in [Kind::Bt, Kind::Http] {
        let mut one = One::at("moving", kind);
        let error = one
            .command(Command::Remove { delete_data: false })
            .unwrap_err();
        assert_eq!(error, crate::error::Error::Moving);
        // Nor by itself: it leaves when it is done
        one.task.leaves_at = Some(at(0).steady);
        one.hear(Event::Due);
        assert_eq!((one.state(), one.events().as_str()), ("moving", ""));
        assert!(!one.task.is_removed());
    }
}

#[test]
fn a_move_the_daemon_did_not_live_to_see_goes_on() {
    let restart = |one: One| {
        let mut again = One::new(Kind::Http);
        again.task = Task::from_row(one.task.row(), None);
        // No engine is needed for that
        assert_eq!(again.task.due_in(at(0), false), Some(0));
        again.hear(Event::Due);
        assert_eq!(again.task.due_in(at(0), true), None);
        again
    };
    let start = || {
        let mut one = restart(One::at("moving", Kind::Http));
        assert_eq!(one.state(), "moving");
        let (ticket, job) = one.job();
        assert_eq!(job, Job::MoveFiles);
        (one, ticket)
    };
    // The files are there, or were moved before
    let (mut one, ticket) = start();
    one.done(
        ticket,
        Outcome::FilesMoved(Ok("/share/Download/movie".into())),
    );
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("done", "task.completed")
    );
    // They are nowhere
    let (mut one, ticket) = start();
    let error = MoveError {
        missing: true,
        text: "no such file".into(),
    };
    one.done(ticket, Outcome::FilesMoved(Err(error)));
    assert_eq!(
        (one.state(), one.events().as_str()),
        ("error", "task.failed")
    );
    assert_eq!(
        one.task.row().error_msg,
        "Download Center restarted while moving files; the files being moved cannot be found"
    );
}

#[test]
fn everything_else_goes_on_after_a_restart_as_well() {
    for state in [
        "queued",
        "metadata",
        "downloading",
        "checking",
        "paused",
        "seeding",
        "moving",
    ] {
        let mut one = One::at(state, Kind::Bt);
        one.confirm();
        one.task = Task::from_row(one.task.row(), None);
        one.open.clear();
        assert_eq!(one.state(), state);
        assert!(matches!(one.task.link, Link::Lost(_)));
        // The engine still has it
        let status = match state {
            "metadata" => metadata(),
            "seeding" | "moving" => seeding(),
            "checking" => Status {
                verifying: true,
                ..active(100, 10)
            },
            "queued" | "paused" => Status {
                state: EngineState::Paused,
                ..active(100, 10)
            },
            _ => active(100, 10),
        };
        one.hear(Event::Up(Some(Box::new(status))));
        assert!(matches!(one.task.link, Link::In(_)));
        assert_eq!(one.events(), "", "{state}");
        let goes_on = |one: &mut One| {
            // The hand-over waits until the engine says that it has the data
            assert_eq!(one.has_job(), state == "moving", "{state}");
            if one.has_job() {
                assert_eq!(one.job().1, Job::HandOver { was_begun: true });
            }
        };
        goes_on(&mut one);
        // Or it does not, and is added again
        let mut one = One::at(state, Kind::Bt);
        one.task = Task::from_row(one.task.row(), None);
        one.open.clear();
        one.hear(Event::Up(None));
        one.enter();
        assert_eq!((one.state(), one.events().as_str()), (state, ""));
        assert!(!one.has_job(), "{state}");
        if state == "moving" {
            one.report(seeding());
        }
        goes_on(&mut one);
    }
    // One that failed or is done stays so
    for state in ["done", "error"] {
        let mut one = One::at(state, Kind::Http);
        one.task = Task::from_row(one.task.row(), None);
        one.hear(Event::Up(None));
        assert_eq!((one.state(), one.has_job()), (state, false));
    }
}

/// What the scheduler decided about another state means nothing any more.
#[test]
fn a_decision_that_comes_late_changes_nothing() {
    let mut one = One::at("downloading", Kind::Http);
    one.command(pause()).unwrap();
    one.confirm();
    one.run();
    assert_eq!((one.state(), one.confirm()), ("paused", vec![]));
    let mut one = One::at("moving", Kind::Http);
    one.decide(Grant::Hold(Hold::Slot));
    assert_eq!(one.state(), "moving");
    let State::Moving(Mover::Files(FileMove { cause, .. })) = one.task.state else {
        panic!()
    };
    assert_eq!(cause, Cause::Finished);
}
