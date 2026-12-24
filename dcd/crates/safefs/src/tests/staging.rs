use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use super::world::*;
use crate::*;

const TEMP: &str = "@DownloadCenterTemp";
const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
const ENGINE: u32 = 59996;

fn private(w: &World) -> TempRoot<'_> {
    TempRoot {
        base: &w.vol,
        name: TEMP,
        private: true,
    }
}

/// A folder for each task that only root can enter, and never one that was put
/// in its place.
#[test]
fn private_folder() {
    if !root() {
        return;
    }
    let w = World::new();
    let temp = w.vol.join(TEMP);
    let work = temp.join(HASH);
    let chain = private(&w);
    assert!(
        chain
            .open_task(HASH, None, false)
            .unwrap_err()
            .is_not_found()
    );
    assert!(!there(&temp));
    let d = chain.open_task(HASH, None, true).unwrap();
    assert_eq!(d.path(), work);
    for p in [&temp, &work] {
        assert_eq!((uid(p), mode(p)), (0, 0o700), "{p:?}");
    }
    // Made private again
    d.chmod(0o755).unwrap();
    chain.open_task(HASH, None, false).unwrap();
    assert_eq!(mode(&work), 0o700);
    // Lent to the engine, and to nobody else
    for (engine, bits) in [
        (Some(ENGINE), 0o770),
        (None, 0o700),
        (Some(ENGINE), 0o700),
        (Some(USER), 0o700),
    ] {
        if bits == 0o770 || engine == Some(USER) {
            d.lend(ENGINE).unwrap();
        }
        let d = chain.open_task(HASH, engine, true).unwrap();
        assert_eq!((uid(&work), mode(&work)), (0, bits), "{engine:?}");
        assert_eq!(d.is_lent_to(ENGINE).unwrap(), bits == 0o770);
    }
    for of in [USER, ENGINE] {
        own(&work, of);
        assert!(matches!(
            chain.open_task(HASH, Some(ENGINE), true),
            Err(Error::Owner)
        ));
    }
    // The parent never is
    own(&work, 0);
    chown(&temp, Some(0), Some(ENGINE)).unwrap();
    fs::set_permissions(&temp, fs::Permissions::from_mode(0o770)).unwrap();
    chain.open_task(HASH, Some(ENGINE), true).unwrap();
    assert_eq!(mode(&temp), 0o700);
    own(&temp, ENGINE);
    assert!(matches!(
        chain.open_task(HASH, Some(ENGINE), true),
        Err(Error::Owner)
    ));
    fs::remove_dir_all(&temp).unwrap();

    // Links in place of either
    symlink(&w.victim, &temp).unwrap();
    assert!(matches!(
        chain.open_task(HASH, None, true),
        Err(Error::Link)
    ));
    fs::remove_file(&temp).unwrap();
    fs::create_dir(&temp).unwrap();
    symlink(&w.victim, &work).unwrap();
    assert!(matches!(
        chain.open_task(HASH, None, true),
        Err(Error::Link)
    ));
    // A base below somebody else's folder
    let base = w.download.join("mine");
    fs::create_dir(&base).unwrap();
    let chain = TempRoot {
        base: &base,
        ..chain
    };
    assert!(matches!(
        chain.open_task(HASH, None, true),
        Err(Error::Owner)
    ));
    holds_nothing(&base);
    w.intact("private folder");
}

fn holds_nothing(p: &Path) {
    assert_eq!(fs::read_dir(p).unwrap().count(), 0, "{p:?}");
}

/// At the root of a share: root's, and not to be written by others.
#[test]
fn folder_of_a_share() {
    if !root() {
        return;
    }
    let w = World::new();
    let temp = w.download.join(TEMP);
    let chain = TempRoot {
        base: &w.download,
        name: TEMP,
        private: false,
    };
    let work = chain.open_task(HASH, None, true).unwrap();
    assert_eq!((uid(&temp), mode(&temp) & 0o002), (0, 0));
    // Whoever has the group could have been in it, unless it is the engine
    work.lend(ENGINE).unwrap();
    chain.open_task(HASH, Some(ENGINE), true).unwrap();
    for engine in [None, Some(USER)] {
        assert!(matches!(
            chain.open_task(HASH, engine, true),
            Err(Error::Owner)
        ));
    }
    let d = Dir::open(&temp).unwrap();
    d.chmod(0o777).unwrap();
    assert!(matches!(chain.open(true), Err(Error::Owner)));
    d.chmod(0o775).unwrap();
    chain.open(true).unwrap();
    d.chown(0, USER).unwrap();
    assert!(matches!(chain.open(true), Err(Error::Owner)));
    d.chmod(0o755).unwrap();
    chain.open(true).unwrap();
    own(&temp, USER);
    assert!(matches!(chain.open(false), Err(Error::Owner)));
}

