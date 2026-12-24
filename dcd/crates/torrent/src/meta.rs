//! The content of a `.torrent` file.

use std::borrow::Cow;
use std::fmt;

use dcd_compat::encoding::hex;
use dcd_compat::text::{lossy, trim};
use ring::digest;

use crate::bencode::{self, Value};
use crate::name::safe_name;

/// The most a `.torrent` file can have: that of a magnet link is made from an
/// info dictionary of up to 30 MiB.
pub const MAX_SIZE: usize = 32 << 20;

/// The most one can have that a user brings, or that is fetched for one.
pub const MAX_GIVEN: usize = 16 << 20;

/// Longer than this all paths of a torrent together are not collected or sent.
/// An engine names the files when it has them.
pub const LONGEST_PATHS: u64 = 64 << 20;

/// The file is no torrent, or one that cannot be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidTorrent;

impl fmt::Display for InvalidTorrent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("torrent: invalid format")
    }
}

impl std::error::Error for InvalidTorrent {}

/// A parsed `.torrent` file. It keeps the file and, for what there can be
/// many of, only the places in it, so that it never needs much more memory
/// than the file; texts are made when they are asked for.
#[derive(Clone, Debug)]
pub struct Torrent {
    data: Vec<u8>,
    info_hash: String,
    info_hash_v2: Option<String>,
    name: String,
    comment: String,
    size: i64,
    piece_length: i64,
    private: bool,
    /// The string of the SHA-1 hashes.
    pieces: Option<u32>,
    /// The strings of the trackers and web seeds.
    trackers: Vec<u32>,
    web_seeds: Vec<u32>,
    files: Files,
}

/// Where the files are in the text. There can be one for every two bytes of
/// it, so their sizes and paths are read when they are asked for.
#[derive(Clone, Debug)]
enum Files {
    /// One file, named like the torrent.
    Single,
    /// The dictionaries in a v1 list.
    List(Vec<u32>),
    /// The names in a v2 tree.
    Tree {
        files: Vec<Node>,
        /// The first one is the root, which has no name of its own.
        folders: Vec<Node>,
        /// Its one file is named like the torrent.
        single: bool,
    },
}

/// A name in a tree, which is a key, and the folder it is in.
#[derive(Clone, Copy, Debug)]
struct Node {
    name: u32,
    parent: u32,
}

impl Torrent {
    /// Parses a `.torrent` file of up to [`MAX_SIZE`] bytes.
    ///
    /// All of the outer dictionary has to be right, also what is not used:
    /// another program could read a broken file in another way. What is
    /// behind it does not matter.
    pub fn parse(data: impl Into<Vec<u8>>) -> Result<Torrent, InvalidTorrent> {
        let data = data.into();
        if data.len() > MAX_SIZE {
            return Err(InvalidTorrent);
        }
        bencode::check(&data).ok_or(InvalidTorrent)?;
        read(Value::new(&data, 0))
            .map(|torrent| Torrent { data, ..torrent })
            .ok_or(InvalidTorrent)
    }

    /// The file itself.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The file itself, when nothing else is needed any more.
    pub fn into_data(self) -> Vec<u8> {
        self.data
    }

    /// The info hash: 40 hexadecimal digits in lower case. That of a torrent
    /// which is only v2 is the start of its v2 hash.
    pub fn info_hash(&self) -> &str {
        &self.info_hash
    }

    /// The v2 info hash, 64 digits.
    pub fn info_hash_v2(&self) -> Option<&str> {
        self.info_hash_v2.as_deref()
    }

    /// The name, usable for a file or folder; never empty.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The comment, as it was written.
    pub fn comment(&self) -> &str {
        &self.comment
    }

    /// The size of all files except those for padding. Not checked: a sum of
    /// sizes that make no sense makes none either.
    pub fn size(&self) -> i64 {
        self.size
    }

    /// The length of a piece; 0 when the file does not say it.
    pub fn piece_length(&self) -> i64 {
        self.piece_length
    }

