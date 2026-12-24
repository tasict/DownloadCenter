//! Finding PHP and what it needs, with files made here: programs have to be
//! read without being run, and may be anything.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use super::Folder;
use super::foreign::{Random, damage};
use crate::elf::Elf;
use crate::layout::Layout;
use crate::run::Unavailable;

/// A program for 64 or 32 bits, as far as the loader reads it.
struct Program<'a> {
    wide: bool,
    machine: u16,
    loader: Option<&'a str>,
    needed: &'a [&'a str],
    folders: &'a str,
}

const PLAIN: Program<'_> = Program {
    wide: true,
    machine: 62,
    loader: None,
    needed: &[],
    folders: "",
};

impl Program<'_> {
    fn bytes(&self) -> Vec<u8> {
        let word = |value: u64| {
            let bytes = value.to_le_bytes();
            bytes[..if self.wide { 8 } else { 4 }].to_vec()
        };
        let half = |value: u16| value.to_le_bytes().to_vec();
        let int = |value: u32| value.to_le_bytes().to_vec();
        /// Where the file is in memory, and the parts of it in the file.
        const BASE: u64 = 0x10000;
        const LOADER: u64 = 0x200;
        const ENTRIES: u64 = 0x300;
        const TEXTS: u64 = 0x800;

        let mut texts = vec![0];
        let mut entries = Vec::new();
        let mut entry = |tag: u64, value: u64| entries.extend([word(tag), word(value)].concat());
        for name in self.needed {
            entry(1, texts.len() as u64);
            texts.extend(name.bytes().chain([0]));
        }
        if !self.folders.is_empty() {
            entry(29, texts.len() as u64);
            texts.extend(self.folders.bytes().chain([0]));
        }
        entry(5, BASE + TEXTS);
        entry(0, 0);

        let segment = |kind: u32, offset: u64, address: u64, size: u64| {
            if self.wide {
                let parts = [
                    int(kind),
                    int(4),
                    word(offset),
                    word(address),
                    word(address),
                ];
                [parts.concat(), word(size), word(size), word(8)].concat()
            } else {
                let parts = [int(kind), word(offset), word(address), word(address)];
                [parts.concat(), word(size), word(size), int(4), int(4)].concat()
            }
        };
        let loader = self.loader.map(|loader| [loader.as_bytes(), &[0]].concat());
        let mut segments = vec![
            segment(1, 0, BASE, 0x2000),
            segment(2, ENTRIES, BASE + ENTRIES, entries.len() as u64),
        ];
        segments.extend(
            loader
                .as_ref()
                .map(|l| segment(3, LOADER, BASE + LOADER, l.len() as u64)),
        );

        let (kind, table) = if self.wide { (2, 64) } else { (1, 52) };
        let head = [
            vec![
                0x7f, b'E', b'L', b'F', kind, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
            [
                half(3),
                half(self.machine),
                int(1),
                word(0),
                word(table),
                word(0),
                int(0),
            ]
            .concat(),
            [
                half(table as u16),
                half(segments[0].len() as u16),
                half(segments.len() as u16),
            ]
            .concat(),
            vec![0; 6],
        ];
        let mut file = [head.concat(), segments.concat()].concat();
        for (at, part) in [
            (LOADER, loader.unwrap_or_default()),
            (ENTRIES, entries),
            (TEXTS, texts),
        ] {
            let at = at as usize;
            file.resize(file.len().max(at + part.len()), 0);
            file[at..at + part.len()].copy_from_slice(&part);
        }
        file
    }
}

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn read(folder: &Folder, bytes: &[u8]) -> Option<Elf> {
    let file = folder.path().join("program");
    fs::write(&file, bytes).unwrap();
    Elf::read(&File::open(file).unwrap())
}

#[test]
fn programs() {
    let folder = Folder::new("programs");
    for wide in [true, false] {
        let program = Program {
            wide,
            machine: if wide { 183 } else { 40 },
            loader: Some("/lib/ld.so.3"),
            needed: &["libcurl.so.4", "libc.so.6"],
            folders: "/a/b:/c",
        };
        let elf = read(&folder, &program.bytes()).unwrap();
        assert_eq!(elf.loader.as_deref(), Some("/lib/ld.so.3"));
        assert_eq!(elf.libraries, ["libcurl.so.4", "libc.so.6"]);
        assert_eq!(elf.folders, ["/a/b", "/c"]);
        let other = Program { wide, ..PLAIN };
        assert_ne!(read(&folder, &other.bytes()).unwrap().machine, elf.machine);
    }
    // The one of these tests, made by a real linker
    let own = File::open(std::env::current_exe().unwrap()).unwrap();
    assert!(Elf::read(&own).is_some());
    for bad in [
        &b""[..],
        b"#!/bin/sh\n",
        b"\x7fELF",
        &[0; 4096],
        &[0xff; 4096],
    ] {
        assert_eq!(read(&folder, bad), None);
    }
}

