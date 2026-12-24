//! What goes when a task goes, and what stays.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use super::world::{
    ALICE, BOB, ID, Job, World, age, data, folder, give, killed, names, put, read, set, there, tree,
};
use crate::files::nas::text;
use crate::state::State;
use crate::step::Tidy;

const OTHER: &str = "ffffffffffffffffffffffffffffffffffffffff";

/// A finished URL download of a version before 2.0, which did not write down
/// what it had moved.
fn done(world: &World, owner: &str, name: &str) -> Job {
    let to = world.home("alice");
    let mut job = Job::url(owner, &to, name);
    job.task.state = State::Done;
    job.task.data_path = text(to.join(name));
    job
}

#[test]
fn only_the_file() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let at = home.join("film.mkv");
    let mut job = done(&world, "alice", "film.mkv");
    let mut deletes = |what: &str| {
        for resumed in [false, true] {
            job.removed(true);
            job.clean_up(&world, resumed);
            job.clean_up(&world, resumed);
        }
        world.intact(what);
        !there(&at)
    };
    put(&at, "FILM", ALICE, 0o644);
    assert!(deletes("its file"));
    data(&at, "FILM");
    assert!(deletes("still root's"));
    // Something else has its name
    put(&at.join("in it"), "THEIRS", ALICE, 0o644);
    assert!(!deletes("a folder"));
    fs::remove_dir_all(&at).unwrap();
    symlink(world.a.join("homes/bob/secret"), &at).unwrap();
    assert!(!deletes("a link"));
    fs::remove_file(&at).unwrap();
    put(&at, "THEIRS", BOB, 0o644);
    assert!(!deletes("somebody else's"));
}

/// What was moved is known by more than its name and its owner.
#[test]
fn the_file_that_was_moved() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let at = home.join("film.mkv");
    for (what, change, goes) in [
        ("as it was", (|_| {}) as fn(&Path), true),
        ("given to another account", |at| give(at, BOB), true),
        (
            "written to",
            |at| fs::write(at, "FILM and more").unwrap(),
            true,
        ),
        (
            "written to by another account",
            |at| {
                fs::write(at, "THEIRS").unwrap();
                give(at, BOB);
            },
            false,
        ),
        (
            "replaced",
            |at| {
                put(&at.with_file_name("new"), "FILM", ALICE, 0o644);
                fs::rename(at.with_file_name("new"), at).unwrap();
            },
            false,
        ),
    ] {
        let mut job = Job::url("alice", &home, "film.mkv");
        job.prepared(&world);
        data(&world.work().join("film.mkv"), "FILM");
        job.moving();
        job.task.data_path = job.deliver(&world).unwrap();
        job.task.state = State::Done;
        assert_eq!(read(&at), "FILM");
        change(&at);
        job.removed(true);
        job.clean_up(&world, false);
        assert_eq!(!there(&at), goes, "{what}");
        let _ = fs::remove_file(&at);
    }
}

/// The folder of the data is a link by now.
#[test]
fn not_through_a_link() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let show = ["Show/a.mkv", "Show/sub/b.mkv"];
    let mut torrent = Job::torrent("alice", &home, "Show", &show);
    torrent.task.data_path = text(home.join("Show"));
    torrent.task.finished_at = 1;
    let aside = home.with_file_name("aside");
    let theirs = world.home("bob");
    for file in ["film.mkv", show[0], show[1]] {
        put(&theirs.join(file), "THEIRS", ALICE, 0o644);
    }
    let before = tree(&theirs);
    fs::rename(&home, &aside).unwrap();
    symlink(&theirs, &home).unwrap();
    for mut job in [torrent, done(&world, "alice", "film.mkv")] {
        for with_data in [true, false] {
            job.task.work_dir = text(home.join("@DownloadCenterTemp").join(ID));
            data(&theirs.join("@DownloadCenterTemp").join(ID).join("x"), "x");
            job.removed(with_data);
            job.clean_up(&world, false);
            job.tidy(&Tidy::LeaveTemp(job.task.work_dir.clone()));
            fs::remove_dir_all(theirs.join("@DownloadCenterTemp")).unwrap();
            assert_eq!(tree(&theirs), before);
        }
    }
}

