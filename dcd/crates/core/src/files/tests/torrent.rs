//! The private folder of a torrent whose engine works nowhere else.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use dcd_engine::Folder;
use dcd_store::FileRow;
use dcd_torrent::Torrent;

use super::adopt::{film, ino, torrent};
use super::world::{
    ALICE, ID, Job, World, data, folder, give, killed, names, put, put_list, read, row, set, there,
    tree, uid,
};
use crate::files::nas::text;
use crate::files::torrent::{
    folder as folder_of, give as hand, has_to_take_over, place, take_over,
};
use crate::step::{HandedOver, NotHandedOver, TakenOver};

const ENGINE: u32 = 59_996;
const FILES: [&str; 2] = ["Show/a.mkv", "Show/sub/b.mkv"];
/// Long enough to tell that it is not the torrent's.
const MINE: &[u8] = b"something of her own";

fn seed(world: &World) -> PathBuf {
    world.work().with_file_name(format!("{ID}.seed"))
}

fn show() -> (Torrent, [Vec<u8>; 2]) {
    let files = [film(25), film(38)];
    let torrent = torrent(10, &[("a.mkv", &files[0]), ("sub/b.mkv", &files[1])]);
    (torrent, files)
}

/// The files as the task has them, `done` of them complete.
fn rows(done: usize) -> Vec<FileRow> {
    let sizes = [25, 38];
    let rows = FILES.iter().zip(sizes).enumerate();
    rows.map(|(n, (path, size))| FileRow {
        index: n as i64,
        size,
        done: if n < done { size } else { 3 },
        ..row(path)
    })
    .collect()
}

/// A torrent of Alice's.
fn hers(world: &World, done: usize) -> Job {
    let home = world.home("alice");
    let mut job = Job::torrent("alice", &home, "Show", &FILES);
    job.files = rows(done);
    job.task.work_dir = text(world.work());
    job
}

fn lay(at: &Path, contents: &[u8], owner: u32) {
    put(at, "", owner, 0o644);
    fs::write(at, contents).unwrap();
}

/// She has it in her folder.
fn has(world: &World, name: &str, files: &[Vec<u8>; 2]) -> PathBuf {
    let shown = world.home("alice").join(name);
    folder(&shown.join("sub"), ALICE, 0o755);
    give(&shown, ALICE);
    lay(&shown.join("a.mkv"), &files[0], ALICE);
    lay(&shown.join("sub/b.mkv"), &files[1], ALICE);
    shown
}

/// A new one, for which there is something of its name in her folder.
fn finds(world: &World) -> Job {
    let mut job = hers(world, 0);
    job.task.options.adopt_from = world.files.start(&job.task, job.admin).adopt_from;
    job.prepared(world);
    assert_eq!(job.task.options.adopt_from, text(world.home("alice")));
    job
}

fn takes(world: &World, job: &Job, torrent: &Torrent) -> Result<TakenOver, String> {
    job.about(|subject| take_over(&world.nas(), subject, torrent))
}

/// The folder as the engine gets it.
pub(super) fn for_engine(world: &World, job: &Job) -> Result<Folder, String> {
    job.about(|subject| folder_of(&world.nas(), subject))
}

fn has_to(job: &Job) -> bool {
    job.about(|subject| has_to_take_over(subject, &job.task.places()))
}

fn at(job: &Job) -> PathBuf {
    job.about(|subject| place(subject, &job.task.places()))
}

