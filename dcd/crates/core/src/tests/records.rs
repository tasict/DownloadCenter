//! What is stored, and when; what the engine is told about a task; what is
//! told once.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dcd_engine::{File, Folder};

use super::driver::{DOWNLOAD, One, active, handed};
use super::{NOW, at, some_task};
use crate::create::New;
use crate::event::Notice;
use crate::request::Inputs;
use crate::state::{Cause, Failure, FileMove, HandOver, Kind, Link, Mover, State};
use crate::step::{Event, Outcome, Save, proxy_url};
use crate::task::{AutoRemove, Task};
use crate::watches::LowSpace;
use crate::writes::Written;

/// A seed nobody downloads from is never written, one that uploads once a
/// minute, a download every 15 seconds, and what a user did at once.
#[test]
fn rows_are_written_when_there_is_something_new() {
    let writes = |task: &mut Task, seconds: std::ops::Range<i64>, change: fn(&mut Task, i64)| {
        let mut written = Written::new(task, at(seconds.start));
        let mut times = Vec::new();
        for second in seconds {
            change(task, second);
            if written.due(task, at(second)) == Some(0) {
                written = Written::new(task, at(second));
                times.push(second);
            }
        }
        times
    };
    let mut one = One::at("seeding", Kind::Bt);
    assert!(writes(&mut one.task, 0..600, |_, _| {}).is_empty());
    let upload = |task: &mut Task, second| {
        if second % 10 == 5 {
            task.up_total += 1000;
        }
    };
    let every_minute: Vec<i64> = (1..10).map(|minute| minute * 60).collect();
    assert_eq!(writes(&mut one.task, 0..600, upload), every_minute);
    let mut url = One::at("downloading", Kind::Http);
    let load = |task: &mut Task, _| task.done += 1;
    assert_eq!(writes(&mut url.task, 0..61, load), [15, 30, 45, 60]);
    // Times without sources alone: every ten minutes, and nothing else at all
    let mut dead = One::at("downloading", Kind::Bt);
    dead.report(active(100, 10));
    let wait = |task: &mut Task, _| {
        task.options.health.as_mut().unwrap().stalled_secs += 1;
    };
    assert_eq!(writes(&mut dead.task, 0..1300, wait), [600, 1200]);
    // What is at the moment is not stored
    let rates = |task: &mut Task, second| task.live.down_rate = second;
    assert!(writes(&mut url.task, 0..100, rates).is_empty());

    let written = Written::new(&one.task, at(0));
    assert_eq!(written.due(&one.task, at(1)), None);
    one.task.user_paused = true;
    assert_eq!(written.due(&one.task, at(1)), Some(0));
    one.task.user_paused = false;
    assert_eq!(
        written.due(&one.task, at(1)),
        None,
        "and back: nothing to write"
    );
    one.task.up_total += 1;
    assert_eq!(written.due(&one.task, at(1)), Some(59));
    // A task that was read is written again only when something changed
    let task = Task::from_row(one.task.row(), None);
    assert_eq!(Written::new(&task, at(0)).due(&task, at(9999)), None);
}

/// A step says itself when its change cannot wait, and says nothing when only
/// figures changed.
#[test]
fn a_status_is_no_reason_to_write() {
    let mut one = One::at("downloading", Kind::Http);
    for done in 11..100 {
        one.report(active(100, done));
        assert_eq!(one.save, Save::Later);
    }
}