    /// The SHA-1 hashes of the pieces, 20 bytes each. A torrent that is only v2
    /// has none; nobody has counted them.
    pub fn pieces(&self) -> Option<&[u8]> {
        self.pieces.map(|at| self.string(at))
    }

    /// Whether only its own trackers may be asked for peers.
    pub fn is_private(&self) -> bool {
        self.private
    }

    /// Whether the files are in a folder named like the torrent.
    pub fn is_folder(&self) -> bool {
        !matches!(self.files, Files::Single | Files::Tree { single: true, .. })
    }

    /// The trackers, those in tiers first, each once.
    pub fn trackers(&self) -> impl ExactSizeIterator<Item = Cow<'_, str>> {
        self.trackers.iter().map(|at| lossy(trim(self.string(*at))))
    }

    /// The addresses of web seeds.
    pub fn web_seeds(&self) -> impl ExactSizeIterator<Item = Cow<'_, str>> {
        self.web_seeds.iter().map(|at| lossy(self.string(*at)))
    }

    /// The files; there is at least one.
    pub fn files(&self) -> impl ExactSizeIterator<Item = File<'_>> {
        let count = match &self.files {
            Files::Single => 1,
            Files::List(files) => files.len(),
            Files::Tree { files, .. } => files.len(),
        };
        (0..count).map(|index| self.file(index))
    }

    fn file(&self, index: usize) -> File<'_> {
        let mut file = File {
            index,
            size: self.size,
            is_padding: false,
            torrent: self,
            place: Place::Root,
        };
        match &self.files {
            Files::Single => {}
            Files::List(files) => {
                let entry = self.value(files[index]);
                (file.size, file.is_padding) = self.size_in_list(entry);
                file.place = path_in_list(entry).map_or(Place::Root, Place::List);
            }
            Files::Tree { files, single, .. } => {
                file.size = size_in_tree(self.value(files[index].name));
                file.place = Place::Tree(files[index], *single);
            }
        }
        file
    }

    /// How long the paths of all files are together, about. The name of the
    /// torrent is part of every path but only once in the file, so a small
    /// file can have a list that does not fit into the memory: to be compared
    /// with [`LONGEST_PATHS`] before they are collected.
    pub fn paths_length(&self) -> u64 {
        let length = |at: u32| self.string(at).len() as u64 + 1;
        let root = self.name.len() as u64;
        match &self.files {
            Files::Single => root,
            Files::List(files) => {
                let paths = files.iter().map(|file| path_in_list(self.value(*file)));
                let parts = paths.flatten().flat_map(Value::entries);
                let parts: u64 = parts.map(|part| part.bytes().len() as u64 + 1).sum();
                root * files.len() as u64 + parts
            }
            Files::Tree { files, folders, .. } => {
                // A folder comes after the one it is in
                let mut lengths = vec![root; folders.len()];
                for (i, folder) in folders.iter().enumerate().skip(1) {
                    lengths[i] = lengths[folder.parent as usize] + length(folder.name);
                }
                let paths = files.iter();
                let paths = paths.map(|file| lengths[file.parent as usize] + length(file.name));
                paths.sum()
            }
        }
    }

    /// The size of a file in a list, and whether it is only for padding. Before
    /// there was an attribute for that some programs said it with a name.
    fn size_in_list(&self, file: Value<'_>) -> (i64, bool) {
        const NAME: &str = "_____padding_file_";
        let [attributes] = find(file, [b"attr"]);
        let is_padding = |part: Value<'_>| {
            let mut parts = part.bytes().windows(NAME.len());
            parts.any(|part| part == NAME.as_bytes())
        };
        let mut path = path_in_list(file).into_iter().flat_map(Value::entries);
        // With version 2 the names are those of a tree, where they are only names
        let by_name =
            self.info_hash_v2.is_none() && (self.name.contains(NAME) || path.any(is_padding));
        (size(file), bytes(attributes).contains(&b'p') || by_name)
    }

    fn value(&self, at: u32) -> Value<'_> {
        Value::new(&self.data, at as usize)
    }

    fn string(&self, at: u32) -> &[u8] {
        self.value(at).bytes()
    }
}

