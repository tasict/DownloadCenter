//! What becomes of a task.

use dcd_core::{Error, Kind, State, Task};
use dcd_store::FileRow;
use dcd_torrent::Torrent;
use dcd_torrent::link::url_id;

use super::world::{BEGAN, hash, torrent};
use crate::database::OfficialTask;
use crate::plan::{Begun, Facts, Link, Skip, complete, incomplete};

const NOW: i64 = 1_800_000_000;
const HTTP: &str = "http://files.example/a%20b.bin";

fn official(kind: i64, source: &str) -> OfficialTask {
    OfficialTask {
        hash: hash(1),
        kind,
        source: source.into(),
        size: 500,
        state: 2,
        started_at: BEGAN + 1,
        owner: "alice".into(),
        created_at: BEGAN,
        caller: "DS".into(),
        ..OfficialTask::default()
    }
}

/// A link to that, in the way of Thunder.
fn thunder(address: &str) -> String {
    let encoded: String = {
        const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let text = format!("AA{address}ZZ");
        let chunks = text.as_bytes().chunks(3);
        chunks
            .flat_map(|chunk| {
                let byte = |at: usize| u32::from(chunk.get(at).copied().unwrap_or(0));
                let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
                (0..4).map(move |digit| {
                    if digit > chunk.len() {
                        '='
                    } else {
                        char::from(DIGITS[(bits >> (18 - 6 * digit) & 63) as usize])
                    }
                })
            })
            .collect()
    };
    format!("thunder://{encoded}")
}

/// Of an administrator.
fn facts<'a>(task: &OfficialTask, torrent: Option<&'a Torrent>) -> Facts<'a> {
    let link = Link::of(task, true).unwrap();
    Facts {
        id: link.id(task, torrent.is_some()).unwrap(),
        link,
        torrent,
        temp: "/share/V/Download".into(),
        move_to: "/share/V/Web".into(),
        home: None,
        begun: None,
        engine: "libtorrent",
        now: NOW,
    }
}

fn begun() -> Begun {
    Begun {
        folder: "/share/V/Download/@DownloadStationTempFiles/alice/x.1".into(),
        file: "x".into(),
        resume_file: "/share/V/.torrent/1.fastresume".into(),
    }
}

fn because<T>(text: &str) -> Result<T, Skip> {
    Err(Skip::Because(text.to_owned()))
}

#[test]
fn what_a_task_downloads() {
    let link = |kind, source: &str| Link::of(&official(kind, source), true);
    let is = |kind, source: &str| {
        Ok(Link {
            kind,
            source: source.to_owned(),
        })
    };
    assert_eq!(link(0, "a.torrent"), is(Kind::Bt, "a.torrent"));
    assert_eq!(
        link(1, "ftp://x.example/a"),
        is(Kind::Ftp, "ftp://x.example/a")
    );
    assert_eq!(link(2, HTTP), is(Kind::Http, HTTP));
    for kind in 3..=5 {
        assert_eq!(link(kind, &thunder(HTTP)), is(Kind::Http, HTTP));
        let ftp = "sftp://x.example/a";
        assert_eq!(link(kind, &thunder(ftp)), is(Kind::Ftp, ftp));
    }
    let unsupported = "Skipped an unsupported task type (QQDL / Thunder / FlashGet)";
    for (kind, source) in [
        (4, thunder("ed2k://|file|x|")),
        (4, "thunder://?".into()),
        (3, String::new()),
        (6, HTTP.into()),
        (-1, HTTP.into()),
        (i64::MAX, HTTP.into()),
    ] {
        assert_eq!(link(kind, &source), because(unsupported), "{kind} {source}");
    }
}

#[test]
fn a_task_of_somebody_who_may_not_use_download_center_is_left_out() {
    for kind in 0..=9 {
        let link = Link::of(&official(kind, HTTP), false);
        assert_eq!(link, Err(Skip::Silently));
    }
}

/// Up to 1.5.1 the import ended there, with the tasks before it added and
/// nothing said about it.
#[test]
fn without_an_engine_torrents_are_left_out_with_a_warning() {
    let missing =
        "A task failed to import: This NAS cannot download torrents (the BT engine is missing)";
    let needs = |kind, source, has_engine| {
        let link = Link::of(&official(kind, source), true).unwrap();
        link.needs_engine(has_engine)
    };
    assert_eq!(needs(0, "a.torrent", false), because(missing));
    assert_eq!(needs(0, "a.torrent", true), Ok(()));
    assert_eq!(needs(2, HTTP, false), Ok(()));
}

