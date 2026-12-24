//! Which files of a torrent are downloaded, and lists of trackers.

use std::collections::{BTreeMap, HashSet};

use dcd_store::FileRow;

use crate::error::Error;
use crate::priority::Priorities;

/// A file of a torrent, as far as it matters here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    pub index: i64,
    pub path: &'a str,
    pub size: i64,
    pub pad: bool,
    /// The hash of its content, of version 2 torrents.
    pub root: Option<&'a [u8]>,
}

/// The files that were asked for and exist. `None` stands for all of them,
/// which is also what an empty choice means.
pub fn valid(select: Option<&[i64]>, files: &[Entry<'_>]) -> Option<Vec<i64>> {
    let real: HashSet<i64> = files.iter().filter(|f| !f.pad).map(|f| f.index).collect();
    let kept: Vec<i64> = select?
        .iter()
        .copied()
        .filter(|index| real.contains(index))
        .collect();
    (!kept.is_empty() && kept.len() != real.len()).then_some(kept)
}

/// The size of the chosen files, without what only fills up pieces.
pub fn size(select: Option<&[i64]>, files: &[Entry<'_>]) -> i64 {
    let chosen: Option<HashSet<i64>> = select.map(|select| select.iter().copied().collect());
    files
        .iter()
        .filter(|file| !file.pad)
        .filter(|file| {
            chosen
                .as_ref()
                .is_none_or(|chosen| chosen.contains(&file.index))
        })
        .map(|file| file.size)
        .sum()
}

/// Whether two torrents carry the same files, so that one can be downloaded
/// in place of the other.
pub fn same_files(a: &[Entry<'_>], b: &[Entry<'_>]) -> bool {
    let same = |(a, b): (&Entry<'_>, &Entry<'_>)| {
        let roots = a.root.zip(b.root).is_none_or(|(a, b)| a == b);
        a.path == b.path && a.size == b.size && roots
    };
    let real = |files: &'_ [Entry<'_>]| files.iter().filter(|f| !f.pad).count();
    real(a) == real(b)
        && a.iter()
            .filter(|f| !f.pad)
            .zip(b.iter().filter(|f| !f.pad))
            .all(same)
}

/// The files a user chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub select: Vec<i64>,
    pub all: bool,
    pub priorities: Priorities,
}

impl Choice {
    /// The priority of a file, 0 when it is not chosen.
    pub fn priority(&self, index: i64) -> i64 {
        self.priorities
            .get(&index.to_string())
            .copied()
            .unwrap_or(0)
    }
}

/// Applies new priorities (0 to skip a file) to the files of a task; a file
/// that is not mentioned keeps its own.
pub(crate) fn choose(files: &[FileRow], wanted: &BTreeMap<i64, i64>) -> Result<Choice, Error> {
    let mut select = Vec::new();
    let mut priorities = Priorities::new();
    for file in files {
        let priority = wanted.get(&file.index).copied().unwrap_or(file.priority);
        if priority > 0 {
            select.push(file.index);
            priorities.insert(file.index.to_string(), priority.min(7));
        }
    }
    if select.is_empty() {
        return Err(Error::NothingSelected);
    }
    Ok(Choice {
        all: select.len() == files.len(),
        select,
        priorities,
    })
}

/// The entries of the lists without blanks around them, each once.
pub fn union<'a>(lists: impl IntoIterator<Item = &'a [String]>) -> Vec<String> {
    let mut seen = HashSet::new();
    let entries = lists.into_iter().flatten().map(|entry| entry.trim());
    entries
        .filter(|entry| !entry.is_empty() && seen.insert(*entry))
        .map(str::to_owned)
        .collect()
}

/// What of the list is not among what one has, each entry once.
pub fn missing(list: &[String], have: &[String]) -> Vec<String> {
    let mut seen: HashSet<&str> = have.iter().map(String::as_str).collect();
    list.iter()
        .filter(|entry| seen.insert(entry))
        .cloned()
        .collect()
}