/// After the daemon was started again, what is newer than the removal is
/// somebody else's by now.
#[test]
fn what_came_later_stays() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let at = home.join("film.mkv");
    put(&at, "NEW", ALICE, 0o644);
    put(&home.join("Show/a.mkv"), "NEW", ALICE, 0o644);
    let mut torrent = Job::torrent("alice", &home, "Show", &["Show/a.mkv"]);
    torrent.task.data_path = text(home.join("Show"));
    let url = done(&world, "alice", "film.mkv");
    for mut job in [url, torrent] {
        job.removed(true);
        job.task.removed_at -= 60;
        let before = tree(&home);
        job.clean_up(&world, true);
        assert_eq!(tree(&home), before);
        job.clean_up(&world, false);
        assert!(tree(&home).len() < before.len());
    }
    assert_eq!(names(&home), set([]));
}

/// A torrent takes its files, and the folders that are empty then.
#[test]
fn a_torrent_keeps_what_others_put_there() {
    let Some(world) = World::new() else { return };
    let download = world.download();
    let files = ["Movies/a.mkv", "Movies/sub/b.mkv", "Movies/c.mkv"];
    let mut job = Job::torrent("admin", &download, "Movies", &files);
    job.task.data_path = text(download.join("Movies"));
    job.task.finished_at = 1;
    job.removed(true);
    for file in &files[..2] {
        data(&download.join(file), "x");
    }
    put(&download.join("Movies/c.mkv"), "THEIRS", BOB, 0o644);
    put(&download.join("Movies/keep.txt"), "THEIRS", BOB, 0o644);
    job.clean_up(&world, false);
    assert_eq!(names(&download.join("Movies")), set(["c.mkv", "keep.txt"]));
    // Nothing of others: the folder goes too, whatever it is called there
    data(&download.join("Movies (1)/a.mkv"), "x");
    fs::create_dir(download.join("Movies (1)/empty")).unwrap();
    job.task.data_path = text(download.join("Movies (1)"));
    job.clean_up(&world, false);
    assert_eq!(names(&download.join("Movies (1)")), set(["empty"]));
    fs::remove_dir(download.join("Movies (1)/empty")).unwrap();
    job.clean_up(&world, false);
    assert_eq!(names(&download), set(["Movies"]));
}

/// Kept data stays, and without data that was moved there is nothing to delete.
#[test]
fn what_is_kept() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    put(&home.join("film.mkv"), "FILM", ALICE, 0o644);
    let mut job = done(&world, "alice", "film.mkv");
    job.removed(false);
    job.clean_up(&world, false);
    // It never arrived: this one is not its own
    job.removed(true);
    job.task.data_path = String::new();
    job.task.state = State::Paused;
    job.clean_up(&world, false);
    assert_eq!(read(&home.join("film.mkv")), "FILM");
    // The folder itself is no data, nor is a share
    for path in [&home, &world.download(), &world.a.join("homes/alice")] {
        job.task.state = State::Done;
        job.task.data_path = text(path);
        job.clean_up(&world, false);
        let mut torrent = Job::torrent("admin", path, "x", &["x/film.mkv"]);
        torrent.task.data_path = text(path);
        torrent.removed(true);
        torrent.clean_up(&world, false);
    }
    assert_eq!(read(&home.join("film.mkv")), "FILM");
    assert!(there(&world.download()));
}

/// The private folder of an unfinished download, and what a move left.
#[test]
fn an_unfinished_download() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    for with_data in [false, true] {
        for torrent in [false, true] {
            let mut job = match torrent {
                true => Job::torrent("alice", &home, "Show", &["Show/a.mkv"]),
                false => Job::url("alice", &home, "film.mkv"),
            };
            job.prepared(&world);
            for name in ["film.mkv", ".film.mkv.dcdl", "Show/a.mkv", "strange/x"] {
                data(&world.work().join(name), "PARTIAL");
            }
            let seed = world.work().with_file_name(format!("{ID}.seed"));
            data(&seed.join("Show/a.mkv"), "PARTIAL");
            let partial = home.join(format!(".dc-part-{ID}"));
            folder(&partial, 0, 0o700);
            data(&partial.join(ID), "PART");
            put(&home.join("film.mkv"), "THEIRS", ALICE, 0o644);
            job.removed(with_data);
            job.clean_up(&world, false);
            job.clean_up(&world, false);
            world.is_tidy("cleaned up");
            assert_eq!(names(&home), set(["film.mkv"]));
        }
    }
}

