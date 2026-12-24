//! Whether dc-bt has the list of files that `dcd-torrent` reads out of the same
//! torrent. What the daemon asks for by the index of a file, or looks for under
//! a path, has to be the same file for both.

use std::collections::BTreeSet;
use std::os::fd::AsFd;

use dcd_torrent::Torrent;
use serde_json::json;

use super::super::vectors::{assemble, bytes, cases};
use super::super::world::{Scratch, run_for};
use super::{Bare, SOON, dcbt, folder, to_add, with};

pub fn text(text: impl AsRef<[u8]>) -> Vec<u8> {
    let text = text.as_ref();
    [format!("{}:", text.len()).as_bytes(), text].concat()
}

/// A torrent of files with these sizes, pieces of 16 KiB and hashes of nothing.
fn of_files(name: &str, files: &[(&str, usize)]) -> Vec<u8> {
    let mut list = Vec::new();
    let mut total = 0;
    for (path, size) in files {
        list.extend(b"d");
        if path.contains(".pad") {
            list.extend(b"4:attr1:p");
        }
        list.extend(format!("6:lengthi{size}e4:pathl").bytes());
        path.split('/').for_each(|part| list.extend(text(part)));
        list.extend(b"ee");
        total += size;
    }
    let pieces = vec![b'x'; 20 * total.div_ceil(16384)];
    [
        b"d4:infod5:filesl",
        &list[..],
        b"e4:name",
        &text(name),
        b"12:piece lengthi16384e6:pieces",
        &text(pieces),
        b"ee",
    ]
    .concat()
}

/// A file in the tree of a torrent of version 2.
fn leaf(size: usize) -> Vec<u8> {
    let mut leaf = format!("d0:d6:lengthi{size}e11:pieces root").into_bytes();
    leaf.extend(text([(size % 251 + 1) as u8; 32]));
    leaf.extend(b"ee");
    leaf
}

/// Only for clients of version 2.
fn version_2(name: &str, tree: &[&[u8]]) -> Vec<u8> {
    [
        b"d4:infod9:file tree",
        &tree.concat()[..],
        b"12:meta versioni2e4:name",
        &text(name),
        b"12:piece lengthi16384eee",
    ]
    .concat()
}

/// The same files for clients of version 1 and of version 2.
fn hybrid() -> Vec<u8> {
    let list = of_files(
        "Both",
        &[
            ("a", 10),
            (".pad/16374", 16374),
            ("d/b", 5),
            (".pad/16379", 16379),
            ("e", 7),
        ],
    );
    let tree = [
        &b"d1:a"[..],
        &leaf(10),
        b"1:dd1:b",
        &leaf(5),
        b"e1:e",
        &leaf(7),
        b"e",
    ]
    .concat();
    let list = String::from_utf8(list).unwrap();
    let list = list.strip_prefix("d4:infod").unwrap();
    let (files, rest) = list.split_once("4:name4:Both").unwrap();
    [
        &b"d4:infod9:file tree"[..],
        &tree,
        files.as_bytes(),
        b"12:meta versioni2e4:name4:Both",
        rest.as_bytes(),
    ]
    .concat()
}

/// The paths dc-bt has where `dcd-torrent` has another. libtorrent makes names
/// fit for a disk in its own way, and gives every file a path of its own.
const OTHERWISE: [(&str, &[(usize, &str)]); 12] = [
    ("name that is not UTF-8", &[(0, "_s__.txt")]),
    ("path that is not UTF-8", &[(0, "demo/____/a_b")]),
    ("name with separators and controls", &[(0, " abc_\u{7f} ")]),
    (
        "path traversal",
        &[
            (1, "demo/etc/x"),
            (2, "demo/_.1"),
            (3, "demo/a/_/b"),
            (4, "demo/_.2"),
        ],
    ),
    ("same path twice", &[(1, "demo/a.1")]),
    ("dots and spaces", &[(1, "N/b "), (2, "N/ c"), (4, "N/...")]),
    (
        "controls and marks",
        &[(0, "N/a_b"), (1, "N/cd"), (2, "N/e\u{7f}")],
    ),
    ("twice", &[(1, "N/a.1.txt"), (3, "N/b.1")]),
    ("twice but for the case", &[(1, "N/a.1.TXT")]),
    ("a file and a folder", &[(0, "N/a.1")]),
    ("empty parts", &[(0, "N/a/_/b"), (1, "N/c/_")]),
    ("a name with a slash", &[(0, "ab/c")]),
];

/// Index, path, size, whether it is padding.
pub type Entry = (u64, String, i64, bool);

pub async fn list_of(bt: &mut Bare, id: i64) -> Vec<Entry> {
    let mut list = Vec::new();
    loop {
        let from = json!({"id": id, "from": list.len()});
        let page = bt.ask("list_files", from, &[]).await;
        assert_eq!(page["from"], list.len());
        list.extend(page["files"].as_array().unwrap().iter().map(|file| {
            assert_eq!(file[3], 0);
            (
                file[0].as_u64().unwrap(),
                file[1].as_str().unwrap().to_owned(),
                file[2].as_i64().unwrap(),
                file[4].as_bool().unwrap(),
            )
        }));
        if list.len() as u64 >= page["total"].as_u64().unwrap() {
            return list;
        }
    }
}