/// With the advanced permissions of QTS a folder can inherit a list that lets a
/// user in and shuts out the group. The one of a lent folder is gone, and what
/// it passes on is as it was.
#[test]
fn inherited_lists() {
    if !root() {
        return;
    }
    let (access, default) = ("system.posix_acl_access", "system.posix_acl_default");
    // Version 2, then kind, rights and account: owner, VICTIM, group, mask, others
    let nobody = u32::MAX;
    let mut list = 2_u32.to_le_bytes().to_vec();
    for (kind, rights, account) in [
        (1_u16, 7_u16, nobody),
        (2, 7, VICTIM),
        (4, 0, nobody),
        (16, 7, nobody),
        (32, 0, nobody),
    ] {
        list.extend(kind.to_le_bytes());
        list.extend(rights.to_le_bytes());
        list.extend(account.to_le_bytes());
    }
    let read = |path: &Path, name: &str| {
        let mut value = vec![0; 200];
        let size = rustix::fs::getxattr(path, name, &mut value[..]).ok()?;
        value.truncate(size);
        Some(value)
    };
    let mut done = 0;
    for w in [World::new(), World::at(Path::new("/dev/shm"))] {
        let flags = rustix::fs::XattrFlags::empty();
        if let Err(why) = rustix::fs::setxattr(&w.vol, default, &list, flags) {
            println!("skipped at {:?}: {why}", w.vol);
            continue;
        }
        for private in [true, false] {
            let name = if private { TEMP } else { "of a share" };
            let chain = TempRoot {
                base: &w.vol,
                name,
                private,
            };
            let d = chain.open_task(HASH, None, true).unwrap();
            let work = w.vol.join(name).join(HASH);
            assert!(read(&work, access).is_some(), "it inherits none");
            d.lend(ENGINE).unwrap();
            assert_eq!(read(&work, access), None);
            assert_eq!(read(&work, default).as_ref(), Some(&list));
            let gid = fs::metadata(&work).unwrap().gid();
            assert_eq!((uid(&work), gid, mode(&work)), (0, ENGINE, 0o770));
            chain.open_task(HASH, Some(ENGINE), true).unwrap();
            assert!(d.is_lent_to(ENGINE).unwrap());
            done += 1;
        }
    }
    println!("tried {done} times");
}

/// What an older version, and an engine that had the folder before, left in it.
fn lay(work: &Path, w: &World) {
    fs::create_dir_all(work.join("Show/sub")).unwrap();
    for (name, owner, bits) in [
        ("Show/a", 0, 0o644),
        ("Show/sub/b", OLD, 0o664),
        ("Show/hers", USER, 0o644),
        // Its other name is gone by now, or not yet
        ("Show/secret", 0, 0o600),
        ("Show/known", 0, 0o644),
        (".parts", 0, 0o644),
    ] {
        put(&work.join(name), "x", owner, bits);
    }
    fs::hard_link(work.join("Show/known"), w.vol.join("known")).unwrap();
    symlink(w.admin.join("conf"), work.join("Show/link")).unwrap();
    fs::create_dir(work.join("hers")).unwrap();
    put(&work.join("hers/x"), "x", 0, 0o644);
    own(&work.join("hers"), USER);
}

fn owners(work: &Path) -> Vec<String> {
    let mut all = Vec::new();
    walk(work, &mut |path, st| {
        let below = path.strip_prefix(work).unwrap().display();
        all.push(format!("{below} {}", st.uid()));
    });
    all.sort();
    all
}

/// The engine before, of a version that is gone.
const OLD: u32 = 59992;

