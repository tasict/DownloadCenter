//! Finished data reaches its destination once, belongs to its owner there, and
//! takes the place of nothing.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use super::world::{
    ALICE, BOB, Job, World, acting, data, folder, killed, names, put, read, set, there, tree, uid,
};
use crate::files::own::SHORT;
use crate::state::Kind;
use crate::step::{MoveError, Tidy};

/// A finished URL download with its control file, and the folder it goes to.
fn finished(world: &World, owner: &str, to: &Path) -> Job {
    finished_for(world, owner, to, to)
}

/// Its destination was another one when it began, maybe on another volume.
fn finished_for(world: &World, owner: &str, before: &Path, to: &Path) -> Job {
    let mut job = Job::url(owner, before, "film.mkv");
    job.prepared(world);
    job.task.temp_dir = crate::files::nas::text(to);
    let work = Path::new(&job.task.work_dir).to_owned();
    data(&work.join("film.mkv"), "FILM");
    put(&work.join(".film.mkv.dcdl"), "CONTROL", 0, 0o600);
    job.moving();
    job
}

#[test]
fn into_the_folder_of_a_user() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let job = finished(&world, "alice", &home);
    let path = job.deliver(&world).unwrap();
    assert_eq!(Path::new(&path), home.join("film.mkv"));
    assert_eq!(read(&home.join("film.mkv")), "FILM");
    assert_eq!(uid(&home.join("film.mkv")), ALICE);
    assert_eq!(names(&home), set(["film.mkv"]));
    world.is_tidy("moved");
    // Asked for again, because nobody heard the answer
    assert_eq!(job.deliver(&world).unwrap(), path);
    assert_eq!(names(&home), set(["film.mkv"]));
}

/// The folder is a link by then: nothing goes through it, and nothing is lost.
#[test]
fn not_through_a_link() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let job = finished(&world, "alice", &home);
    let aside = home.with_file_name("aside");
    fs::rename(&home, &aside).unwrap();
    symlink(world.a.join("homes/bob"), &home).unwrap();
    let error = job.deliver(&world).unwrap_err();
    assert!(!error.missing);
    assert!(error.text.contains("replaced by a link"), "{}", error.text);
    world.intact("a link");
    assert_eq!(
        names(&world.a.join("homes/bob")),
        set(["Download", "secret"])
    );
    fs::remove_file(&home).unwrap();
    fs::rename(&aside, &home).unwrap();
    job.deliver(&world).unwrap();
    assert_eq!(read(&home.join("film.mkv")), "FILM");
}

/// Data an administrator sends into somebody's home is theirs, elsewhere it
/// stays root's.
#[test]
fn whose_it_is() {
    let Some(world) = World::new() else { return };
    for (to, owner) in [
        (world.home("bob"), BOB),
        (world.download(), 0),
        (world.media(), 0),
        (world.small.clone(), 0),
    ] {
        let job = finished(&world, "admin", &to);
        let path = job.deliver(&world).unwrap();
        assert_eq!(uid(Path::new(&path)), owner, "{path}");
        world.is_tidy(&path);
    }
}

/// Somebody has put an item of the same name at the destination: before the move,
/// at any moment during it, and after it. Theirs stays theirs, the task finds its
/// own, and only its own goes when it is deleted.
#[test]
fn same_name_before() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    for theirs in ["file", "folder", "link"] {
        let at = home.join("film.mkv");
        occupy(&world, &at, theirs);
        let before = tree(&home);
        let mut job = finished(&world, "alice", &home);
        let path = job.deliver(&world).unwrap();
        assert_eq!(Path::new(&path), home.join("film (1).mkv"), "{theirs}");
        assert_eq!(read(Path::new(&path)), "FILM");
        assert_eq!(job.deliver(&world).unwrap(), path, "{theirs}: again");
        delete(&world, &mut job, &path);
        assert_eq!(tree(&home), before, "{theirs}: deleted");
        world.intact(theirs);
        clear(&home);
    }
}