#[test]
fn which_folder_it_is() {
    let Some(world) = World::new() else { return };
    let (work, seed) = (world.work(), seed(&world));
    // What is in `<task>` and in `<task>.seed`; `None`: there is no such folder
    type Has = Option<usize>;
    let cases: [(Has, Has, bool, bool); 14] = [
        // It has not arrived
        (None, None, false, false),
        (Some(1), None, false, false),
        (None, Some(2), false, true),
        (Some(1), Some(2), false, false),
        // It has
        (None, None, true, false),
        (Some(2), None, true, false),
        (Some(1), None, true, false),
        (Some(0), None, true, false),
        (None, Some(2), true, true),
        (None, Some(1), true, true),
        (Some(2), Some(2), true, true),
        (Some(1), Some(2), true, true),
        (Some(2), Some(1), true, false),
        (Some(1), Some(1), true, true),
    ];
    for (in_work, in_seed, has_arrived, is_seed) in cases {
        for (place, has) in [(&work, in_work), (&seed, in_seed)] {
            let _ = fs::remove_dir_all(place);
            let Some(has) = has else { continue };
            folder(place, 0, 0o700);
            for file in &FILES[..has] {
                data(&place.join(file), "DATA");
            }
        }
        let mut job = hers(&world, 2);
        if has_arrived {
            job.task.data_path = text(world.home("alice").join("Show"));
        }
        let expected = if is_seed { &seed } else { &work };
        let context = format!("{in_work:?} {in_seed:?} {has_arrived}");
        assert_eq!(&at(&job), expected, "{context}");
        // One file is enough when it is the only one that was asked for
        if (in_work, in_seed) == (Some(2), Some(1)) {
            job.files[1].priority = 0;
            assert_eq!(at(&job), seed);
        }
    }
}

/// An older version has taken the data over again, into a second folder: only
/// one of them stays, the one with everything in it.
#[test]
fn an_older_version_left_two() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    let (work, seed) = (world.work(), seed(&world));
    let shown = has(&world, "Show", &files);
    let mut job = finds(&world);
    takes(&world, &job, &torrent).unwrap();
    job.task.options.adopt_from.clear();
    job.task.data_path = text(&shown);
    let fill = |place: &Path, has: &[bool; 2]| {
        let _ = fs::remove_dir_all(place);
        folder(place, 0, 0o700);
        folder(&place.join("Show/sub"), 0, 0o755);
        for (file, _) in FILES.iter().zip(has).filter(|(_, has)| **has) {
            fs::hard_link(world.home("alice").join(file), place.join(file)).unwrap();
        }
    };
    let (all, first, second) = ([true; 2], [true, false], [false, true]);
    for (in_work, in_seed, used, stay) in [
        (&all, &all, &seed, false),
        (&first, &all, &seed, false),
        (&all, &second, &work, false),
        // Not before the engine has everything
        (&first, &second, &seed, true),
    ] {
        fill(&work, in_work);
        fill(&seed, in_seed);
        let context = format!("{in_work:?} {in_seed:?}");
        assert_eq!(has_to(&job), stay, "{context}");
        let lent = for_engine(&world, &job).unwrap();
        assert_eq!(lent.path, text(used), "{context}");
        assert_eq!(
            (there(&work), there(&seed)),
            (stay || used == &work, stay || used == &seed)
        );
        if stay {
            // The files have three names at most, all of them the task's
            assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::New));
            for_engine(&world, &job).unwrap();
            assert!(!there(&work) && there(&seed));
        }
        for (file, contents) in FILES.iter().zip(&files) {
            let hers = world.home("alice").join(file);
            assert_eq!(fs::read(&hers).unwrap(), *contents, "{context}");
            assert_eq!(
                (uid(&hers), fs::metadata(&hers).unwrap().nlink()),
                (ALICE, 2)
            );
        }
    }
    // One that is not the task's is still a reason to leave the file alone
    fill(&work, &first);
    fs::remove_dir_all(&seed).unwrap();
    fs::hard_link(shown.join("sub/b.mkv"), world.home("alice").join("again")).unwrap();
    assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::Kept));
    assert_eq!(names(&work.join("Show")), set(["a.mkv", "sub"]));
    assert_eq!(names(&work.join("Show/sub")), set([]));
}

/// What she has of a new torrent becomes the private data too.
#[test]
fn hers_is_used() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    let shown = has(&world, "Show", &files);
    let mut job = finds(&world);
    job.engine = ENGINE;
    assert!(has_to(&job));
    let before = tree(&shown);
    assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::New));
    assert_eq!(tree(&shown), before, "whose they are");
    let is_hers = || {
        FILES.iter().all(|file| {
            let hers = world.home("alice").join(file);
            ino(&world.work().join(file)) == ino(&hers)
        })
    };
    assert!(is_hers());
    // The daemon ended before it stored that
    assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::New));
    assert!(is_hers());
    job.task.options.adopt_from.clear();
    job.task.data_path = text(&shown);
    // The engine has not told yet how much there is of them
    assert!(job.files.iter().all(|file| file.done < file.size));
    assert!(!has_to(&job));
    let folder = for_engine(&world, &job).unwrap();
    assert_eq!((folder.path, &*folder.top), (text(world.work()), ""));
}