/// An engine gets what was downloaded for it, and nothing else. Cut off before
/// any system call it is done again; until the end nobody can enter the folder.
#[test]
fn a_folder_is_lent() {
    if !root() {
        return;
    }
    struct Killed;
    let expected = |engine: u32| {
        let mut all = [
            (".parts", engine),
            ("Show", engine),
            ("Show/a", engine),
            ("Show/hers", USER),
            ("Show/known", 0),
            ("Show/link", 0),
            ("Show/secret", 0),
            ("Show/sub", engine),
            ("Show/sub/b", engine),
            ("hers", USER),
            ("hers/x", 0),
        ]
        .map(|(name, owner)| format!("{name} {owner}"));
        all.sort();
        all
    };
    for (kernel_name, kernel) in KERNELS {
        // The second had it before, and is root now
        for engine in [ENGINE, 0] {
            for at in 0.. {
                let context = format!("{kernel_name}, {engine}, {at}");
                let w = World::new();
                let d = private(&w).open_task(HASH, None, true).unwrap();
                lay(d.path(), &w);
                d.chown(0, OLD).unwrap();
                d.chmod(0o770).unwrap();
                let calls = Rc::new(Cell::new(0));
                let hit = calls.clone();
                let work = d.path().to_owned();
                let hook = move |_| {
                    let is_open = mode(&work) == 0o770 && calls.get() > 2;
                    assert!(!is_open || owners(&work) == expected(engine));
                    if calls.replace(calls.get() + 1) == at {
                        std::panic::resume_unwind(Box::new(Killed));
                    }
                };
                let run = || on(kernel, || hooked(hook, || d.lend(engine)));
                let ended = catch_unwind(AssertUnwindSafe(run)).is_ok();
                assert_eq!(ended, hit.get() <= at, "{context}");
                let d = private(&w).open_task(HASH, Some(engine), true).unwrap();
                on(kernel, || d.lend(engine)).unwrap();
                assert_eq!(owners(d.path()), expected(engine), "{context}");
                let st = d.stat().unwrap();
                let bits = if engine == 0 { 0o700 } else { 0o770 };
                assert_eq!((st.uid, st.gid, mode(d.path())), (0, engine, bits));
                w.intact(&context);
                // From now on nothing of root's is given to it
                if engine != 0 {
                    put(&d.path().join("new"), "x", 0, 0o644);
                    d.lend(engine).unwrap();
                    assert_eq!(uid(&d.path().join("new")), 0);
                }
                if ended {
                    assert!(at > 20, "{context}");
                    break;
                }
            }
        }
    }
}

/// An engine that somebody has taken over moves folders of others into its own.
#[test]
fn what_an_engine_brought_in_stays() {
    if !root() {
        return;
    }
    let w = World::new();
    let temp = private(&w).open(true).unwrap();
    let work = private(&w).open_task(HASH, None, true).unwrap();
    work.lend(ENGINE).unwrap();
    let at = work.path().to_owned();
    let folder = |path: &Path, uid: u32| {
        fs::create_dir_all(path).unwrap();
        chown(path, Some(uid), Some(uid)).unwrap();
    };
    for name in ["Show/sub", "Show", "Empty"] {
        folder(&at.join(name), ENGINE);
    }
    fs::write(at.join("Show/sub/a.mkv"), "A").unwrap();
    for (name, uid) in [("Show/sub/packages", 0), ("hers", 1000)] {
        folder(&at.join(name), uid);
        fs::write(at.join(name).join("file"), "kept").unwrap();
    }
    // One that dcd was just making
    folder(&at.join("Show/new"), 0);
    assert!(temp.remove_all(HASH).is_err());
    let left = |path: &str| {
        let entries = fs::read_dir(at.join(path)).unwrap();
        let mut names = Vec::from_iter(entries.map(|entry| entry.unwrap().file_name()));
        names.sort_unstable();
        names
    };
    assert_eq!(left(""), ["Show", "hers"]);
    assert_eq!(left("Show"), ["sub"]);
    assert_eq!(left("Show/sub"), ["packages"]);
    for name in ["Show/sub/packages/file", "hers/file"] {
        assert_eq!(fs::read(at.join(name)).unwrap(), b"kept");
        fs::remove_dir_all(at.join(name).parent().unwrap()).unwrap();
    }
    temp.remove_all(HASH).unwrap();
    assert!(!at.exists());
}

fn week() -> SystemTime {
    SystemTime::now() - Duration::from_secs(7 * 86400)
}

