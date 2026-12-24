//! Somebody with an account on the NAS acts while root works. Each case runs an
//! operation once to count its system calls, and then again and again with the
//! attack in front of the first, the second … and the last of them, on every
//! kernel.

use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use super::world::*;
use crate::*;

const TEMP: &str = "@DownloadCenterTemp";
const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
const FILE: &str = "movie.mp4";

pub type Attack = fn(&World);

/// Runs `op` with `attack` before each of its system calls in turn. Returns
/// how many runs there were.
pub fn before_every_call<R>(
    kernel: Pretend,
    setup: impl Fn(&World),
    op: impl Fn(&World) -> R,
    attack: Attack,
    check: impl Fn(&World, R, &str),
) -> usize {
    let mut at = 0;
    loop {
        let w = Rc::new(World::new());
        setup(&w);
        let calls = Rc::new(Cell::new(0));
        let hit = Rc::new(Cell::new(None));
        let hook = {
            let (w, calls, hit) = (w.clone(), calls.clone(), hit.clone());
            move |call| {
                if calls.get() == at {
                    hit.set(Some(call));
                    attack(&w);
                }
                calls.set(calls.get() + 1);
            }
        };
        let result = on(kernel, || hooked(hook, || op(&w)));
        let Some(call) = hit.get() else { return at };
        check(&w, result, &format!("before call {at} ({call})"));
        at += 1;
    }
}