#[test]
fn damaged_programs() {
    let folder = Folder::new("damaged-programs");
    let good = Program {
        loader: Some("/lib/ld.so.3"),
        needed: &["libcurl.so.4", "libc.so.6"],
        folders: "/a/b:/c",
        ..PLAIN
    };
    let mut random = Random(11);
    for wide in [true, false] {
        let good = Program { wide, ..good }.bytes();
        for _ in 0..5000 {
            let mut bytes = good.clone();
            // The parts that say where others are
            bytes[random.below(0x120)] = random.next() as u8;
            bytes[0x300 + random.below(0x60)] = random.next() as u8;
            if random.below(3) == 0 {
                damage(&mut random, &mut bytes);
            }
            read(&folder, &bytes);
        }
    }
}

struct Tree(Folder);

impl Tree {
    fn new(name: &str) -> Tree {
        let tree = Tree(Folder::new(name));
        tree.add("bin/php", &PLAIN);
        tree.add("modules/curl.so", &PLAIN);
        tree
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn add(&self, name: &str, program: &Program<'_>) {
        put(&self.path(name), &program.bytes());
    }

    fn layout(&self) -> Result<Layout, Unavailable> {
        Layout::find(self.0.path())
    }

    /// What there is of this tree in the sandbox, and where it is from.
    fn shown(&self) -> BTreeMap<String, PathBuf> {
        let shown = self
            .layout()
            .unwrap()
            .shown
            .into_iter()
            .filter(|s| s.program);
        shown
            .map(|s| (s.at.display().to_string(), s.from))
            .collect()
    }
}

/// The libraries PHP names and those they name, once each and no others.
#[test]
fn libraries() {
    let tree = Tree::new("libraries");
    let needs = |needed| Program { needed, ..PLAIN };
    tree.add(
        "bin/php",
        &needs(&["libdc-a.so.1", "libdc-missing.so", "../../etc/passwd"]),
    );
    tree.add("modules/curl.so", &needs(&["libdc-b.so.1"]));
    tree.add("modules/zlib.so", &PLAIN);
    tree.add("modules/exif.so", &PLAIN);
    // They need each other
    tree.add("lib/libdc-a.so.1", &needs(&["libdc-c.so.1"]));
    tree.add("lib/libdc-c.so.1", &needs(&["libdc-a.so.1"]));
    tree.add("lib/libdc-b.so.1.2", &PLAIN);
    symlink("libdc-b.so.1.2", tree.path("lib/libdc-b.so.1")).unwrap();
    tree.add("lib/libdc-unused.so", &PLAIN);
    let expected = [
        ("/php/php", "bin/php"),
        ("/php/curl.so", "modules/curl.so"),
        ("/php/zlib.so", "modules/zlib.so"),
        ("/lib/libdc-a.so.1", "lib/libdc-a.so.1"),
        ("/lib/libdc-b.so.1", "lib/libdc-b.so.1.2"),
        ("/lib/libdc-c.so.1", "lib/libdc-c.so.1"),
    ];
    let expected = expected.map(|(at, from)| (at.to_owned(), tree.path(from)));
    assert_eq!(tree.shown(), BTreeMap::from(expected));
    assert_eq!(tree.layout().unwrap().extensions, ["curl", "zlib"]);
}

/// The loader goes past a library for another machine too.
#[test]
fn libraries_for_other_machines() {
    let tree = Tree::new("machines");
    let needs = Program {
        needed: &["libdc-a.so.1"],
        ..PLAIN
    };
    tree.add("bin/php", &needs);
    for other in [
        Program {
            wide: false,
            ..PLAIN
        },
        Program {
            machine: 183,
            ..PLAIN
        },
    ] {
        tree.add("lib/libdc-a.so.1", &other);
        assert!(!tree.shown().contains_key("/lib/libdc-a.so.1"));
    }
    tree.add("lib/libdc-a.so.1", &PLAIN);
    assert!(tree.shown().contains_key("/lib/libdc-a.so.1"));
}

#[test]
fn no_layout() {
    let tree = Tree::new("no-layout");
    assert!(tree.layout().is_ok());
    let broken = Err(Unavailable::PhpDoesNotStart);
    let loader = |loader| Program {
        loader: Some(loader),
        ..PLAIN
    };
    for loader in [
        loader("/nonexistent/ld.so"),
        loader("ld.so"),
        loader("/lib/../etc/passwd"),
        loader(""),
    ] {
        tree.add("bin/php", &loader);
        assert_eq!(tree.layout(), broken, "{:?}", loader.loader);
    }
    tree.add("bin/php", &PLAIN);
    fs::set_permissions(tree.path("bin/php"), fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(tree.layout(), broken);
    tree.add("bin/php", &PLAIN);
    put(&tree.path("modules/zlib.so"), b"not a program");
    assert_eq!(tree.layout(), broken);
    fs::remove_file(tree.path("modules/zlib.so")).unwrap();
    fs::remove_file(tree.path("modules/curl.so")).unwrap();
    assert_eq!(tree.layout(), Err(Unavailable::PhpLacksCurl));
    fs::remove_file(tree.path("bin/php")).unwrap();
    assert_eq!(tree.layout(), Err(Unavailable::PhpMissing));
}

/// A replaced file makes another layout, so that the sandbox is checked again.
#[test]
fn updates_of_php_are_noticed() {
    let tree = Tree::new("updates");
    let before = tree.layout().unwrap();
    assert_eq!(tree.layout().unwrap(), before);
    fs::rename(tree.path("bin/php"), tree.path("old")).unwrap();
    tree.add("bin/php", &PLAIN);
    assert_ne!(tree.layout().unwrap(), before);
}
