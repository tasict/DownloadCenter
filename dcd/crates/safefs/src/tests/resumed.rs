//! dcd ends in the middle of its work: each operation is cut off before the
//! first, the second … and the last of its system calls, and done again.

use std::cell::Cell;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::symlink;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::world::*;
use crate::*;

const TAG: &str = "00112233445566778899aabbccddeeff00112233";

/// Runs `op` until its call number `at`; `None` when it was cut off there.
fn until<R>(at: usize, kernel: Pretend, op: impl FnOnce() -> R) -> Option<R> {
    let calls = Rc::new(Cell::new(0));
    let hook = move |_| {
        if calls.get() == at {
            resume_unwind(Box::new("cut off"));
        }
        calls.set(calls.get() + 1);
    };
    let run = || on(kernel, || hooked(hook, op));
    catch_unwind(AssertUnwindSafe(run)).ok()
}

/// The names below a folder, sorted.
fn list(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    walk(dir, &mut |p, _| {
        found.push(p.strip_prefix(dir).unwrap().to_str().unwrap().to_owned());
    });
    found.sort();
    found
}

const FILES: [&str; 3] = ["Movie/a.mkv", "Movie/sub/b.mkv", "note.txt"];
const ALL: [&str; 5] = [
    "Movie",
    "Movie/a.mkv",
    "Movie/sub",
    "Movie/sub/b.mkv",
    "note.txt",
];

fn fill(dir: &Path) {
    fs::create_dir_all(dir.join("Movie/sub")).unwrap();
    for name in FILES {
        put(&dir.join(name), name, 0, 0o644);
        age(&dir.join(name), 3);
    }
}

fn whole(dir: &Path, context: &str) {
    assert_eq!(list(dir), ALL, "{context}");
    for name in FILES {
        let p = dir.join(name);
        assert_eq!(fs::read(&p).unwrap(), name.as_bytes(), "{context}");
        let age = fs::metadata(&p).unwrap().modified().unwrap().elapsed();
        assert!(age.unwrap().as_secs() > 86400, "{context}: {p:?} is new");
    }
}

fn carry_all(from: &Path, to: &Path, leave: bool) -> Result<()> {
    let mut how = Taking {
        owners: &[0],
        may: &mut |p, _| ALL.contains(&p.to_str().unwrap()),
        leave,
        modes: true,
        go_on: &mut |_| true,
    };
    carry(&Dir::open(from)?, &Dir::create(to, 0o700)?, &mut how)
}

/// Out of a folder of an older version, on the same volume and on another.
#[test]
fn carry_goes_on() {
    if !root() {
        return;
    }
    let mut runs = 0;
    for across in [false, true] {
        for (kernel_name, kernel) in KERNELS {
            for at in 0.. {
                let w = World::new();
                let Some(o) = other_volume(&w) else { return };
                let (old, new) = (
                    w.download.join("old"),
                    if across { &o.vol } else { &w.vol }.join("new"),
                );
                fill(&old);
                let done = until(at, kernel, || carry_all(&old, &new, false));
                let context = format!("{kernel_name}, across {across}, call {at}");
                if let Some(done) = done {
                    done.unwrap();
                    break;
                }
                on(kernel, || carry_all(&old, &new, false)).unwrap();
                whole(&new, &context);
                // One that had arrived is not looked at again; that it is here
                // as well is for the caller to see
                let left: Vec<_> = list(&old)
                    .into_iter()
                    .filter(|p| FILES.contains(&&**p))
                    .collect();
                assert!(left.len() <= 1, "{context}: {left:?}");
                runs += 1;
            }
        }
    }
    println!("{runs} runs");
}

