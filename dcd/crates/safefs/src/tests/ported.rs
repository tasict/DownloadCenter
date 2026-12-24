//! The cases of the 1.x package, under the names they had there.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

use super::world::*;
use crate::*;

fn dir(p: &Path) -> Dir {
    Dir::open(p).unwrap()
}

#[test]
fn open_dir_refuses_links() {
    if !root() {
        return;
    }
    let w = World::new();
    let home = w.download.parent().unwrap();
    fs::remove_dir(&w.download).unwrap();
    symlink(&w.victim, &w.download).unwrap();
    assert!(matches!(Dir::open(&w.download), Err(Error::Link)));
    assert!(matches!(Dir::open(&w.download.join("x")), Err(Error::Link)));
    assert!(matches!(
        Dir::create(&w.download.join("new"), 0o755),
        Err(Error::Link)
    ));
    assert!(matches!(
        Dir::open(&w.victim.join("secret")),
        Err(Error::Link)
    ));
    assert!(Dir::open(&home.join("missing")).unwrap_err().is_not_found());
    assert!(matches!(Dir::open(Path::new("relative")), Err(Error::Name)));
    assert_eq!(dir(home).path(), home);
    // ".." goes back by name, before anything is opened
    assert_eq!(dir(&w.download.join("..")).path(), home);
    w.intact("open");
}

#[test]
fn open_root_dir() {
    if !root() {
        return;
    }
    let w = World::new();
    Dir::open_root(&w.admin).unwrap();
    let link = w.vol.join("l");
    symlink(&w.admin, &link).unwrap();
    assert!(matches!(Dir::open_root(&link), Err(Error::Link)));
    let home = w.download.parent().unwrap();
    assert!(matches!(Dir::open_root(home), Err(Error::Owner)));
    // Not even whether it exists is said
    assert!(matches!(Dir::open_root(&home.join("x")), Err(Error::Owner)));
}

fn remove_all_never_follows() {
    let w = World::new();
    let work = w.download.join("work");
    fs::create_dir_all(work.join("sub/deep/er")).unwrap();
    fs::write(work.join("sub/f"), "x").unwrap();
    symlink(&w.victim, work.join("sub/dirlink")).unwrap();
    symlink(w.victim.join("secret"), work.join("filelink")).unwrap();
    let d = dir(&w.download);
    d.remove_all("work").unwrap();
    assert!(!there(&work));
    d.remove_all("work").unwrap();
    w.intact("remove");
    // A link on the way
    symlink(&w.victim, w.download.join("via")).unwrap();
    assert!(matches!(
        Dir::open_parent(&w.download.join("via/secret")),
        Err(Error::Link)
    ));
    d.remove_all("via").unwrap();
    w.intact("remove a link");
}

fn chown_all() {
    let w = World::new();
    let data = w.download.join("data");
    fs::create_dir_all(data.join("sub")).unwrap();
    let plain = data.join("sub/movie.mp4");
    put(&plain, "x", 0, 0o644);
    fs::hard_link(w.admin.join("conf"), data.join("sub/hard.mp4")).unwrap();
    symlink(&w.admin, data.join("link")).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, data.join("pipe"), 0o600.into()).unwrap();
    // Something of a third account: 1.x took that along
    put(&data.join("theirs"), "x", VICTIM, 0o600);
    fs::create_dir(data.join("their folder")).unwrap();
    put(&data.join("their folder/f"), "x", 0, 0o600);
    own(&data.join("their folder"), VICTIM);
    let d = dir(&w.download);
    d.chown_all("data", (USER, USER), &[0], true).unwrap();
    for p in [&plain, &data, &data.join("sub")] {
        assert_eq!(uid(p), USER, "{p:?}");
    }
    assert_eq!(uid(&data.join("sub/hard.mp4")), 0);
    assert_eq!(uid(&data.join("link")), 0);
    assert_eq!(uid(&data.join("pipe")), 0);
    assert_eq!(uid(&data.join("theirs")), VICTIM);
    assert_eq!(uid(&data.join("their folder")), VICTIM);
    assert_eq!(uid(&data.join("their folder/f")), 0);
    fs::remove_file(data.join("sub/hard.mp4")).unwrap();
    // The top itself a link
    symlink(&w.admin, w.download.join("top")).unwrap();
    d.chown_all("top", (USER, USER), &[0], true).unwrap();
    // Not below, when only the entry is meant
    put(&plain, "x", 0, 0o644);
    d.chown_all("data", (USER, USER), &[0], false).unwrap();
    assert_eq!(uid(&plain), 0);
    // A file with several names that is the user's already: its group too
    put(&plain, "x", USER, 0o644);
    std::os::unix::fs::chown(&plain, None, Some(0)).unwrap();
    fs::hard_link(&plain, data.join("again")).unwrap();
    d.chown_all("data", (USER, USER), &[0], true).unwrap();
    assert_eq!(fs::metadata(&plain).unwrap().gid(), USER);
    w.intact("chown");
}

