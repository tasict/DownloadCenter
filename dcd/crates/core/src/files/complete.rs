//! Files of the user that a torrent goes on from, but that an engine which is
//! not root cannot write to. It gets a copy of those that lack something, and
//! what the copy has in the end is written into the user's file.
//!
//! Only into the very file that was copied, and only while nobody else has
//! changed it. Before anything is written the notes of the task say so: when that
//! is cut off, the file has changed by our own hand, and is gone on with.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

use dcd_safefs::{Access, Create, Dir, Error, Snapshot};
use serde::{Deserialize, Serialize};

use super::delete::Below;
use super::handing::{self, Noted};
use super::torrent::under;
use super::{Subject, moment};

const NOTE: &str = "completing";
const BLOCK: usize = 1 << 20;

/// The files of the user there are copies of, by their paths in the torrent.
/// Also when there are none: then all that is in the private folder under a name
/// of the user's as well was complete.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Copied(BTreeMap<String, Original>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Original {
    file: Noted,
    generation: Option<u32>,
    /// It is being written to.
    begun: bool,
}

impl Copied {
    pub fn read(subject: &Subject<'_>) -> Copied {
        Copied::noted(subject).unwrap_or_default()
    }

    /// `None` when it was not this version that took the files over.
    pub fn noted(subject: &Subject<'_>) -> Option<Copied> {
        handing::read(subject, NOTE)
    }

    /// Whether this one is a copy, or was to become one.
    pub fn names(&self, path: &Path) -> bool {
        path.to_str().is_some_and(|path| self.0.contains_key(path))
    }

    fn write(&self, subject: &Subject<'_>) -> Result<(), Error> {
        handing::write(subject, NOTE, self)
    }

    /// Whether the copy at this path is of the user's file as it is now.
    pub fn has(&self, path: &Path, now: &Snapshot) -> bool {
        let known = path.to_str().and_then(|path| self.0.get(path));
        known.is_some_and(|known| known.is(now) && !known.begun)
    }

    /// Writes down that these are going to be copied.
    pub fn add(mut self, subject: &Subject<'_>, files: &[(&Path, &Snapshot)]) -> Result<(), Error> {
        for (path, now) in files {
            let original = Original {
                file: handing::file(now),
                generation: now.generation,
                begun: false,
            };
            self.0.insert(super::nas::text(path), original);
        }
        self.write(subject)
    }

    pub fn forget(subject: &Subject<'_>) -> Result<(), Error> {
        match Copied::read(subject).0.is_empty() {
            true => Ok(()),
            false => Copied::default().write(subject),
        }
    }
}

impl Original {
    fn is(&self, now: &Snapshot) -> bool {
        let is_same = match self.begun {
            // By inode only: the rest is what was written
            true => handing::file(now).0 == self.file.0,
            false => handing::file(now) == self.file,
        };
        is_same && now.generation == self.generation
    }
}

/// Completes the files of the user whose copies in the private folder `from` are
/// among the `complete`. The top folder, or the only file, is called `root` in
/// the folder `to`, and `top` in the private one if that is not its own name.
/// Only those that could not get a name there, `left`. Tells how many there were.
pub(super) fn complete(
    subject: &Subject<'_>,
    complete: &HashSet<&str>,
    (from, top): (&Dir, Option<&str>),
    (to, root): (&Dir, &str),
    left: &[String],
) -> Result<usize, Error> {
    let mut copied = Copied::read(subject);
    let paths = copied.0.keys().filter(|path| complete.contains(&***path));
    let paths = Vec::from_iter(paths.cloned());
    let (mut copies, mut there) = (Below::new(from), Below::new(to));
    let mut count = 0;
    for path in paths {
        moment();
        let at = under(Some(root), Path::new(&path));
        if !left.iter().any(|left| Path::new(left) == at) {
            // It is gone, so the copy has got its name
            copied.0.remove(&path);
            continue;
        }
        let copy = copies.file(&under(top, Path::new(&path)))?;
        let theirs = match (
            there.open(at.parent().unwrap_or(Path::new(""))),
            at.file_name(),
        ) {
            (Some(folder), Some(name)) => folder
                .open_file(name, Access::ReadWrite, Create::Never)
                .ok(),
            _ => None,
        };
        let copy_of = Snapshot::of(&copy)?.stat;
        if copy_of.uid != subject.engine {
            // Copies are the engine's. This is not one, and what is in it is not
            // for the user to read
            return Err(Error::Owner);
        }
        let size = copy_of.size;
        let is_it = |file: &File| {
            let now = Snapshot::of(file);
            now.is_ok_and(|now| now.stat.size <= size && copied.0[&path].is(&now))
        };
        match theirs.filter(is_it) {
            Some(theirs) => {
                fill(subject, &mut copied, &path, &copy, &theirs)?;
                count += 1;
            }
            None => dcd_logs::log!(
                "{}: a file at its destination that was not complete has changed since, and stays as it is",
                subject.task.hash
            ),
        }
        moment();
        copied.0.remove(&path);
        copied.write(subject)?;
    }
    Ok(count)
}

/// Writes into `theirs` what is different in the copy.
fn fill(
    subject: &Subject<'_>,
    copied: &mut Copied,
    path: &str,
    copy: &File,
    theirs: &File,
) -> Result<(), Error> {
    let (mut wanted, mut found) = (vec![0; BLOCK], vec![0; BLOCK]);
    let mut at = 0;
    loop {
        if (subject.stopping)() {
            return Err(Error::Stopped);
        }
        let length = read(copy, &mut wanted, at)?;
        if length == 0 {
            break;
        }
        let there = read(theirs, &mut found[..length], at)?;
        if wanted[..length] != found[..there] {
            if let Some(original) = copied.0.get_mut(path)
                && !original.begun
            {
                original.begun = true;
                copied.write(subject)?;
            }
            moment();
            theirs.write_all_at(&wanted[..length], at)?;
        }
        at += length as u64;
    }
    Ok(theirs.sync_all()?)
}

/// As much as there is, up to a whole block.
fn read(file: &File, block: &mut [u8], at: u64) -> io::Result<usize> {
    let mut length = 0;
    while length < block.len() {
        match file.read_at(&mut block[length..], at + length as u64) {
            Ok(0) => break,
            Ok(more) => length += more,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(length)
}
