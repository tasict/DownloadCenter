//! Handing data over: what arrives, what an engine or the user can do to it
//! meanwhile, and going on after being cut off before any system call.

use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::races::{Attack, aside, before_every_call};
use super::world::*;
use crate::*;

/// The account the engine writes as.
const ENGINE: u32 = 60125;
const TOP: &str = "Pack";
/// The files of the torrent: path, contents, and whether it is there from the
/// beginning.
const FILES: [(&str, &str); 5] = [
    ("a.bin", "DATA a"),
    ("sub/b.bin", "DATA b"),
    ("sub/deep/c.bin", "DATA c"),
    ("sub/empty", ""),
    ("z.bin", "DATA z"),
];

fn work(w: &World) -> PathBuf {
    w.vol.join("private/work")
}

/// A private folder with a complete torrent. Others cannot read two of its files,
/// as when they were made in a folder with an access control list, and can write
/// to a third.
fn torrent(w: &World) {
    files(w, &FILES);
}

fn files(w: &World, files: &[(&str, &str)]) {
    let top = work(w).join(TOP);
    fs::create_dir_all(&top).unwrap();
    for (path, text) in files.iter().filter(|(_, text)| !text.is_empty()) {
        let path = top.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mode = match path.to_str().unwrap() {
            path if path.ends_with("b.bin") => 0o660,
            // What an engine could think of
            path if path.ends_with("a.bin") => 0o777,
            _ => 0o664,
        };
        put(&path, text, ENGINE, mode);
        if path.ends_with("c.bin") {
            put_list(&path);
        }
    }
    let mut folders = vec![work(w)];
    walk(&work(w), &mut |p, st| {
        if st.is_dir() {
            folders.push(p.to_owned());
        }
    });
    for folder in folders {
        own(&folder, ENGINE);
    }
    let private = fs::Permissions::from_mode(0o700);
    fs::set_permissions(w.vol.join("private"), private).unwrap();
}

/// A torrent of a single file.
fn single(w: &World) {
    fs::create_dir_all(work(w)).unwrap();
    put(&work(w).join(TOP), "DATA", ENGINE, 0o660);
    own(&work(w), ENGINE);
}

type Time = (i64, u32);

/// What the caller keeps in its database.
#[derive(Default, Debug)]
struct Note {
    /// Inode, size and time of the files that may be given away.
    files: RefCell<Vec<(u64, u64, Time)>>,
    /// Inode and generation of the folders that were made.
    made: RefCell<Vec<(u64, Option<u32>)>>,
}

impl Note {
    fn knows(&self, what: &Snapshot) -> bool {
        let st = &what.stat;
        match st.kind {
            Kind::Dir => self.made.borrow().contains(&(st.id.ino, what.generation)),
            _ => self
                .files
                .borrow()
                .contains(&(st.id.ino, st.size, st.mtime)),
        }
    }

    fn write_files(&self, w: &World) {
        let mut files = Vec::new();
        walk(&work(w), &mut |_, st| {
            if st.is_file() && st.uid() == ENGINE {
                let time = (st.mtime(), st.mtime_nsec() as u32);
                files.push((st.ino(), st.size(), time));
            }
        });
        *self.files.borrow_mut() = files;
    }
}

struct Deed<'a> {
    new: &'a str,
    files: Option<&'a [(&'a str, &'a str)]>,
    already: Already,
}

const WHOLE: Deed<'_> = Deed {
    new: TOP,
    files: Some(&FILES),
    already: Already::Nothing,
};
const SINGLE: Deed<'_> = Deed {
    files: None,
    ..WHOLE
};

