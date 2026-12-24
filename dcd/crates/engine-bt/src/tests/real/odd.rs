//! Many odd torrents, made by chance, read by dc-bt and by `dcd-torrent`. Where
//! the two disagree about a name the daemon does not put a file of the user
//! into the folder of dc-bt; about everything else they never may.

use std::collections::{BTreeMap, BTreeSet};

use dcd_torrent::{Torrent, safe_name};
use ring::digest::{SHA256, digest};

use super::super::world::{Scratch, run_for, sha1};
use super::lists::{list_of, text};
use super::{Bare, SOON, dcbt};

const PIECE: usize = 16384;

/// The same numbers for the same seed.
struct Chance(u64);

impl Chance {
    fn below(&mut self, count: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % count as u64) as usize
    }

    fn one<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }

    fn size(&mut self) -> usize {
        *self.one(&[0, 1, 5, 100, PIECE - 1, PIECE, PIECE + 1, 40000])
    }

    /// A part of a path: mostly an ordinary one.
    fn part(&mut self) -> Vec<u8> {
        if self.below(3) > 0 {
            let plain = [
                "a",
                "b.txt",
                "c d",
                "e",
                "Film.mkv",
                "\u{e9}t\u{e9}",
                "\u{5716}",
            ];
            return self.one(&plain).as_bytes().to_vec();
        }
        let long = [239, 240, 241, 255, 300][self.below(5)];
        let odd: [Vec<u8>; 27] = [
            b"".to_vec(),
            b".".to_vec(),
            b"..".to_vec(),
            b"...".to_vec(),
            b"A".to_vec(),
            b"B.TXT".to_vec(),
            b" a".to_vec(),
            b"a ".to_vec(),
            b"a.".to_vec(),
            b".a".to_vec(),
            b"a/b".to_vec(),
            b"/a".to_vec(),
            b"a\\b".to_vec(),
            b"a\0b".to_vec(),
            b"a\nb".to_vec(),
            b"\x7f".to_vec(),
            b"\xff\xfe".to_vec(),
            b"a\xc3".to_vec(),
            b"\xed\xa0\x80".to_vec(),
            b"\xc0\xaf".to_vec(),
            "\u{202e}a".into(),
            "\u{feff}a".into(),
            "e\u{301}".into(),
            "n".repeat(long).into(),
            format!("{}.mkv", "\u{5716}".repeat(long / 3)).into(),
            b".pad".to_vec(),
            // Some programs named those so before there was an attribute
            b"_____padding_file_0_____".to_vec(),
        ];
        self.one(&odd).clone()
    }
}

/// The files of a torrent, with what each is besides.
struct Odd {
    name: Vec<u8>,
    files: Vec<(Vec<Vec<u8>>, usize, &'static str)>,
}

fn padded(size: usize) -> usize {
    size.next_multiple_of(PIECE) - size
}

impl Odd {
    fn list(&self) -> Vec<u8> {
        let mut list = b"5:filesl".to_vec();
        let mut total = 0;
        for (path, size, attr) in &self.files {
            list.extend(b"d");
            if !attr.is_empty() {
                list.extend(b"4:attr");
                list.extend(text(attr));
            }
            list.extend(format!("6:lengthi{size}e4:pathl").bytes());
            path.iter().for_each(|part| list.extend(text(part)));
            list.extend(b"e");
            if attr.contains('l') {
                list.extend(b"12:symlink pathl1:ae");
            }
            list.extend(b"e");
            total += size;
        }
        list.extend(b"e4:name");
        list.extend(text(&self.name));
        list.extend(b"12:piece lengthi16384e6:pieces");
        list.extend(text(vec![b'x'; 20 * total.div_ceil(PIECE)]));
        list
    }

    fn tree(&self) -> Vec<u8> {
        #[derive(Default)]
        struct Node {
            size: Option<usize>,
            below: BTreeMap<Vec<u8>, Node>,
        }
        fn write(node: &Node) -> Vec<u8> {
            let mut out = b"d".to_vec();
            if let Some(size) = node.size {
                out.extend(format!("0:d6:lengthi{size}e").bytes());
                if size > 0 {
                    out.extend(b"11:pieces root");
                    out.extend(text([(size % 251 + 1) as u8; 32]));
                }
                out.extend(b"e");
            }
            for (name, node) in &node.below {
                out.extend(text(name));
                out.extend(write(node));
            }
            out.extend(b"e");
            out
        }
        let mut root = Node::default();
        for (path, size, attr) in &self.files {
            if attr.contains('p') {
                continue;
            }
            let mut at = &mut root;
            for part in path {
                at = at.below.entry(part.clone()).or_default();
            }
            at.size = Some(*size);
        }
        [&b"9:file tree"[..], &write(&root)].concat()
    }

    fn torrent(&mut self, kind: usize) -> Vec<u8> {
        let (tree, version) = (self.tree(), &b"12:meta versioni2e"[..]);
        let info = match kind {
            0 => self.list(),
            1 => {
                let name = text(&self.name);
                let last = b"12:piece lengthi16384e";
                [&tree, version, b"4:name", &name, last].concat()
            }
            _ => {
                // In the order of the tree, and each at the start of a piece
                self.files.retain(|file| !file.2.contains('p'));
                self.files.sort();
                self.files.dedup_by(|a, b| a.0 == b.0);
                let count = self.files.len();
                let mut files = Vec::new();
                for (at, file) in self.files.drain(..).enumerate() {
                    let rest = padded(file.1);
                    files.push(file);
                    if rest > 0 && at + 1 < count {
                        let path = vec![b".pad".to_vec(), rest.to_string().into_bytes()];
                        files.push((path, rest, "p"));
                    }
                }
                self.files = files;
                let list = self.list();
                let name = list.windows(6).rposition(|part| part == b"4:name");
                let (files, rest) = list.split_at(name.unwrap());
                [&tree, files, version, rest].concat()
            }
        };
        [b"d4:infod", &info[..], b"ee"].concat()
    }