/// Only what can only be a task's.
#[test]
fn sweep_takes_only_folders_of_tasks() {
    if !root() {
        return;
    }
    let w = World::new();
    let temp = private(&w).open(true).unwrap();
    let id = |c: &str| c.repeat(40);
    let make = |name: &str, uid: u32, days: u64| {
        let p = temp.path().join(name);
        fs::create_dir(&p).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(p.join("x"), "x").unwrap();
        own(&p, uid);
        age(&p, days);
        p
    };
    let seed = format!("{}.seed", id("2"));
    let gone = [
        make(&id("1"), 0, 30),
        make(&seed, 0, 30),
        make(&id("3"), 0, 8),
    ];
    let known = make(&id("4"), 0, 30);
    // Data that somebody has moved there
    let open = make(&id("c"), 0, 30);
    fs::set_permissions(&open, fs::Permissions::from_mode(0o775)).unwrap();
    let kept = [
        make(&id("5"), 0, 6),
        make(&id("6"), USER, 30),
        make(&id("b"), ENGINE, 30),
        make("stale", 0, 30),
        make(&id("7")[1..], 0, 30),
        make(&id("G"), 0, 30),
        make(&id("A"), 0, 30),
        make(&format!("{}.seed.seed", id("8")), 0, 30),
        known,
        open,
    ];
    symlink(&w.victim, temp.path().join(id("9"))).unwrap();
    fs::write(temp.path().join(id("0")), "x").unwrap();
    age(&temp.path().join(id("0")), 30);
    let keep = |n: &str| n == id("4");
    let what = Sweep {
        older_than: week(),
        keep: &keep,
    };
    let mut names = sweep(&temp, &what).unwrap();
    names.sort();
    assert_eq!(names, [&*id("1"), &*seed, &*id("3")]);
    for p in &gone {
        assert!(!there(p), "{p:?}");
    }
    for p in &kept {
        assert!(there(&p.join("x")), "{p:?}");
    }
    assert!(there(&temp.path().join(id("9"))) && there(&temp.path().join(id("0"))));
    w.intact("sweep");
}

/// A large folder does not hold up whoever wants to stop.
#[test]
fn sweep_stops_within_a_folder() {
    if !root() {
        return;
    }
    let w = World::new();
    let temp = private(&w).open(true).unwrap();
    let old = temp.path().join(HASH);
    fs::create_dir(&old).unwrap();
    fs::set_permissions(&old, fs::Permissions::from_mode(0o770)).unwrap();
    for n in 0..100 {
        fs::write(old.join(n.to_string()), "x").unwrap();
    }
    age(&old, 30);
    let asked = Cell::new(0);
    let keep = |_: &str| {
        asked.set(asked.get() + 1);
        asked.get() > 10
    };
    let what = Sweep {
        older_than: week(),
        keep: &keep,
    };
    assert_eq!(sweep(&temp, &what).unwrap(), [""; 0]);
    let left = fs::read_dir(&old).unwrap().count();
    assert!((90..100).contains(&left), "{left}");
}