/// Copied out, the originals stay as they were.
#[test]
fn carry_leaves_the_originals() {
    if !root() {
        return;
    }
    let w = World::new();
    let Some(o) = other_volume(&w) else { return };
    for (at, place) in [&w.vol, &o.vol].into_iter().enumerate() {
        let (old, new) = (w.download.join(format!("old{at}")), place.join("new"));
        fill(&old);
        let before: Vec<_> = FILES
            .map(|n| Snapshot::of(fs::File::open(old.join(n)).unwrap()).unwrap())
            .into();
        carry_all(&old, &new, true).unwrap();
        carry_all(&old, &new, true).unwrap();
        whole(&new, "copied");
        whole(&old, "originals");
        for (name, before) in FILES.iter().zip(before) {
            let now = Snapshot::of(fs::File::open(old.join(name)).unwrap()).unwrap();
            assert_eq!(now, before, "{name}");
        }
    }
}

/// It ends between two files and within one when it is asked to.
#[test]
fn carry_stops() {
    if !root() {
        return;
    }
    let w = World::new();
    let Some(o) = other_volume(&w) else { return };
    let (old, new) = (w.download.join("old"), o.vol.join("new"));
    fill(&old);
    put(&old.join("note.txt"), &"x".repeat(20 << 20), 0, 0o644);
    let mut asked = Vec::new();
    let mut how = Taking {
        owners: &[0],
        may: &mut |p, _| p == Path::new("note.txt"),
        leave: false,
        modes: false,
        go_on: &mut |n| {
            asked.push(n);
            n < 16 << 20
        },
    };
    let to = Dir::create(&new, 0o700).unwrap();
    let r = carry(&Dir::open(&old).unwrap(), &to, &mut how);
    assert!(matches!(r, Err(Error::Stopped)), "{r:?}");
    asked.retain(|n| *n > 0);
    assert_eq!(asked, [8 << 20, 16 << 20]);
    assert_eq!(list(&new), [""; 0]);
    whole_size(&old.join("note.txt"), 20 << 20);

    let mut never = |_| false;
    let mut how = Taking {
        owners: &[0],
        may: &mut |_, _| panic!("asked for a file"),
        leave: false,
        modes: false,
        go_on: &mut never,
    };
    let r = carry(&Dir::open(&old).unwrap(), &to, &mut how);
    assert!(matches!(r, Err(Error::Stopped)), "{r:?}");

    let mut left = 3;
    let mut go_on = || {
        left -= 1;
        left > 0
    };
    let r = Dir::open(&w.download).unwrap();
    let r = r.remove_all_while("old", &mut go_on);
    assert!(matches!(r, Err(Error::Stopped)), "{r:?}");
    assert!(there(&old));
}

fn whole_size(p: &Path, size: u64) {
    assert_eq!(fs::metadata(p).unwrap().len(), size);
}

/// Whenever it ends, what arrived is found under the name and with the identity
/// that were told last, and otherwise the original is whole.
#[test]
fn move_is_found_again() {
    if !root() {
        return;
    }
    let mut runs = 0;
    for across in [false, true] {
        for name in ["Movie", "note.txt"] {
            for (kernel_name, kernel) in KERNELS {
                for at in 0.. {
                    let w = World::new();
                    let Some(o) = other_volume(&w) else { return };
                    let from = Dir::create(&w.vol.join("private"), 0o700).unwrap();
                    fill(from.path());
                    let to = if across { &o } else { &w }.download.clone();
                    // Its name is taken
                    fs::write(to.join(name), "MINE").unwrap();
                    let mut told: Option<(OsString, Stat)> = None;
                    let done = until(at, kernel, || {
                        let mut arriving = |name: &OsStr, st: &Stat| {
                            told = Some((name.to_owned(), *st));
                            Ok(())
                        };
                        let to = Dir::open(&to)?;
                        from.move_into(name, &to, name, TAG, &mut |_| true, &mut arriving)
                    });
                    let context = format!("{kernel_name}, across {across}, {name}, call {at}");
                    assert_eq!(fs::read(to.join(name)).unwrap(), b"MINE", "{context}");
                    if let Some(done) = done {
                        let moved = done.unwrap();
                        let (name, st) = told.unwrap();
                        assert_eq!((moved.name, moved.id), (name, st.id), "{context}");
                        break;
                    }
                    let to = Dir::open(&to).unwrap();
                    let arrived = told.is_some_and(|(name, st)| {
                        to.clear_reserved(&name).unwrap();
                        to.lstat(&name).is_ok_and(|now| {
                            now.id == st.id
                                && now.size == st.size
                                && now.modified() == st.modified()
                        })
                    });
                    if !arrived {
                        whole(from.path(), &context);
                    }
                    let names = list(to.path());
                    let tops: Vec<_> = names.iter().filter(|n| !n.contains('/')).collect();
                    let part = names.iter().any(|n| n.starts_with(".dc-part-"));
                    assert_eq!(
                        tops.len(),
                        1 + usize::from(arrived) + usize::from(part),
                        "{context}: {names:?}"
                    );
                    to.clear_partial(TAG).unwrap();
                    assert!(
                        !list(to.path()).iter().any(|n| n.starts_with(".dc-part")),
                        "{context}"
                    );
                    runs += 1;
                }
            }
        }
    }
    println!("{runs} runs");
}