/// Before anything is added.
#[test]
fn the_same_list_of_files() {
    let program = dcbt!();
    run_for(SOON * 4, async move {
        let data = Scratch::new();
        let mut bt = Bare::new(&program, &data, 27431).await;
        let stage = folder(&data.join("stage"));
        let mut all: Vec<(String, Vec<u8>)> = cases("torrent-parse")
            .into_iter()
            .map(|case| {
                let torrent = match case.input.get("torrent") {
                    Some(torrent) => bytes(torrent),
                    None => assemble(&case.input["parts"]),
                };
                (case.name, torrent)
            })
            .collect();
        let long = "n".repeat(300);
        let more: [(&str, Vec<u8>); 15] = [
            ("both versions", hybrid()),
            (
                "version 2 with padding",
                version_2(
                    "V",
                    &[
                        b"d1:a",
                        &leaf(10),
                        b"1:b",
                        &leaf(16384),
                        b"1:dd1:c",
                        &leaf(5),
                        b"1:d",
                        &leaf(9),
                        b"e1:e",
                        &leaf(7),
                        b"e",
                    ],
                ),
            ),
            (
                "version 2, a file",
                version_2("one", &[b"d3:one", &leaf(10), b"e"]),
            ),
            (
                "version 2, a whole piece",
                version_2("one", &[b"d3:one", &leaf(16384), b"e"]),
            ),
            (
                "padding",
                of_files("P", &[("a", 1), (".pad/16383", 16383), ("b", 2)]),
            ),
            (
                "empty files",
                of_files("N", &[("a", 0), ("b", 1), ("c", 0)]),
            ),
            (
                "names of a system",
                of_files(
                    "N",
                    &[("a:b", 1), ("c?*", 1), ("CON", 1), ("e<>|\"", 1), ("f.", 1)],
                ),
            ),
            (
                "dots and spaces",
                of_files(
                    "N",
                    &[("a.", 1), ("b ", 1), (" c", 1), (".d", 1), ("...", 1)],
                ),
            ),
            (
                "controls and marks",
                of_files(
                    "N",
                    &[
                        ("a\u{1}b", 1),
                        ("c\u{202e}d", 1),
                        ("e\u{7f}", 1),
                        ("\u{feff}f", 1),
                    ],
                ),
            ),
            (
                "twice",
                of_files("N", &[("a.txt", 1), ("a.txt", 1), ("b", 1), ("b", 1)]),
            ),
            (
                "twice but for the case",
                of_files("N", &[("A.txt", 1), ("a.TXT", 1)]),
            ),
            (
                "a file and a folder",
                of_files("N", &[("a", 1), ("a/b", 1)]),
            ),
            ("empty parts", of_files("N", &[("a//b", 1), ("c/", 1)])),
            ("a name with a slash", of_files("a/b", &[("c", 1)])),
            (
                "long names",
                of_files("N", &[(&long, 1), (&format!("{long}.mkv"), 1)]),
            ),
        ];
        let is_vector = |name: &str| more.iter().all(|(one, _)| *one != name);
        all.extend(
            more.iter()
                .map(|(name, torrent)| ((*name).to_owned(), torrent.clone())),
        );
        let (mut compared, mut id) = (0, 0);
        for (name, torrent) in all {
            let Ok(ours) = Torrent::parse(torrent.clone()) else {
                continue;
            };
            id += 1;
            let hash = ours.info_hash().to_owned();
            let read = bt.read(id, &(torrent, hash)).await;
            if let Some(error) = read["unreadable"].as_str() {
                // Many of the vectors are no torrent for libtorrent
                assert!(is_vector(&name), "{name}: {error}");
                continue;
            }
            let read = &read["torrent"];
            assert_eq!(read["files"], ours.files().len(), "{name}: {read}");
            let size: i64 = ours.files().map(|file| file.size).sum();
            assert_eq!(read["size"], size, "{name}");
            assert_eq!(read["piece_length"], ours.piece_length(), "{name}");
            // For libtorrent any number but 0 says so
            assert!(read["private"] == true || !ours.is_private(), "{name}");
            let theirs = list_of(&mut bt, id).await;
            let mut expected: Vec<Entry> = ours
                .files()
                .map(|file| (file.index as u64, file.path(), file.size, file.is_padding))
                .collect();
            let otherwise = OTHERWISE
                .iter()
                .find(|(one, _)| name == *one || name.ends_with(&format!("({one})")));
            for (index, path) in otherwise.map_or(&[][..], |(_, paths)| paths) {
                assert_ne!(expected[*index].1, *path, "{name}: no longer");
                expected[*index].1 = (*path).to_owned();
            }
            if name == "long names" {
                // To 240 bytes, without the extension
                let part = "n".repeat(60);
                expected
                    .iter_mut()
                    .for_each(|file| file.1 = file.1.replacen(&part, "", 1));
            }
            assert_eq!(theirs, expected, "{name}");
            compared += 1;

            // Under another name nothing else changes
            let files = "1".repeat(theirs.len());
            let add = with(to_add(id), json!({"top": "other name", "files": files}));
            bt.say("add", add, &[stage.as_fd()]).await;
            assert!(bt.next("added").await["result"]["resumed"].is_boolean());
            let renamed = list_of(&mut bt, id).await;
            let paths: BTreeSet<&str> = renamed.iter().map(|file| &file.1[..]).collect();
            assert_eq!(paths.len(), renamed.len(), "{name}: {renamed:?}");
            for (file, other) in theirs.iter().zip(&renamed) {
                let rest = file.1.split_once('/').map(|(_, rest)| format!("/{rest}"));
                let path = format!("other name{}", rest.unwrap_or_default());
                let padding = file.3;
                assert!(padding || other.1 == path, "{name}: {file:?} {other:?}");
            }
            bt.remove(id, false).await;
        }
        assert!(compared > 50, "{compared}");
        bt.quit().await;
    });
}
