//! Data that is handed over while an engine that is not trusted goes on seeding
//! it. What can happen within the hand-over itself is tested in `safefs`.

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::path::{Path, PathBuf};

use super::world::{
    ALICE, BOB, ID, Job, World, acting, at_moments, data, folder, give, killed, names, put, read,
    row, set, there, tree, uid, walk,
};
use crate::files::handing::{Complete, Handed, Handing, NotDone, hand_over};
use crate::files::nas::text;
use crate::files::private::TEMP_NOT_SAFE;

pub(super) const ENGINE: u32 = 59_996;
pub(super) const SHOW: [&str; 3] = ["Show/a.mkv", "Show/sub/b.mkv", "Show/sub/c.mkv"];

/// A complete torrent in its private folder.
pub(super) fn complete(world: &World, owner: &str, to: &Path, files: &[&str]) -> Job {
    let name = files[0].split('/').next().unwrap();
    let mut job = Job::torrent(owner, to, name, files);
    job.prepared(world);
    for file in files {
        data(&Path::new(&job.task.work_dir).join(file), file);
    }
    job
}

/// What an engine up to 1.9 did, up to its nth step: each file got a second
/// name at the destination, and then it seeded from another folder. Tells
/// whether it came to the end.
pub(super) fn older_engine(job: &mut Job, to: &Path, n: usize) -> bool {
    job.task.options.move_dst = text(to);
    job.task.options.move_at = 1;
    let steps = Cell::new(0);
    let step = || steps.replace(steps.get() + 1) == n;
    let work = Path::new(&job.task.work_dir);
    for file in &job.files {
        if step() {
            return false;
        }
        let at = to.join(&file.path);
        for above in at.ancestors().skip(1) {
            if above != to && above.starts_with(to) && !there(above) {
                fs::create_dir_all(above).unwrap();
                give(above, ALICE);
            }
        }
        if step() {
            return false;
        }
        fs::hard_link(work.join(&file.path), &at).unwrap();
        if step() {
            return false;
        }
        give(&at, ALICE);
    }
    if step() {
        return false;
    }
    fs::rename(work, work.with_file_name(format!("{ID}.seed"))).unwrap();
    true
}

/// A complete torrent of an engine with an account of its own.
pub(super) fn seeding(world: &World, owner: &str, to: &Path, files: &[&str]) -> Job {
    let job = complete(world, owner, to, files);
    to_engine(&world.work());
    lent(&world.work());
    job
}

fn to_engine(folder: &Path) {
    walk(folder, &mut |path, _| give(path, ENGINE));
}

fn lent(folder: &Path) {
    chown(folder, Some(0), Some(ENGINE)).unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o770)).unwrap();
}

pub(super) fn seed(world: &World) -> PathBuf {
    world.work().with_file_name(format!("{ID}.seed"))
}

struct Try {
    engine: u32,
    was_begun: bool,
}

const FIRST: Try = Try {
    engine: ENGINE,
    was_begun: false,
};

impl Try {
    fn run(&self, world: &World, job: &Job) -> Result<Handed, NotDone> {
        let files = job.files.iter().map(|file| Complete {
            path: &file.path,
            is_empty: file.size == 0,
        });
        let how = Handing {
            from: &job.task.work_dir,
            files: &files.collect::<Vec<_>>(),
            engine: self.engine,
            was_begun: self.was_begun,
        };
        job.about(|subject| hand_over(&world.nas(), subject, &how))
    }
}

fn handed(world: &World, path: &Path) -> Handed {
    Handed {
        path: text(path),
        seed: text(seed(world)),
        left: Vec::new(),
    }
}

/// Everything has its two names, and belongs to this account.
pub(super) fn is_whole(world: &World, job: &Job, at: &Path, owner: u32, context: &str) {
    let own_name = job.files[0].path.split('/').next().unwrap();
    for file in job.files.iter().map(|file| Path::new(&file.path)) {
        let below = file.strip_prefix(own_name).unwrap();
        let path = match below == Path::new("") {
            true => at.to_owned(),
            false => at.join(below),
        };
        let st = fs::metadata(&path).unwrap_or_else(|why| panic!("{context}: {path:?}: {why}"));
        let copy = fs::metadata(seed(world).join(file)).unwrap();
        assert_eq!((st.uid(), st.nlink()), (owner, 2), "{context}: {path:?}");
        assert_eq!(st.ino(), copy.ino(), "{context}");
        assert_eq!(read(&path), text(file), "{context}");
        for above in path.ancestors().skip(1).take_while(|up| up.starts_with(at)) {
            let st = fs::metadata(above).unwrap();
            assert_eq!((st.uid(), st.mode() & 0o777), (owner, 0o775), "{context}");
        }
    }
    assert!(!there(&world.work()), "{context}");
}

