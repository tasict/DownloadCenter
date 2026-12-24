//! Where tasks are downloaded, and how that comes there which older versions
//! keep elsewhere.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

use super::world::{
    ALICE, BOB, ID, Job, World, data, folder, give, names, put, read, set, there, tree, uid, walk,
};
use crate::files::nas::text;
use crate::state::{HandOver, Mover, State};
use crate::step::Unprepared;

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn why(result: Result<impl std::fmt::Debug, Unprepared>) -> String {
    match result.unwrap_err() {
        Unprepared::Other(why) => why,
        why => panic!("{why:?}"),
    }
}

/// `<volume>/@DownloadCenterTemp/<task>`, which nobody but root can enter.
#[test]
fn everybody_works_in_a_private_folder() {
    let Some(world) = World::new() else { return };
    let usb = world.small.join("films");
    for (owner, temp, to, volume) in [
        ("alice", world.home("alice"), None, &world.a),
        ("admin", world.download(), None, &world.a),
        ("admin", world.download(), Some(world.media()), &world.b),
        ("admin", world.media(), Some(world.home("bob")), &world.a),
        // The whole drive is a share: the root of that is the best there is
        ("admin", usb, None, &world.small),
    ] {
        for torrent in [false, true] {
            let mut job = match torrent {
                true => Job::torrent(owner, &temp, "Show", &["Show/a.mkv"]),
                false => Job::url(owner, &temp, "film.mkv"),
            };
            if let Some(to) = &to {
                job = job.moved_to(to);
            }
            let start = world.files.start(&job.task, job.admin);
            job.task.work_dir = start.work_dir;
            job.prepared(&world);
            let work = volume.join("@DownloadCenterTemp").join(ID);
            assert_eq!(Path::new(&job.task.work_dir), work);
            for path in [work.parent().unwrap(), &work] {
                assert_eq!((uid(path), mode(path)), (0, 0o700), "{}", path.display());
            }
            assert!(!job.is_misplaced(&world));
        }
    }
    // Where it is unfinished and where people are led to
    let job = Job::url("alice", &world.home("alice"), "film.mkv");
    let mut task = job.task.clone();
    task.work_dir = text(world.work());
    assert_eq!(world.files.folder_of(&task).folder, world.home("alice"));
    let shown = world
        .files
        .shown_folder("alice", &world.work().join("x.bin"));
    assert_eq!(shown, format!("@DownloadCenterTemp/{ID}/x.bin"));
}

/// Somebody has made what the private folder would be.
#[test]
fn not_in_what_somebody_else_made() {
    let Some(world) = World::new() else { return };
    let temp = world.work().parent().unwrap().to_owned();
    let job = Job::url("alice", &world.home("alice"), "film.mkv");
    let refused = |context: &str| {
        let why = why(job.prepare(&world));
        assert!(why.contains("it is not used"), "{context}: {why}");
        world.intact(context);
    };
    symlink(world.a.join(".system"), &temp).unwrap();
    refused("a link for all");
    fs::remove_file(&temp).unwrap();
    folder(&temp, 0, 0o700);
    symlink(world.a.join(".system"), world.work()).unwrap();
    refused("a link for one");
    fs::remove_file(world.work()).unwrap();
    folder(&world.work(), ALICE, 0o700);
    refused("the folder of another account");
    give(&world.work(), 0);
    fs::set_permissions(world.work(), fs::Permissions::from_mode(0o777)).unwrap();
    job.prepare(&world).unwrap();
    assert_eq!(mode(&world.work()), 0o700, "closed");
}

/// Data of regular users never goes to a drive that others can read as a whole,
/// and nothing where no volume is.
#[test]
fn no_private_folder() {
    let Some(world) = World::new() else { return };
    let usb = world.small.join("films");
    for (owner, temp) in [
        ("alice", usb.clone()),
        ("admin", PathBuf::from("/etc")),
        ("admin", world.a.join("Gone/x")),
        ("admin", world.b.clone()),
    ] {
        let job = Job::url(owner, &temp, "film.mkv");
        let why = why(job.prepare(&world));
        assert!(why.starts_with("No private temporary folder"), "{why}");
        assert_eq!(world.files.start(&job.task, job.admin).work_dir, "");
    }
    let job = Job::url("admin", &usb, "film.mkv").moved_to(&world.home("alice"));
    assert_eq!(
        Path::new(&job.prepare(&world).unwrap().work_dir),
        world.work()
    );
    let job = Job::url("admin", &world.home("alice"), "film.mkv").moved_to(&usb);
    why(job.prepare(&world));
}