fn open_file() {
    let w = World::new();
    let d = dir(&w.download);
    let read = |n: &str| d.open_file(n, Access::Read, Create::Never);
    symlink(w.victim.join("secret"), w.download.join("l")).unwrap();
    let pipe = w.download.join("fifo");
    rustix::fs::mkfifoat(rustix::fs::CWD, &pipe, 0o666.into()).unwrap();
    fs::create_dir(w.download.join("folder")).unwrap();
    fs::hard_link(w.admin.join("conf"), w.download.join("hard")).unwrap();
    for name in ["l", "fifo", "folder"] {
        assert!(matches!(read(name), Err(Error::NotRegular)), "{name}");
        for access in [Access::Write, Access::ReadWrite, Access::Append] {
            let r = d.open_file(name, access, Create::Missing(0o600));
            assert!(
                matches!(r, Err(Error::NotRegular)),
                "{name} {access:?}: {r:?}"
            );
        }
    }
    assert!(matches!(
        d.open_file("hard", Access::Write, Create::Never),
        Err(Error::OtherNames)
    ));
    for name in ["../victim/secret", "", ".", "..", "a/b", "a\0"] {
        assert!(matches!(read(name), Err(Error::Name)), "{name:?}");
    }
    let mut f = d
        .open_file("new", Access::Write, Create::New(0o644))
        .unwrap();
    f.write_all(b"ok").unwrap();
    assert!(
        d.open_file("new", Access::Write, Create::New(0o644))
            .unwrap_err()
            .is_taken()
    );
    assert_eq!(d.read_file("new", 2).unwrap(), b"ok");
    assert!(matches!(d.read_file("new", 1), Err(Error::TooLarge)));
    let mut f = d.open_file("new", Access::Append, Create::Never).unwrap();
    f.write_all(b"!").unwrap();
    let mut f = d
        .open_file("new", Access::ReadWrite, Create::Missing(0o600))
        .unwrap();
    let mut text = String::new();
    f.read_to_string(&mut text).unwrap();
    assert_eq!(text, "ok!");
    assert_eq!(fd_path(&f).unwrap(), w.download.join("new"));
    fs::remove_file(w.download.join("hard")).unwrap();
    w.intact("open file");
}

fn rename_and_remove() {
    let w = World::new();
    let a = Dir::create(&w.download.join("a"), 0o755).unwrap();
    let (b, made) = a.mkdir("b", 0o700).unwrap();
    assert!(made && !a.mkdir("b", 0o700).unwrap().1 && !a.exists("c").unwrap());
    let at = |p: &str| w.download.join(p);
    fs::write(at("a/f"), "x").unwrap();
    a.rename("f", &b, "g").unwrap();
    assert!(there(&at("a/b/g")));
    symlink(&w.victim, at("a/l")).unwrap();
    assert!(a.remove_empty("l").is_err());
    a.remove_file("l").unwrap();
    assert!(a.remove_empty("b").is_err());
    assert!(a.remove_file("b").is_err());
    let names: Vec<_> = b.entries().unwrap().map(|n| n.unwrap()).collect();
    assert_eq!(names, ["g"]);
    // Reading again starts from the beginning
    assert_eq!(b.entries().unwrap().count(), 1);
    assert!(matches!(a.walk(""), Err(Error::Name)));
    assert!(matches!(a.walk("../a"), Err(Error::Name)));
    assert!(matches!(a.walk("/a"), Err(Error::Name)));
    assert_eq!(a.walk("b").unwrap().path(), at("a/b"));
    let id = b.lstat("g").unwrap().id;
    fs::write(at("a/other"), "x").unwrap();
    assert!(!a.remove_file_if("other", id).unwrap());
    assert!(!a.remove_file_if("missing", id).unwrap());
    assert!(b.remove_file_if("g", id).unwrap() && !there(&at("a/b/g")));
    // Empty folders go, others stay
    fs::create_dir_all(at("t/x/y")).unwrap();
    fs::create_dir_all(at("t/keep")).unwrap();
    fs::write(at("t/keep/f"), "x").unwrap();
    symlink(&w.victim, at("t/keep/l")).unwrap();
    assert!(dir(&w.download).remove_empty_tree("t").is_err());
    assert!(!there(&at("t/x")) && there(&at("t/keep/f")));
    fs::remove_dir_all(at("t/keep")).unwrap();
    dir(&w.download).remove_empty_tree("t").unwrap();
    w.intact("rename and remove");
}