#[test]
fn a_task_is_known_by_what_it_downloads() {
    let id = |task: &OfficialTask, has_file| {
        let link = Link::of(task, true).unwrap();
        link.id(task, has_file)
    };
    // Not by the id the official package gave it
    let url = official(2, HTTP);
    assert_eq!(id(&url, false), Ok(url_id(HTTP)));
    assert_eq!(id(&official(4, &thunder(HTTP)), false), Ok(url_id(HTTP)));

    let file = official(0, "a.torrent");
    assert_eq!(id(&file, true), Ok(hash(1)));
    let missing = "Skipped a torrent task whose official .torrent file was not found";
    assert_eq!(id(&file, false), because(missing));
    let done = OfficialTask {
        state: 5,
        ..file.clone()
    };
    assert_eq!(id(&done, false), Ok(hash(1)));

    let magnet = |source: &str| id(&official(0, source), false);
    let link = format!("MAGNET:?xt=urn:btih:{}", hash(2).to_uppercase());
    assert_eq!(magnet(&link), Ok(hash(2)));
    let bad = "A task failed to import: Invalid magnet link format";
    assert_eq!(magnet("magnet:?xt=urn:btih:1234"), because(bad));
    assert_eq!(magnet("magn\u{e9}t:?xt"), because(missing));
}

/// An id that is none is not made up for by the `.torrent` file or the link.
#[test]
fn a_torrent_without_an_id_is_left_out() {
    let magnet = format!("magnet:?xt=urn:btih:{}", hash(2));
    for (source, state) in [("a.torrent", 2), ("a.torrent", 5), (&magnet, 2)] {
        let task = OfficialTask {
            hash: String::new(),
            state,
            ..official(0, source)
        };
        let link = Link::of(&task, true).unwrap();
        for has_file in [false, true] {
            assert_eq!(link.id(&task, has_file), Err(Skip::Silently));
        }
    }
}

/// Every task, whoever owns it: up to 1.5.1 only those of regular users were.
#[test]
fn what_is_taken_over_never_reaches_the_nas_itself() {
    let file = torrent("t", &["a"]);
    for (task, torrent) in [
        (official(2, HTTP), None),
        (official(0, "t.torrent"), Some(&file)),
    ] {
        let facts = facts(&task, torrent);
        assert!(incomplete(&task, facts.clone()).0.options.guarded);
        assert!(complete(&task, facts).0.options.guarded);
    }
}

fn folders(task: &Task) -> (&str, &str) {
    (&task.temp_dir, &task.move_dir)
}

/// Up to 1.5.1 they went wherever the official package had put them.
#[test]
fn downloads_of_regular_users_go_to_their_home() {
    let file = torrent("t", &["a"]);
    let home = "/share/V/homes/alice/Download";
    for state in [2, 100] {
        for begun in [None, Some(begun())] {
            let task = OfficialTask {
                state,
                ..official(0, "t.torrent")
            };
            let facts = Facts {
                home: Some(home.into()),
                begun: begun.clone(),
                ..facts(&task, Some(&file))
            };
            let (new, _) = incomplete(&task, facts);
            assert_eq!(folders(&new), (home, ""));
            // What there is of it is used, wherever that is
            assert_eq!(new.work_dir, begun.unwrap_or_default().folder);
        }
    }
}

#[test]
fn downloads_of_administrators_go_where_they_were_to() {
    let task = |state| OfficialTask {
        state,
        ..official(0, "t.torrent")
    };
    let file = torrent("t", &["a"]);
    let new = |state, begun, move_to: &str| {
        let task = task(state);
        let facts = Facts {
            begun,
            move_to: move_to.into(),
            ..facts(&task, Some(&file))
        };
        incomplete(&task, facts).0
    };
    let (temp, web) = ("/share/V/Download", "/share/V/Web");
    assert_eq!(folders(&new(2, None, web)), (temp, web));
    assert_eq!(folders(&new(2, None, "")), (temp, ""));
    // The data of one that seeds is there already, unless it is here
    assert_eq!(folders(&new(100, None, web)), (web, ""));
    assert_eq!(folders(&new(100, None, "")), (temp, ""));
    assert_eq!(folders(&new(100, Some(begun()), web)), (temp, web));
}

/// Up to 1.5.1 a task that had only waited was said to go on in a folder of the
/// official package, which was not there, and failed.
#[test]
fn a_task_that_only_waited_begins_like_a_new_one() {
    let task = official(2, HTTP);
    let (new, _) = incomplete(&task, facts(&task, None));
    assert_eq!(new.work_dir, "");
    assert!(!new.options.official);
    assert_eq!(
        (new.options.out, new.options.resume_file),
        Default::default()
    );

    let facts = Facts {
        begun: Some(begun()),
        ..facts(&task, None)
    };
    let (new, _) = incomplete(&task, facts);
    assert_eq!(new.work_dir, begun().folder);
    assert!(new.options.official);
    assert_eq!(new.options.out, "x");
    assert_eq!(new.options.resume_file, begun().resume_file);
}

#[test]
fn an_incomplete_download() {
    let task = official(2, HTTP);
    let (new, files) = incomplete(&task, facts(&task, None));
    assert_eq!(new.hash, url_id(HTTP));
    assert_eq!(
        (&*new.owner, new.kind, &*new.source),
        ("alice", Kind::Http, HTTP)
    );
    // The server says its name
    assert_eq!(new.name, "");
    assert_eq!(new.state, State::Queued);
    assert_eq!((new.size, new.done), (500, 0));
    assert_eq!(
        (new.created_at, new.started_at, new.finished_at),
        (BEGAN, BEGAN + 1, 0)
    );
    assert!(new.imported && !new.is_removed() && !new.options.check);
    assert_eq!((&*new.caller, &*new.engine), ("DS", ""));
    assert!(files.is_empty());

    let unknown = OfficialTask {
        created_at: 0,
        caller: String::new(),
        ..task
    };
    let (new, _) = incomplete(&unknown, facts(&unknown, None));
    assert_eq!((new.created_at, &*new.caller), (NOW, "Download Station"));
}