/// The volume of the destination is not mounted: its folder is there, on the
/// volume of the system. Nothing is made in it.
#[test]
fn nothing_for_a_missing_volume() {
    let Some(world) = World::new() else { return };
    let mut job = Job::url("admin", &world.download(), "film.mkv");
    let gone = world.download().join("mount/@DownloadCenterTemp").join(ID);
    fs::create_dir_all(world.download().join("mount")).unwrap();
    assert!(crate::files::private::open_work(&gone, 0, true).is_err());
    assert_eq!(names(&world.download().join("mount")), set([]));
    // An older version's folder on it
    job.task.work_dir = text(world.gone().join("@DownloadCenterTemp").join(ID));
    assert!(why(job.prepare(&world)).contains("could not be moved"));
    job.task.work_dir = String::new();
    job.task.move_dir = text(world.gone().join("films"));
    why(job.prepare(&world));
    // It went away since
    job.task.work_dir = text(world.work());
    data(&world.work().join("film.mkv"), "FILM");
    job.moving();
    let error = job.deliver(&world).unwrap_err();
    assert!(!error.missing, "{}", error.text);
    assert_eq!(read(&world.work().join("film.mkv")), "FILM");
    job.removed(true);
    job.clean_up(&world, false);
    assert!(
        !there(world.gone().parent().unwrap()),
        "made on the wrong volume"
    );
}

/// Versions up to 1.3 downloaded in the homes and at the root of shares. What
/// the engines wrote is carried over, on the same volume and to another one;
/// what others put there is not, and stays.
#[test]
fn from_an_old_temporary_folder() {
    let Some(world) = World::new() else { return };
    let conf = world.a.join(".system/conf");
    for (owner, base, to) in [
        ("alice", world.home("alice"), world.home("alice")),
        ("admin", world.download(), world.download()),
        ("admin", world.download(), world.media()),
        ("admin", world.home("bob"), world.media()),
    ] {
        let old = base.join("@DownloadCenterTemp").join(ID);
        folder(&base.join("@DownloadCenterTemp"), 0, 0o775);
        folder(&old, 0, 0o775);
        data(&old.join("film.mkv"), "PARTIAL");
        put(&old.join(".film.mkv.dcdl"), "CONTROL", 0, 0o600);
        data(&old.join("film.mkv.aria2"), "CONTROL");
        let mut job = Job::url(owner, &base, "film.mkv").moved_to(&to);
        job.task.work_dir = text(&old);
        assert!(job.is_misplaced(&world));
        // Of others
        data(&old.join("sub/b.bin"), "B");
        data(&old.join("other.bin"), "B");
        symlink(&conf, old.join("evil.conf")).unwrap();
        fs::hard_link(&conf, old.join("hard.conf")).unwrap();

        job.prepared(&world);
        let work = if to == world.media() {
            world.work_b()
        } else {
            world.work()
        };
        assert_eq!(Path::new(&job.task.work_dir), work);
        assert_eq!(
            names(&work),
            set(["film.mkv", ".film.mkv.dcdl", "film.mkv.aria2"])
        );
        assert_eq!(read(&work.join("film.mkv")), "PARTIAL");
        assert_eq!(
            names(&old),
            set(["sub", "other.bin", "evil.conf", "hard.conf"])
        );
        world.intact("carried");
        assert!(!job.is_misplaced(&world));
        assert!(!job.task.options.check, "only a torrent is checked");
        fs::remove_dir_all(base.join("@DownloadCenterTemp")).unwrap();
        fs::remove_dir_all(work).unwrap();
    }
    // Without anything of others, nothing is left of it
    let old = world.home("alice").join("@DownloadCenterTemp").join(ID);
    data(&old.join("film.mkv"), "PARTIAL");
    let mut job = Job::url("alice", &world.home("alice"), "film.mkv");
    job.task.work_dir = text(&old);
    job.prepared(&world);
    assert_eq!(names(&world.home("alice")), set([]));
}