    /// Nothing about its names is worth a thought.
    fn is_plain(&self) -> bool {
        let is_plain = |part: &Vec<u8>| {
            let Ok(part) = str::from_utf8(part) else {
                return false;
            };
            let marks = |c: char| c.is_control() || "/\\\u{202e}\u{feff}".contains(c);
            let ends = |c: char| c == ' ' || c == '.';
            // Where libtorrent puts padding files, no other file has that name
            !part.is_empty()
                && part.len() < 240
                && part != ".pad"
                && !part.contains(marks)
                && !part.ends_with(ends)
                && !part.starts_with(' ')
        };
        let mut names = BTreeSet::new();
        let mut folders = BTreeSet::new();
        for (path, _, attr) in &self.files {
            let path: Vec<_> = path
                .iter()
                .map(|part| String::from_utf8_lossy(part).to_lowercase())
                .collect();
            for end in 1..path.len() {
                folders.insert(path[..end].join("/"));
            }
            if attr.contains('p') {
                // A name that is taken as well
                folders.insert(path.join("/"));
            } else if !names.insert(path.join("/")) {
                return false;
            }
        }
        let parts = self.files.iter().flat_map(|file| &file.0);
        names.is_disjoint(&folders) && parts.chain([&self.name]).all(is_plain)
    }
}

#[test]
fn odd_torrents() {
    let program = dcbt!();
    let seed = std::env::var("DC_SEED")
        .ok()
        .and_then(|seed| seed.parse().ok());
    let seed = seed.unwrap_or(1);
    run_for(SOON * 4, async move {
        let data = Scratch::new();
        let mut bt = Bare::new(&program, &data, 27431).await;
        let mut chance = Chance(seed);
        let (mut same, mut refused, mut others) = (0, [0, 0], BTreeMap::new());
        let mut wrong: Vec<String> = Vec::new();
        for id in 1..=1500 {
            let files = (0..=chance.below(5)).map(|_| {
                let path = (0..=chance.below(3)).map(|_| chance.part()).collect();
                let attr = *chance.one(&["", "", "", "", "", "p", "x", "h", "l"]);
                (path, chance.size(), attr)
            });
            let mut odd = Odd {
                files: files.collect(),
                name: chance.part(),
            };
            let kind = chance.below(3);
            let torrent = odd.torrent(kind);
            let what = format!("{id} of {seed}: {}", torrent.escape_ascii());
            let ours = match Torrent::parse(torrent.clone()) {
                Ok(ours) => ours,
                Err(why) => {
                    // What dc-bt would have taken is lost for the user
                    let info = &torrent[b"d4:info".len()..torrent.len() - 1];
                    let hash = match kind {
                        1 => digest(&SHA256, info).as_ref()[..20].to_vec(),
                        _ => sha1(info),
                    };
                    let hash = hash.iter().map(|byte| format!("{byte:02x}")).collect();
                    let read = bt.read(id, &(torrent, hash)).await;
                    // libtorrent names one after its hash when nothing is left of
                    // its name
                    if read["torrent"].is_object() && !safe_name(&odd.name).is_empty() {
                        wrong.push(format!("refused, {why:?}: {what}"));
                    }
                    if read["torrent"].is_object() {
                        bt.remove(id, false).await;
                    }
                    refused[0] += 1;
                    continue;
                }
            };
            let hash = ours.info_hash().to_owned();
            let read = bt.read(id, &(torrent, hash)).await;
            if read["unreadable"].is_string() {
                refused[1] += 1;
                continue;
            }
            let read = &read["torrent"];
            assert!(read.is_object(), "{read}: {what}");
            assert_eq!(read["files"], ours.files().len(), "{what}");
            let theirs = list_of(&mut bt, id).await;
            assert_eq!(theirs.len(), ours.files().len(), "{what}");
            let mut differs = false;
            for (file, theirs) in ours.files().zip(&theirs) {
                assert_eq!(file.index as u64, theirs.0, "{what}");
                if (file.size, file.is_padding) != (theirs.2, theirs.3) {
                    let ours = (file.path(), file.size, file.is_padding);
                    wrong.push(format!("{ours:?} is {theirs:?}: {what}"));
                }
                if file.path() != theirs.1 && !file.is_padding {
                    differs = true;
                    let shorter =
                        |path: &str| path.escape_debug().to_string().replace("nnnnnnnnnn", "");
                    others.insert(shorter(&file.path()), shorter(&theirs.1));
                }
            }
            if differs && odd.is_plain() {
                wrong.push(format!("called {theirs:?}: {what}"));
            }
            same += usize::from(!differs);
            bt.remove(id, false).await;
        }
        for (ours, theirs) in &others {
            eprintln!("{ours:?} is {theirs:?}");
        }
        eprintln!(
            "{same} the same, {} files with other names, {refused:?} refused by one",
            others.len()
        );
        assert!(same > 300, "{same}");
        let first: Vec<_> = wrong.iter().take(40).collect();
        assert!(wrong.is_empty(), "{} differences: {first:#?}", wrong.len());
        bt.quit().await;
    });
}