impl Deed<'_> {
    fn run(&self, w: &World, note: &Note) -> std::result::Result<Vec<PathBuf>, NotHanded> {
        let parts: Option<Vec<Part<'_>>> = self.files.map(|files| {
            let parts = files.iter().map(|(path, text)| Part {
                below: Path::new(path),
                empty: text.is_empty(),
            });
            parts.collect()
        });
        let opened = |error| NotHanded {
            error,
            path: PathBuf::new(),
            private: false,
        };
        let from = Dir::open(&work(w)).map_err(opened)?;
        let to = Dir::open(&w.download).map_err(opened)?;
        from.hand_over(
            &to,
            self.new,
            &mut HandOver {
                top: TOP.as_ref(),
                parts: parts.as_deref(),
                owners: &[ENGINE],
                known: &|what| note.knows(what),
                to: (USER, USER),
                already: self.already,
                made: &mut |what| {
                    let made = (what.stat.id.ino, what.generation);
                    if what.stat.kind == Kind::Dir {
                        note.made.borrow_mut().push(made);
                    }
                    Ok(())
                },
                go_on: &mut || true,
            },
        )
    }
}

/// Everything below a folder: path, owner, permission bits, names, contents.
fn list(folder: &Path) -> Vec<String> {
    let mut all = Vec::new();
    walk(folder, &mut |p, st| {
        let path = p.strip_prefix(folder).unwrap().display();
        let (uid, mode) = (st.uid(), st.mode() & 0o7777);
        all.push(if st.is_dir() {
            format!("{path}/ {uid} {mode:o}")
        } else if st.is_file() {
            let text = String::from_utf8(fs::read(p).unwrap()).unwrap();
            let list = if has_list(p) { " with a list" } else { "" };
            format!("{path} {uid} {mode:o} {} {text}{list}", st.nlink())
        } else {
            format!("{path} -> {:?}", fs::read_link(p))
        });
    });
    all.sort();
    all
}

fn whole(new: &str) -> Vec<String> {
    let line = |rest: &str| format!("{new}{rest}");
    let mut all = vec![
        line("/ 60123 775"),
        line("/a.bin 60123 664 2 DATA a"),
        line("/sub/ 60123 775"),
        line("/sub/b.bin 60123 664 2 DATA b"),
        line("/sub/deep/ 60123 775"),
        line("/sub/deep/c.bin 60123 664 2 DATA c"),
        line("/sub/empty 60123 664 1 "),
        line("/z.bin 60123 664 2 DATA z"),
    ];
    all.sort();
    all
}

#[test]
fn every_file_gets_a_second_name() {
    if !root() {
        return;
    }
    let w = World::new();
    torrent(&w);
    let note = Note::default();
    assert!(WHOLE.run(&w, &note).unwrap().is_empty());
    assert_eq!(list(&w.download), whole(TOP));
    // The folders in the private one stay the engine's
    assert_eq!(uid(&work(&w).join(TOP).join("sub")), ENGINE);
    let w = World::new();
    single(&w);
    assert!(SINGLE.run(&w, &note).unwrap().is_empty());
    assert_eq!(list(&w.download), ["Pack 60123 664 2 DATA"]);
}

/// On a volume with access control lists: the engine goes on reading what it has
/// handed over, and is not in the list.
#[test]
fn a_list_does_not_go_along() {
    let volume = Path::new("/share/T0A_DATA");
    if !root() || !volume.is_dir() {
        return;
    }
    let w = World::at(volume);
    torrent(&w);
    let deep = work(&w).join(TOP).join("sub/deep");
    assert!(has_list(&deep.join("c.bin")));
    let is_open = || Dir::open(&deep).unwrap().is_open_to_all("c.bin").unwrap();
    assert!(!is_open());
    assert!(WHOLE.run(&w, &Note::default()).unwrap().is_empty());
    assert_eq!(list(&w.download), whole(TOP));
    assert!(is_open());
}

