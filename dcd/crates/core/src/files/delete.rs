//! Deleting files one by one, in folders others can change.

use std::collections::BTreeSet;
use std::fs::File;
use std::path::{Path, PathBuf};

use dcd_safefs::{Access, Create, Dir, Error, Kind, Result, Stat};

use super::moment;

/// Deletes the files at these paths below an open folder, those that `may` is
/// true for, and then the folders on the way to them as far as that left them
/// empty. Whatever else is there stays, links are not followed, and what cannot
/// be deleted is left.
///
/// Files of one folder next to each other are deleted without opening it again.
pub(super) fn delete_files<'a>(
    base: &Dir,
    paths: impl Iterator<Item = &'a Path>,
    may: &dyn Fn(&Path, &Stat) -> bool,
    go_on: &dyn Fn() -> bool,
) {
    let mut folders = BTreeSet::new();
    let mut below = Below::new(base);
    for path in paths {
        moment();
        if !go_on() {
            return;
        }
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            continue;
        };
        let above = folder.ancestors();
        for folder in above.take_while(|folder| !folder.as_os_str().is_empty()) {
            if !folders.insert(folder) {
                break;
            }
        }
        if let Some(dir) = below.open(folder)
            && let Ok(st) = dir.lstat(name)
            && st.kind == Kind::File
            && may(path, &st)
        {
            let _ = dir.remove_file_if(name, st.id);
        }
    }
    // A folder comes after the one it is in
    for folder in folders.into_iter().rev() {
        moment();
        if let (Some(above), Some(name)) = (folder.parent(), folder.file_name())
            && let Some(dir) = below.open(above)
        {
            let _ = dir.remove_empty(name);
        }
    }
}

/// The folder below another that was opened last.
pub(super) struct Below<'a> {
    base: &'a Dir,
    path: PathBuf,
    /// `None`: it cannot be opened.
    dir: Option<Dir>,
}

impl<'a> Below<'a> {
    pub fn new(base: &'a Dir) -> Below<'a> {
        Below {
            base,
            path: PathBuf::new(),
            dir: None,
        }
    }

    pub fn open(&mut self, folder: &Path) -> Option<&Dir> {
        if folder.as_os_str().is_empty() {
            return Some(self.base);
        }
        if self.path != folder {
            self.path = folder.to_owned();
            self.dir = self.base.walk(folder).ok();
        }
        self.dir.as_ref()
    }

    pub fn lstat(&mut self, path: &Path) -> Option<Stat> {
        let (folder, name) = (path.parent()?, path.file_name()?);
        self.open(folder)?.lstat(name).ok()
    }

    /// Whether the engine can read a file that is not its own. No, when that
    /// cannot be told.
    pub fn is_open_to_all(&mut self, path: &Path) -> bool {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return false;
        };
        let folder = self.open(folder);
        folder.is_some_and(|folder| folder.is_open_to_all(name).unwrap_or(false))
    }

    /// Opens a file to read it.
    pub fn file(&mut self, path: &Path) -> Result<File> {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(Error::Name);
        };
        let again;
        let dir = match self.open(folder) {
            Some(dir) => dir,
            // To know why not
            None => {
                again = self.base.walk(folder)?;
                &again
            }
        };
        dir.open_file(name, Access::Read, Create::Never)
    }
}
