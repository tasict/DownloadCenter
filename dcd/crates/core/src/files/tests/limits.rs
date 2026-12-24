//! Volumes that are full or cannot be written to, names and trees at the edge
//! of what there can be, and a great many files.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::world::{ALICE, BOB, ID, Job, World, data, folder, names, put, set, there, tree, uid};
use crate::coordinator::FileWork;
use crate::files::FolderError;
use crate::files::nas::text;

/// A finished download of alice's with a file of this size.
fn finished(world: &World, to: &Path, size: usize) -> Job {
    let mut job = Job::url("admin", &world.download(), "film.mkv");
    job.prepared(world);
    data(&world.work().join("film.mkv"), &"x".repeat(size));
    job.task.move_dir = text(to);
    job.moving();
    job
}

/// Two MiB is all there is on that volume.
#[test]
fn a_full_volume() {
    let Some(world) = World::new() else { return };
    let mut job = finished(&world, &world.small.join("films"), 4 << 20);
    let error = job.deliver(&world).unwrap_err();
    assert!(!error.missing);
    assert_eq!(error.text, "no space left on device");
    assert_eq!(names(&world.small.join("films")), set([]));
    assert_eq!(names(&world.work()), set(["film.mkv"]));
    // Somewhere else instead
    job.task.move_dir = text(world.media());
    job.moving();
    job.deliver(&world).unwrap();
    // What an older version left does not fit into its private folder either
    let mut job = Job::url("admin", &world.download(), "film.mkv");
    job = job.moved_to(&world.small.join("films"));
    let old = world.download().join("@DownloadCenterTemp").join(ID);
    job.task.work_dir = text(&old);
    data(&old.join("film.mkv"), &"x".repeat(4 << 20));
    assert!(job.prepare(&world).is_err());
    assert_eq!(names(&old), set(["film.mkv"]));
    let free = world.files.free_space(&text(world.small.join("films/new")));
    assert!((1 << 20..=2 << 20).contains(&free.unwrap()), "{free:?}");
    assert_eq!(world.files.free_space(""), None);
}

/// Mounted for reading only by whoever starts the tests, at the place in
/// `DC_TEST_READ_ONLY`.
#[test]
fn a_volume_for_reading_only() {
    let Some(at) = std::env::var_os("DC_TEST_READ_ONLY") else {
        println!("skipped: no such volume");
        return;
    };
    let Some(world) = World::new() else { return };
    let to = Path::new(&at);
    let mut job = finished(&world, &to.join("films"), 4);
    let error = job.deliver(&world).unwrap_err();
    assert!(!error.missing);
    assert!(error.text.contains("read-only"), "{}", error.text);
    assert_eq!(names(&world.work()), set(["film.mkv"]));
    job.task.work_dir = String::new();
    job.task.temp_dir = text(to);
    job.prepare(&world).unwrap_err();
    assert_eq!(world.files.usable(to), Err(FolderError::ReadOnly));
    assert!(!world.files.is_writable(to));
    // Nothing can be deleted there, and nobody is kept waiting for it
    job.task.data_path = text(to.join("film.mkv"));
    job.task.state = crate::state::State::Done;
    job.removed(true);
    job.clean_up(&world, false);
}

/// The names in a torrent can be as long as a file system allows: another
/// number, or what a copy adds, has to fit all the same.
#[test]
fn the_longest_names() {
    let Some(world) = World::new() else { return };
    let long = |c: char| format!("{}{c}", "名".repeat(84)) + "ab";
    let (top, file) = (long('x'), long('y'));
    assert_eq!((top.len(), file.len()), (255, 255));
    let path = format!("{top}/{file}");
    for to in [world.a.join("Public/films"), world.media()] {
        put(&to.join(&top).join("theirs"), "THEIRS", BOB, 0o644);
        let mut job = Job::torrent("admin", &world.download(), &top, &[&path]).moved_to(&to);
        data(&world.download().join(&path), "FILM");
        job.moving();
        let at = job.deliver(&world).unwrap();
        assert!(at.ends_with(" (1)"), "{at}");
        assert!(there(&Path::new(&at).join(&file)));
        assert_eq!(names(&to.join(&top)), set(["theirs"]));
        world.is_tidy("moved");
        job.task.data_path = at.clone();
        job.task.finished_at = 1;
        job.removed(true);
        job.clean_up(&world, false);
        assert!(!there(Path::new(&at)));
    }
}