#[test]
fn it_is_there_and_goes_on_seeding() {
    let Some(world) = World::new() else { return };
    for (owner, to, uid_of) in [
        ("alice", world.home("alice"), ALICE),
        ("admin", world.home("bob"), BOB),
        ("admin", world.download(), 0),
        // The folder is made for it
        ("admin", world.download().join("new/one"), 0),
    ] {
        for files in [&SHOW[..], &["film.mkv"]] {
            let mut job = seeding(
                &world,
                owner,
                to.ancestors().find(|up| there(up)).unwrap(),
                files,
            );
            job.task.temp_dir = text(&to);
            let at = to.join(files[0].split('/').next().unwrap());
            assert_eq!(FIRST.run(&world, &job).unwrap(), handed(&world, &at));
            is_whole(&world, &job, &at, uid_of, owner);
            // Told again: the daemon ended before it stored the answer
            assert_eq!(FIRST.run(&world, &job).unwrap(), handed(&world, &at));
            is_whole(&world, &job, &at, uid_of, owner);
            clear(&world, &to);
        }
    }
}

pub(super) fn clear(world: &World, to: &Path) {
    fs::remove_dir_all(world.work().parent().unwrap()).unwrap();
    let owner = uid(to);
    fs::remove_dir_all(to).unwrap();
    folder(to, owner, 0o777);
}

/// The daemon is killed at each moment, twice, or told to stop.
#[test]
fn cut_off_anywhere() {
    let Some(world) = World::new() else { return };
    let to = world.home("alice");
    for files in [&SHOW[..], &["film.mkv"]] {
        let name = files[0].split('/').next().unwrap();
        for taken in [false, true] {
            let begin = || {
                if taken {
                    put(&to.join(files[0]), "THEIRS", ALICE, 0o644);
                }
                seeding(&world, "alice", &to, files)
            };
            let at = to.join(match (taken, name) {
                (false, name) => name,
                (true, "Show") => "Show (1)",
                (true, _) => "film (1).mkv",
            });
            let end = |job: &Job, context: &str| {
                let result = FIRST.run(&world, job);
                assert_eq!(result.unwrap(), handed(&world, &at), "{context}");
                is_whole(&world, job, &at, ALICE, context);
                assert_eq!(names(&to).len(), 1 + usize::from(taken), "{context}");
                if taken {
                    assert_eq!(read(&to.join(files[0])), "THEIRS");
                }
                clear(&world, &to);
            };
            'first: for first in 0.. {
                for second in 0.. {
                    let job = begin();
                    let context = format!("{name}: killed at {first} and {second}");
                    if killed(first, || FIRST.run(&world, &job)).is_some() {
                        end(&job, &context);
                        break 'first;
                    }
                    let ended = killed(second, || FIRST.run(&world, &job)).is_some();
                    end(&job, &context);
                    if ended {
                        break;
                    }
                }
            }
            for n in 0.. {
                let job = begin();
                let stopping = job.stopping.clone();
                let stop = move |at| stopping.set(at >= n);
                let (result, moments) = at_moments(stop, || FIRST.run(&world, &job));
                if let Err(why) = result {
                    assert_eq!(why, NotDone::Stopped, "{name}: stopped at {n}");
                }
                job.stopping.set(false);
                end(&job, &format!("{name}: stopped at {n}"));
                if n >= moments {
                    break;
                }
            }
        }
    }
}

