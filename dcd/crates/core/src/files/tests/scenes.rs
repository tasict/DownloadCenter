//! Work that others can disturb, and that can be cut off: each with the task as
//! it is before, and what has to be true once it is done.

use std::fs;
use std::path::{Path, PathBuf};

use super::world::{ALICE, ID, Job, World, data, folder, put, read, there};
use crate::files::nas::text;
use crate::state::State;
use crate::step::Tidy;

pub struct Scene {
    pub name: &'static str,
    pub make: fn(&World) -> Job,
    /// Stores what came of it in the task, as the coordinator does.
    pub run: fn(&World, &mut Job) -> Result<(), String>,
    /// Where others can put something else, and for a folder the files of the
    /// task in it.
    pub places: fn(&World) -> Vec<Place>,
    pub check: fn(&World, &Job),
    /// It is there to delete the files of the task.
    pub deletes: bool,
}

pub type Place = (PathBuf, &'static [&'static str]);

/// What is in the files of these tasks.
pub const FILM: &str = "FILM";
const SHOW: [&str; 3] = ["Show/a.mkv", "Show/sub/b.mkv", "Show/sub/c.mkv"];
const IN_SHOW: &[&str] = &["a.mkv", "sub/b.mkv", "sub/c.mkv"];
const URL_FILES: &[&str] = &["film.mkv", ".film.mkv.dcdl"];

fn films(world: &World) -> PathBuf {
    world.media().join("films")
}

fn official(world: &World) -> PathBuf {
    world.download().join("@DownloadStationTempFiles/alice/x")
}

fn old(world: &World) -> PathBuf {
    world.home("alice").join("@DownloadCenterTemp").join(ID)
}

fn url_in(work: &Path) {
    data(&work.join("film.mkv"), FILM);
    put(&work.join(".film.mkv.dcdl"), "CONTROL", 0, 0o600);
}

/// Complete in its private folder.
fn finished(world: &World, to: PathBuf) -> Job {
    let mut job = Job::url("alice", &world.home("alice"), "film.mkv");
    job.prepared(world);
    url_in(Path::new(&job.task.work_dir));
    folder(&to, ALICE, 0o777);
    job.task.move_dir = text(to);
    job.moving();
    job
}

fn imported(world: &World, to: PathBuf) -> Job {
    let mut job = finished(world, to);
    fs::remove_dir_all(world.work()).unwrap();
    job.task.options.official = true;
    job.task.work_dir = text(official(world));
    url_in(&official(world));
    job.moving();
    job
}

/// A torrent of 0.9.x that was downloaded in a share.
fn in_place(world: &World, to: PathBuf) -> Job {
    let mut job = Job::torrent("admin", &world.download(), "Show", &SHOW).moved_to(&to);
    for file in SHOW {
        data(&world.download().join(file), FILM);
    }
    job.moving();
    job
}

/// In the temporary folder of an older version.
fn in_old(world: &World, to: PathBuf) -> Job {
    let mut job = Job::url("alice", &world.home("alice"), "film.mkv").moved_to(&to);
    job.task.work_dir = text(old(world));
    url_in(&old(world));
    job
}

fn torrent_for_media(world: &World) -> Job {
    let mut job = Job::torrent("alice", &world.home("alice"), "Show", &SHOW);
    job.task.move_dir = text(films(world));
    folder(&films(world), ALICE, 0o777);
    job.task.options.official = true;
    job.task.work_dir = text(official(world));
    for file in SHOW {
        data(&official(world).join(file), FILM);
    }
    job
}

fn move_it(world: &World, job: &mut Job) -> Result<(), String> {
    job.task.data_path = job.deliver(world).map_err(|error| error.text)?;
    Ok(())
}

fn prepare_it(world: &World, job: &mut Job) -> Result<(), String> {
    let places = job.prepare(world).map_err(|why| format!("{why:?}"))?;
    job.store(places);
    Ok(())
}

fn clean_it(world: &World, job: &mut Job) -> Result<(), String> {
    job.clean_up(world, job.resumed);
    Ok(())
}

fn has_arrived(world: &World, job: &Job) {
    assert_eq!(read(Path::new(&job.task.data_path)), FILM);
    world.is_tidy("moved");
}

fn show_has_arrived(world: &World, job: &Job) {
    for file in IN_SHOW {
        assert_eq!(read(&Path::new(&job.task.data_path).join(file)), FILM);
    }
    world.is_tidy("moved");
}

fn is_private(_: &World, job: &Job) {
    let work = Path::new(&job.task.work_dir);
    assert!(crate::files::nas::is_private(work));
    let files = match job.files.len() {
        0 => &["film.mkv"][..],
        _ => &SHOW,
    };
    for file in files {
        assert_eq!(read(&work.join(file)), FILM);
    }
    assert!(!there(&work.join(".dc-part")));
}

fn is_gone(world: &World, job: &Job) {
    assert!(!there(Path::new(&job.task.data_path)));
    world.is_tidy("deleted");
}