/// An engine with an account of its own gets the open folder, and in it what was
/// downloaded before. What is hers stays hers, also there.
#[test]
fn what_the_engine_gets() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    let shown = has(&world, "Show", &files);
    let mut job = finds(&world);
    job.engine = ENGINE;
    let lent = |folder: &Path| {
        let st = fs::metadata(folder).unwrap();
        (st.uid(), st.gid(), st.mode() & 0o777)
    };
    data(&world.work().join("Show/old.mkv"), "OLD");
    data(&world.work().join(".parts"), "OLD");
    let gets = for_engine(&world, &job).unwrap();
    assert_eq!((gets.path, gets.has_theirs), (text(world.work()), false));
    let opened = fs::File::from(gets.opened.try_clone().unwrap());
    let is = opened.metadata().unwrap();
    assert_eq!(is.ino(), ino(&world.work()));
    assert_eq!(lent(&world.work()), (0, ENGINE, 0o770));
    for name in ["Show", "Show/old.mkv", ".parts"] {
        assert_eq!(uid(&world.work().join(name)), ENGINE, "{name}");
    }
    fs::remove_file(world.work().join("Show/old.mkv")).unwrap();

    // Prepared once more it stays so, and hers comes in
    job.prepared(&world);
    assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::New));
    (job.task.data_path, job.task.options.adopt_from) = (text(&shown), String::new());
    assert!(for_engine(&world, &job).unwrap().has_theirs);
    assert_eq!(lent(&world.work()), (0, ENGINE, 0o770));
    for file in FILES {
        assert_eq!(uid(&world.work().join(file)), ALICE, "{file}");
    }
    assert_eq!(uid(&world.work().join("Show/sub")), ENGINE);

    // The folder has another name after a hand-over, and is lent as before
    fs::remove_dir_all(&shown).unwrap();
    fs::remove_dir_all(world.work()).unwrap();
    let mut job = hers(&world, 2);
    job.engine = ENGINE;
    job.prepared(&world);
    for_engine(&world, &job).unwrap();
    for (file, contents) in FILES.iter().zip(&files) {
        lay(&world.work().join(file), contents, ENGINE);
    }
    give(&world.work().join("Show"), ENGINE);
    give(&world.work().join("Show/sub"), ENGINE);
    let handed = job.about(|subject| hand(&world.nas(), subject, Some(&torrent), true, false));
    let handed = handed.unwrap();
    assert_eq!(handed.seed, text(seed(&world)));
    assert_eq!(uid(&world.home("alice").join(FILES[0])), ALICE);
    (job.task.data_path, job.task.finished_at) = (handed.path, 1);
    job.prepared(&world);
    assert_eq!(lent(&seed(&world)), (0, ENGINE, 0o770));
    let gets = for_engine(&world, &job).unwrap();
    assert_eq!((gets.path, gets.has_theirs), (text(seed(&world)), true));

    // Never one of the official package
    job.task.data_path.clear();
    job.task.options.official = true;
    job.task.work_dir = text(world.home("alice"));
    for_engine(&world, &job).unwrap_err();
    assert_eq!(uid(&world.home("alice")), ALICE);
}