#[test]
fn the_list_of_files_is_stored_when_it_changed() {
    let status = |done| dcd_engine::Status {
        files: Some(vec![
            File {
                path: "a/x".into(),
                size: 60,
                completed: done,
                selected: true,
                ..File::default()
            },
            File {
                index: 1,
                path: "a/y".into(),
                size: 40,
                ..File::default()
            },
        ]),
        ..active(60, done)
    };
    let mut one = One::at("downloading", Kind::Bt);
    one.report(status(0));
    assert_eq!((one.lists, one.save), (1, Save::Now));
    assert_eq!(
        (
            one.task.files_total,
            one.task.files_chosen,
            one.task.is_folder
        ),
        (2, 1, true)
    );
    // How far each file is is only in memory
    for done in 1..60 {
        one.report(status(done));
    }
    assert_eq!(one.lists, 1);
    assert_eq!(one.task.live.files.as_ref().unwrap()[0].done, 59);
    // Once more when all of it is there
    let complete = || dcd_engine::Status {
        seeding: true,
        written: true,
        ..status(60)
    };
    one.report(complete());
    let (ticket, _) = one.job();
    one.done(ticket, Outcome::HandedOver(Ok(handed("movie"))));
    one.confirm();
    for _ in 0..5 {
        one.report(complete());
    }
    assert_eq!((one.state(), one.lists), ("seeding", 2));
    let done = |one: &One| one.files.iter().map(|file| file.done).collect::<Vec<_>>();
    // The file that was not chosen is not there
    assert_eq!(done(&one), [60, 0]);
}

/// The engine may say that it is complete before it has counted the last of a
/// file, and whoever asks for the files of a finished task gets what is stored.
#[test]
fn the_file_of_a_finished_download_is_whole() {
    let status = |state, total, done, counted| dcd_engine::Status {
        state,
        files: Some(vec![File {
            path: "movie".into(),
            size: total,
            completed: counted,
            selected: true,
            ..File::default()
        }]),
        ..active(total, done)
    };
    use dcd_engine::State::{Active, Complete};
    let mut one = One::at("downloading", Kind::Http);
    one.report(status(Active, 2_600_000, 1_130_496, 1_130_496));
    assert_eq!((one.lists, one.files[0].done), (1, 1_130_496));
    one.report(status(Active, 2_600_000, 2_000_000, 2_000_000));
    assert_eq!(one.lists, 1);
    one.report(status(Complete, 2_600_000, 2_600_000, 2_000_000));
    assert_eq!((one.state(), one.save), ("moving", Save::Now));
    assert_eq!((one.lists, one.files[0].done), (2, 2_600_000));
    // An older version was moving it, and had stored less
    let mut one = One {
        task: Task::from_row(one.task.row(), None),
        ..one
    };
    one.hear(Event::Due);
    let (ticket, _) = one.job();
    let moved = Ok(format!("{DOWNLOAD}/movie"));
    one.done(ticket, Outcome::FilesMoved(moved));
    assert_eq!((one.state(), one.lists), ("done", 3));
    let file = &one.files[0];
    assert_eq!((file.path.as_str(), file.done), ("movie", 2_600_000));
    // Also when the server did not say how long it is
    let mut one = One::at("downloading", Kind::Http);
    one.report(status(Active, 0, 1000, 1000));
    one.report(status(Active, 0, 2000, 2000));
    assert_eq!(one.lists, 1);
    one.report(status(Complete, 3000, 3000, 3000));
    assert_eq!((one.lists, one.files[0].done), (2, 3000));
}