/// The same rules hold on every kernel.
#[test]
fn on_every_kernel() {
    if !root() {
        return;
    }
    for (name, kernel) in KERNELS {
        println!("{name}");
        on(kernel, || {
            remove_all_never_follows();
            chown_all();
            open_file();
            rename_and_remove();
        });
    }
}

#[test]
fn deep_trees_stop() {
    if !root() {
        return;
    }
    let w = World::new();
    let mut d = dir(&w.download);
    for _ in 0..300 {
        d = d.mkdir("d", 0o755).unwrap().0;
    }
    let top = dir(&w.download);
    assert!(matches!(top.remove_all("d"), Err(Error::Depth)));
    assert!(matches!(
        top.chown_all("d", (USER, USER), &[0], true),
        Err(Error::Depth)
    ));
    // As deep as a path can be named still works
    let e = Dir::create(&w.download.join("e/".repeat(200)), 0o755).unwrap();
    fs::write(e.path().join("f"), "x").unwrap();
    top.remove_all("e").unwrap();
    assert!(!there(&w.download.join("e")));
}

/// Root's own links, as QTS has them, and those somebody else can have made.
#[test]
fn real_folders() {
    if !root() {
        return;
    }
    let w = World::new();
    let share = w.vol.join("share");
    fs::create_dir(&share).unwrap();
    let homes = w.vol.join("homes");
    symlink("../homes", share.join("homes")).unwrap();
    symlink(&w.vol, share.join("vol")).unwrap();
    let real = |p: PathBuf| Dir::open_real(&p).map(|d| d.path().to_owned());
    assert_eq!(real(share.join("homes/user/Download")).unwrap(), w.download);
    assert_eq!(real(share.join("vol/share/homes")).unwrap(), homes);
    assert_eq!(real(share.join("homes")).unwrap(), homes);
    assert_eq!(real("/".into()).unwrap(), Path::new("/"));
    assert!(
        real(share.join("homes/missing"))
            .unwrap_err()
            .is_not_found()
    );
    assert!(matches!(
        real(share.join("homes/victim/secret")),
        Err(Error::Link)
    ));
    // A user's link, also to a place of their own
    symlink(&w.victim, w.download.join("v")).unwrap();
    own(&w.download.join("v"), USER);
    assert!(matches!(real(w.download.join("v")), Err(Error::Link)));
    // Root's link in a folder of the user's: they can have moved it there
    symlink(&w.victim, w.download.join("r")).unwrap();
    assert!(matches!(
        real(share.join("homes/user/Download/r")),
        Err(Error::Link)
    ));
    // In a folder all can write to, unless it is sticky
    symlink(&w.admin, w.vol.join("a")).unwrap();
    assert!(matches!(real(w.vol.join("a")), Err(Error::Link)));
    Dir::open(&w.vol).unwrap().chmod(0o1777).unwrap();
    assert_eq!(real(w.vol.join("a")).unwrap(), w.admin);
    // A user's link there is still theirs
    own(&w.vol.join("a"), USER);
    assert!(matches!(real(w.vol.join("a")), Err(Error::Link)));
    // Round and round
    symlink("loop", share.join("loop")).unwrap();
    assert!(matches!(real(share.join("loop")), Err(Error::Link)));
    // Above the top
    symlink(
        "../../../../../../../../../../../../../..",
        share.join("up"),
    )
    .unwrap();
    assert_eq!(real(share.join("up")).unwrap(), Path::new("/"));
    w.intact("real folders");
}

/// Handing data over never changes a file that is known elsewhere, nor follows
/// a link.
#[test]
fn chown_skips_hard_links() {
    if !root() {
        return;
    }
    for (_, kernel) in KERNELS {
        let w = World::new();
        let data = w.download.join("Movie");
        fs::create_dir(&data).unwrap();
        put(&data.join("a.mkv"), "x", 0, 0o644);
        fs::hard_link(w.admin.join("conf"), data.join("movie.mp4")).unwrap();
        symlink(&w.admin, data.join("dir")).unwrap();
        on(kernel, || {
            dir(&w.download).chown_all("Movie", (USER, USER), &[0], true)
        })
        .unwrap();
        assert_eq!((uid(&data), uid(&data.join("a.mkv"))), (USER, USER));
        assert_eq!(uid(&w.admin.join("conf")), 0);
    }
}