/// She has a part of it, and the engine cannot write to her files.
#[test]
fn hers_is_completed() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    // The first one ends within a piece, so the second lacks something as well
    let begun = |job_has: &mut dyn FnMut(&Job)| {
        let _ = fs::remove_dir_all(world.work());
        let _ = fs::remove_dir_all(seed(&world));
        let _ = fs::remove_dir_all(world.home("alice").join("Show"));
        let shown = has(&world, "Show", &files);
        lay(&shown.join("a.mkv"), &files[0][..14], ALICE);
        let mut job = finds(&world);
        job.engine = ENGINE;
        let before = tree(&shown);
        job_has(&job);
        assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::New));
        assert_eq!(tree(&shown), before);
        (job.task.data_path, job.task.options.adopt_from) = (text(&shown), String::new());
        for (file, contents) in FILES.iter().zip(&files) {
            let private = world.work().join(file);
            assert_eq!(uid(&private), ENGINE, "{file}");
            // As the engine does
            fs::write(private, contents).unwrap();
        }
        (job, shown)
    };
    let gives =
        |job: &Job| job.about(|subject| hand(&world.nas(), subject, Some(&torrent), true, false));
    let is_noted = |job: &Job| {
        job.paper
            .lock()
            .get("completing")
            .is_some_and(|note| note != "{}")
    };

    // Killed while the copies are made
    for n in 0.. {
        let mut survived = false;
        begun(&mut |job| survived = killed(n, || takes(&world, job, &torrent)).is_some());
        if survived {
            assert!(n > 6, "{n}");
            break;
        }
    }

    for n in 0.. {
        let (mut job, shown) = begun(&mut |_| ());
        let inodes = FILES.map(|file| ino(&world.home("alice").join(file)));
        // First one, and what is not complete stays as it is
        job.files = rows(1);
        gives(&job).unwrap();
        assert_eq!(fs::read(shown.join("a.mkv")).unwrap(), files[0]);
        assert!(is_noted(&job));
        // As if it had not been all right either
        lay(&shown.join("a.mkv"), &files[0], ALICE);
        job.files = rows(2);
        let survived = killed(n, || gives(&job)).is_some();
        if !survived {
            gives(&job).unwrap();
        }
        for ((file, contents), inode) in FILES.iter().zip(&files).zip(inodes) {
            let hers = world.home("alice").join(file);
            assert_eq!(&fs::read(&hers).unwrap(), contents, "{n}: {file}");
            let st = fs::metadata(&hers).unwrap();
            assert_eq!((st.uid(), st.nlink(), st.ino()), (ALICE, 1, inode));
        }
        assert!(!is_noted(&job));
        if survived {
            assert!(n > 4, "{n}");
            break;
        }
    }

    // Killed at any time while hers is written
    for n in 0.. {
        let (mut job, shown) = begun(&mut |_| ());
        job.files = rows(2);
        let survived = killed(n, || gives(&job)).is_some();
        gives(&job).unwrap();
        assert_eq!(fs::read(shown.join("a.mkv")).unwrap(), files[0], "{n}");
        assert!(!is_noted(&job));
        if survived {
            break;
        }
    }

    // She has worked on it meanwhile, has removed it, or has something else there
    type Act<'a> = (&'a dyn Fn(&Path), Option<&'a [u8]>);
    let acts: [Act<'_>; 5] = [
        (&|file| fs::write(file, MINE).unwrap(), Some(MINE)),
        (
            &|file| lay(&file.with_extension("new"), MINE, ALICE),
            Some(&files[0]),
        ),
        (
            &|file| {
                fs::remove_file(file).unwrap();
                lay(file, &files[0][..14], ALICE);
            },
            Some(&files[0][..14]),
        ),
        (&|file| fs::remove_file(file).unwrap(), Some(&files[0])),
        (
            &|file| {
                fs::remove_file(file).unwrap();
                symlink(world.home("bob").join("secret"), file).unwrap();
            },
            None,
        ),
    ];
    for (n, (act, expected)) in acts.into_iter().enumerate() {
        let (mut job, shown) = begun(&mut |_| ());
        job.files = rows(2);
        act(&shown.join("a.mkv"));
        gives(&job).unwrap();
        match expected {
            Some(expected) => assert_eq!(fs::read(shown.join("a.mkv")).unwrap(), expected, "{n}"),
            None => assert!(shown.join("a.mkv").is_symlink()),
        }
        assert!(!is_noted(&job), "{n}");
        world.intact("hers");
    }
}