/// The user makes a file, or writes into an empty one that is there. They leave
/// alone what has contents.
fn use_name(p: &Path) {
    let new = fs::OpenOptions::new().write(true).create_new(true).open(p);
    let file = new.or_else(|_| {
        let empty = fs::symlink_metadata(p)?;
        if !empty.is_file() || empty.len() != 0 {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        fs::OpenOptions::new().write(true).open(p)
    });
    if let Ok(mut file) = file {
        std::io::Write::write_all(&mut file, b"MINE").unwrap();
        fs::write(p.with_extension("used"), "").unwrap();
    }
}

/// Puts something else where `p` is; what was there stays beside it.
pub fn aside(p: &Path) {
    let mut name = p.file_name().unwrap().to_owned();
    name.push(".aside");
    let _ = fs::rename(p, p.with_file_name(name));
}

fn old_work(w: &World) -> std::path::PathBuf {
    w.download.join(TEMP).join(HASH)
}

/// Swaps for the file an engine left in a folder the user can change.
const ON_THE_FILE: [(&str, Attack); 8] = [
    ("a link to root's file", |w| {
        let f = old_work(w).join(FILE);
        aside(&f);
        symlink(w.admin.join("conf"), f).unwrap();
    }),
    ("root's file itself, moved there", |w| {
        // Takes the right to change the folder it is in
        let f = old_work(w).join(FILE);
        aside(&f);
        fs::rename(w.admin.join("conf"), f).unwrap();
        put(&w.admin.join("conf.gone"), "", 0, 0o600);
    }),
    ("another name of root's file", |w| {
        let f = old_work(w).join(FILE);
        aside(&f);
        fs::hard_link(w.admin.join("conf"), f).unwrap();
    }),
    ("somebody's folder, moved there", |w| {
        let f = old_work(w).join(FILE);
        aside(&f);
        fs::rename(&w.victim, f).unwrap();
    }),
    ("a file of the user's", |w| {
        let f = old_work(w).join(FILE);
        aside(&f);
        put(&f, "PLANTED", USER, 0o644);
    }),
    ("a second name for the file", |w| {
        let _ = fs::hard_link(old_work(w).join(FILE), w.download.join("mine"));
    }),
    ("deleted", |w| {
        let _ = fs::remove_file(old_work(w).join(FILE));
    }),
    ("the folder is somebody's now", |w| {
        aside(&old_work(w));
        let _ = fs::rename(&w.victim, old_work(w));
    }),
];

fn leave_partial_file(w: &World) {
    fs::create_dir_all(old_work(w)).unwrap();
    put(&old_work(w).join(FILE), "PARTIAL", 0, 0o644);
}

/// Whatever the user puts in the place of an engine's file
/// while it is taken out of their folder, the private folder ends up with that
/// file and nothing else, or with nothing.
#[test]
fn carry_against_swaps() {
    if !root() {
        return;
    }
    carry_against(None);
    if let Some(away) = other_volume(&World::new()) {
        carry_against(Some(&away));
    }
}

/// `away`: the private folder is on that volume.
fn carry_against(away: Option<&World>) {
    let private = |w: &World| away.unwrap_or(w).vol.clone();
    let mut runs = 0;
    for (kernel_name, kernel) in KERNELS {
        for (attack_name, attack) in ON_THE_FILE {
            // Where the file system has no links the user cannot make one
            if kernel.no_hard_links.is_some() && attack_name.contains("name") {
                continue;
            }
            let op = |w: &World| {
                let from = Dir::open(&old_work(w))?;
                let _ = fs::remove_dir_all(private(w).join(TEMP));
                let chain = TempRoot {
                    base: &private(w),
                    name: TEMP,
                    private: true,
                };
                let mut how = Taking {
                    owners: &[0],
                    // Readable by everyone, as the engines make their files
                    may: &mut |p, st| p == Path::new(FILE) && st.mode & 0o004 != 0,
                    leave: false,
                    modes: false,
                    go_on: &mut |_| true,
                };
                carry(&from, &chain.open_task(HASH, None, true)?, &mut how)
            };
            runs += before_every_call(kernel, leave_partial_file, op, attack, |w, result, at| {
                let context = format!(
                    "{kernel_name}, {attack_name}, away {}, {at}: {result:?}",
                    away.is_some()
                );
                let work = private(w).join(TEMP).join(HASH);
                let mut arrived = Vec::new();
                walk(&work, &mut |p, st| arrived.push((p.to_owned(), st.clone())));
                assert!(arrived.len() <= 1, "{context}: {arrived:?}");
                for (p, st) in &arrived {
                    assert_eq!(p, &work.join(FILE), "{context}");
                    assert!(
                        st.is_file() && st.uid() == 0 && st.nlink() == 1,
                        "{context}: {st:?}"
                    );
                    assert_eq!(fs::read(p).unwrap(), b"PARTIAL", "{context}");
                }
                if attack_name.contains("another name") {
                    let _ = fs::remove_file(old_work(w).join(FILE));
                }
                let moved = w.admin.join("conf.gone");
                if there(&moved) {
                    fs::remove_file(moved).unwrap();
                    let back = fs::rename(old_work(w).join(FILE), w.admin.join("conf"));
                    // Put there right before the old name is removed. Whoever
                    // could move it there could have deleted it as well
                    if back.is_err() && at.contains("(unlinkat)") {
                        return;
                    }
                    back.unwrap_or_else(|e| panic!("{context}: root's file is gone: {e}"));
                }
                w.intact(&context);
            });
        }
    }
    println!("{runs} runs");
}

/// Somebody makes the name just before it is given.
#[test]
fn renames_against_new_names() {
    if !root() {
        return;
    }
    const ATTACKS: [(&str, Attack); 6] = [
        ("a file", |w| use_name(&w.download.join(FILE))),
        ("a folder with a file", |w| {
            let d = w.download.join(FILE);
            // Also when an empty folder is there that only reserves the name
            let _ = fs::create_dir(&d);
            if fs::read_dir(&d).is_ok_and(|mut d| d.next().is_none()) {
                put(&d.join("f"), "MINE", USER, 0o600);
                fs::write(d.with_extension("used"), "").unwrap();
            }
        }),
        ("somebody's folder", |w| {
            aside(&w.download.join(FILE));
            fs::rename(&w.victim, w.download.join(FILE)).unwrap();
        }),
        ("a link", |w| {
            aside(&w.download.join(FILE));
            let _ = symlink(w.admin.join("conf"), w.download.join(FILE));
        }),
        ("another name of root's file", |w| {
            aside(&w.download.join(FILE));
            let _ = fs::hard_link(w.admin.join("conf"), w.download.join(FILE));
        }),
        ("the folder is a link now", |w| {
            aside(&w.download);
            symlink(&w.victim, &w.download).unwrap();
        }),
    ];
    let mut runs = 0;
    for folder in [false, true] {
        for (kernel_name, kernel) in KERNELS {
            for (attack_name, attack) in ATTACKS {
                if kernel.no_hard_links.is_some() && attack_name.contains("another name") {
                    continue;
                }
                let setup = |w: &World| {
                    let work = w.vol.join("private");
                    fs::create_dir(&work).unwrap();
                    if folder {
                        fs::create_dir(work.join("data")).unwrap();
                        put(&work.join("data/f"), "DATA", USER, 0o644);
                    } else {
                        put(&work.join("data"), "DATA", USER, 0o644);
                    }
                };
                let op = |w: &World| -> Result<Moved> {
                    let from = Dir::open(&w.vol.join("private"))?;
                    let to = Dir::open(&w.download)?;
                    from.move_into("data", &to, FILE, HASH, &mut |_| true, &mut |_, _| Ok(()))
                };
                runs += before_every_call(kernel, setup, op, attack, |w, result, at| {
                    let context =
                        format!("{kernel_name}, {attack_name}, folder {folder}, {at}: {result:?}");
                    // Ours is in one place, whole, and theirs was not touched
                    let (mut ours, mut mine) = (Vec::new(), 0);
                    walk(&w.vol, &mut |p, st| {
                        if st.is_file() {
                            match fs::read(p).unwrap().as_slice() {
                                b"DATA" => ours.push(p.to_owned()),
                                b"MINE" => mine += 1,
                                _ => {}
                            }
                        }
                    });
                    assert_eq!(ours.len(), 1, "{context}: {ours:?}");
                    // One place where it can be lost, without the kernel's
                    // help and without hard links: they write into the empty
                    // file that reserves the name, right before the rename
                    let known = kernel.no_hard_links.is_some()
                        && at.contains("(renameat)")
                        && attack_name == "a file";
                    if there(&w.download.join(FILE).with_extension("used")) && !known {
                        assert_eq!(mine, 1, "{context}");
                    }
                    if result.is_err() {
                        assert!(
                            ours[0].starts_with(w.vol.join("private")),
                            "{context}: {ours:?}"
                        );
                    }
                    if attack_name.contains("another name") {
                        let links = |p: &Path| fs::metadata(p).unwrap().nlink();
                        assert_eq!(links(&w.admin.join("conf")), 2, "{context}");
                        for n in [FILE, "movie.mp4.aside"] {
                            let p = w.download.join(n);
                            let conf = fs::metadata(w.admin.join("conf")).unwrap();
                            if fs::metadata(&p).is_ok_and(|m| m.ino() == conf.ino()) {
                                fs::remove_file(p).unwrap();
                            }
                        }
                    }
                    w.intact(&context);
                });
            }
        }
    }
    println!("{runs} runs");
}

/// The copy to another volume while the user plays with its folder.
#[test]
fn copies_against_swaps() {
    if !root() {
        return;
    }
    fn part(w: &World) -> std::path::PathBuf {
        w.download.join(format!(".dc-part-{HASH}"))
    }
    const ATTACKS: [(&str, Attack); 5] = [
        ("somebody's folder in place of the copy", |w| {
            aside(&part(w));
            fs::rename(&w.victim, part(w)).unwrap();
        }),
        ("root's folder in place of the copy", |w| {
            aside(&part(w));
            fs::rename(&w.admin, part(w)).unwrap();
        }),
        ("a link in place of the copy", |w| {
            aside(&part(w));
            symlink(&w.victim, part(w)).unwrap();
        }),
        ("a file where it goes", |w| use_name(&w.download.join(FILE))),
        ("the folder is a link now", |w| {
            aside(&w.download);
            symlink(&w.victim, &w.download).unwrap();
        }),
    ];
    let source = World::new();
    if other_volume(&source).is_none() {
        return;
    }
    let mut runs = 0;
    for (kernel_name, kernel) in KERNELS {
        for (attack_name, attack) in ATTACKS {
            let op = |w: &World| -> Result<Moved> {
                // The source is on the other volume and private: not attacked
                let away = Dir::open(&source.vol)?;
                let from = away.mkdir("private", 0o700)?.0;
                let _ = fs::create_dir(from.path().join("data"));
                put(&from.path().join("data/f"), "DATA", USER, 0o644);
                from.move_into(
                    "data",
                    &Dir::open(&w.download)?,
                    FILE,
                    HASH,
                    &mut |_| true,
                    &mut |_, _| Ok(()),
                )
            };
            runs += at_other_volume(kernel, op, attack, |w, result, at| {
                let context = format!("{kernel_name}, {attack_name}, {at}: {result:?}");
                let mut whole = 0;
                walk(w.download.parent().unwrap(), &mut |p, st| {
                    whole += usize::from(st.is_file() && fs::read(p).unwrap() == b"DATA");
                });
                match &result {
                    Ok(_) => assert_eq!(whole, 1, "{context}"),
                    Err(_) => assert!(there(&source.vol.join("private/data/f")), "{context}"),
                }
                if there(&w.download.join(FILE).with_extension("used")) {
                    assert_eq!(
                        fs::read(w.download.join(FILE)).unwrap(),
                        b"MINE",
                        "{context}"
                    );
                }
                w.intact(&context);
            });
        }
    }
    println!("{runs} runs");
}

/// `before_every_call` in a tree on /dev/shm.
fn at_other_volume<R>(
    kernel: Pretend,
    op: impl Fn(&World) -> R,
    attack: Attack,
    check: impl Fn(&World, R, &str),
) -> usize {
    PLACE.set(Some("/dev/shm"));
    let runs = before_every_call(kernel, |_| {}, op, attack, check);
    PLACE.set(None);
    runs
}

/// While the sweep runs, the user puts folders of others where
/// the temporary folder of their share is.
#[test]
fn sweep_against_swaps() {
    if !root() {
        return;
    }
    fn temp(w: &World) -> std::path::PathBuf {
        w.download.join(TEMP)
    }
    /// A store of somebody else's that looks like tasks: old, and named so.
    fn decoy(w: &World, uid: u32) -> std::path::PathBuf {
        let d = w.vol.join("store");
        fs::create_dir_all(d.join(HASH)).unwrap();
        put(&d.join(HASH).join("precious"), "ORIGINAL", uid, 0o600);
        own(&d.join(HASH), uid);
        own(&d, uid);
        age(&d.join(HASH), 30);
        d
    }
    const ATTACKS: [(&str, Attack); 5] = [
        ("a link to a store", |w| {
            aside(&temp(w));
            symlink(decoy(w, VICTIM), temp(w)).unwrap();
        }),
        ("a store, moved there", |w| {
            let d = decoy(w, VICTIM);
            aside(&temp(w));
            fs::rename(d, temp(w)).unwrap();
        }),
        ("somebody's folder in a task's place", |w| {
            // Not possible without the right to write there; still harmless
            let d = decoy(w, VICTIM);
            let task = temp(w).join(HASH);
            aside(&task);
            let _ = fs::rename(d.join(HASH), task);
        }),
        ("a link in a task's place", |w| {
            let task = temp(w).join(HASH);
            aside(&task);
            let _ = symlink(&w.victim, task);
        }),
        ("the share is a link now", |w| {
            aside(&w.download);
            symlink(&w.victim, &w.download).unwrap();
        }),
    ];
    let mut runs = 0;
    for (attack_name, attack) in ATTACKS {
        let setup = |w: &World| {
            fs::create_dir_all(old_work(w).join("sub")).unwrap();
            fs::write(old_work(w).join("sub/x"), "x").unwrap();
            age(&old_work(w), 30);
        };
        let op = |w: &World| {
            let chain = TempRoot {
                base: &w.download,
                name: TEMP,
                private: false,
            };
            let older_than = SystemTime::now() - Duration::from_secs(7 * 86400);
            sweep(
                &chain.open(false)?,
                &Sweep {
                    older_than,
                    keep: &|_| false,
                },
            )
        };
        runs += before_every_call(MODERN, setup, op, attack, |w, result, at| {
            let context = format!("{attack_name}, {at}: {result:?}");
            let mut precious = 0;
            walk(&w.vol, &mut |p, _| {
                precious += usize::from(p.file_name().unwrap() == "precious");
            });
            // In the third case the folder is root's alone, and the test had
            // to break into it: between the look and the removal it is lost
            let broken_into = attack_name.starts_with("somebody's folder");
            if attack_name.contains("store") {
                assert_eq!(precious, 1, "{context}");
            } else if !broken_into {
                w.intact(&context);
            }
        });
    }
    println!("{runs} runs");
}

/// Everything else that is done in a folder of the user's.
#[test]
fn the_rest_against_swaps() {
    if !root() {
        return;
    }
    fn data(w: &World) -> std::path::PathBuf {
        w.download.join("data")
    }
    const ATTACKS: [(&str, Attack); 6] = [
        ("Download is a link", |w| {
            aside(&w.download);
            symlink(&w.vol, &w.download).unwrap();
        }),
        ("data is a link to somebody's folder", |w| {
            aside(&data(w));
            let _ = symlink(&w.victim, data(w));
        }),
        ("data is a link to root's folder", |w| {
            aside(&data(w));
            let _ = symlink(&w.admin, data(w));
        }),
        ("sub is a link to root's folder", |w| {
            aside(&data(w).join("sub"));
            let _ = symlink(&w.admin, data(w).join("sub"));
        }),
        ("f is a link to root's file", |w| {
            aside(&data(w).join("sub/f"));
            let _ = symlink(w.admin.join("conf"), data(w).join("sub/f"));
        }),
        ("f is another name of somebody's file", |w| {
            aside(&data(w).join("sub/f"));
            let _ = fs::hard_link(w.victim.join("secret"), data(w).join("sub/f"));
        }),
    ];
    type Op = fn(&World) -> Result<()>;
    const OPS: [(&str, Op); 7] = [
        ("remove_all", |w| Dir::open(&w.download)?.remove_all("data")),
        ("chown_all", |w| {
            Dir::open(&w.download)?.chown_all("data", (USER, USER), &[0], true)
        }),
        ("remove_empty_tree", |w| {
            Dir::open(&w.download)?.remove_empty_tree("data")
        }),
        ("create", |w| {
            Dir::create(&w.download.join("data/sub/new"), 0o755).map(drop)
        }),
        ("write", |w| {
            let d = Dir::open(&w.download.join("data/sub"))?;
            let f = d.open_file("f", Access::Write, Create::Missing(0o644))?;
            std::io::Write::write_all(&mut &f, b"overwritten")?;
            Ok(())
        }),
        ("read", |w| {
            let f = open_owned(&w.download.join("data/sub/f"), Some(&[USER]))?;
            let text = std::io::read_to_string(f)?;
            assert_eq!(text, "x");
            Ok(())
        }),
        ("open_task", |w| {
            let chain = TempRoot {
                base: &w.download,
                name: "data",
                private: false,
            };
            let d = chain.open_task("sub", None, true)?;
            assert_eq!(d.stat()?.uid, 0);
            Ok(())
        }),
    ];
    let mut runs = 0;
    for (kernel_name, kernel) in KERNELS {
        for (op_name, op) in OPS {
            for (attack_name, attack) in ATTACKS {
                let setup = |w: &World| {
                    fs::create_dir_all(data(w).join("sub")).unwrap();
                    let uid = if op_name == "read" { USER } else { 0 };
                    put(&data(w).join("sub/f"), "x", uid, 0o644);
                };
                runs += before_every_call(kernel, setup, op, attack, |w, result, at| {
                    let context =
                        format!("{kernel_name}, {op_name}, {attack_name}, {at}: {result:?}");
                    if attack_name.contains("another name") {
                        let _ = fs::remove_file(data(w).join("sub/f"));
                    }
                    w.intact(&context);
                });
            }
        }
    }
    println!("{runs} runs");
}

/// Without steps: a second thread swaps as fast as it can.
#[test]
fn against_a_running_attacker() {
    if !root() {
        return;
    }
    let w = World::new();
    let stop = Arc::new(AtomicBool::new(false));
    let attacker = {
        let (stop, download, victim, admin) = (
            stop.clone(),
            w.download.clone(),
            w.victim.clone(),
            w.admin.clone(),
        );
        std::thread::spawn(move || {
            let data = download.join("data");
            let hidden = download.join("hidden");
            let (mut swaps, mut made) = (0u64, 0u64);
            while !stop.load(Ordering::Relaxed) {
                let target = if swaps % 2 == 0 { &victim } else { &admin };
                if fs::rename(&data, &hidden).is_ok() {
                    let _ = symlink(target, &data);
                    let _ = fs::remove_file(&data);
                    let _ = fs::rename(&hidden, &data);
                }
                // Theirs from the moment it exists until they remove it
                let name = download.join(FILE);
                if let Ok(mut f) = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&name)
                {
                    std::io::Write::write_all(&mut f, b"MINE").unwrap();
                    assert_eq!(fs::read(&name).unwrap(), b"MINE");
                    fs::remove_file(&name).unwrap();
                    made += 1;
                }
                swaps += 1;
            }
            (swaps, made)
        })
    };
    let work = Dir::create(&w.vol.join("private"), 0o700).unwrap();
    let to = Dir::open(&w.download).unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    let (mut rounds, mut refused) = (0u64, 0u64);
    while Instant::now() < end {
        let _ = fs::create_dir(w.download.join("data"));
        for f in ["a", "b"] {
            if let Ok(d) = Dir::open(&w.download.join("data")) {
                let _ = d.open_file(f, Access::Write, Create::Missing(0o644));
            }
        }
        for r in [
            to.chown_all("data", (USER, USER), &[0], true),
            to.remove_all("data"),
            Dir::create(&w.download.join("data/new"), 0o755).map(drop),
        ] {
            refused += u64::from(r.is_err());
        }
        fs::write(work.path().join("f"), "DATA").unwrap();
        let name = work.rename_unique("f", &to, FILE).unwrap();
        assert_eq!(fs::read(w.download.join(&name)).unwrap(), b"DATA");
        to.remove_file(&name).unwrap();
        rounds += 1;
    }
    stop.store(true, Ordering::Relaxed);
    let (swaps, made) = attacker.join().unwrap();
    println!("{rounds} rounds against {swaps} swaps and {made} files, {refused} refused");
    assert!(rounds > 10 && swaps > 10 && made > 10);
    w.intact("a running attacker");
}