#[test]
fn same_name_during() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    for to in [home.join("sub"), world.media()] {
        for n in 0.. {
            folder(&to, ALICE, 0o755);
            let mut job = finished_for(&world, "alice", &home, &to);
            let at = to.join("film.mkv");
            let theirs = at.clone();
            let act = move || {
                // Whatever is there, also the task's own by then
                let _ = fs::rename(&theirs, theirs.with_file_name("moved away"));
                put(&theirs, "THEIRS", ALICE, 0o644);
            };
            let (result, moments) = acting(n, act, || job.deliver(&world));
            if n >= moments {
                break;
            }
            // Its own was taken away before it had looked: it cannot be found
            let path = match result {
                Ok(path) => path,
                Err(MoveError { missing: true, .. }) => {
                    assert_eq!(read(&to.join("moved away")), "FILM", "{n}");
                    clear(&to);
                    continue;
                }
                Err(error) => panic!("{n}: {error:?}"),
            };
            assert_eq!(read(&at), "THEIRS", "{n}");
            let own = read(Path::new(&path)) == "FILM";
            delete(&world, &mut job, &path);
            assert_eq!(read(&at), "THEIRS", "{n}: deleted");
            // Unless it had arrived when somebody took it away
            assert!(own != there(&to.join("moved away")), "{n}");
            assert!(!own || !there(Path::new(&path)), "{n}");
            world.is_tidy("deleted");
            clear(&to);
        }
    }
}

/// The daemon is killed at each moment, and somebody has the name before it is
/// back.
#[test]
fn same_name_after() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    for to in [&home, &world.media()] {
        for n in 0.. {
            let mut job = finished_for(&world, "alice", &home, to);
            if killed(n, || job.deliver(&world)).is_some() {
                break;
            }
            let at = to.join("film.mkv");
            let arrived = there(&at);
            let _ = fs::rename(&at, to.join("moved away"));
            put(&at, "THEIRS", ALICE, 0o644);
            match job.deliver(&world) {
                // It had arrived, and was renamed: theirs is not taken for it
                Err(error) => assert!(error.missing && arrived, "{n}: {error:?}"),
                Ok(path) => {
                    assert_eq!(Path::new(&path), to.join("film (1).mkv"), "{n}");
                    assert_eq!(read(Path::new(&path)), "FILM", "{n}");
                    delete(&world, &mut job, &path);
                    assert!(!there(Path::new(&path)), "{n}");
                }
            }
            assert_eq!(read(&at), "THEIRS", "{n}");
            clear(to);
        }
    }
}

fn delete(world: &World, job: &mut Job, path: &str) {
    job.task.data_path = path.to_owned();
    job.task.state = crate::state::State::Done;
    job.removed(true);
    job.clean_up(world, false);
}

fn occupy(world: &World, at: &Path, what: &str) {
    match what {
        "file" => put(at, "THEIRS", ALICE, 0o644),
        "folder" => put(&at.join("in it"), "THEIRS", ALICE, 0o644),
        _ => symlink(world.a.join("homes/bob/secret"), at).unwrap(),
    }
}

fn clear(folder: &Path) {
    for name in names(folder) {
        let path = folder.join(name);
        if path.is_dir() && !path.is_symlink() {
            fs::remove_dir_all(path).unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }
}

/// Files that share their inode with somebody else's, and links, come to nobody.
#[test]
fn a_hard_link_changes_no_owner() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let job = finished(&world, "alice", &home);
    let work = Path::new(&job.task.work_dir);
    fs::hard_link(world.a.join("homes/bob/secret"), work.join("other.mkv")).unwrap();
    symlink(world.a.join(".system"), work.join("dir")).unwrap();
    job.deliver(&world).unwrap();
    world.intact("moved");
    assert_eq!(uid(&home.join("film.mkv")), ALICE);
}

#[test]
fn a_name_that_was_too_long_for_its_control_file() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let name = format!("{}.mkv", "n".repeat(251));
    let mut job = Job::url("alice", &home, &name);
    job.prepared(&world);
    let work = Path::new(&job.task.work_dir).to_owned();
    data(&work.join(SHORT), "FILM");
    put(&work.join(format!(".{SHORT}.dcdl")), "CONTROL", 0, 0o600);
    // Version 1.5.1 has begun it once more meanwhile
    data(&work.join(&name), "FI");
    job.moving();
    let path = job.deliver(&world).unwrap();
    assert_eq!(Path::new(&path), home.join(&name));
    assert_eq!(read(Path::new(&path)), "FILM");
    assert_eq!(names(&home), set([&name]));
    // And again, when that name is taken: the number needs room
    let mut job = Job::url("alice", &home, &name);
    job.prepared(&world);
    data(&work.join(SHORT), "SECOND");
    job.moving();
    let path = job.deliver(&world).unwrap();
    assert_eq!(
        Path::new(&path),
        home.join(format!("{} (1).mkv", "n".repeat(247)))
    );
    assert_eq!(read(Path::new(&path)), "SECOND");
    world.is_tidy("long");
}

