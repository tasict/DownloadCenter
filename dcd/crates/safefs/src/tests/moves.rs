use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;

use super::world::*;
use crate::*;

const TAG: &str = "00112233445566778899aabbccddeeff00112233";

fn go(_: u64) -> bool {
    true
}

fn told(_: &std::ffi::OsStr, _: &Stat) -> Result<()> {
    Ok(())
}

/// Compared with what 1.x names things.
#[test]
fn names_like_before() {
    let text = include_str!("../../../../../tests/vectors/unique-name.json");
    let cases: Vec<serde_json::Value> = serde_json::from_str(text).unwrap();
    // A name that is not text is given in hex
    let bytes = |v: &serde_json::Value| match v["hex"].as_str() {
        Some(hex) => {
            let digit = |i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
            OsString::from_vec((0..hex.len()).step_by(2).map(digit).collect())
        }
        None => v.as_str().unwrap().into(),
    };
    for case in &cases {
        let input = &case["input"];
        let n = input["n"].as_u64().unwrap() as u32;
        let got = unique_name(
            &bytes(&input["name"]),
            n,
            input["folder"].as_bool().unwrap(),
        );
        assert_eq!(got, bytes(&case["output"]), "{case}");
    }
    println!("{} cases", cases.len());
    assert_eq!(cases.len(), 80);
}

/// Nothing is replaced, on every kernel.
#[test]
fn never_replaces() {
    if !root() {
        return;
    }
    for (kernel_name, kernel) in KERNELS {
        let w = World::new();
        let from = Dir::create(&w.vol.join("private"), 0o700).unwrap();
        let to = Dir::open(&w.download).unwrap();
        let at = |n: &str| w.download.join(n);
        on(kernel, || {
            fs::write(at("a.tar.gz"), "MINE").unwrap();
            fs::create_dir(at("a (1).tar.gz")).unwrap();
            symlink(&w.victim, at("a (2).tar.gz")).unwrap();
            fs::write(from.path().join("f"), "DATA").unwrap();
            for taken in ["a.tar.gz", "a (1).tar.gz", "a (2).tar.gz"] {
                let e = from.rename_new("f", &to, taken).unwrap_err();
                assert!(e.is_taken(), "{kernel_name}: {taken}: {e}");
            }
            assert_eq!(
                from.rename_unique("f", &to, "a.tar.gz").unwrap(),
                "a (3).tar.gz"
            );
            assert_eq!(fs::read(at("a (3).tar.gz")).unwrap(), b"DATA");
            assert_eq!(fs::read(at("a.tar.gz")).unwrap(), b"MINE");
            assert!(!there(&from.path().join("f")), "{kernel_name}");
            assert_eq!(fs::metadata(at("a (3).tar.gz")).unwrap().nlink(), 1);

            // Folders, also onto an empty one
            fs::create_dir_all(from.path().join("d/x")).unwrap();
            fs::create_dir(at("d.d")).unwrap();
            fs::write(at("d.d (1)"), "MINE").unwrap();
            for taken in ["d.d", "d.d (1)", "a (2).tar.gz"] {
                assert!(
                    from.rename_new("d", &to, taken).unwrap_err().is_taken(),
                    "{kernel_name}"
                );
            }
            assert_eq!(from.rename_unique("d", &to, "d.d").unwrap(), "d.d (2)");
            assert!(there(&at("d.d (2)/x")) && !there(&from.path().join("d")));

            // Links move as links
            symlink(&w.victim, from.path().join("l")).unwrap();
            from.rename_new("l", &to, "l").unwrap();
            assert_eq!(fs::read_link(at("l")).unwrap(), w.victim);
            // Into itself, or what is not there
            fs::create_dir_all(from.path().join("self/x")).unwrap();
            let inner = Dir::open(&from.path().join("self/x")).unwrap();
            assert!(from.rename_new("self", &inner, "y").is_err());
            assert!(!there(&inner.path().join("y")), "{kernel_name}");
            assert!(
                from.rename_new("missing", &to, "y")
                    .unwrap_err()
                    .is_not_found()
            );
            assert!(!there(&at("y")), "{kernel_name}");
        });
        w.intact(kernel_name);
    }
}

fn tree(at: &Path) {
    fs::create_dir_all(at.join("Movie/sub")).unwrap();
    put(&at.join("Movie/a.mkv"), "DATA A", USER, 0o664);
    put(&at.join("Movie/sub/b.mkv"), "DATA B", USER, 0o640);
    symlink("/etc", at.join("Movie/link")).unwrap();
    age(&at.join("Movie/a.mkv"), 3);
    own(&at.join("Movie/sub"), USER);
    own(&at.join("Movie"), USER);
}

/// Only these are in a folder.
fn holds(dir: &Path, names: &[&str]) {
    let mut have: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    have.sort();
    assert_eq!(have, names, "in {dir:?}");
}