/// An imported task, or a folder of an older version, can have names that are no
/// text. The task keeps a path as text, so its data gets a name that is one.
#[test]
fn names_that_are_no_text() {
    let Some(world) = World::new() else { return };
    let home = world.home("alice");
    let mut job = Job::url("alice", &home, "film.mkv");
    job.prepared(&world);
    let strange = OsStr::from_bytes(b"film \xff.mkv");
    data(&world.work().join(strange), "FILM");
    job.moving();
    let path = job.deliver(&world).unwrap();
    assert_eq!(path, text(home.join("film \u{fffd}.mkv")));
    assert_eq!(fs::read(&path).unwrap(), b"FILM");
    assert_eq!(uid(Path::new(&path)), ALICE);
    world.is_tidy("moved");
    // In a folder others can change it is not the task's
    let old = home.join("@DownloadCenterTemp").join(ID);
    data(&old.join(strange), "THEIRS");
    data(&old.join("film.mkv"), "FILM");
    let mut job = Job::url("alice", &home, "film.mkv");
    job.task.work_dir = text(&old);
    job.prepared(&world);
    assert_eq!(names(&world.work()), set(["film.mkv"]));
    assert!(there(&old.join(strange)));
}

/// Folders in folders, deeper than any program opens at once.
#[test]
fn a_deep_tree() {
    let Some(world) = World::new() else { return };
    let deep = "d/".repeat(200);
    let files = [format!("Show/{deep}a.mkv"), format!("Show/{deep}b.mkv")];
    let files = files.each_ref().map(|path| &**path);
    for to in [world.a.join("Public/films"), world.media()] {
        let mut job = Job::torrent("admin", &world.download(), "Show", &files).moved_to(&to);
        for file in files {
            data(&world.download().join(file), "FILM");
        }
        job.moving();
        job.task.data_path = job.deliver(&world).unwrap();
        assert_eq!(tree(&to).len(), 1 + 200 + 2);
        assert!(!there(&world.download().join("Show")));
        world.is_tidy("moved");
        job.task.finished_at = 1;
        job.removed(true);
        job.clean_up(&world, false);
        assert_eq!(names(&to), set([]));
    }
}

/// The most memory this process ever had, in KiB.
fn peak() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmHWM:"));
    line.unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

fn forget_peak() {
    // 5: the high-water mark starts again from what there is now
    let _ = fs::write("/proc/self/clear_refs", "5");
}

/// 100,000 files: no more memory than their list takes twice, and never a file
/// open for each. By itself, because the memory is that of the whole process:
/// `--ignored a_great_many_files`.
#[test]
#[ignore = "needs the process for itself"]
fn a_great_many_files() {
    let Some(world) = World::new() else { return };
    let count = 100_000_usize;
    let list: Vec<String> = (0..count)
        .map(|n| format!("Show/folder {:03}/file number {n:06}.jpg", n / 500))
        .collect();
    let list: Vec<&str> = list.iter().map(|path| &**path).collect();
    let mut job = Job::torrent("admin", &world.download(), "Show", &list);
    job = job.moved_to(&world.a.join("Public/films"));
    folder(&world.a.join("Public/films"), 0, 0o777);
    for n in 0..count.div_ceil(500) {
        fs::create_dir_all(world.download().join(format!("Show/folder {n:03}"))).unwrap();
    }
    for file in &list {
        fs::write(world.download().join(file), "").unwrap();
    }
    let mut measured = Vec::new();
    let mut measure = |what: &str, job: &mut Job, does: &dyn Fn(&mut Job)| {
        forget_peak();
        let (before, since) = (peak(), std::time::Instant::now());
        does(job);
        let more = peak() - before;
        measured.push(format!("{what}: {more} KiB, {:?}", since.elapsed()));
        assert!(more < 16 << 10, "{what} took {more} KiB");
    };
    job.moving();
    measure("move", &mut job, &|job| {
        job.task.data_path = job.deliver(&world).unwrap();
    });
    let at = Path::new(&job.task.data_path).to_owned();
    assert_eq!(names(&at).len(), count.div_ceil(500));
    job.task.finished_at = 1;
    job.removed(true);
    measure("delete", &mut job, &|job| job.clean_up(&world, false));
    assert!(!there(&at));
    println!("{}", measured.join("\n"));
}

/// The daemon ends within seconds: a copy ends between two blocks and leaves the
/// original, and the next one begins again.
#[test]
fn a_copy_that_is_stopped() {
    let Some(world) = World::new() else { return };
    let job = finished(&world, &world.media(), 64 << 20);
    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
    let (stopping, count) = (job.stopping.clone(), asked.clone());
    let ask = move || {
        count.set(count.get() + 1);
        stopping.set(count.get() > 3);
        count.get() > 3
    };
    let result = job.about(|subject| {
        let subject = crate::files::Subject {
            stopping: &ask,
            ..*subject
        };
        crate::files::moving::deliver(&world.nas(), &subject)
    });
    assert_eq!(asked.get(), 4, "asked no more after it said no");
    assert!(!result.unwrap_err().missing);
    assert_eq!(names(&world.media()), set([]));
    assert_eq!(names(&world.work()), set(["film.mkv"]));
    job.stopping.set(false);
    let path = job.deliver(&world).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().len(), 64 << 20);
    world.is_tidy("moved");
}
