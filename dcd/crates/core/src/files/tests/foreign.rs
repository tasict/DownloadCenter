//! The private folder is lent to an engine that somebody has taken over. It
//! cannot make links, but whatever lies in a folder that is open to everybody
//! can be moved into its own.

use std::fs;
use std::os::unix::fs::{MetadataExt, chown};
use std::path::Path;

use super::handing::{ENGINE, SHOW, clear, complete, is_whole, older_engine, seed, seeding};
use super::torrent::for_engine;
use super::world::{
    ALICE, Job, World, acting, data, give, killed, names, put, read, row, set, there, tree, uid,
};
use crate::files::nas::text;
use crate::files::private::TEMP_NOT_SAFE;
use crate::files::torrent::give as hand;
use crate::step::{HandedOver, NotHandedOver};

fn gives(world: &World, job: &Job, was_begun: bool) -> Result<HandedOver, NotHandedOver> {
    job.about(|subject| hand(&world.nas(), subject, None, false, was_begun))
}

/// Who a file belongs to, and what may be done with it.
fn state(path: &Path) -> (u32, u32, u32) {
    let st = fs::metadata(path).unwrap();
    (st.uid(), st.gid(), st.mode())
}

/// Files of root's, which a version before 2.0 and the daemon leave there as
/// well.
#[test]
fn files_of_root_are_not_given_away() {
    let Some(world) = World::new() else { return };
    let conf = world.a.join(".system/conf");
    let before = state(&conf);
    for (owner, to) in [
        ("alice", world.home("alice")),
        ("admin", world.home("bob")),
        ("admin", world.download()),
    ] {
        for files in [&SHOW[..], &["film.mkv"]] {
            for was_begun in [false, true] {
                let mut job = seeding(&world, owner, &to, files);
                job.engine = ENGINE;
                // What everybody on the NAS is in
                chown(&to, None, Some(100)).unwrap();
                let inside = world.work().join(files[files.len() - 1]);
                fs::remove_file(&inside).unwrap();
                fs::rename(&conf, &inside).unwrap();
                let context = format!("{owner}, {}, {was_begun}", to.display());
                let result = gives(&world, &job, was_begun);
                // Into a folder of root's it may go: it stays what it is
                if !was_begun || uid(&to) != 0 {
                    let failed = NotHandedOver::Failed(TEMP_NOT_SAFE.to_owned());
                    assert_eq!(result, Err(failed), "{context}");
                    assert_eq!(names(&to), set([]), "{context}");
                }
                let now =
                    [world.work(), seed(&world)].map(|work| work.join(files[files.len() - 1]));
                let now = now.iter().find(|path| there(path)).unwrap();
                assert_eq!(state(now), before, "{context}");
                fs::rename(now, &conf).unwrap();
                clear(&world, &to);
                world.intact(&context);
            }
        }
    }
}

/// The copy of a file of hers that lacks something is exchanged at any time.
#[test]
fn files_of_root_are_not_read_out() {
    let Some(world) = World::new() else { return };
    let to = world.home("alice");
    let conf = world.a.join(".system/conf");
    for n in 0.. {
        let mut job = seeding(&world, "alice", &to, &SHOW[..1]);
        job.engine = ENGINE;
        let hers = to.join(SHOW[0]);
        put(&hers, "S", ALICE, 0o664);
        give(&to.join("Show"), ALICE);
        let st = fs::metadata(&hers).unwrap();
        let note = format!(
            r#"{{"{}":{{"file":[{},{},{},{}],"generation":null,"begun":true}}}}"#,
            SHOW[0],
            st.ino(),
            st.size(),
            st.mtime(),
            st.mtime_nsec(),
        );
        job.paper.lock().insert("completing".to_owned(), note);
        job.task.data_path = text(to.join("Show"));
        let copies = [world.work(), seed(&world)].map(|work| work.join(SHOW[0]));
        let from = conf.clone();
        let exchange = move || {
            if let Some(copy) = copies.iter().find(|copy| there(copy)) {
                fs::rename(&from, copy).unwrap();
            }
        };
        let (_, moments) = acting(n, exchange, || gives(&world, &job, false));
        let now = read(&hers);
        assert!(now == "S" || now == SHOW[0], "{n}: {now}");
        if !there(&conf) {
            let copies = [world.work(), seed(&world)].map(|work| work.join(SHOW[0]));
            let copy = copies.iter().find(|copy| there(copy)).unwrap();
            fs::rename(copy, &conf).unwrap();
        }
        world.intact(&format!("{n}"));
        clear(&world, &to);
        if n >= moments {
            assert!(n > 4, "{n}");
            break;
        }
    }
}