#[test]
fn nothing_is_replaced() {
    if !root() {
        return;
    }
    for (deed, setup) in [(WHOLE, torrent as fn(&World)), (SINGLE, single)] {
        for folder in [false, true] {
            let w = World::new();
            setup(&w);
            let taken = w.download.join(TOP);
            if folder {
                fs::create_dir(&taken).unwrap();
                own(&taken, USER);
            } else {
                put(&taken, "MINE", USER, 0o600);
            }
            let before = list(&w.download);
            let failed = deed.run(&w, &Note::default()).unwrap_err();
            assert!(failed.error.is_taken() && !failed.private, "{failed:?}");
            assert_eq!(failed.path, Path::new(TOP));
            assert_eq!(list(&w.download), before);
            let other = Deed {
                new: "Pack (1)",
                ..deed
            };
            assert!(other.run(&w, &Note::default()).unwrap().is_empty());
            let new = list(&w.download);
            assert_eq!(new.iter().filter(|l| !l.starts_with("Pack (1)")).count(), 1);
        }
    }
}

/// One file that cannot be handed over, and nothing of the others stays.
#[test]
fn all_or_nothing() {
    if !root() {
        return;
    }
    type Spoil = fn(&Path);
    let spoil: [(&str, Spoil); 4] = [
        ("missing", |p| fs::remove_file(p).unwrap()),
        ("a link", |p| {
            fs::remove_file(p).unwrap();
            symlink("/etc/passwd", p).unwrap();
        }),
        ("a folder", |p| {
            fs::remove_file(p).unwrap();
            fs::create_dir(p).unwrap();
        }),
        ("the user's", |p| own(p, USER)),
    ];
    for (what, spoil) in spoil {
        for path in ["a.bin", "sub/deep/c.bin", "z.bin"] {
            let w = World::new();
            torrent(&w);
            spoil(&work(&w).join(TOP).join(path));
            let failed = WHOLE.run(&w, &Note::default()).unwrap_err();
            assert!(failed.private, "{what}, {path}: {failed:?}");
            assert_eq!(failed.path, Path::new(TOP).join(path), "{what}");
            assert!(list(&w.download).is_empty(), "{what}, {path}");
        }
    }
}

