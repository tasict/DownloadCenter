//! Where the official package keeps its tasks: a folder at the top of each
//! volume, with a database, and the `.torrent` file of each torrent by its
//! infohash.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use dcd_safefs::{Access, Create, Dir, Kind};
use dcd_torrent::{MAX_SIZE, Torrent};

/// Why something cannot be read, for the administrator.
pub(crate) type Failure = Box<dyn Error + Send + Sync>;

const FOLDER: &str = ".torrent";
const DATABASE: &str = "ds.db";
/// What was written last is in here until SQLite puts it into the database.
const DATABASE_LOG: &str = "ds.db-wal";
const LARGEST_DATABASE: u64 = 256 << 20;

/// The volumes with an official database, by path. `share` is the folder with
/// all of them.
///
/// Every shared folder is found there too, and what lies in one of those is
/// some user's file.
pub(crate) fn volumes(share: &Path, is_volume: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(share) else {
        return Vec::new();
    };
    let has_database = |folder: &PathBuf| {
        let database = folder.join(FOLDER).join(DATABASE);
        database.symlink_metadata().is_ok()
    };
    // The same volume can have several names
    let volumes: BTreeSet<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(has_database)
        .filter_map(|folder| fs::canonicalize(folder).ok())
        .filter(|folder| is_volume(folder))
        .collect();
    volumes.into_iter().collect()
}

/// The folder on one volume. It and everything read from it must be root's,
/// and nobody else's to change.
pub(crate) struct Official(Dir);

impl Official {
    pub fn open(volume: &Path) -> Result<Official, Failure> {
        let dir = Dir::open(&volume.join(FOLDER))?;
        let about = dir.stat()?;
        check(about.uid, about.mode)?;
        Ok(Official(dir))
    }

    /// Copies the database into a folder of ours: whoever opens one with SQLite
    /// makes files beside it.
    pub fn copy_database(&self, to: &Path) -> Result<PathBuf, Failure> {
        self.copy(DATABASE, to)?;
        if self.0.exists(DATABASE_LOG)? {
            self.copy(DATABASE_LOG, to)?;
        }
        Ok(to.join(DATABASE))
    }

    fn copy(&self, name: &str, to: &Path) -> Result<(), Failure> {
        let file = self.0.open_file(name, Access::Read, Create::Never)?;
        let about = file.metadata()?;
        check(about.uid(), about.mode())?;
        if about.nlink() != 1 {
            return Err("it has another name".into());
        }
        if about.len() > LARGEST_DATABASE {
            return Err("file too large".into());
        }
        let mut copy = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(to.join(name))?;
        io::copy(&mut file.take(about.len()), &mut copy)?;
        Ok(())
    }

    /// The torrent with this infohash. Another one under its name is none.
    pub fn torrent(&self, hash: &str) -> Option<Torrent> {
        let name = format!("{hash}.torrent");
        let content = self.0.read_file(name, MAX_SIZE as u64).ok()?;
        let torrent = Torrent::parse(content).ok()?;
        (torrent.info_hash() == hash).then_some(torrent)
    }

    /// The file with what the engine of the official package knew about a
    /// torrent.
    pub fn resume_file(&self, hash: &str) -> Option<String> {
        let name = format!("{hash}.fastresume");
        let about = self.0.lstat(&name).ok()?;
        let is_good = about.kind == Kind::File && check(about.uid, about.mode).is_ok();
        let path = self.0.path().join(name);
        path.into_os_string().into_string().ok().filter(|_| is_good)
    }
}

fn check(uid: u32, mode: u32) -> Result<(), Failure> {
    if uid == 0 && mode & 0o022 == 0 {
        Ok(())
    } else {
        Err("other accounts can change it".into())
    }
}

/// A folder only root can look into, which is gone with this value.
pub(crate) struct Scratch<'a>(pub &'a Path);

impl Scratch<'_> {
    pub fn new(folder: &Path) -> io::Result<Scratch<'_>> {
        // What a daemon left there that was ended
        if let Err(error) = fs::remove_dir_all(folder)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        Ok(Scratch(folder))
    }
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.0);
    }
}