/// A folder of somebody else that is only called like ours is left alone.
#[test]
fn sweep_refuses_folders_of_others() {
    if !root() {
        return;
    }
    let w = World::new();
    let place = w.download.join(TEMP);
    let inner = place.join(HASH);
    fs::create_dir_all(&inner).unwrap();
    fs::set_permissions(&inner, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(inner.join("x"), "x").unwrap();
    age(&inner, 30);
    let what = Sweep {
        older_than: week(),
        keep: &|_| false,
    };
    let temp = Dir::open(&place).unwrap();
    for (owner, group, bits) in [
        (USER, USER, 0o755),
        (ENGINE, 0, 0o700),
        (0, 0, 0o777),
        (0, USER, 0o775),
    ] {
        temp.chown(owner, group).unwrap();
        temp.chmod(bits).unwrap();
        let r = sweep(&temp, &what);
        assert!(matches!(r, Err(Error::Owner)), "{owner} {bits:o}: {r:?}");
        assert!(there(&inner.join("x")));
    }
    // The old temporary folder of a share, as 1.x made it
    temp.chown(0, 0).unwrap();
    temp.chmod(0o775).unwrap();
    assert_eq!(sweep(&temp, &what).unwrap(), [HASH]);
    // Through a link: it is not even opened
    fs::remove_dir(&place).unwrap();
    symlink(&w.victim, &place).unwrap();
    let chain = TempRoot {
        base: &w.download,
        name: TEMP,
        private: false,
    };
    assert!(matches!(chain.open(false), Err(Error::Link)));
    w.intact("sweep");
}

/// What a version up to 1.3 downloaded inside the user's tree: the task's own
/// files come along, and nothing else.
#[test]
fn carry_only_the_tasks_files() {
    if !root() {
        return;
    }
    for (kernel_name, kernel) in KERNELS {
        let w = World::new();
        let old = w.download.join(TEMP).join(HASH);
        fs::create_dir_all(old.join("Sintel/deep")).unwrap();
        fs::create_dir_all(old.join("other")).unwrap();
        for n in [
            "movie.mp4",
            ".movie.mp4.dcdl",
            "extra.bin",
            "Sintel/a.mp4",
            "Sintel/x.sh",
            "Sintel/deep/b.mp4",
            "other/c",
        ] {
            put(&old.join(n), "PARTIAL", 0, 0o644);
        }
        let mut theirs = vec!["evil", "hard", "planted", "pipe"];
        symlink(w.admin.join("conf"), old.join("evil")).unwrap();
        fs::hard_link(w.admin.join("conf"), old.join("hard")).unwrap();
        put(&old.join("planted"), "P", USER, 0o644);
        rustix::fs::mkfifoat(rustix::fs::CWD, old.join("pipe"), 0o600.into()).unwrap();
        // Has arrived already, in a run that was interrupted
        put(&old.join("done"), "OLD", 0, 0o644);
        theirs.push("done");
        let new = private(&w).open_task(HASH, None, true).unwrap();
        put(&new.path().join("done"), "NEW", 0, 0o644);

        let mut asked = Vec::new();
        let mut keep = |p: &Path, st: &Stat| {
            asked.push(p.to_owned());
            assert!(matches!(st.kind, Kind::File | Kind::Dir));
            let p = p.to_str().unwrap();
            [
                "movie.mp4",
                ".movie.mp4.dcdl",
                "Sintel",
                "Sintel/a.mp4",
                "Sintel/deep",
            ]
            .contains(&p)
                || p == "Sintel/deep/b.mp4"
                || ["evil", "hard", "planted", "pipe", "done"].contains(&p)
        };
        on(kernel, || {
            let mut how = Taking {
                owners: &[0],
                may: &mut keep,
                leave: false,
                modes: false,
                go_on: &mut |_| true,
            };
            carry(&Dir::open(&old).unwrap(), &new, &mut how)
        })
        .unwrap();
        assert!(
            !asked
                .iter()
                .any(|p| p == Path::new("other/c") || p == Path::new("planted"))
        );
        for n in [
            "movie.mp4",
            ".movie.mp4.dcdl",
            "Sintel/a.mp4",
            "Sintel/deep/b.mp4",
        ] {
            assert_eq!(
                fs::read(new.path().join(n)).unwrap(),
                b"PARTIAL",
                "{kernel_name}: {n}"
            );
            assert!(!there(&old.join(n)), "{kernel_name}: {n}");
        }
        for n in [
            "extra.bin",
            "Sintel/x.sh",
            "other/c",
            "evil",
            "hard",
            "planted",
            "pipe",
        ] {
            assert!(
                !there(&new.path().join(n)) && there(&old.join(n)),
                "{kernel_name}: {n}"
            );
        }
        assert_eq!(fs::read(new.path().join("done")).unwrap(), b"NEW");
        fs::remove_file(old.join("hard")).unwrap();
        w.intact(kernel_name);
    }
}

#[test]
fn volumes() {
    if !root() {
        return;
    }
    let w = World::new();
    let Some(o) = other_volume(&w) else { return };
    assert_eq!(
        mount_root(&o.download).unwrap().unwrap(),
        Path::new("/dev/shm")
    );
    assert_eq!(
        mount_root(Path::new("/dev/shm")).unwrap().unwrap(),
        Path::new("/dev/shm")
    );
    assert_eq!(mount_root(Path::new("/")).unwrap(), None);
    symlink(&w.vol, o.vol.join("l")).unwrap();
    assert!(matches!(mount_root(&o.vol.join("l")), Err(Error::Link)));
}