/// Whoever may rename things in a folder can put a file of root's there under a
/// name of the task's, to be given it. The engines' files can be read by all.
#[test]
fn a_secret_under_the_name_of_a_file() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let old = home.join("@DownloadCenterTemp").join(ID);
    let mut url = Job::url("alice", &home, "film.mkv");
    url.task.work_dir = text(&old);
    let mut torrent = Job::torrent("alice", &home, "Show", &["Show/a.mkv"]);
    torrent.task.work_dir = text(&old);
    let in_place = Job::torrent("alice", &home, "Show", &["Show/a.mkv"]);
    let single = Job::torrent("alice", &home, "film.mkv", &["film.mkv"]);
    for (mut job, secret) in [
        (url, old.join("film.mkv")),
        (torrent, old.join("Show/a.mkv")),
        (in_place, home.join("Show/a.mkv")),
        (single, home.join("film.mkv")),
    ] {
        put(&secret, "SECRET", 0, 0o600);
        job.prepared(&world);
        assert_eq!(read(&secret), "SECRET");
        walk(&world.work(), &mut |path, st| {
            assert!(st.is_dir(), "{} was taken", path.display());
        });
        fs::remove_file(&secret).unwrap();
        fs::remove_dir_all(world.work()).unwrap();
    }
}

/// Only the files of its list, and it is checked again.
#[test]
fn a_torrent_from_an_old_temporary_folder() {
    let Some(world) = World::new() else { return };
    let old = world.home("alice").join("@DownloadCenterTemp").join(ID);
    for name in ["Show/a.mkv", "Show/extra.sh", "loose.bin"] {
        data(&old.join(name), "x");
    }
    // Links in the place of its folders and files
    symlink(world.a.join("homes/bob"), old.join("Show/sub")).unwrap();
    let files = ["Show/a.mkv", "Show/sub/secret", "Show/gone.mkv"];
    let mut job = Job::torrent("alice", &world.home("alice"), "Show", &files);
    job.task.work_dir = text(&old);
    job.prepared(&world);
    assert!(job.task.options.check);
    let work = tree(&world.work());
    assert!(work.contains_key("Show/a.mkv"), "{work:?}");
    assert!(!work.contains_key("Show/extra.sh") && !work.contains_key("loose.bin"));
    assert!(!work.keys().any(|name| name.contains("secret")), "{work:?}");
    world.intact("carried");
}

/// The way into the old folder is somebody's link.
#[test]
fn an_old_temporary_folder_behind_a_link() {
    let Some(world) = World::new() else { return };
    let temp = world.home("alice").join("@DownloadCenterTemp");
    folder(&temp, 0, 0o777);
    symlink(world.a.join("homes/bob"), temp.join(ID)).unwrap();
    let mut job = Job::url("alice", &world.home("alice"), "secret");
    job.task.work_dir = text(temp.join(ID));
    assert!(why(job.prepare(&world)).contains("replaced by a link"));
    world.intact("a link");
}

/// 0.9.x downloaded torrents where their data belongs.
#[test]
fn a_torrent_downloaded_in_place() {
    let Some(world) = World::new() else { return };
    for to in [None, Some(world.media())] {
        let files = ["Show/a.mkv", "Show/sub/b.mkv"];
        let mut job = Job::torrent("admin", &world.download(), "Show", &files);
        if let Some(to) = &to {
            job = job.moved_to(to);
        }
        for file in files {
            data(&world.download().join(file), file);
        }
        put(&world.download().join("Show/theirs"), "THEIRS", BOB, 0o644);
        put(
            &world.download().join("Show/gone.mkv"),
            "THEIRS",
            BOB,
            0o644,
        );
        assert!(job.is_misplaced(&world));
        job.prepared(&world);
        let work = if to.is_some() {
            world.work_b()
        } else {
            world.work()
        };
        assert_eq!(Path::new(&job.task.work_dir), work);
        for file in files {
            assert_eq!(read(&work.join(file)), file);
        }
        assert!(job.task.options.check);
        let left = names(&world.download().join("Show"));
        assert_eq!(left, set(["theirs", "gone.mkv"]));
        fs::remove_dir_all(world.download().join("Show")).unwrap();
    }
}

