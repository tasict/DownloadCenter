//! The folders people choose from.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use dcd_compat::text::natural_order;
use dcd_safefs::{Dir, Error};

use super::Files;
use super::nas::{Nas, clean, text};

/// One entry of a list to choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    /// As the account sees it.
    pub path: String,
    /// Its volume takes writes.
    pub writable: bool,
    /// Downloads can go there.
    pub choosable: bool,
    /// The free bytes of its volume, for shared folders.
    pub free: Option<i64>,
}

/// Why there is no such folder, or it cannot be used or made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderError {
    NotFound,
    BadName,
    Exists,
    ReadOnly,
    NotAllowed,
    /// What the system said, for the log of the daemon.
    Failed(String),
}

impl FolderError {
    /// The status of the HTTP answer.
    pub fn status(&self) -> u16 {
        match self {
            FolderError::BadName => 400,
            FolderError::ReadOnly | FolderError::NotAllowed => 403,
            FolderError::NotFound => 404,
            FolderError::Exists => 409,
            FolderError::Failed(_) => 500,
        }
    }

    /// The code programs go by.
    pub fn code(&self) -> &'static str {
        match self {
            FolderError::NotFound => "folder_not_found",
            FolderError::BadName => "bad_name",
            FolderError::Exists => "folder_exists",
            FolderError::ReadOnly => "folder_read_only",
            FolderError::NotAllowed => "folder_not_allowed",
            FolderError::Failed(_) => "failed",
        }
    }
}

/// The message for people, in English; it is the key of its translations.
impl fmt::Display for FolderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            FolderError::NotFound => "Folder not found",
            FolderError::BadName => {
                "A folder name cannot start with . @ # or end with a space or a dot, and cannot contain / \\ | : ? < > * \""
            }
            FolderError::Exists => "A folder with this name already exists",
            FolderError::ReadOnly => "This folder cannot be written to",
            FolderError::NotAllowed => "This folder cannot be used",
            FolderError::Failed(_) => "Cannot create folder",
        })
    }
}

impl Files {
    /// The shared folders, then the one with the homes.
    pub fn shared_folders(&self) -> Vec<Folder> {
        let nas = self.nas();
        let mut shares: Vec<_> = nas.folders.shares.iter().collect();
        shares.sort_by(|a, b| natural_order(&a.name, &b.name));
        let shares = shares.into_iter().map(|share| (&*share.name, &share.path));
        let homes = nas.folders.homes.iter().map(|homes| ("homes", homes));
        let folder = |(name, path): (&str, &PathBuf)| Folder {
            name: name.to_owned(),
            path: name.to_owned(),
            writable: takes_writes(path),
            choosable: nas.usable(path).is_ok(),
            free: Some(free_space(path).unwrap_or(-1)),
        };
        shares.chain(homes).map(folder).collect()
    }

    /// The folders in `folder`, which the account sees as `shown`. Those of the
    /// system and hidden ones are left out, and so are links that lead to
    /// something that is no folder in a share.
    pub fn list_folders(&self, folder: &Path, shown: &str) -> Result<Vec<Folder>, FolderError> {
        let nas = self.nas();
        let entries = fs::read_dir(folder).map_err(|_| FolderError::NotFound)?;
        let shown = shown.trim_matches('/');
        let mut list = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let name = text(entry.file_name());
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if is_hidden(&name) || !(kind.is_dir() || kind.is_symlink()) {
                continue;
            }
            let mut path = entry.path();
            if kind.is_symlink() {
                match fs::canonicalize(&path) {
                    Ok(real) if real.is_dir() && nas.folders.share_of(&real).is_some() => {
                        path = real;
                    }
                    _ => continue,
                }
            }
            let writable = takes_writes(&path);
            list.push(Folder {
                path: format!("{shown}/{name}"),
                name,
                writable,
                choosable: writable,
                free: None,
            });
        }
        list.sort_by(|a, b| natural_order(&a.name, &b.name));
        Ok(list)
    }

    /// Makes a folder in the one the account sees as `parent`, and answers how
    /// it sees the new one. In a home it belongs to whoever's home it is.
    pub fn make_folder(
        &self,
        account: &str,
        parent: &str,
        name: &str,
    ) -> Result<String, FolderError> {
        if !is_good_name(name) {
            return Err(FolderError::BadName);
        }
        let nas = self.nas();
        let parent = parent.trim_matches('/');
        let folder = nas.find(account, parent).ok_or(FolderError::NotFound)?;
        nas.usable(&folder)?;
        let dir = Dir::open(&folder).map_err(|_| FolderError::NotFound)?;
        match dir.mkdir(name, 0o777) {
            Ok((made, true)) => {
                if made.is_new()
                    && let Some((uid, gid)) = nas.owner_of("", true, &folder.join(name))
                {
                    let _ = made.chown(uid, gid);
                }
                Ok(format!("{parent}/{name}"))
            }
            Ok((_, false)) | Err(Error::Link) => Err(FolderError::Exists),
            Err(error) if error.is_taken() => Err(FolderError::Exists),
            Err(error) => Err(FolderError::Failed(error.to_string())),
        }
    }

    /// Whether downloads can go to a folder: it takes writes, and is not the one
    /// that holds the homes.
    pub fn usable(&self, folder: &Path) -> Result<(), FolderError> {
        self.nas().usable(folder)
    }

    /// Whether the volume of a folder takes writes.
    pub fn is_writable(&self, folder: &Path) -> bool {
        takes_writes(folder)
    }

    /// Whether a folder is the top of a volume that no share holds: only the
    /// system puts anything there.
    pub fn is_volume(&self, folder: &Path) -> bool {
        self.nas().is_volume(folder)
    }

    /// Whether regular users can write to a folder: the homes and Public.
    pub fn is_user_tree(&self, folder: &Path) -> bool {
        self.nas().is_user_tree(folder)
    }
}

impl Nas {
    fn usable(&self, folder: &Path) -> Result<(), FolderError> {
        if !takes_writes(folder) {
            Err(FolderError::ReadOnly)
        } else if self.folders.homes.as_ref() == Some(&clean(folder)) {
            Err(FolderError::NotAllowed)
        } else {
            Ok(())
        }
    }
}

/// dcd may write everywhere, so this only says no on a volume that cannot be
/// written to, or for what is not there.
fn takes_writes(folder: &Path) -> bool {
    Dir::open_real(folder).is_ok_and(|dir| dir.takes_writes())
}

pub(super) fn free_space(folder: &Path) -> Option<i64> {
    let mut folders = folder.ancestors().filter(|at| at.parent().is_some());
    let there = folders.find_map(|at| Dir::open_real(at).ok())?;
    there
        .free_space()
        .ok()
        .map(|free| i64::try_from(free).unwrap_or(i64::MAX))
}

/// Of the system, or hidden.
pub(super) fn is_hidden(name: &str) -> bool {
    name.starts_with(['.', '@', '#']) || name.starts_with("Network Recycle Bin")
}

/// A name for a new folder that every system that uses the shares can show, and
/// that the lists above do not leave out.
pub(super) fn is_good_name(name: &str) -> bool {
    let bad = |c: char| c < ' ' || c == '\x7f' || "/\\|:?<>*\"".contains(c);
    !name.is_empty()
        && name.len() <= 255
        && !is_hidden(name)
        && !name.ends_with([' ', '.'])
        && !name.contains(bad)
}