#[test]
fn to_another_volume() {
    if !root() {
        return;
    }
    for (kernel_name, kernel) in KERNELS {
        let w = World::new();
        let Some(o) = other_volume(&w) else { return };
        let from = Dir::create(&w.vol.join("private"), 0o700).unwrap();
        tree(from.path());
        let to = Dir::open(&o.download).unwrap();
        on(kernel, || {
            fs::create_dir(o.download.join("Movie")).unwrap();
            let time = fs::metadata(from.path().join("Movie/a.mkv"))
                .unwrap()
                .modified()
                .unwrap();
            let moved = from
                .move_into("Movie", &to, "Movie", TAG, &mut go, &mut told)
                .unwrap();
            let got = o.download.join("Movie (1)");
            assert_eq!(moved.name, "Movie (1)");
            assert_eq!(moved.id, to.lstat("Movie (1)").unwrap().id);
            holds(&got, &["a.mkv", "sub"]);
            assert_eq!(fs::read(got.join("sub/b.mkv")).unwrap(), b"DATA B");
            for (p, m) in [
                ("", 0o755),
                ("a.mkv", 0o664),
                ("sub", 0o755),
                ("sub/b.mkv", 0o640),
            ] {
                let p = got.join(p);
                assert_eq!(
                    (uid(&p), mode(&p) & 0o777 | 0o020),
                    (USER, m | 0o020),
                    "{p:?}"
                );
            }
            let copied = fs::metadata(got.join("a.mkv")).unwrap().modified().unwrap();
            assert_eq!(copied, time);
            holds(from.path(), &[]);

            // A single file
            put(&from.path().join("f"), "DATA", USER, 0o600);
            let moved = from
                .move_into("f", &to, "Movie.mkv", TAG, &mut go, &mut told)
                .unwrap();
            assert_eq!(fs::read(o.download.join(&moved.name)).unwrap(), b"DATA");
            holds(&o.download, &["Movie", "Movie (1)", "Movie.mkv"]);
        });
        println!("{kernel_name}");
    }
}

/// Stopped or interrupted: the original stays, and what the copy left is
/// removed. What only looks like that stays.
#[test]
fn unfinished_copies() {
    if !root() {
        return;
    }
    let w = World::new();
    let Some(o) = other_volume(&w) else { return };
    let from = Dir::create(&w.vol.join("private"), 0o700).unwrap();
    tree(from.path());
    let to = Dir::open(&o.download).unwrap();
    let part = o.download.join(format!(".dc-part-{TAG}"));
    let mut seen = 0;
    let mut stop = |n| {
        seen = n;
        false
    };
    let r = from.move_into("Movie", &to, "Movie", TAG, &mut stop, &mut told);
    assert!(matches!(r, Err(Error::Stopped)));
    assert_eq!(seen, 6);
    holds(&o.download, &[]);
    holds(&from.path().join("Movie"), &["a.mkv", "link", "sub"]);

    // Left by a dcd that was killed
    let leave = |p: &Path, name: &str| {
        fs::create_dir_all(p.join(name)).unwrap();
        fs::write(p.join(name).join("half"), "x").unwrap();
        Dir::open(p).unwrap().chmod(0o700).unwrap();
    };
    leave(&part, TAG);
    to.clear_partial(TAG).unwrap();
    holds(&o.download, &[]);
    leave(&part, TAG);
    from.move_into("Movie", &to, "Movie", TAG, &mut go, &mut told)
        .unwrap();
    holds(&o.download, &["Movie"]);

    // Folders of others under that name, one after the other: a user's, one of
    // root's with something else in it, one of root's others can enter
    tree(from.path());
    leave(&part, TAG);
    own(&part, USER);
    let second = o.download.join(format!(".dc-part-{TAG}-1"));
    leave(&second, "backup");
    let third = o.download.join(format!(".dc-part-{TAG}-2"));
    leave(&third, TAG);
    Dir::open(&third).unwrap().chmod(0o755).unwrap();
    let fourth = o.download.join(format!(".dc-part-{TAG}-3"));
    symlink(&o.victim, &fourth).unwrap();
    let moved = from
        .move_into("Movie", &to, "Movie", TAG, &mut go, &mut told)
        .unwrap();
    assert_eq!(moved.name, "Movie (1)");
    to.clear_partial(TAG).unwrap();
    for p in [part.join(TAG), second.join("backup"), third.join(TAG)] {
        assert!(there(&p.join("half")), "{p:?}");
    }
    assert!(there(&fourth));
    o.intact("copies");
}

/// A file system without owners, permission bits and hard links, such as FAT
/// on an external drive. Only pretended.
#[test]
fn without_owners() {
    if !root() {
        return;
    }
    let w = World::new();
    let Some(o) = other_volume(&w) else { return };
    let from = Dir::create(&w.vol.join("private"), 0o700).unwrap();
    tree(from.path());
    let to = Dir::open(&o.download).unwrap();
    let fat = Pretend {
        no_hard_links: Some(rustix::io::Errno::PERM),
        no_rename_flags: Some(rustix::io::Errno::INVAL),
        all_belongs_to: Some(USER),
        ..MODERN
    };
    on(fat, || {
        fs::create_dir(o.download.join("Movie")).unwrap();
        let moved = from
            .move_into("Movie", &to, "Movie", TAG, &mut go, &mut told)
            .unwrap();
        assert_eq!(moved.name, "Movie (1)");
    });
    holds(&o.download, &["Movie", "Movie (1)"]);
    holds(&o.download.join("Movie (1)"), &["a.mkv", "sub"]);
}

/// A file far larger than one round of copying arrives whole.
#[test]
fn large_file() {
    if !root() {
        return;
    }
    let w = World::new();
    let Some(o) = other_volume(&w) else { return };
    let from = Dir::create(&w.vol.join("private"), 0o700).unwrap();
    let data: Vec<u8> = (0..20_000_001u32)
        .map(|i| (i.wrapping_mul(2654435761) >> 24) as u8)
        .collect();
    fs::write(from.path().join("f"), &data).unwrap();
    let to = Dir::open(&o.download).unwrap();
    let mut rounds = Vec::new();
    let mut note = |n| {
        rounds.push(n);
        true
    };
    from.move_into("f", &to, "f", TAG, &mut note, &mut told)
        .unwrap();
    assert!(fs::read(o.download.join("f")).unwrap() == data);
    assert_eq!(rounds, [8 << 20, 16 << 20, 20_000_001]);
}