/// Of the official package's folder nothing goes, and of an old temporary one
/// only the task's own files.
#[test]
fn folders_that_are_not_private() {
    let Some(world) = World::new() else { return };
    let official = world.download().join("@DownloadStationTempFiles/alice/x");
    data(&official.join("film.mkv"), "PARTIAL");
    let mut job = Job::url("alice", &world.home("alice"), "film.mkv");
    job.task.options.official = true;
    job.task.work_dir = text(&official);
    job.removed(true);
    job.clean_up(&world, false);
    job.tidy(&Tidy::LeaveTemp(text(&official)));
    assert_eq!(read(&official.join("film.mkv")), "PARTIAL");
    fs::remove_file(official.join("film.mkv")).unwrap();
    // Not even when it is empty
    job.clean_up(&world, false);
    job.tidy(&Tidy::LeaveTemp(text(&official)));
    assert!(there(&official));

    let temp = world.home("alice").join("@DownloadCenterTemp");
    let old = temp.join(ID);
    job.task.work_dir = text(&old);
    data(&old.join("film.mkv"), "PARTIAL");
    put(&old.join(".film.mkv.dcdl"), "CONTROL", 0, 0o600);
    put(&old.join("notes.txt"), "THEIRS", ALICE, 0o644);
    job.clean_up(&world, false);
    assert_eq!(names(&old), set(["notes.txt"]));
    fs::remove_file(old.join("notes.txt")).unwrap();
    job.clean_up(&world, false);
    assert!(!there(&temp));
}

/// A torrent's file of shared pieces, but not another's.
#[test]
fn part_files() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let own = home.join(format!(".{ID}.parts"));
    data(&home.join(format!(".{OTHER}.parts")), "x");
    let mut job = Job::torrent("alice", &home, "Show", &["Show/a.mkv"]);
    job.task.data_path = text(home.join("Show"));
    let folders = Tidy::PartFiles(vec![text(world.media()), text(&home)]);
    data(&own, "x");
    job.tidy(&folders);
    assert!(!there(&own));
    data(&own, "x");
    job.removed(false);
    job.clean_up(&world, false);
    assert!(!there(&own));
    put(&own, "THEIRS", ALICE, 0o644);
    job.tidy(&folders);
    assert_eq!(read(&own), "THEIRS");
    assert!(there(&home.join(format!(".{OTHER}.parts"))));
}

/// Cut off at each moment, then done again after a start.
#[test]
fn cut_off_anywhere() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let files = ["Show/a.mkv", "Show/sub/b.mkv", "Show/sub/deep/c.mkv"];
    for n in 0.. {
        let mut job = Job::torrent("alice", &home, "Show", &files);
        job.prepared(&world);
        data(&world.work().join("Show/a.mkv"), "x");
        for file in files {
            put(&home.join(file), "x", ALICE, 0o644);
        }
        put(&home.join("Show/theirs"), "THEIRS", ALICE, 0o644);
        job.task.data_path = text(home.join("Show"));
        job.removed(true);
        let ended = killed(n, || job.clean_up(&world, false)).is_some();
        // Somebody has the name of a file that is gone
        let theirs = home.join("Show/a.mkv");
        let replaced = !there(&theirs) && there(&home.join("Show"));
        if replaced {
            put(&theirs, "THEIRS", BOB, 0o644);
        }
        job.clean_up(&world, true);
        let left: BTreeSet<String> = tree(&home).into_keys().collect();
        let mut wanted = set(["Show", "Show/theirs"]);
        if replaced {
            wanted.insert("Show/a.mkv".to_owned());
        }
        assert_eq!(left, wanted, "{n}");
        world.is_tidy("cleaned up");
        fs::remove_dir_all(home.join("Show")).unwrap();
        if ended {
            break;
        }
    }
}