fn priorities(files: &[FileRow]) -> Vec<i64> {
    files.iter().map(|file| file.priority).collect()
}

#[test]
fn an_incomplete_torrent() {
    let file = torrent("t", &["a", "b", "c"]);
    let make = |select: Option<&[i64]>, size| {
        let task = OfficialTask {
            select: select.map(<[i64]>::to_vec),
            size,
            ..official(0, "t.torrent")
        };
        incomplete(&task, facts(&task, Some(&file)))
    };
    let (new, files) = make(None, 0);
    assert_eq!(
        (&*new.name, &*new.comment, new.is_folder),
        ("t", "about t", true)
    );
    assert_eq!((new.state, &*new.engine), (State::Queued, "libtorrent"));
    assert!(new.options.check && new.options.magnet.is_empty());
    assert_eq!(
        (new.size, new.files_total, new.files_chosen),
        (120_000, 3, 3)
    );
    assert_eq!(files[1].path, "t/b");
    assert_eq!(priorities(&files), [1, 1, 1]);
    // What the official package says of its size
    assert_eq!(make(None, 7).0.size, 7);

    let (new, files) = make(Some(&[1, 2]), 0);
    assert_eq!(new.options.select, [1, 2]);
    assert_eq!(
        (new.size, new.files_total, new.files_chosen),
        (80_000, 3, 2)
    );
    assert_eq!(priorities(&files), [0, 1, 1]);
    // Files it does not have, and none at all
    for select in [&[][..], &[3, 99, -1, i64::MAX], &[0, 1, 2]] {
        let (new, files) = make(Some(select), 0);
        assert_eq!((new.options.select.len(), new.files_chosen), (0, 3));
        assert_eq!(priorities(&files), [1, 1, 1]);
    }
}

#[test]
fn an_incomplete_magnet_link() {
    let link = format!("magnet:?xt=urn:btih:{}&dn=x", hash(2));
    let task = official(0, &link);
    let (new, files) = incomplete(&task, facts(&task, None));
    assert_eq!((new.hash, new.state), (hash(2), State::Metadata));
    assert_eq!((new.source, new.options.magnet), (link.clone(), link));
    assert!(new.options.check && files.is_empty());
}

#[test]
fn records_of_complete_tasks() {
    let record = |kind, source: &str, move_to: &str| {
        let task = OfficialTask {
            state: 5,
            finished_at: BEGAN + 9,
            ..official(kind, source)
        };
        let facts = Facts {
            move_to: move_to.into(),
            // They stay where they are
            home: None,
            ..facts(&task, None)
        };
        complete(&task, facts).0
    };
    let done = record(2, "http://files.example/d/a.bin", "/share/V/Web");
    assert_eq!((&done.state, done.removed_at), (&State::Done, NOW));
    assert_eq!(
        (done.size, done.done, done.finished_at),
        (500, 500, BEGAN + 9)
    );
    assert_eq!(
        (&*done.name, &*done.data_path),
        ("a.bin", "/share/V/Web/a.bin")
    );
    assert_eq!(folders(&done), ("/share/V/Download", "/share/V/Web"));
    assert!(done.imported);

    for (kind, source, name) in [
        (2, "http://files.example/d/", "d"),
        (2, "http://files.example/x?of=/..", "_"),
        (0, "b.torrent", "b"),
        (0, "../../etc/b.torrent", ".._.._etc_b"),
        (0, "...torrent", "_"),
    ] {
        let done = record(kind, source, "");
        assert_eq!(done.name, name, "{source}");
        assert_eq!(done.data_path, format!("/share/V/Download/{name}"));
    }
    let nameless = record(0, ".torrent", "");
    assert_eq!((&*nameless.name, &*nameless.data_path), ("", ""));
}

#[test]
fn the_record_of_a_torrent_says_what_was_in_it() {
    let file = torrent("t", &["a", "b"]);
    let task = OfficialTask {
        state: 5,
        ..official(0, "other name.torrent")
    };
    let (done, files) = complete(&task, facts(&task, Some(&file)));
    assert_eq!(
        (&*done.name, &*done.comment, done.is_folder),
        ("other name", "about t", true)
    );
    assert_eq!((done.files_total, files.len()), (2, 2));
    // Nobody knows when
    assert_eq!(done.finished_at, NOW);
}

#[test]
fn who_was_faster_is_not_worth_a_warning() {
    assert_eq!(Skip::from(Error::Duplicate), Skip::Silently);
    let full = Skip::from(Error::BadMagnet);
    assert_eq!(
        full,
        Skip::Because("A task failed to import: Invalid magnet link format".into())
    );
}