/// A file of a torrent.
#[derive(Clone, Copy, Debug)]
pub struct File<'a> {
    /// Its place in the list, padding files included; engines use it.
    pub index: usize,
    /// Its size; not checked.
    pub size: i64,
    /// Whether it only fills up the piece of the file before it (BEP 47).
    pub is_padding: bool,
    torrent: &'a Torrent,
    place: Place<'a>,
}

#[derive(Clone, Copy, Debug)]
enum Place<'a> {
    Root,
    /// The parts of the path.
    List(Value<'a>),
    /// The name, and whether it is that of the torrent.
    Tree(Node, bool),
}

impl File<'_> {
    /// The path, with the name of the torrent in front when that is a folder.
    /// Every part is usable as a name.
    pub fn path(&self) -> String {
        let mut path = self.torrent.name.clone();
        let mut add = |part: &[u8]| {
            let part = safe_name(part);
            if !part.is_empty() {
                path.push('/');
                path.push_str(&part);
            }
        };
        match (&self.place, &self.torrent.files) {
            (Place::List(parts), _) => parts.entries().for_each(|part| add(part.bytes())),
            (Place::Tree(file, false), Files::Tree { folders, .. }) => {
                let names = way(*file, folders);
                names.iter().for_each(|at| add(self.torrent.string(*at)));
            }
            (Place::Tree(file, true), _) => return safe_name(self.torrent.string(file.name)),
            _ => {}
        }
        path
    }

    /// The root hash of the file's pieces in a v2 torrent, in hexadecimal.
    pub fn pieces_root(&self) -> Option<String> {
        let Place::Tree(file, _) = self.place else {
            return None;
        };
        let [root] = find(leaf(self.torrent.value(file.name))?, [b"pieces root"]);
        root?.string().map(hex)
    }
}

/// A link has no contents, whatever it says.
fn size(file: Value<'_>) -> i64 {
    let [length, attributes] = find(file, [b"length", b"attr"]);
    match bytes(attributes).contains(&b'l') {
        true => 0,
        false => number(length),
    }
}