/// Up to 1.3 a torrent went on with data it found at its destination, maybe
/// under another name. It has its own name in the private folder.
#[test]
fn a_torrent_that_went_on_with_what_was_there() {
    let Some(world) = World::new() else { return };
    let found = world.download().join("Show (1)");
    data(&found.join("a.mkv"), "PARTIAL");
    let mut job = Job::torrent("admin", &world.download(), "Show", &["Show/a.mkv"]);
    job.task.data_path = text(&found);
    job.prepared(&world);
    assert_eq!(read(&world.work().join("Show/a.mkv")), "PARTIAL");
    assert_eq!((&*job.task.data_path, &*job.task.options.root), ("", ""));
    assert!(job.task.options.check && !there(&found));
    // What belongs to somebody stays with them
    put(&found.join("a.mkv"), "THEIRS", ALICE, 0o644);
    fs::remove_dir_all(world.work()).unwrap();
    job.task.data_path = text(&found);
    job.prepared(&world);
    assert_eq!(read(&found.join("a.mkv")), "THEIRS");
}

/// Data that is at its destination stays there, and the engine gets a private
/// folder to seed from.
#[test]
fn a_torrent_that_is_handed_over() {
    let Some(world) = World::new() else { return };
    let show = world.download().join("Show");
    data(&show.join("a.mkv"), "FILM");
    let mut job = Job::torrent("admin", &world.download(), "Show", &["Show/a.mkv"]);
    job.task.data_path = text(&show);
    job.task.finished_at = 1;
    let old = world.download().join("@DownloadCenterTemp").join(ID);
    for work in ["".to_owned(), text(world.work()), text(&old)] {
        job.task.work_dir = work;
        let places = job.prepare(&world).unwrap();
        assert_eq!(Path::new(&places.work_dir), world.work());
        assert_eq!(places.data_path, text(&show));
        assert_eq!(read(&show.join("a.mkv")), "FILM");
        assert_eq!(names(&world.work()), set([]));
    }
}

/// 1.5.1 was stopped while its engine brought a complete torrent to the volume of
/// its destination: while it copied the files, while it deleted them here, and
/// when it had done both. Every file is whole in the end.
#[test]
fn a_torrent_on_its_way_to_another_volume() {
    const FILES: [&str; 3] = ["Show/a.mkv", "Show/b.mkv", "Show/sub/c.mkv"];
    let Some(world) = World::new() else { return };
    let (here, away) = (world.work(), world.work_b());
    let whole = |name: &str| format!("ALL OF {name}");
    for (here_are, there_are, begun) in [
        (&FILES[..], &FILES[..0], None),
        (&FILES[..], &FILES[..1], Some(FILES[1])),
        (&FILES[..], &FILES[..], None),
        (&FILES[2..], &FILES[..], None),
        (&FILES[..0], &FILES[..], None),
    ] {
        for one_folder in [true, false] {
            let context = format!("{here_are:?}, {there_are:?}, {begun:?}, {one_folder}");
            let home = world.home("alice");
            let mut job = Job::torrent("alice", &home, "Show", &FILES);
            job = job.moved_to(&world.media());
            job.task.work_dir = text(&here);
            job.task.finished_at = 1;
            job.task.state = State::Moving(Mover::Torrent(HandOver::Open));
            folder(here.parent().unwrap(), 0, 0o700);
            if one_folder || !here_are.is_empty() {
                folder(&here, 0, 0o700);
            }
            for name in here_are {
                data(&here.join(name), &whole(name));
            }
            for name in there_are {
                data(&away.join(name), &whole(name));
            }
            if let Some(name) = begun {
                // With the size it was to have, and nothing in it yet. The clock
                // of a file system goes in steps
                sleep(Duration::from_millis(12));
                data(&away.join(name), &"\0".repeat(whole(name).len()));
            }
            // Twice, as after a crash before the first answer was stored
            for _ in 0..2 {
                let places = job.prepare(&world).unwrap();
                assert_eq!(Path::new(&places.work_dir), away, "{context}");
                assert!(places.check, "{context}");
                for name in FILES {
                    assert_eq!(read(&away.join(name)), whole(name), "{context}");
                }
                for name in here_are {
                    assert_eq!(read(&here.join(name)), whole(name), "{context}");
                }
            }
            for work in [&here, &away] {
                let _ = fs::remove_dir_all(work);
            }
        }
    }
}

/// The name for a destination it did not reach is not where the data is.
#[test]
fn another_name_is_given_up() {
    let Some(world) = World::new() else { return };
    let mut job = Job::torrent("admin", &world.download(), "Show", &["Show/a.mkv"]);
    job.prepared(&world);
    data(&world.work().join("Show/a.mkv"), "FILM");
    job.task.options.root = "Show (1)".to_owned();
    assert_eq!(job.prepare(&world).unwrap().root, "");
    fs::rename(world.work().join("Show"), world.work().join("Show (1)")).unwrap();
    assert_eq!(job.prepare(&world).unwrap().root, "Show (1)");
}