/// Between two steps, and again while the daemon is away, somebody takes the
/// place, or what there is of the data. Theirs stays theirs.
#[test]
fn somebody_takes_the_place() {
    type Act = fn(&Path, &str);
    let acts: [(&str, Act); 4] = [
        ("puts something there", |to, name| {
            if !there(&to.join(name)) {
                put(&to.join(name), "THEIRS", ALICE, 0o644);
            }
        }),
        ("moves it away and puts something there", |to, name| {
            if there(&to.join(name)) {
                fs::rename(to.join(name), to.join("away")).unwrap();
            }
            put(&to.join(name), "THEIRS", ALICE, 0o644);
        }),
        ("puts a closed folder of root's there", |to, name| {
            if there(&to.join(name)) {
                fs::rename(to.join(name), to.join("away")).unwrap();
            }
            folder(&to.join(name), 0, 0o700);
            put(&to.join(name).join("conf"), "THEIRS", 0, 0o600);
        }),
        ("a link", |to, name| {
            if !there(&to.join(name)) {
                symlink(to.parent().unwrap(), to.join(name)).unwrap();
            }
        }),
    ];
    let Some(world) = World::new() else { return };
    let to = world.home("alice");
    for files in [&SHOW[..], &["film.mkv"]] {
        let name = files[0].split('/').next().unwrap();
        for (what, act) in acts {
            for away in [false, true] {
                for n in 0.. {
                    let job = seeding(&world, "alice", &to, files);
                    let context = format!("{name}: at {n} ({away}) somebody {what}");
                    let (folder_of, called) = (to.clone(), name.to_owned());
                    let act = move || act(&folder_of, &called);
                    let was_last = if away {
                        let ended = killed(n, || FIRST.run(&world, &job)).is_some();
                        act();
                        ended
                    } else {
                        let (result, moments) = acting(n, act, || FIRST.run(&world, &job));
                        drop(result);
                        n >= moments
                    };
                    let theirs = tree(&to);
                    let theirs = theirs.iter().filter(|(_, (_, what))| what == "THEIRS");
                    let count = theirs.count();
                    let done = FIRST.run(&world, &job);
                    let done = done.unwrap_or_else(|why| panic!("{context}: {why:?}"));
                    let now = tree(&to);
                    let now = now.iter().filter(|(_, (_, what))| what == "THEIRS");
                    assert_eq!(now.count(), count, "{context}");
                    // It is at the place that is told, unless somebody has it
                    // that was allowed to take it away
                    let at = Path::new(&done.path);
                    let first = Path::new(files[0]).strip_prefix(name).unwrap();
                    let first = match first == Path::new("") {
                        true => at.to_owned(),
                        false => at.join(first),
                    };
                    let is_there = fs::read_to_string(&first).is_ok_and(|text| text == files[0]);
                    assert!(is_there || there(&to.join("away")), "{context}: {done:?}");
                    for file in files {
                        assert_eq!(&read(&seed(&world).join(file)), file, "{context}");
                    }
                    world.intact(&context);
                    clear(&world, &to);
                    if was_last {
                        break;
                    }
                }
            }
        }
    }
}

/// Files that are chosen when the others were handed over long ago, by this
/// version or by an older one, which wrote nothing down.
#[test]
fn files_chosen_later() {
    let Some(world) = World::new() else { return };
    for by_older in [false, true] {
        chosen_later(&world, by_older);
    }
}

fn chosen_later(world: &World, by_older: bool) {
    let to = world.home("alice");
    let begin = || {
        let mut job = seeding(world, "alice", &to, &SHOW[..1]);
        let first = FIRST.run(world, &job).unwrap();
        job.task.data_path = first.path;
        if by_older {
            job.paper.lock().clear();
        }
        for file in &SHOW[1..] {
            data(&seed(world).join(file), file);
            job.files.push(row(file));
        }
        for file in ["Show/new/d.mkv", "Show/e.mkv"] {
            data(&seed(world).join(file), file);
            job.files.push(row(file));
        }
        for folder in ["Show/sub", "Show/new"] {
            to_engine(&seed(world).join(folder));
        }
        give(&seed(world).join("Show/e.mkv"), ENGINE);
        // Meanwhile she has removed the first one, and has a file of her own
        fs::remove_file(to.join(SHOW[0])).unwrap();
        put(&to.join("Show/e.mkv"), "THEIRS", ALICE, 0o644);
        job
    };
    let mut was_lost = false;
    let wanted = Handed {
        left: vec!["Show/e.mkv".to_owned()],
        ..handed(world, &to.join("Show"))
    };
    for n in 0.. {
        let job = begin();
        let ended = killed(n, || FIRST.run(world, &job)).is_some();
        if !ended && !was_lost && there(&to.join(SHOW[1])) {
            // A loss of power: the file is hers, and its new name is gone
            was_lost = true;
            fs::remove_file(to.join(SHOW[1])).unwrap();
        }
        for time in ["again", "and again"] {
            let done = FIRST.run(world, &job);
            assert_eq!(done.as_ref(), Ok(&wanted), "{n}, {time}");
            assert_eq!(names(&to), set(["Show"]), "{n}");
            assert_eq!(names(&to.join("Show")), set(["e.mkv", "new", "sub"]), "{n}");
            assert_eq!(read(&to.join("Show/e.mkv")), "THEIRS");
            for file in [SHOW[1], SHOW[2], "Show/new/d.mkv"] {
                let st = fs::metadata(to.join(file)).unwrap();
                assert_eq!((st.uid(), st.nlink()), (ALICE, 2), "{n}: {file}");
            }
        }
        // One she removes now does not come back
        fs::remove_file(to.join(SHOW[1])).unwrap();
        FIRST.run(world, &job).unwrap();
        assert!(!there(&to.join(SHOW[1])), "{n}");
        clear(world, &to);
        if ended {
            break;
        }
    }
}