/// The Download folder was swapped for a link after a task finished: deleting
/// its data deletes nothing through it.
#[test]
fn delete_after_swap() {
    if !root() {
        return;
    }
    let w = World::new();
    fs::create_dir(w.vol.join("Projects")).unwrap();
    fs::rename(&w.victim, w.vol.join("Projects/Reports")).unwrap();
    fs::rename(&w.download, w.download.with_extension("old")).unwrap();
    symlink(w.vol.join("Projects"), &w.download).unwrap();
    let parent = Dir::open_parent(&w.download.join("Reports"));
    assert!(matches!(parent, Err(Error::Link)), "{parent:?}");
    w.intact("delete after a swap");
}

/// Only the file is deleted: a folder that has its name now stays.
#[test]
fn delete_only_the_file() {
    if !root() {
        return;
    }
    let w = World::new();
    let d = dir(&w.download);
    fs::write(w.download.join("report.pdf"), "x").unwrap();
    d.remove_file("report.pdf").unwrap();
    assert!(!there(&w.download.join("report.pdf")));
    fs::rename(&w.victim, w.download.join("report.pdf")).unwrap();
    assert!(d.remove_file("report.pdf").is_err());
    assert!(d.remove_empty("report.pdf").is_err());
    w.intact("delete a file");
}

/// A torrent's own files go, and the folders that leaves empty. Everything
/// else in there stays.
#[test]
fn remove_keeps_foreign_files() {
    if !root() {
        return;
    }
    let w = World::new();
    let movies = w.download.join("Movies");
    fs::create_dir_all(movies.join("sub")).unwrap();
    for name in ["keep.txt", "a.mkv", "sub/b.mkv"] {
        fs::write(movies.join(name), "x").unwrap();
    }
    let d = dir(&w.download);
    for file in ["Movies/a.mkv", "Movies/sub/b.mkv"] {
        let (parent, name) = Dir::open_parent(&w.download.join(file)).unwrap();
        parent.remove_file(name).unwrap();
    }
    d.walk("Movies").unwrap().remove_empty("sub").unwrap();
    assert!(d.remove_empty("Movies").is_err());
    assert!(there(&movies.join("keep.txt")) && !there(&movies.join("sub")));
}

/// What a preview may open: the user's own file, never through a link, never
/// another name of somebody else's.
#[test]
fn open_task_file() {
    if !root() {
        return;
    }
    let w = World::new();
    let data = w.download.join("notes.txt");
    let open = |p: &Path| open_owned(p, Some(&[USER]));
    put(&data, "mine", USER, 0o600);
    open(&data).unwrap();
    fs::remove_file(&data).unwrap();
    assert!(open(&data).unwrap_err().is_not_found());
    fs::hard_link(w.victim.join("secret"), &data).unwrap();
    assert!(matches!(open(&data), Err(Error::Owner)));
    fs::remove_file(&data).unwrap();
    // Not only with a second name: somebody's file that was moved here
    fs::rename(w.victim.join("secret"), &data).unwrap();
    assert!(matches!(open(&data), Err(Error::Owner)));
    open_owned(&data, None).unwrap();
    fs::rename(&data, w.victim.join("secret")).unwrap();
    symlink(w.victim.join("secret"), &data).unwrap();
    assert!(matches!(open(&data), Err(Error::NotRegular)));
    fs::remove_file(&data).unwrap();
    // The folder swapped for a link
    fs::rename(&w.download, w.download.with_extension("real")).unwrap();
    symlink(&w.victim, &w.download).unwrap();
    assert!(matches!(open(&w.download.join("secret")), Err(Error::Link)));
    fs::remove_file(&w.download).unwrap();
    fs::rename(w.download.with_extension("real"), &w.download).unwrap();
    // Another name of their own file
    put(&data, "mine", USER, 0o600);
    fs::hard_link(&data, w.download.join("again.txt")).unwrap();
    open(&w.download.join("again.txt")).unwrap();
    w.intact("open a task's file");
}

#[test]
fn snapshots() {
    if !root() {
        return;
    }
    let w = World::new();
    let p = w.download.join("f");
    put(&p, "one", USER, 0o600);
    let open = || fs::File::open(&p).unwrap();
    let first = Snapshot::of(open()).unwrap();
    assert_eq!(first, Snapshot::of(open()).unwrap());
    println!("{first:?}");
    // Every kind of change shows
    let change = |f: &dyn Fn()| {
        let old = Snapshot::of(open()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        f();
        assert_ne!(old, Snapshot::of(open()).unwrap());
    };
    change(&|| fs::write(&p, "two").unwrap());
    change(&|| fs::hard_link(&p, w.download.join("g")).unwrap());
    change(&|| own(&p, VICTIM));
    change(&|| {
        fs::remove_file(&p).unwrap();
        put(&p, "two", VICTIM, 0o600);
    });
}