#[test]
fn a_row_is_the_task() {
    let states = [
        State::Queued,
        State::Metadata,
        State::Downloading,
        State::Checking,
        State::Paused,
        State::Seeding,
        State::Moving(Mover::Torrent(HandOver::Open)),
        State::Done,
        State::Failed(Failure {
            code: "dl_3".into(),
            message: "File not found (404)".into(),
        }),
    ];
    for state in states {
        let mut task = some_task("aa", Kind::Bt);
        task.work_dir = "/share/@DownloadCenterTemp/aa".into();
        task.state = state.clone();
        task.wake_time = 5;
        task.up_base = 7;
        task.options.move_dst = DOWNLOAD.into();
        let row = task.row();
        let again = Task::from_row(row.clone(), None);
        assert_eq!(again.state, state);
        assert_eq!(again.row(), row);
        assert_eq!(again.link, Link::Out);
    }
    // A URL that was being moved is looked after, unless nobody knows where to
    let mut task = some_task("aa", Kind::Http);
    let moving = |cause| {
        State::Moving(Mover::Files(FileMove {
            ticket: None,
            cause,
        }))
    };
    task.state = moving(Cause::Finished);
    assert_eq!(Task::from_row(task.row(), None).state, State::Downloading);
    task.options.move_src = "/a".into();
    task.options.move_dst = "/b".into();
    assert_eq!(
        Task::from_row(task.row(), None).state,
        moving(Cause::Interrupted)
    );
    // What was uploaded is counted on from there
    let mut one = One::at("seeding", Kind::Bt);
    one.task.up_total = 500;
    one.hear(Event::Down);
    one.hear(Event::Up(None));
    one.enter();
    one.report(dcd_engine::Status {
        uploaded: 30,
        ..super::driver::seeding()
    });
    assert_eq!((one.task.up_base, one.task.up_total), (500, 530));
    // Tasks from newer versions keep what this one does not know
    let mut row = task.row();
    row.options = r#"{"later":[1,2],"max_down":5}"#.into();
    assert_eq!(
        Task::from_row(row, None).row().options,
        r#"{"max_down":5,"later":[1,2]}"#
    );
}

#[test]
fn a_new_task_removes_itself_as_asked() {
    let new = |kind, wanted: &str| {
        let new = New {
            kind,
            auto_remove: wanted.into(),
            ..New::default()
        };
        Task::new(new, AutoRemove::Seeded, 1, NOW).auto_remove
    };
    assert_eq!(new(Kind::Bt, "default"), AutoRemove::Seeded);
    // A URL does not seed
    assert_eq!(new(Kind::Http, "default"), AutoRemove::Completed);
    assert_eq!(new(Kind::Bt, ""), AutoRemove::Never);
    assert_eq!(new(Kind::Ftp, "completed"), AutoRemove::Completed);
}

#[test]
fn the_engine_is_told_everything_about_a_task() {
    let folder = Folder {
        opened: Arc::new(std::fs::File::open("/").unwrap().into()),
        path: "/share/@DownloadCenterTemp/aa".into(),
        top: "movie (1)".into(),
        has_theirs: false,
    };
    let inputs = || Inputs {
        admin: true,
        torrent: b"d4:infoe".to_vec(),
        seeding: (1.5, 60),
        max_peers: 80,
        torrent_up: 50,
        folder: Some(folder.clone()),
        ..Inputs::default()
    };
    let mut task = some_task("aa", Kind::Bt);
    task.work_dir = "/share/@DownloadCenterTemp/aa".into();
    task.temp_dir = DOWNLOAD.into();
    task.name = "movie".into();
    task.options.select = vec![0, 2];
    task.options.priorities = [("0".to_owned(), 7), ("2".to_owned(), 4)].into();
    task.options.trackers = vec!["udp://a:1".into()];
    task.options.max_up = 100_000;
    let add = task.request(inputs()).unwrap();
    assert_eq!((add.folder.as_ref(), &*add.dir), (Some(&folder), ""));
    assert_eq!(
        (add.select, add.priorities),
        (Some(vec![0, 2]), [(0, 7), (2, 4)].into())
    );
    assert_eq!(
        (add.max_up, add.max_down, add.max_peers),
        (50 * 1024, 0, 80)
    );
    assert_eq!((add.guard, add.magnet.as_str()), (false, ""));
    // A regular user's, and one with the public list, stays away from the NAS
    assert!(
        task.request(Inputs {
            admin: false,
            ..inputs()
        })
        .unwrap()
        .guard
    );
    task.options.public_trackers = vec!["udp://b:1".into()];
    let add = task.request(inputs()).unwrap();
    assert!(add.guard);
    assert_eq!(add.trackers, ["udp://a:1", "udp://b:1"]);
    // Without its file there is nothing to download
    let error = task
        .request(Inputs {
            torrent: Vec::new(),
            ..inputs()
        })
        .unwrap_err();
    assert_eq!(error, "The .torrent file of this task cannot be found");
    task.options.magnet = "magnet:?xt=urn:btih:aa".into();
    let add = task
        .request(Inputs {
            torrent: Vec::new(),
            ..inputs()
        })
        .unwrap();
    assert_eq!(add.magnet, "magnet:?xt=urn:btih:aa");

    let mut task = some_task("aa", Kind::Http);
    task.work_dir = "/share/@DownloadCenterTemp/aa".into();
    task.options.skip_cert_check = true;
    task.options.no_pages = true;
    task.options.headers = vec!["Referer: x".into()];
    let login = Some(("me".to_owned(), "secret".to_owned()));
    let with_login = || Inputs {
        login: login.clone(),
        proxy: "http://p:1".into(),
        ..inputs()
    };
    let add = task.request(with_login()).unwrap();
    assert_eq!(add.urls, [task.source.clone()]);
    assert_eq!((add.user.as_str(), add.password.as_str()), ("me", "secret"));
    assert_eq!(
        (add.proxy.as_str(), add.skip_cert_check, add.no_pages),
        ("http://p:1", true, false)
    );
    // A file-hosting link is downloaded from where it leads, with what belongs
    // to it and not with the login of the site
    task.options.hoster = "example".into();
    task.options.direct = "https://cdn.example/1".into();
    task.options.direct_headers = vec!["Cookie: a=b".into()];
    let add = task.request(with_login()).unwrap();
    assert_eq!(
        (add.urls, add.no_pages),
        (vec!["https://cdn.example/1".to_owned()], true)
    );
    assert_eq!(add.headers, ["Referer: x", "Cookie: a=b"]);
    assert_eq!((add.user, add.password), (String::new(), String::new()));
}