/// Files that are hers already and came from an older version are taken for
/// what they are, but not once this version has begun: then they are known.
#[test]
fn files_of_hers_do_not_come_in_later() {
    let Some(world) = World::new() else { return };
    let to = world.home("alice");
    let last = SHOW[SHOW.len() - 1];
    let mut were_refused = 0;
    for n in 0.. {
        let mut job = seeding(&world, "alice", &to, &SHOW);
        job.engine = ENGINE;
        let ended = killed(n, || gives(&world, &job, true)).is_some();
        let copies = [world.work(), seed(&world)].map(|work| work.join(last));
        let copy = copies.iter().find(|copy| there(copy)).unwrap();
        let is_begun = job.paper.lock().contains_key("handing");
        if is_begun && fs::metadata(copy).unwrap().nlink() == 1 {
            let diary = world.a.join("homes/alice/diary");
            put(&diary, "HERS", ALICE, 0o600);
            fs::rename(&diary, copy).unwrap();
            let failed = NotHandedOver::Failed(TEMP_NOT_SAFE.to_owned());
            assert_eq!(gives(&world, &job, true), Err(failed), "{n}");
            assert_eq!(fs::metadata(copy).unwrap().nlink(), 1, "{n}");
            were_refused += 1;
        }
        clear(&world, &to);
        if ended {
            break;
        }
    }
    assert!(were_refused > 0);
}

/// 1.5.1 gave a file its new name first, and its new owner then. It is cut off
/// anywhere, and so is what makes up for it.
#[test]
fn half_given_by_an_older_version() {
    let Some(world) = World::new() else { return };
    let to = world.home("alice");
    for files in [&SHOW[..], &["film.mkv"]] {
        let name = files[0].split('/').next().unwrap();
        for step in 0.. {
            let mut was_through = false;
            for n in 0.. {
                let context = format!("{name}: {step}, {n}");
                let mut job = complete(&world, "alice", &to, files);
                was_through = older_engine(&mut job, &to, step);
                job.engine = ENGINE;
                let ended = killed(n, || for_engine(&world, &job)).is_some();
                let folder = for_engine(&world, &job).unwrap();
                assert!(folder.has_theirs, "{context}");
                gives(&world, &job, true).unwrap();
                is_whole(&world, &job, &to.join(name), ALICE, &context);
                assert_eq!(names(&to).len(), 1, "{context}");
                clear(&world, &to);
                if ended {
                    break;
                }
            }
            if was_through {
                break;
            }
        }
    }

    // One that was chosen later, in the folder with the others
    let late = "Show/sub/late.mkv";
    let mut job = complete(&world, "alice", &to, &SHOW);
    assert!(older_engine(&mut job, &to, usize::MAX));
    job.task.data_path = text(to.join("Show"));
    job.task.options.move_at = 0;
    data(&seed(&world).join(late), late);
    fs::hard_link(seed(&world).join(late), to.join(late)).unwrap();
    job.files.push(row(late));
    job.engine = ENGINE;
    let before = tree(&to);
    for_engine(&world, &job).unwrap();
    // The others did not move
    let now = tree(&to);
    assert_eq!(before.len(), now.len() + 1);
    gives(&world, &job, false).unwrap();
    for file in SHOW.iter().chain([&late]) {
        let st = fs::metadata(to.join(file)).unwrap();
        assert_eq!((st.uid(), st.nlink()), (ALICE, 2), "{file}");
    }
}