fn path_in_list(file: Value<'_>) -> Option<Value<'_>> {
    let [path, path_utf8] = find(file, [b"path", b"path.utf-8"]);
    // An empty list counts as none
    path_utf8
        .filter(|path| path.entries().next().is_some())
        .or(path)
}

fn size_in_tree(name: Value<'_>) -> i64 {
    leaf(name).map_or(0, size)
}

/// What a tree says about the file of that name: it is the member without a
/// name in the value that follows.
fn leaf(name: Value<'_>) -> Option<Value<'_>> {
    let [leaf] = find(name.other(name.end() as u32), [b""]);
    leaf.filter(|leaf| leaf.is_dictionary())
}

/// The names from the root of a tree to a file.
fn way(file: Node, folders: &[Node]) -> Vec<u32> {
    let mut names = vec![file.name];
    let mut folder = file.parent as usize;
    while folder > 0 {
        names.push(folders[folder].name);
        folder = folders[folder].parent as usize;
    }
    names.reverse();
    names
}

/// The members of a file tree and of everything in it, in the order of the
/// text, so that the text is walked only once however deep it is.
struct Tree<'a> {
    text: Value<'a>,
    members: Vec<Member>,
}

struct Member {
    /// The place of the key.
    name: u32,
    /// The member after this one and all that is in it.
    next: u32,
}

impl<'a> Tree<'a> {
    fn new(tree: Value<'a>) -> Tree<'a> {
        let mut members: Vec<Member> = Vec::new();
        let mut open = Vec::new();
        let mut at = tree.place() + 1;
        loop {
            let key = tree.other(at);
            if key.string().is_none() {
                // The end of a dictionary
                let Some(closed) = open.pop() else {
                    break;
                };
                let next = members.len() as u32;
                let closed: &mut Member = &mut members[closed];
                closed.next = next;
                at += 1;
                continue;
            }
            let value = tree.other(key.end() as u32);
            let next = members.len() as u32 + 1;
            members.push(Member { name: at, next });
            at = if value.is_dictionary() {
                open.push(members.len() - 1);
                value.place() + 1
            } else {
                value.end() as u32
            };
        }
        Tree {
            text: tree,
            members,
        }
    }

    fn key(&self, member: u32) -> Value<'a> {
        self.text.other(self.members[member as usize].name)
    }

    /// The members from one to another, without those inside them.
    fn level(&self, from: u32, to: u32) -> impl Iterator<Item = u32> {
        let mut member = from;
        std::iter::from_fn(move || {
            let this = (member < to).then_some(member)?;
            member = self.members[this as usize].next;
            Some(this)
        })
    }

    /// The files and the folders they are in.
    fn files(&self) -> (Vec<Node>, Vec<Node>) {
        let root = Node { name: 0, parent: 0 };
        let mut found = (Vec::new(), vec![root]);
        self.walk(0, self.members.len() as u32, 0, &mut found);
        found
    }

    /// Goes through a folder in the order of the names. Bencoding does not go
    /// deeper than 64 levels, so neither does this.
    fn walk(&self, from: u32, to: u32, parent: u32, found: &mut (Vec<Node>, Vec<Node>)) {
        let mut names: Vec<_> = self.level(from, to).collect();
        names.sort_unstable_by(|a, b| {
            let order = self.key(*a).bytes().cmp(self.key(*b).bytes());
            order.then(a.cmp(b))
        });
        for (i, member) in names.iter().enumerate() {
            let key = self.key(*member);
            let next = names.get(i + 1).map(|next| self.key(*next).bytes());
            // Of two with the same name the last one counts
            if next == Some(key.bytes()) || !self.text.other(key.end() as u32).is_dictionary() {
                continue;
            }
            let node = Node {
                name: key.place(),
                parent,
            };
            let end = self.members[*member as usize].next;
            // What has no name inside a file says what the file is
            let inside = self.level(member + 1, end);
            let leaf = inside
                .filter(|inner| self.key(*inner).bytes().is_empty())
                .last();
            let leaf = leaf.map(|leaf| self.text.other(self.key(leaf).end() as u32));
            if leaf.is_some_and(Value::is_dictionary) && !key.bytes().is_empty() {
                found.0.push(node);
            } else {
                found.1.push(node);
                let folder = found.1.len() as u32 - 1;
                self.walk(member + 1, end, folder, found);
            }
        }
    }
}

/// The values of these keys.
fn find<'a, const N: usize>(dictionary: Value<'a>, keys: [&[u8]; N]) -> [Option<Value<'a>>; N] {
    let mut found = [None; N];
    for (key, value) in dictionary.members() {
        if let Some(i) = keys.iter().position(|known| *known == key.bytes()) {
            found[i] = Some(value);
        }
    }
    found
}

fn bytes(value: Option<Value<'_>>) -> &[u8] {
    value.map(Value::bytes).unwrap_or_default()
}

fn number(value: Option<Value<'_>>) -> i64 {
    value.and_then(Value::number).unwrap_or_default()
}

/// The first of two texts that is not empty.
fn either<'a>(first: Option<Value<'a>>, second: Option<Value<'a>>) -> &'a [u8] {
    match bytes(first) {
        b"" => bytes(second),
        text => text,
    }
}