/// A name that is as long as names can be, and taken.
#[test]
fn long_names() {
    if !root() {
        return;
    }
    let name = |stem: &str, times: usize, end: &str| -> OsString {
        format!("{}{end}", stem.repeat(times)).into()
    };
    let cases = [
        (name("a", 251, ".mkv"), 1, false, name("a", 247, " (1).mkv")),
        (name("a", 255, ""), 12, true, name("a", 250, " (12)")),
        (
            name("a", 248, ".tar.gz"),
            1,
            false,
            name("a", 244, " (1).tar.gz"),
        ),
        // Characters stay whole: three bytes each
        (name("電", 85, ""), 1, true, name("電", 83, " (1)")),
        (name("電", 83, ".mkv"), 1, false, name("電", 82, " (1).mkv")),
        // What is behind the dot is no extension
        (name("", 0, &format!("a.{}", "b".repeat(253))), 1, false, {
            name("", 0, &format!("a.{} (1)", "b".repeat(249)))
        }),
        // It would just fit
        (name("a", 247, ".mkv"), 1, false, name("a", 247, " (1).mkv")),
    ];
    for (name, n, folder, want) in cases {
        let got = unique_name(&name, n, folder);
        assert_eq!(got, want);
        assert!(got.len() <= 255);
    }
    let w = World::new();
    let to = Dir::open(&w.download).unwrap();
    let long = PathBuf::from("電".repeat(85));
    for _ in 0..12 {
        fs::write(w.vol.join("f"), "x").unwrap();
        let from = Dir::open(&w.vol).unwrap();
        from.rename_unique("f", &to, &long).unwrap();
    }
    assert_eq!(fs::read_dir(&w.download).unwrap().count(), 12);
}

/// Only what is empty and closed to everybody can have been left by a move.
#[test]
fn reserved_names() {
    if !root() {
        return;
    }
    let w = World::new();
    let to = Dir::open(&w.download).unwrap();
    let at = |n: &str| w.download.join(n);
    fs::create_dir(at("folder")).unwrap();
    fs::create_dir(at("closed")).unwrap();
    fs::create_dir_all(at("full/x")).unwrap();
    for n in ["closed", "full"] {
        to.sub(n).unwrap().chmod(0o700).unwrap();
    }
    put(&at("file"), "", 0, 0o600);
    put(&at("text"), "x", 0, 0o600);
    put(&at("open"), "", 0, 0o644);
    put(&at("theirs"), "", USER, 0o600);
    symlink(w.admin.join("conf"), at("link")).unwrap();
    for n in list(&w.download) {
        let _ = to.clear_reserved(n);
    }
    to.clear_reserved("missing").unwrap();
    let left = ["folder", "full", "full/x", "link", "open", "text", "theirs"];
    assert_eq!(list(&w.download), left);
    w.intact("reserved");
}

#[test]
fn space_and_writing() {
    if !root() {
        return;
    }
    let w = World::new();
    let d = Dir::open(&w.download).unwrap();
    assert!(d.takes_writes());
    assert!(d.free_space().unwrap() > 0);
    // Not even root writes there
    if let Ok(d) = Dir::open(Path::new("/sys/kernel")) {
        assert!(!d.takes_writes());
    }
}