/// No folder is made for it, so that says nothing about what was going on.
#[test]
fn a_loss_of_power_after_a_single_later_file() {
    let Some(world) = World::new() else { return };
    let to = world.home("alice");
    let mut job = seeding(&world, "alice", &to, &SHOW[..1]);
    job.task.data_path = FIRST.run(&world, &job).unwrap().path;
    job.paper.lock().clear();
    let late = "Show/late.mkv";
    put(&seed(&world).join(late), late, ENGINE, 0o664);
    job.files.push(row(late));
    let last = (0..).find(|n| {
        let ended = killed(*n, || FIRST.run(&world, &job)).is_some();
        ended || there(&to.join(late))
    });
    assert!(last.is_some_and(|n| n > 0));
    fs::remove_file(to.join(late)).unwrap();
    FIRST.run(&world, &job).unwrap();
    assert_eq!(read(&to.join(late)), late);
}

/// 1.5.1 was cut off at any step of its own, and so is this one after it.
#[test]
fn begun_by_an_older_version() {
    let Some(world) = World::new() else { return };
    let to = world.home("alice");
    let old = Try {
        engine: 0,
        was_begun: true,
    };
    for files in [&SHOW[..], &["film.mkv"]] {
        let name = files[0].split('/').next().unwrap();
        for step in 0.. {
            let mut is_through = false;
            for n in 0.. {
                let mut job = complete(&world, "alice", &to, files);
                is_through = older_engine(&mut job, &to, step);
                if is_through {
                    clear(&world, &to);
                    break;
                }
                let ended = killed(n, || old.run(&world, &job)).is_some();
                let context = format!("{name}: {step}, {n}");
                let done = old.run(&world, &job).unwrap();
                assert_eq!(done, handed(&world, &to.join(name)), "{context}");
                is_whole(&world, &job, &to.join(name), ALICE, &context);
                assert_eq!(names(&to).len(), 1, "{context}");
                clear(&world, &to);
                if ended {
                    break;
                }
            }
            if is_through {
                break;
            }
        }
    }
}

/// What an earlier time left goes when nothing needs it any more, and not before.
#[test]
fn an_older_copy_goes_last() {
    let Some(world) = World::new() else { return };
    let to = world.home("alice");
    for n in 0.. {
        let job = seeding(&world, "alice", &to, &SHOW);
        data(&seed(&world).join("Show/old.mkv"), "OLD");
        let ended = killed(n, || FIRST.run(&world, &job)).is_some();
        if there(&seed(&world).join("Show/old.mkv")) {
            assert!(!ended, "{n}");
        } else {
            for file in SHOW {
                assert_eq!(read(&to.join(file)), file, "{n}");
            }
        }
        FIRST.run(&world, &job).unwrap();
        is_whole(&world, &job, &to.join("Show"), ALICE, "after it");
        assert!(!there(&seed(&world).join("Show/old.mkv")));
        clear(&world, &to);
        if ended {
            break;
        }
    }
}

/// An engine that was taken over puts files of others among its own.
#[test]
fn nothing_of_others_is_given_away() {
    let Some(world) = World::new() else { return };
    let to = world.home("alice");
    let failed = |why: &str| Err(NotDone::Failed(why.to_owned()));
    for other in [
        world.a.join(".system/conf"),
        world.a.join("homes/bob/secret"),
    ] {
        let job = seeding(&world, "alice", &to, &SHOW);
        let at = world.work().join(SHOW[1]);
        fs::remove_file(&at).unwrap();
        fs::hard_link(&other, &at).unwrap();
        assert_eq!(FIRST.run(&world, &job), failed(TEMP_NOT_SAFE));
        assert_eq!(names(&to), set([]));
        fs::remove_file(&at).unwrap();
        world.intact("a file of somebody else");
        // Also one of hers, that nobody but her can read
        put(&world.a.join("homes/alice/diary"), "HERS", ALICE, 0o600);
        fs::hard_link(world.a.join("homes/alice/diary"), &at).unwrap();
        assert_eq!(FIRST.run(&world, &job), failed(TEMP_NOT_SAFE));
        assert_eq!(names(&to), set([]));
        clear(&world, &to);
    }
    // The private folder itself is somebody else's
    let job = seeding(&world, "alice", &to, &SHOW);
    give(&world.work(), BOB);
    assert_eq!(FIRST.run(&world, &job), failed(TEMP_NOT_SAFE));
}

#[test]
fn another_volume_comes_first() {
    let Some(world) = World::new() else { return };
    let mut job = seeding(&world, "admin", &world.download(), &SHOW);
    job.task.move_dir = text(world.media());
    let before = tree(&world.a);
    assert_eq!(FIRST.run(&world, &job), Err(NotDone::OtherVolume));
    assert_eq!(tree(&world.a), before);
    assert_eq!(names(&world.media()), set([]));
}