/// Reads the outer dictionary of a checked text.
fn read(root: Value<'_>) -> Option<Torrent> {
    // With two of them another program could take the other one, and with it
    // another info hash
    let mut infos = root.members().filter(|(key, _)| key.bytes() == b"info");
    let (Some((_, info)), None) = (infos.next(), infos.next()) else {
        return None;
    };
    if !info.is_dictionary() {
        return None;
    }
    let [comment, comment_utf8, announce, tiers, urls] = find(
        root,
        [
            b"comment",
            b"comment.utf-8",
            b"announce",
            b"announce-list",
            b"url-list",
        ],
    );
    let [
        name,
        name_utf8,
        piece_length,
        pieces,
        private,
        version,
        length,
        list,
        tree,
    ] = find(
        info,
        [
            b"name",
            b"name.utf-8",
            b"piece length",
            b"pieces",
            b"private",
            b"meta version",
            b"length",
            b"files",
            b"file tree",
        ],
    );
    let name = safe_name(either(name_utf8, name));
    if name.is_empty() {
        return None;
    }

    let info = info.raw();
    let sha256 = |text| hex(digest::digest(&digest::SHA256, text).as_ref());
    let info_hash_v2 = (number(version) == 2).then(|| sha256(info));
    let info_hash = match &info_hash_v2 {
        Some(hash) if pieces.is_none() => hash[..40].to_owned(),
        _ => hex(digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, info).as_ref()),
    };

    let mut torrent = Torrent {
        data: Vec::new(),
        info_hash,
        info_hash_v2,
        name,
        comment: lossy(either(comment_utf8, comment)).into_owned(),
        size: number(length),
        piece_length: number(piece_length),
        pieces: pieces
            .filter(|pieces| pieces.string().is_some())
            .map(Value::place),
        private: number(private) == 1,
        trackers: trackers(tiers, announce),
        web_seeds: web_seeds(urls),
        files: Files::Single,
    };
    if let Some(list) = list.filter(|list| list.is_list()) {
        let entries = || list.entries().filter(|file| file.is_dictionary());
        // Counted first: a list that grows needs half as much again
        let mut files = Vec::with_capacity(entries().count());
        files.extend(entries().map(Value::place));
        let sizes = entries().map(|file| torrent.size_in_list(file));
        let sizes = sizes.filter(|(_, padding)| !padding);
        torrent.size = sum(sizes.map(|(size, _)| size));
        torrent.files = Files::List(files);
    } else if let Some(tree) = tree.filter(|tree| tree.is_dictionary() && length.is_none()) {
        let (files, folders) = Tree::new(tree).files();
        let single = match files.as_slice() {
            // Without a folder it is alone, whatever the torrent is called
            [file] => file.parent == 0,
            _ => false,
        };
        torrent.size = sum(files.iter().map(|file| size_in_tree(root.other(file.name))));
        torrent.files = Files::Tree {
            files,
            folders,
            single,
        };
    }
    let empty = match &torrent.files {
        Files::Single => false,
        Files::List(files) => files.is_empty(),
        Files::Tree { files, .. } => files.is_empty(),
    };
    (!empty).then_some(torrent)
}

/// Sizes that make no sense may give a sum that makes none.
fn sum(sizes: impl Iterator<Item = i64>) -> i64 {
    sizes.fold(0, i64::wrapping_add)
}

/// The places of the trackers, each address once and where it came first.
fn trackers(tiers: Option<Value<'_>>, announce: Option<Value<'_>>) -> Vec<u32> {
    let lists = tiers.into_iter().flat_map(Value::entries);
    let all = lists.flat_map(Value::entries).chain(announce);
    let all = all.filter(|url| !trim(url.bytes()).is_empty());
    let all: Vec<_> = all.map(Value::place).collect();
    let Some(text) = announce.or(tiers) else {
        return all;
    };
    let url = |i: u32| trim(text.other(all[i as usize]).bytes());
    let mut order: Vec<_> = (0..all.len() as u32).collect();
    order.sort_unstable_by(|a, b| url(*a).cmp(url(*b)).then(a.cmp(b)));
    order.dedup_by(|b, a| url(*b) == url(*a));
    order.sort_unstable();
    order.iter().map(|i| all[*i as usize]).collect()
}

fn web_seeds(urls: Option<Value<'_>>) -> Vec<u32> {
    let Some(urls) = urls else {
        return Vec::new();
    };
    if urls.string().is_some() {
        return vec![urls.place()];
    }
    let entries = urls.entries().filter(|url| !url.bytes().is_empty());
    entries.map(Value::place).collect()
}