#[test]
fn low_space_is_told_until_there_is_some() {
    let mut watch = LowSpace::default();
    let waiting = One::at("queued", Kind::Http).task;
    let mut elsewhere = waiting.clone();
    elsewhere.move_dir = "/share/Films".into();
    let done = One::at("done", Kind::Http).task;
    let set = |folders: &[&str]| -> BTreeSet<String> {
        folders.iter().map(|folder| (*folder).to_owned()).collect()
    };
    let all = [&waiting, &elsewhere, &done];
    assert_eq!(watch.folders(all), set(&[DOWNLOAD, "/share/Films"]));
    assert_eq!(watch.folders([&done]), set(&[]));
    let free = |download: i64, films: i64| -> BTreeMap<String, i64> {
        [
            (DOWNLOAD.to_owned(), download),
            ("/share/Films".to_owned(), films),
        ]
        .into()
    };
    let check = watch.check(&free(10, 500), 100);
    assert_eq!(check.low, set(&[DOWNLOAD]));
    let told = Notice::DiskLow {
        folder: DOWNLOAD.into(),
        free: 10,
    };
    assert_eq!(check.notices, std::slice::from_ref(&told));
    // Its tasks are paused now, and it is still looked at
    assert_eq!(watch.folders([&done]), set(&[DOWNLOAD]));
    let check = watch.check(&free(9, 500), 100);
    assert_eq!((check.low.len(), check.notices.len()), (1, 0));
    assert_eq!(watch.check(&free(100, 500), 100).low, set(&[]));
    assert_eq!(watch.check(&free(10, 500), 100).notices, [told]);
    // Nothing has to stay free
    assert_eq!(watch.check(&free(0, 0), 0).low, set(&[]));
}

#[test]
fn a_proxy_that_cannot_be_used_is_no_direct_connection() {
    let mut one = One::at("queued", Kind::Http);
    super::findings::use_proxy(&mut one);
    let mut profile = one.proxies.profiles.remove(0);
    profile.user = "a b".into();
    profile.password = "p@ss".into();
    assert_eq!(
        proxy_url(&profile).unwrap(),
        "http://a%20b:p%40ss@proxy.example:3128"
    );
    profile.host = String::new();
    assert!(proxy_url(&profile).is_err());
}
