//! What the official package has of incomplete tasks:
//! `<share>/@DownloadStationTempFiles/<account>/<name>.<hash>`. Users can write
//! to a share, so what looks like it need not be the package's.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use dcd_safefs::{Dir, Kind, Result, Stat};

const FOLDER: &str = "@DownloadStationTempFiles";

/// Finds the folders of tasks. Every share is searched once.
pub(crate) struct TempFolders {
    wanted: HashSet<String>,
    searched: HashMap<PathBuf, HashMap<String, Vec<Found>>>,
}

struct Found {
    path: PathBuf,
    uid: u32,
}

impl TempFolders {
    pub fn new(wanted: HashSet<String>) -> TempFolders {
        TempFolders {
            wanted,
            searched: HashMap::new(),
        }
    }

    /// The folder of a task, `None` when nobody can say which it is. `owner` is
    /// the account of the task.
    pub fn of(&mut self, share: &Path, hash: &str, owner: Option<u32>) -> Option<PathBuf> {
        if !self.searched.contains_key(share) {
            let mut found = HashMap::new();
            // What cannot be read is not there
            let _ = search(share, &self.wanted, &mut found);
            self.searched.insert(share.to_owned(), found);
        }
        let folders = self.searched.get(share)?.get(hash)?;
        let mut good = folders.iter().filter(|found| is_own(found.uid, owner));
        let folder = good.next()?;
        good.next().is_none().then(|| folder.path.clone())
    }
}

fn search(
    share: &Path,
    wanted: &HashSet<String>,
    found: &mut HashMap<String, Vec<Found>>,
) -> Result<()> {
    let folder = Dir::open(share)?.sub(FOLDER)?;
    for account in folder.entries()? {
        let Ok(account) = folder.sub(account?) else {
            continue;
        };
        for name in account.entries()?.flatten() {
            let hash = name.to_str().and_then(|name| name.rsplit_once('.'));
            let Some((_, hash)) = hash.filter(|(_, hash)| wanted.contains(*hash)) else {
                continue;
            };
            if let Ok(about) = account.lstat(&name)
                && about.kind == Kind::Dir
            {
                found.entry(hash.to_owned()).or_default().push(Found {
                    path: account.path().join(&name),
                    uid: about.uid,
                });
            }
        }
    }
    Ok(())
}

/// The file a download over HTTP or FTP goes on with, the first by name. Without
/// one there is nothing to go on with.
pub(crate) fn begun_file(folder: &Path, owner: Option<u32>) -> Option<String> {
    let folder = Dir::open(folder).ok()?;
    let is_good =
        |about: Stat| about.kind == Kind::File && about.links == 1 && is_own(about.uid, owner);
    let names = folder.entries().ok()?.flatten();
    names
        .filter_map(|name| name.into_string().ok())
        .filter(|name| !name.starts_with('.') && folder.lstat(name).is_ok_and(is_good))
        .min()
}

/// The official package writes as root.
fn is_own(uid: u32, owner: Option<u32>) -> bool {
    uid == 0 || Some(uid) == owner
}