fn official(world: &World) -> PathBuf {
    world
        .download()
        .join("@DownloadStationTempFiles/alice/Show.torrent.1")
}

/// An imported task goes on in the folder of the official package, or with a copy
/// of it when it is a torrent. It gets an empty one when that is not there, but
/// not when only the volume is missing.
#[test]
fn an_imported_task() {
    let Some(world) = World::new() else { return };
    let official = official(&world);
    for torrent in [false, true] {
        let mut job = match torrent {
            true => Job::torrent("alice", &world.home("alice"), "Show", &["Show/a.mkv"]),
            false => Job::url("alice", &world.home("alice"), "film.mkv"),
        };
        job.task.options.official = true;
        job.task.work_dir = text(&official);
        assert_eq!(job.prepare(&world), Err(Unprepared::NoOfficialFolder));
        data(&official.join("Show/a.mkv"), "PARTIAL");
        let before = tree(&world.download());
        let places = job.prepare(&world).unwrap();
        assert_eq!(job.is_misplaced(&world), torrent);
        if torrent {
            assert_eq!(Path::new(&places.work_dir), world.work());
            assert_eq!(read(&world.work().join("Show/a.mkv")), "PARTIAL");
            assert!(places.check);
        } else {
            assert_eq!(places, job.task.places(), "goes on there");
        }
        assert_eq!(tree(&world.download()), before);
        fs::remove_dir_all(world.download().join("@DownloadStationTempFiles")).unwrap();
        job.task.work_dir = text(world.gone().join("@DownloadStationTempFiles/x"));
        let why = why(job.prepare(&world));
        assert!(why.starts_with("Cannot create temporary folder"), "{why}");
        symlink(
            world.a.join("homes/bob"),
            official.ancestors().nth(2).unwrap(),
        )
        .unwrap();
        job.task.work_dir = text(&official);
        assert!(super::prepare::why(job.prepare(&world)).contains("replaced by a link"));
        fs::remove_file(official.ancestors().nth(2).unwrap()).unwrap();
    }
}

/// Data can only be handed over on its volume. An imported torrent is copied
/// there, and the official package keeps what it has.
#[test]
fn an_imported_torrent_for_another_volume() {
    let Some(world) = World::new() else { return };
    let official = official(&world);
    data(&official.join("Show/a.mkv"), "PARTIAL");
    put(&official.join("Show/b.mkv"), "PARTIAL", ALICE, 0o644);
    data(&official.join("Show/other"), "x");
    let files = ["Show/a.mkv", "Show/b.mkv"];
    let mut job = Job::torrent("alice", &world.home("alice"), "Show", &files);
    job.task.options.official = true;
    job.task.work_dir = text(&official);
    job.task.move_dir = text(world.media());
    let before = tree(&official);
    assert!(job.is_misplaced(&world));
    job.prepared(&world);
    assert_eq!(Path::new(&job.task.work_dir), world.work_b());
    assert!(job.task.options.check);
    assert_eq!(names(&world.work_b().join("Show")), set(["a.mkv", "b.mkv"]));
    assert_eq!(tree(&official), before);
    // Like any other from now on
    assert!(!job.is_misplaced(&world));
    assert_eq!(job.prepare(&world).unwrap().work_dir, job.task.work_dir);
}

/// Something of the name of a new torrent is at its destination: it is taken
/// over, if the files are known.
#[test]
fn a_new_torrent_whose_data_is_there() {
    let Some(world) = World::new() else { return };
    let mut job = Job::torrent("admin", &world.download(), "Show", &["Show/a.mkv"]);
    job = job.moved_to(&world.media());
    let start = |job: &Job| world.files.start(&job.task, job.admin);
    assert_eq!(start(&job).adopt_from, "");
    fs::create_dir(world.media().join("Show")).unwrap();
    assert_eq!(start(&job).adopt_from, text(world.media()));
    assert_eq!(start(&job).work_dir, text(world.work_b()));
    job.task.source = "magnet:?xt=urn:btih:x&dn=Show".to_owned();
    assert_eq!(start(&job).adopt_from, "", "the files are not known");
}