/// Files that are complete later go beside the others. What the user has done
/// to those since stays as it is.
#[test]
fn files_chosen_later() {
    if !root() {
        return;
    }
    let (first, all) = (&FILES[..2], &FILES[..]);
    let later = |w: &World, note: &Note| {
        let earlier = Deed {
            already: Already::Earlier(Some(inode(&w.download.join(TOP)))),
            ..WHOLE
        };
        let left = earlier.run(w, note).unwrap();
        left.iter()
            .map(|p| p.to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let begin = || {
        let w = World::new();
        files(&w, first);
        let deed = Deed {
            files: Some(first),
            ..WHOLE
        };
        let note = Note::default();
        deed.run(&w, &note).unwrap();
        files(&w, &all[2..]);
        (w, note)
    };
    let (w, note) = begin();
    assert!(later(&w, &note).is_empty());
    assert_eq!(list(&w.download), whole(TOP));
    // Again, as when something else is chosen
    assert!(later(&w, &note).is_empty());
    assert_eq!(list(&w.download), whole(TOP));

    // Something of theirs has the name of one, and one from before is deleted
    let (w, note) = begin();
    let top = w.download.join(TOP);
    put(&top.join("z.bin"), "MINE", USER, 0o600);
    put(&top.join("sub/deep"), "MINE", USER, 0o600);
    fs::remove_file(top.join("a.bin")).unwrap();
    assert_eq!(later(&w, &note), ["Pack/sub/deep/c.bin", "Pack/z.bin"]);
    let now = list(&w.download);
    assert_eq!(
        now,
        [
            "Pack/ 60123 775",
            "Pack/sub/ 60123 775",
            "Pack/sub/b.bin 60123 664 2 DATA b",
            "Pack/sub/deep 60123 600 1 MINE",
            "Pack/sub/empty 60123 664 1 ",
            "Pack/z.bin 60123 600 1 MINE",
        ]
    );

    // The whole folder is gone, or has another name: a new one for the new ones
    let (w, note) = begin();
    let earlier = Deed {
        already: Already::Earlier(Some(inode(&w.download.join(TOP)))),
        ..WHOLE
    };
    fs::rename(w.download.join(TOP), w.download.join("theirs")).unwrap();
    assert!(earlier.run(&w, &note).unwrap().is_empty());
    let top = w.download.join(TOP);
    assert!(!there(&top.join("a.bin")) && there(&top.join("sub/deep/c.bin")));
    assert_eq!(uid(&top), USER);

    // A folder of somebody else, or a link, in its place or in that of a folder
    // in it
    for path in [TOP, "Pack/sub"] {
        for link in [false, true] {
            for root in [false, true] {
                let (w, note) = begin();
                let earlier = Deed {
                    already: Already::Earlier(Some(inode(&w.download.join(TOP)))),
                    ..WHOLE
                };
                let place = w.download.join(path);
                let theirs = if root { &w.admin } else { &w.victim };
                fs::rename(&place, w.download.join("theirs")).unwrap();
                if link {
                    symlink(theirs, &place).unwrap();
                } else {
                    fs::rename(theirs, &place).unwrap();
                }
                let left = earlier.run(&w, &note).unwrap();
                let context = format!("{path}, link {link}, root's {root}: {left:?}");
                assert!(
                    left.contains(&Path::new(TOP).join("sub/deep/c.bin")),
                    "{context}"
                );
                if !link {
                    fs::rename(&place, theirs).unwrap();
                }
                w.intact(&context);
            }
        }
    }
}

fn inode(p: &Path) -> u64 {
    fs::symlink_metadata(p).unwrap().ino()
}

/// What an engine that was taken over puts in the place of a file.
const ENGINES: [(&str, Attack); 6] = [
    ("a link to root's file", |w| {
        let f = work(w).join(TOP).join("sub/b.bin");
        aside(&f);
        let _ = symlink(w.admin.join("conf"), f);
    }),
    ("another name of somebody's file", |w| {
        let f = work(w).join(TOP).join("sub/b.bin");
        aside(&f);
        let _ = fs::hard_link(w.victim.join("secret"), f);
    }),
    ("another name of root's file", |w| {
        let f = work(w).join(TOP).join("sub/b.bin");
        aside(&f);
        let _ = fs::hard_link(w.admin.join("conf"), f);
    }),
    ("a link in place of the folder", |w| {
        aside(&work(w).join(TOP).join("sub"));
        let _ = symlink(&w.victim, work(w).join(TOP).join("sub"));
    }),
    ("somebody's folder", |w| {
        aside(&work(w).join(TOP).join("sub"));
        let _ = fs::rename(&w.victim, work(w).join(TOP).join("sub"));
    }),
    ("deleted", |w| {
        let _ = fs::remove_file(work(w).join(TOP).join("sub/b.bin"));
    }),
];

/// What the user does at the destination.
const USERS: [(&str, Attack); 7] = [
    ("a link", |w| {
        aside(&w.download.join(TOP));
        let _ = symlink(&w.victim, w.download.join(TOP));
    }),
    ("somebody's folder", |w| {
        aside(&w.download.join(TOP));
        let _ = fs::rename(&w.victim, w.download.join(TOP));
    }),
    ("root's folder", |w| {
        aside(&w.download.join(TOP));
        let _ = fs::rename(&w.admin, w.download.join(TOP));
    }),
    ("a folder of theirs", |w| {
        aside(&w.download.join(TOP));
        fs::create_dir(w.download.join(TOP)).unwrap();
        own(&w.download.join(TOP), USER);
    }),
    ("a file of theirs", |w| {
        aside(&w.download.join(TOP));
        put(&w.download.join(TOP), "MINE", USER, 0o600);
    }),
    ("another name of root's file", |w| {
        aside(&w.download.join(TOP));
        let _ = fs::hard_link(w.admin.join("conf"), w.download.join(TOP));
    }),
    ("the whole destination is a link now", |w| {
        aside(&w.download);
        let _ = symlink(&w.victim, &w.download);
    }),
];

/// Whoever interferes, and whenever: nothing of anybody else's changes hands or
/// gets a new place, and everything at the destination is the torrent's or was
/// put there by the user.
#[test]
fn against_engines_and_users() {
    if !root() {
        return;
    }
    let mut runs = 0;
    for (kernel_name, kernel) in KERNELS {
        let engines = ENGINES.map(|(name, attack)| (name, attack, WHOLE, torrent as fn(&World)));
        let users = USERS.map(|(name, attack)| (name, attack, WHOLE, torrent as fn(&World)));
        let files = USERS.map(|(name, attack)| (name, attack, SINGLE, single as fn(&World)));
        for (name, attack, deed, setup) in engines.into_iter().chain(users).chain(files) {
            let what = if deed.files.is_some() {
                "folder"
            } else {
                "file"
            };
            let op = |w: &World| deed.run(w, &Note::default());
            runs += before_every_call(kernel, setup, op, attack, |w, result, at| {
                let context = format!("{kernel_name}, {what}, {name}, {at}: {result:?}");
                // Where they were put is not our doing: bring them back
                for (from, to) in [
                    (w.download.join(TOP), &w.victim),
                    (work(w).join(TOP).join("sub"), &w.victim),
                    (w.download.join(TOP), &w.admin),
                ] {
                    let name = to.file_name().unwrap();
                    let file = if name == "admin" { "conf" } else { "secret" };
                    if !there(to) && there(&from.join(file)) {
                        fs::rename(from, to).unwrap();
                    }
                }
                w.intact(&context);
                let own_links = [
                    w.download.join(TOP),
                    work(w).join(TOP).join("sub/b.bin"),
                    work(w).join(TOP).join("sub.aside/b.bin"),
                ];
                for file in [w.admin.join("conf"), w.victim.join("secret")] {
                    let st = fs::metadata(&file).unwrap();
                    let links = own_links.iter().filter(|p| {
                        fs::symlink_metadata(p).is_ok_and(|other| other.ino() == st.ino())
                    });
                    assert_eq!(st.nlink(), 1 + links.count() as u64, "{context}: {file:?}");
                }
                walk(&w.download.with_file_name(""), &mut |p, st| {
                    if !st.is_file() {
                        return;
                    }
                    let text = fs::read(p).unwrap();
                    let ours = text.starts_with(b"DATA") || text.is_empty();
                    assert!(
                        ours && st.uid() == USER || text == b"MINE" || text == b"ORIGINAL",
                        "{context}: {p:?} {st:?}"
                    );
                });
                if result.is_ok() && !name.contains("destination") {
                    // Then it is all there, or was when the work ended
                    let top = w.download.join(TOP);
                    let moved = w.download.join("Pack.aside");
                    let b = if deed.files.is_some() {
                        "sub/b.bin"
                    } else {
                        ""
                    };
                    assert!(
                        there(&top.join(b)) || there(&moved.join(b)),
                        "{context}: {:?}",
                        list(&w.download)
                    );
                }
                // The private folder still has everything the engine left there
                assert!(there(&work(w).join(TOP)), "{context}");
            });
        }
    }
    println!("{runs} runs");
}

/// What the daemon does after a start: goes on with what was written down.
fn go_on(w: &World, note: &Note, deed: &Deed<'_>) -> (String, Vec<PathBuf>) {
    let is_new = deed.already == Already::Nothing;
    let begun = is_new && !note.made.borrow().is_empty();
    let deed = Deed {
        already: if begun { Already::Begun } else { deed.already },
        ..*deed
    };
    match deed.run(w, note) {
        Ok(left) => (deed.new.to_owned(), left),
        Err(failed) if is_new => {
            assert!(
                matches!(failed.error, Error::Changed | Error::Link) || failed.error.is_taken(),
                "{failed:?}"
            );
            let new = "Pack (1)";
            let already = Already::Nothing;
            let other = Deed {
                new,
                already,
                ..deed
            };
            (new.to_owned(), other.run(w, note).unwrap())
        }
        Err(failed) => panic!("{failed:?}"),
    }
}

/// Killed before each system call in turn, with the user acting before the
/// next start, or not.
#[test]
fn cut_off_anywhere() {
    if !root() {
        return;
    }
    let quiet: Attack = |_| {};
    let renamed: Attack = |w| {
        let top = w.download.join(TOP);
        if there(&top) {
            fs::rename(top, w.download.join("theirs")).unwrap();
        }
    };
    // Closed like the one that was made, and with something in it
    let roots: Attack = |w| {
        let top = w.download.join(TOP);
        if there(&top) {
            fs::rename(&top, w.download.join("theirs")).unwrap();
            fs::rename(&w.admin, top).unwrap();
        }
    };
    let mut runs = 0;
    for (kernel_name, kernel) in KERNELS {
        if kernel.no_hard_links.is_some() {
            continue;
        }
        for (name, meanwhile) in [("quiet", quiet), ("renamed", renamed), ("root's", roots)] {
            for (deed, setup) in [(WHOLE, torrent as fn(&World)), (SINGLE, single)] {
                runs += killed(
                    kernel,
                    setup,
                    |w, note| deed.run(w, note),
                    |w, note, at| {
                        let context = format!("{kernel_name}, {name}, {at}");
                        meanwhile(w);
                        let (new, left) = on(kernel, || go_on(w, note, &deed));
                        assert!(left.is_empty(), "{context}: {left:?}");
                        if !there(&w.admin) {
                            fs::rename(w.download.join(TOP), &w.admin).unwrap();
                        }
                        let mut now = list(&w.download);
                        now.retain(|line| !line.starts_with("theirs"));
                        let links = |lines: Vec<String>| -> Vec<String> {
                            // The user may have the files a third time
                            let lines = lines.into_iter();
                            lines.map(|l| l.replace(" 664 3 ", " 664 2 ")).collect()
                        };
                        if deed.files.is_some() {
                            assert_eq!(links(now), whole(&new), "{context}");
                        } else {
                            assert_eq!(
                                links(now),
                                [format!("{new} 60123 664 2 DATA")],
                                "{context}"
                            );
                        }
                        w.intact(&context);
                    },
                );
            }
        }
        // Files chosen later, which need a new folder in one of the user's
        let first = Deed {
            files: Some(&FILES[..1]),
            ..WHOLE
        };
        let later = |w: &World| Deed {
            already: Already::Earlier(Some(inode(&w.download.join(TOP)))),
            ..WHOLE
        };
        let begin = |w: &World| {
            files(w, &FILES[..1]);
            first.run(w, &Note::default()).unwrap();
            files(w, &FILES[1..]);
        };
        runs += killed(
            kernel,
            begin,
            |w, note| later(w).run(w, note),
            |w, note, at| {
                let context = format!("{kernel_name}, later, {at}");
                let (_, left) = on(kernel, || go_on(w, note, &later(w)));
                assert!(left.is_empty(), "{context}: {left:?}");
                assert_eq!(list(&w.download), whole(TOP), "{context}");
            },
        );
    }
    println!("{runs} runs");
}

/// Runs `op` and ends it before each of its system calls in turn, as a kill
/// does. Returns how many runs there were.
fn killed<R>(
    kernel: Pretend,
    setup: impl Fn(&World),
    op: impl Fn(&World, &Note) -> R,
    check: impl Fn(&World, &Note, &str),
) -> usize {
    struct Killed;
    let mut at = 0;
    loop {
        let (w, note) = (World::new(), Note::default());
        setup(&w);
        note.write_files(&w);
        let calls = Rc::new(Cell::new(0));
        let hit = Rc::new(Cell::new(None));
        let hook = {
            let (calls, hit) = (calls.clone(), hit.clone());
            move |call| {
                if calls.get() == at {
                    hit.set(Some(call));
                    std::panic::resume_unwind(Box::new(Killed));
                }
                calls.set(calls.get() + 1);
            }
        };
        let run = || on(kernel, || hooked(hook, || op(&w, &note)));
        let ended = catch_unwind(AssertUnwindSafe(run));
        let Some(call) = hit.get() else { return at };
        assert!(ended.is_err());
        check(&w, &note, &format!("before call {at} ({call})"));
        at += 1;
    }
}
