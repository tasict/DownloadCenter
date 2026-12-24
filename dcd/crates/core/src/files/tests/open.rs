//! What of a task is shown to people.

use std::fs;
use std::io::Read;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::handing::ENGINE;
use super::torrent::for_engine;
use super::world::{ALICE, BOB, ID, Job, World, data, folder, give, put, put_list};
use crate::files::NotOpened::{self, Foreign, NotFound};
use crate::files::nas::text;
use crate::files::own::SHORT;
use crate::state::State;

fn open(world: &World, job: &Job, path: &str) -> Result<String, NotOpened> {
    let mut content = String::new();
    let mut file = world.files.open_file(&job.task, job.admin, path)?;
    file.read_to_string(&mut content).unwrap();
    Ok(content)
}

/// A finished URL download of alice.
fn finished(world: &World, name: &str) -> Job {
    let mut job = Job::url("alice", &world.home("alice"), name);
    job.task.state = State::Done;
    job.task.data_path = text(world.home("alice").join(name));
    job
}

#[test]
fn the_file_of_a_url() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let at = home.join("notes.txt");
    let secret = world.a.join("homes/bob/secret");
    let job = finished(&world, "notes.txt");
    let opened = || open(&world, &job, "notes.txt");
    assert_eq!(opened(), Err(NotFound));
    put(&at, "MINE", ALICE, 0o600);
    assert_eq!(opened().unwrap(), "MINE");
    // One more name for it is no reason to refuse it
    fs::hard_link(&at, home.join("again.txt")).unwrap();
    assert_eq!(opened().unwrap(), "MINE");
    fs::remove_file(&at).unwrap();
    fs::hard_link(&secret, &at).unwrap();
    assert_eq!(opened(), Err(Foreign), "a hard link");
    fs::remove_file(&at).unwrap();
    symlink(&secret, &at).unwrap();
    assert_eq!(opened(), Err(Foreign), "a link");
    fs::remove_file(&at).unwrap();
    // Belongs to somebody else, and has no other name either
    for uid in [0, BOB] {
        put(&at, "THEIRS", uid, 0o600);
        assert_eq!(opened(), Err(Foreign), "of {uid}");
    }
    fs::remove_file(&at).unwrap();
    folder(&at, ALICE, 0o755);
    assert_eq!(opened(), Err(Foreign), "a folder");
    fs::rename(&home, home.with_file_name("aside")).unwrap();
    symlink(world.home("bob"), &home).unwrap();
    put(&world.home("bob").join("notes.txt"), "THEIRS", ALICE, 0o644);
    assert_eq!(opened(), Err(Foreign), "through a link");
}

/// A path in the list of files cannot lead out of the task.
#[test]
fn nothing_outside_the_task() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    data(&home.join("Show/a.mkv"), "A");
    give(&home.join("Show/a.mkv"), ALICE);
    put(&home.join("private.txt"), "PRIVATE", ALICE, 0o600);
    let mut job = Job::torrent("alice", &home, "Show", &["Show/a.mkv"]);
    job.task.data_path = text(home.join("Show"));
    assert_eq!(open(&world, &job, "Show/a.mkv").unwrap(), "A");
    for path in [
        "Show/../private.txt",
        "../private.txt",
        "/etc/passwd",
        "Show/b.mkv",
        "",
        "Show//../../private.txt",
    ] {
        assert_eq!(open(&world, &job, path), Err(NotFound), "{path}");
    }
    // The folder of the task itself was set to something else
    job.task.data_path = String::new();
    job.task.work_dir = text(world.a.join("homes/bob"));
    job.task.temp_dir = text(&home);
    assert_eq!(open(&world, &job, "secret"), Err(Foreign));
}

/// While it is downloaded its file is root's. Only an administrator's task may
/// show what is not in a private folder and not for everybody.
#[test]
fn while_it_is_downloaded() {
    let Some(world) = World::new() else { return };
    for owner in ["alice", "admin"] {
        let mut job = Job::url(owner, &world.home("alice"), "film.mkv");
        job.prepared(&world);
        put(&world.work().join("film.mkv"), "FILM", 0, 0o600);
        job.task.state = State::Downloading;
        assert_eq!(open(&world, &job, "film.mkv").unwrap(), "FILM");
        // With a name that is too long for its control file
        put(&world.work().join(SHORT), "LONG", 0, 0o600);
        assert_eq!(open(&world, &job, "other.mkv").unwrap(), "LONG");

        let official = world.download().join("@DownloadStationTempFiles/x");
        job.task.options.official = true;
        job.task.work_dir = text(&official);
        put(&official.join("film.mkv"), "FILM", 0, 0o644);
        assert_eq!(open(&world, &job, "film.mkv").unwrap(), "FILM");
        // Somebody has moved a file of the system there
        put(&official.join("film.mkv"), "CONF", 0, 0o600);
        let opened = open(&world, &job, "film.mkv");
        assert_eq!(opened.is_ok(), owner == "admin");
        put(&official.join("film.mkv"), "FOR SOME", 0, 0o644);
        put_list(&official.join("film.mkv"));
        let opened = open(&world, &job, "film.mkv");
        assert_eq!(opened.is_ok(), owner == "admin");
        fs::remove_dir_all(world.work()).unwrap();
    }
}