/// Private folders of no task: only old ones, only root's, only with the name
/// of a task, and never through a link.
#[test]
fn the_daily_sweep() {
    let Some(world) = World::new() else { return };
    let known = BTreeSet::from([ID.to_owned()]);
    let old_places = [world.download(), world.home("bob"), world.media()];
    let mut stay = Vec::new();
    let mut go = Vec::new();
    for base in [&world.a, &world.b, &world.small]
        .into_iter()
        .chain(&old_places)
    {
        let temp = base.join("@DownloadCenterTemp");
        folder(&temp, 0, 0o700);
        let make = |name: &str, days: u64, uid: u32| {
            let path = temp.join(name);
            folder(&path, 0, 0o700);
            data(&path.join("x/y"), "x");
            give(&path, uid);
            age(&path, days);
            path
        };
        go.push(make(OTHER, 8, 0));
        go.push(make(&format!("{OTHER}.seed"), 8, 0));
        stay.push(make(ID, 8, 0));
        stay.push(make(&format!("{ID}.seed"), 8, 0));
        stay.push(make(&OTHER.replace('f', "a"), 6, 0));
        stay.push(make(&OTHER.replace('f', "b"), 8, BOB));
        stay.push(make("stale", 8, 0));
        // Data that somebody has moved there
        let open = make(&OTHER.replace('f', "d"), 8, 0);
        fs::set_permissions(&open, fs::Permissions::from_mode(0o775)).unwrap();
        stay.push(open);
        stay.push(make(&OTHER.to_uppercase(), 8, 0));
        symlink(world.a.join(".system"), temp.join(OTHER.replace('f', "c"))).unwrap();
    }
    // One that is not only root's, and one that is a link
    let theirs = world.home("alice").join("@DownloadCenterTemp");
    data(&theirs.join(OTHER).join("x"), "x");
    age(&theirs.join(OTHER), 8);
    give(&theirs, ALICE);
    stay.push(theirs.join(OTHER));
    let public = world.a.join("Public/@DownloadCenterTemp");
    symlink(
        theirs.parent().unwrap().join("@DownloadCenterTemp"),
        &public,
    )
    .unwrap();

    let everything = |paths: &[std::path::PathBuf]| paths.iter().all(|path| there(path));
    let shared = world.files.clone().for_development();
    shared.sweep_folders(&known);
    assert!(everything(&go), "a development instance");
    world.files.sweep_folders(&known);
    assert!(
        everything(&stay),
        "{:?}",
        stay.iter().find(|path| !there(path))
    );
    let left: Vec<_> = go.iter().filter(|path| there(path)).collect();
    assert!(left.is_empty(), "{left:?}");
    world.intact("swept");
    // The last one of an old place takes the folder with it
    let temp = world.home("bob").join("@DownloadCenterTemp");
    fs::remove_dir_all(&temp).unwrap();
    folder(&temp, 0, 0o700);
    world.files.sweep_folders(&known);
    assert!(!there(&temp) && there(&world.a.join("@DownloadCenterTemp")));
}

/// The daemon ends: the sweep and a large folder end between two files.
#[test]
fn stopping() {
    let Some(world) = World::new() else { return };
    use crate::coordinator::FileWork;
    let old = world.a.join("@DownloadCenterTemp").join(OTHER);
    data(&old.join("x"), "x");
    age(&old, 8);
    let files = world.files.clone();
    files.stop_sweeping();
    files.sweep_folders(&BTreeSet::new());
    assert!(there(&old));

    let home = world.home("alice");
    let list: Vec<String> = (0..100).map(|n| format!("Show/{n}")).collect();
    let list: Vec<&str> = list.iter().map(|path| &**path).collect();
    let mut job = Job::torrent("alice", &home, "Show", &list);
    for file in &list {
        put(&home.join(file), "x", ALICE, 0o644);
    }
    job.task.data_path = text(home.join("Show"));
    job.removed(true);
    job.stopping.set(true);
    job.clean_up(&world, false);
    assert_eq!(names(&home.join("Show")).len(), 100);
    job.stopping.set(false);
    job.clean_up(&world, false);
    assert!(!there(Path::new(&job.task.data_path)));
}