/// An older version, whose engine was root, was completing her files itself.
#[test]
fn hers_was_being_completed() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    for n in 0.. {
        let _ = fs::remove_dir_all(world.work());
        let _ = fs::remove_dir_all(seed(&world));
        let shown = has(&world, "Show", &files);
        lay(&shown.join("a.mkv"), &files[0][..14], ALICE);
        let mut job = hers(&world, 0);
        (job.task.data_path, job.engine) = (text(&shown), ENGINE);
        for file in FILES {
            let private = world.work().join(file);
            folder(private.parent().unwrap(), 0, 0o755);
            fs::hard_link(world.home("alice").join(file), private).unwrap();
        }
        fs::set_permissions(world.work(), fs::Permissions::from_mode(0o700)).unwrap();
        // What an engine that is not root can go on with
        job.task.finished_at = 1;
        assert!(!has_to(&job));
        job.task.finished_at = 0;
        job.files = rows(2);
        assert!(!has_to(&job));
        job.files = rows(0);
        assert!(has_to(&job));
        job.engine = 0;
        assert!(!has_to(&job));
        job.engine = ENGINE;

        let inodes = FILES.map(|file| ino(&world.home("alice").join(file)));
        let before = tree(&world.home("alice"));
        let survived = killed(n, || takes(&world, &job, &torrent)).is_some();
        if !survived && has_to(&job) {
            assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::New), "{n}");
        }
        assert!(!has_to(&job));
        assert_eq!(names(&world.work()), set(["Show"]));
        // Hers stay as they are meanwhile
        assert_eq!(tree(&world.home("alice")), before);
        for (file, contents) in FILES.iter().zip(&files) {
            let private = world.work().join(file);
            let st = fs::metadata(&private).unwrap();
            assert_eq!((st.uid(), st.nlink()), (ENGINE, 1), "{n}: {file}");
            fs::write(private, contents).unwrap();
        }
        job.files = rows(2);
        job.about(|subject| hand(&world.nas(), subject, Some(&torrent), true, false))
            .unwrap();
        for ((file, contents), inode) in FILES.iter().zip(&files).zip(inodes) {
            let hers = world.home("alice").join(file);
            assert_eq!(&fs::read(&hers).unwrap(), contents, "{n}: {file}");
            let st = fs::metadata(&hers).unwrap();
            assert_eq!((st.uid(), st.nlink(), st.ino()), (ALICE, 1, inode));
        }
        if survived {
            assert!(n > 6, "{n}");
            break;
        }
    }
}

/// A task that is gone left its private folder, as versions up to 1.5.1 can. The
/// same torrent is added again, and nothing is known of what is in there.
#[test]
fn hers_is_left_from_a_task_that_is_gone() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    // What she did meanwhile, and what of hers can be used then
    type Act<'a> = &'a dyn Fn(&Path);
    let last = |file: &Path| fs::write(file, &files[0][..14]).unwrap();
    let cases: [(Act<'_>, Option<bool>); 3] = [
        (&|_| (), Some(true)),
        (&last, Some(false)),
        (&|file| fs::write(file, MINE).unwrap(), None),
    ];
    for place in [world.work(), seed(&world)] {
        for (n, (act, is_whole)) in cases.iter().enumerate() {
            let _ = fs::remove_dir_all(world.work());
            let _ = fs::remove_dir_all(seed(&world));
            let _ = fs::remove_dir_all(world.home("alice").join("Show"));
            let shown = has(&world, "Show", &files);
            for file in FILES {
                let private = place.join(file);
                folder(private.parent().unwrap(), 0, 0o755);
                fs::hard_link(world.home("alice").join(file), private).unwrap();
            }
            fs::set_permissions(&place, fs::Permissions::from_mode(0o700)).unwrap();
            act(&shown.join("a.mkv"));
            let mut job = hers(&world, 0);
            job.engine = ENGINE;
            job.task.options.adopt_from = text(world.home("alice"));
            assert_eq!(at(&job), place);
            let taken = takes(&world, &job, &torrent);
            let is_link = |file: &str| {
                let hers = there(&world.home("alice").join(file));
                hers && ino(&place.join(file)) == ino(&world.home("alice").join(file))
            };
            match is_whole {
                Some(is_whole) => {
                    assert_eq!(taken, Ok(TakenOver::New), "{n}");
                    // The second lacks the piece that both are in
                    assert_eq!(FILES.map(is_link), [*is_whole; 2], "{n}");
                    let private = fs::read(place.join(FILES[0])).unwrap();
                    assert_eq!(private, fs::read(shown.join("a.mkv")).unwrap(), "{n}");
                }
                None => {
                    taken.unwrap_err();
                    assert!(!FILES.iter().any(|file| there(&place.join(file))), "{n}");
                }
            }
            assert_eq!(fs::read(shown.join("sub/b.mkv")).unwrap(), files[1]);
        }
    }
}