/// What the engine has written is shown, and nothing that it has only put there.
#[test]
fn a_torrent_that_is_downloaded() {
    let Some(world) = World::new() else { return };
    for engine in [0, ENGINE] {
        let mut job = Job::torrent("alice", &world.home("alice"), "Show", &["Show/a.mkv"]);
        job.prepared(&world);
        job.engine = engine;
        job.task.state = State::Downloading;
        let file = world.work().join("Show/a.mkv");
        put(&file, "A", engine, 0o600);
        for_engine(&world, &job).unwrap();
        let files = world.files.clone().for_engine(engine);
        let open = |path: &str| files.open_file(&job.task, false, path).map(drop);
        assert_eq!(open("Show/a.mkv"), Ok(()));
        if engine != 0 {
            let conf = world.a.join(".system/conf");
            fs::rename(&conf, &file).unwrap();
            assert_eq!(open("Show/a.mkv"), Err(Foreign));
            fs::rename(&file, &conf).unwrap();
            put(&file, "BOBS", BOB, 0o644);
            assert_eq!(open("Show/a.mkv"), Err(Foreign));
        }
        put(&file, "A", 0, 0o644);
        if engine != 0 {
            assert_eq!(open("Show/a.mkv"), Err(Foreign));
            // Not lent yet, as an older version left it
            folder(&world.work(), 0, 0o700);
        }
        assert_eq!(open("Show/a.mkv"), Ok(()));
        fs::remove_dir_all(world.work()).unwrap();
    }
}

/// Handed over: each file has a second name where it is seeded from. The top
/// can have another name than in the torrent.
#[test]
fn a_seeding_torrent() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let seed = world
        .a
        .join("@DownloadCenterTemp")
        .join(format!("{ID}.seed"));
    put(&seed.join("Show/a.mkv"), "A", ALICE, 0o644);
    folder(&home.join("Show (1)"), ALICE, 0o775);
    fs::hard_link(seed.join("Show/a.mkv"), home.join("Show (1)/a.mkv")).unwrap();
    for owner in ["alice", "admin"] {
        let mut job = Job::torrent(owner, &home, "Show", &["Show/a.mkv"]);
        job.task.state = State::Seeding;
        job.task.data_path = text(home.join("Show (1)"));
        assert_eq!(open(&world, &job, "Show/a.mkv").unwrap(), "A");
        // Being handed over, it has the new name in the private folder
        job.task.data_path = String::new();
        job.task.work_dir = text(&seed);
        assert_eq!(open(&world, &job, "Show/a.mkv").unwrap(), "A");
        fs::rename(seed.join("Show"), seed.join("Show (1)")).unwrap();
        job.task.options.root = "Show (1)".to_owned();
        assert_eq!(open(&world, &job, "Show/a.mkv").unwrap(), "A");
        fs::rename(seed.join("Show (1)"), seed.join("Show")).unwrap();
    }
    // Of bob's, a regular user's task shows nothing
    let mut job = Job::torrent("bob", &home, "Show", &["Show/a.mkv"]);
    job.task.data_path = text(home.join("Show (1)"));
    assert_eq!(open(&world, &job, "Show/a.mkv"), Err(Foreign));
}

/// The folder people are led to, and the file that is selected there.
#[test]
fn the_folder_to_show() {
    let Some(world) = World::new() else { return };
    let (temp, to) = (world.download(), world.a.join("Public"));
    // An old one is in a share, where people can look into it
    let old = temp.join("@DownloadCenterTemp").join(ID);
    for work in [&old, &world.work()] {
        data(&work.join("Show/a.mkv"), "x");
        data(&work.join("film.mkv"), "x");
    }
    data(&to.join("done.iso"), "x");
    let torrent = |name: &str, work: &Path, at: &str| {
        let mut job = Job::torrent("admin", &temp, name, &[name]).moved_to(&to);
        job.task.work_dir = text(work);
        if !at.is_empty() {
            job.task.data_path = text(to.join(at));
        }
        job.task
    };
    let mut url = Job::url("admin", &temp, "film.mkv").task;
    url.work_dir = text(&old);
    let mut finished = Job::url("admin", &temp, "done.iso").moved_to(&to).task;
    finished.data_path = text(to.join("done.iso"));
    let none = old.with_file_name("none");
    let private = world.work();
    for (what, task, folder, file) in [
        (
            "in a folder",
            torrent("Show", &old, ""),
            old.join("Show"),
            None,
        ),
        (
            "one file",
            torrent("film.mkv", &old, ""),
            old.clone(),
            Some("film.mkv"),
        ),
        ("not started", torrent("Other", &old, ""), old.clone(), None),
        (
            "not prepared",
            torrent("Other", &none, ""),
            to.clone(),
            None,
        ),
        ("private", torrent("Show", &private, ""), to.clone(), None),
        (
            "a private file",
            torrent("film.mkv", &private, ""),
            to.clone(),
            None,
        ),
        (
            "seeding",
            torrent("done.iso", &private, "done.iso"),
            to.clone(),
            Some("done.iso"),
        ),
        ("gone", torrent("gone", &private, "gone"), to.clone(), None),
        ("a url", url, old.clone(), Some("film.mkv")),
        ("a finished url", finished, to.clone(), Some("done.iso")),
    ] {
        let shown = world.files.folder_of(&task);
        assert_eq!(shown.folder, folder, "{what}");
        assert_eq!(shown.file.as_deref(), file, "{what}");
    }
    // The destination is gone: at least where it was chosen from
    let mut task = torrent("Show", &private, "");
    task.move_dir = "/share/Gone/x".to_owned();
    assert_eq!(world.files.folder_of(&task).folder, temp);
}