pub const SCENES: [Scene; 12] = [
    Scene {
        name: "move a file",
        make: |world| finished(world, world.home("alice").join("films")),
        run: move_it,
        places: |world| {
            let to = world.home("alice").join("films");
            vec![
                (world.home("alice"), &["films/film.mkv"]),
                (to.join("film.mkv"), &[]),
                (to, &["film.mkv"]),
            ]
        },
        check: has_arrived,
        deletes: false,
    },
    Scene {
        name: "move a file to another volume",
        make: |world| finished(world, films(world)),
        run: move_it,
        places: |world| {
            vec![
                (films(world), &["film.mkv"]),
                (films(world).join("film.mkv"), &[]),
            ]
        },
        check: has_arrived,
        deletes: false,
    },
    Scene {
        name: "move an imported file",
        make: |world| imported(world, world.home("alice").join("films")),
        run: move_it,
        places: |world| {
            vec![
                (official(world), URL_FILES),
                (official(world).join("film.mkv"), &[]),
                (world.home("alice").join("films"), &["film.mkv"]),
            ]
        },
        check: has_arrived,
        deletes: false,
    },
    Scene {
        name: "move an imported file to another volume",
        make: |world| imported(world, films(world)),
        run: move_it,
        places: |world| {
            vec![
                (official(world), URL_FILES),
                (official(world).join("film.mkv"), &[]),
                (films(world), &["film.mkv"]),
            ]
        },
        check: has_arrived,
        deletes: false,
    },
    Scene {
        name: "move a torrent out of a share",
        make: |world| in_place(world, world.a.join("Public/films")),
        run: move_it,
        places: |world| {
            let show = world.download().join("Show");
            vec![
                (show.join("sub"), &["b.mkv", "c.mkv"]),
                (show.join("sub/b.mkv"), &[]),
                (show, IN_SHOW),
                (
                    world.a.join("Public/films"),
                    &["Show/a.mkv", "Show/sub/b.mkv"],
                ),
                (world.a.join("Public/films/Show"), IN_SHOW),
            ]
        },
        check: show_has_arrived,
        deletes: false,
    },
    Scene {
        name: "move a torrent out of a share to another volume",
        make: |world| in_place(world, films(world)),
        run: move_it,
        places: |world| {
            let show = world.download().join("Show");
            vec![
                (show.join("sub"), &["b.mkv", "c.mkv"]),
                (show.join("sub/b.mkv"), &[]),
                (show, IN_SHOW),
                (films(world), &["Show/a.mkv", "Show/sub/b.mkv"]),
            ]
        },
        check: show_has_arrived,
        deletes: false,
    },
    Scene {
        name: "bring an unfinished file into a private folder",
        make: |world| in_old(world, world.home("alice")),
        run: prepare_it,
        places: |world| {
            let temp = old(world).parent().unwrap().to_owned();
            vec![
                (old(world), URL_FILES),
                (old(world).join("film.mkv"), &[]),
                (temp, &["0123456789abcdef0123456789abcdef01234567/film.mkv"]),
            ]
        },
        check: is_private,
        deletes: false,
    },
    Scene {
        name: "bring an unfinished file to another volume",
        make: |world| in_old(world, world.media()),
        run: prepare_it,
        places: |world| vec![(old(world), URL_FILES), (old(world).join("film.mkv"), &[])],
        check: is_private,
        deletes: false,
    },
    Scene {
        name: "bring a torrent out of a share",
        make: |world| in_place(world, world.media()),
        run: prepare_it,
        places: |world| {
            let show = world.download().join("Show");
            vec![
                (show.join("sub"), &["b.mkv", "c.mkv"]),
                (show.join("a.mkv"), &[]),
                (show, IN_SHOW),
            ]
        },
        check: is_private,
        deletes: false,
    },
    Scene {
        name: "copy an imported torrent to another volume",
        make: torrent_for_media,
        run: prepare_it,
        places: |world| {
            let show = official(world).join("Show");
            vec![
                (official(world), &["Show/a.mkv", "Show/sub/b.mkv"]),
                (show.join("sub"), &["b.mkv", "c.mkv"]),
                (show.join("a.mkv"), &[]),
                (show, IN_SHOW),
            ]
        },
        check: is_private,
        deletes: false,
    },
    Scene {
        name: "delete a file",
        make: |world| {
            let mut job = finished(world, world.home("alice").join("films"));
            move_it(world, &mut job).unwrap();
            job.task.state = State::Done;
            // A folder of an older version is still there
            job.task.work_dir = text(old(world));
            url_in(&old(world));
            job.removed(true);
            job
        },
        run: |world, job| {
            job.tidy(&Tidy::LeaveTemp(job.task.work_dir.clone()));
            clean_it(world, job)
        },
        places: |world| {
            let to = world.home("alice").join("films");
            vec![
                (to.join("film.mkv"), &[]),
                (to, &["film.mkv"]),
                (old(world), URL_FILES),
                (old(world).join("film.mkv"), &[]),
            ]
        },
        check: is_gone,
        deletes: true,
    },
    Scene {
        name: "delete a torrent",
        make: |world| {
            let home = world.home("alice");
            let mut job = Job::torrent("alice", &home, "Show", &SHOW);
            for file in SHOW {
                put(&home.join(file), FILM, ALICE, 0o644);
            }
            job.task.data_path = text(home.join("Show"));
            job.task.finished_at = 1;
            job.removed(true);
            job
        },
        run: clean_it,
        places: |world| {
            let show = world.home("alice").join("Show");
            vec![
                (world.home("alice"), &["Show/a.mkv", "Show/sub/b.mkv"]),
                (show.join("sub"), &["b.mkv", "c.mkv"]),
                (show.join("a.mkv"), &[]),
                (show, IN_SHOW),
            ]
        },
        check: is_gone,
        deletes: true,
    },
];