/// It is seeded from her files, and she closes one of them to others.
#[test]
fn hers_is_closed_later() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    for n in 0.. {
        let _ = fs::remove_dir_all(world.work());
        let _ = fs::remove_dir_all(world.home("alice").join("Show"));
        let shown = has(&world, "Show", &files);
        let mut job = finds(&world);
        job.engine = ENGINE;
        assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::New));
        (job.task.data_path, job.task.options.adopt_from) = (text(&shown), String::new());
        (job.task.finished_at, job.files) = (1, rows(2));
        assert!(!has_to(&job));
        let (hers, private) = (shown.join("a.mkv"), world.work().join("Show/a.mkv"));
        // Or lets in some by name, which shuts out all the others
        let mode = if n % 2 == 0 { 0o600 } else { 0o664 };
        match n % 2 {
            0 => fs::set_permissions(&hers, fs::Permissions::from_mode(mode)).unwrap(),
            _ => put_list(&hers),
        }
        assert!(has_to(&job));

        let survived = killed(n, || takes(&world, &job, &torrent)).is_some();
        if !survived && has_to(&job) {
            assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::New), "{n}");
        }
        assert!(!has_to(&job));
        assert_eq!(names(&world.work()), set(["Show"]));
        assert_eq!(fs::read(&private).unwrap(), files[0], "{n}");
        assert_eq!(uid(&private), ENGINE, "{n}");
        assert_eq!(fs::read(&hers).unwrap(), files[0]);
        let st = fs::metadata(&hers).unwrap();
        assert_eq!((st.uid(), st.nlink(), st.mode() & 0o777), (ALICE, 1, mode));
        assert_eq!(
            ino(&world.work().join(FILES[1])),
            ino(&shown.join("sub/b.mkv"))
        );
        if survived {
            assert!(n > 4, "{n}");
            break;
        }
    }
}

/// Another one, or one she has worked on. She changes it after the first files
/// got their names, and the daemon was killed there.
#[test]
fn hers_is_something_else() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    let shown = has(&world, "Show", &files);
    let job = finds(&world);
    for n in 1.. {
        if killed(n, || takes(&world, &job, &torrent)).is_some() {
            assert!(n > 4, "{n}");
            break;
        }
        // Stopped in time, it leaves things as they are
        job.stopping.set(true);
        let private = names(&world.work());
        assert!(takes(&world, &job, &torrent).is_err());
        assert_eq!(names(&world.work()), private);
        job.stopping.set(false);

        lay(&shown.join("sub/b.mkv"), MINE, ALICE);
        let before = tree(&shown);
        assert!(takes(&world, &job, &torrent).is_err(), "{n}");
        assert_eq!(tree(&shown), before, "{n}");
        for file in FILES {
            assert!(!there(&world.work().join(file)), "{n}: {file}");
        }
        lay(&shown.join("sub/b.mkv"), &files[1], ALICE);
    }
}

/// Versions up to 1.3 seeded from the destination, and the private folder can
/// be lost.
#[test]
fn what_has_arrived_is_seeded_again() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    let shown = has(&world, "Show (1)", &files);
    let mut job = hers(&world, 2);
    job.task.data_path = text(&shown);
    job.task.options.root = "Show (1)".to_owned();
    assert!(has_to(&job));
    assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::New));
    assert_eq!(names(&world.work()), set(["Show"]));
    assert!(!has_to(&job));
    let engine = for_engine(&world, &job).unwrap();
    assert_eq!((engine.path, &*engine.top), (text(world.work()), ""));

    // One of them is missing in the private folder only
    fs::remove_file(world.work().join(FILES[0])).unwrap();
    assert!(has_to(&job));
    assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::New));
    assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::Kept));

    // She has changed that one since: the engine gets the rest
    fs::remove_file(world.work().join(FILES[0])).unwrap();
    lay(&shown.join("a.mkv"), MINE, ALICE);
    assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::Kept));
    assert_eq!(fs::read(shown.join("a.mkv")).unwrap(), MINE);
    // Or it is nowhere, and there is nothing to look at
    fs::remove_file(shown.join("a.mkv")).unwrap();
    assert!(!has_to(&job));

    // There is nothing left at all
    fs::remove_dir_all(world.work()).unwrap();
    lay(&shown.join("a.mkv"), MINE, ALICE);
    assert!(has_to(&job));
    assert!(takes(&world, &job, &torrent).is_err());
    fs::remove_dir_all(&shown).unwrap();
    assert!(takes(&world, &job, &torrent).is_err());
}