/// A version before 2.0 was stopped while it copied the file to another volume.
/// What it had copied goes, but nothing of anybody else.
#[test]
fn a_copy_of_1_x() {
    let Some(world) = World::new() else { return };
    let media = world.media();
    let left = media.join(".dc-part-film.mkv");
    for whose in [Some(0), Some(BOB), None] {
        let job = finished_for(&world, "alice", &world.home("alice"), &media);
        match whose {
            Some(uid) => put(&left, "FI", uid, 0o644),
            None => data(&left.join("inside"), "ANYTHING"),
        }
        let path = job.deliver(&world).unwrap();
        assert_eq!(Path::new(&path), media.join("film.mkv"));
        assert_eq!(read(&media.join("film.mkv")), "FILM");
        assert_eq!(there(&left), whose != Some(0), "{whose:?}");
        if whose == Some(BOB) {
            fs::remove_file(&left).unwrap();
        }
        fs::remove_file(&path).unwrap();
    }
    assert_eq!(read(&left.join("inside")), "ANYTHING");
}

/// Nothing is there, or only what is somebody else's: nobody is told it arrived.
#[test]
fn nothing_to_move() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let mut job = Job::url("alice", &home, "film.mkv");
    job.task.size = 4;
    job.prepared(&world);
    job.moving();
    let missing = |job: &Job| job.deliver(&world).unwrap_err().missing;
    assert!(missing(&job));
    put(&home.join("film.mkv"), "FILM", BOB, 0o644);
    assert!(missing(&job), "somebody else's");
    put(&home.join("film.mkv"), "LONGER", ALICE, 0o644);
    assert!(missing(&job), "of another size");
    // Moved by an older version, which had not said so yet
    put(&home.join("film.mkv"), "FILM", ALICE, 0o644);
    job.deliver(&world).unwrap();
}

/// The data of a torrent of 0.9.x, which seeded where it was downloaded. What
/// others have put into its folder stays there.
#[test]
fn a_torrent_that_seeded_in_a_share() {
    let Some(world) = World::new() else { return };
    for to in [world.a.join("Public/films"), world.media()] {
        let files = ["Show/a.mkv", "Show/sub/b.mkv"];
        let mut job = Job::torrent("admin", &world.download(), "Show", &files).moved_to(&to);
        job.task.finished_at = 1;
        for file in files {
            data(&world.download().join(file), file);
        }
        for (name, mode) in [("Show", 0o775), ("Show/sub", 0o750)] {
            folder(&world.download().join(name), 0, mode);
        }
        put(
            &world.download().join("Show/notes.txt"),
            "THEIRS",
            BOB,
            0o644,
        );
        job.moving();
        let path = job.deliver(&world).unwrap();
        assert_eq!(Path::new(&path), to.join("Show"));
        for file in files {
            assert_eq!(read(&to.join(file)), file);
        }
        for (name, mode) in [("Show", 0o775), ("Show/sub", 0o750)] {
            let now = fs::metadata(to.join(name)).unwrap().permissions().mode();
            assert_eq!(now & 0o7777, mode, "{name}");
        }
        assert_eq!(names(&world.download().join("Show")), set(["notes.txt"]));
        world.is_tidy("moved");
        assert_eq!(job.deliver(&world).unwrap(), path, "again");
        fs::remove_dir_all(world.download().join("Show")).unwrap();
    }
}

/// The file leaves the official package's folder only once it is complete. The
/// folder stays.
#[test]
fn an_imported_file() {
    let Some(world) = World::new() else { return };
    for to in [world.home("alice"), world.media()] {
        let official = world
            .download()
            .join("@DownloadStationTempFiles/alice/film.mkv.1");
        data(&official.join("film.mkv"), "FILM");
        let mut job = Job::url("alice", &to, "film.mkv");
        job.task.options.official = true;
        job.task.work_dir = official.to_str().unwrap().to_owned();
        job.prepared(&world);
        assert_eq!(read(&official.join("film.mkv")), "FILM");
        job.moving();
        let path = job.deliver(&world).unwrap();
        assert_eq!(read(Path::new(&path)), "FILM");
        assert_eq!(uid(Path::new(&path)), ALICE);
        assert!(names(&official).is_empty());
        world.is_tidy("imported");
    }
}

/// What a move leaves is tidied without touching who owns the data now.
#[test]
fn a_tidied_task_keeps_its_owner() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let mut job = Job::torrent("alice", &home, "Show", &["Show/a.mkv"]);
    assert_eq!(job.task.kind, Kind::Bt);
    job.prepared(&world);
    let conf = world.a.join(".system/conf");
    fs::create_dir_all(home.join("Show")).unwrap();
    fs::hard_link(&conf, home.join("Show/a.mkv")).unwrap();
    let work = job.task.work_dir.clone();
    job.tidy(&Tidy::LeaveTemp(work));
    world.is_tidy("left");
}