/// Versions before 2.0 called the private data what it is called at its
/// destination.
#[test]
fn the_name_of_older_versions() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    let shown = has(&world, "Show (1)", &files);
    let mut job = hers(&world, 2);
    job.task.data_path = text(&shown);
    job.task.options.root = "Show (1)".to_owned();
    folder(&seed(&world), 0, 0o700);
    folder(&seed(&world).join("Show (1)/sub"), 0, 0o700);
    for file in ["Show (1)/a.mkv", "Show (1)/sub/b.mkv"] {
        fs::hard_link(world.home("alice").join(file), seed(&world).join(file)).unwrap();
    }
    assert!(!has_to(&job));
    let engine = for_engine(&world, &job).unwrap();
    let expected = (text(seed(&world)), "Show (1)");
    assert_eq!((engine.path, &*engine.top), expected);
    // What it lost there comes over the net again, and nothing gets a second
    // name of another kind
    fs::remove_file(seed(&world).join("Show (1)/a.mkv")).unwrap();
    assert_eq!(takes(&world, &job, &torrent), Ok(TakenOver::Kept));
    assert_eq!(names(&seed(&world)), set(["Show (1)"]));
}

/// The folder is not the daemon's any more.
#[test]
fn a_folder_of_somebody_else() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    let shown = has(&world, "Show", &files);
    let job = finds(&world);
    fs::remove_dir_all(world.work()).unwrap();
    symlink(&shown, world.work()).unwrap();
    let before = tree(&shown);
    assert!(takes(&world, &job, &torrent).is_err());
    assert!(for_engine(&world, &job).is_err());
    assert_eq!(tree(&shown), before);
}

/// Only what is complete goes to the destination.
#[test]
fn what_is_handed_over() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    let home = world.home("alice");
    for (is_known, taken) in [(true, false), (false, false), (true, true)] {
        let _ = fs::remove_dir_all(world.work().parent().unwrap());
        fs::remove_dir_all(&home).unwrap();
        folder(&home, ALICE, 0o755);
        if taken {
            put(&home.join("Show"), "HERS", ALICE, 0o644);
        }
        let mut job = hers(&world, 1);
        job.prepared(&world);
        for (file, contents) in FILES.iter().zip(&files) {
            lay(&world.work().join(file), contents, 0);
        }
        if !is_known {
            // It only fills a piece up, as its name says
            job.files.push(FileRow {
                index: 2,
                size: 5,
                done: 5,
                ..row("Show/.pad/5")
            });
        }
        let known = is_known.then_some(&torrent);
        let handed = job
            .about(|subject| hand(&world.nas(), subject, known, is_known, false))
            .unwrap();
        let name = if taken { "Show (1)" } else { "Show" };
        let root = if taken { name } else { "" };
        let expected = HandedOver {
            path: text(home.join(name)),
            root: root.to_owned(),
            seed: text(seed(&world)),
        };
        assert_eq!(handed, expected);
        let there = match is_known {
            true => set(["a.mkv"]),
            false => set(["a.mkv", "sub"]),
        };
        assert_eq!(names(&home.join(name)), there);
        assert_eq!(uid(&home.join(name).join("a.mkv")), ALICE);
        if taken {
            assert_eq!(read(&home.join("Show")), "HERS");
        }
        // The other one follows
        (job.task.data_path, job.task.options.root) = (handed.path, handed.root);
        job.files[1].done = job.files[1].size;
        assert_eq!(at(&job), seed(&world));
        let again = job.about(|subject| hand(&world.nas(), subject, known, true, false));
        assert_eq!(again.unwrap(), expected);
        assert_eq!(names(&home.join(name)), set(["a.mkv", "sub"]));
    }
}

#[test]
fn nothing_goes_to_another_volume() {
    let Some(world) = World::new() else { return };
    let (torrent, files) = show();
    let mut job = hers(&world, 2);
    job.prepared(&world);
    for (file, contents) in FILES.iter().zip(&files) {
        lay(&world.work().join(file), contents, 0);
    }
    job.task.temp_dir = text(world.media());
    let handed = job.about(|subject| hand(&world.nas(), subject, Some(&torrent), true, false));
    assert_eq!(handed, Err(NotHandedOver::OtherVolume));
    assert_eq!(names(&world.media()), set([]));
}
