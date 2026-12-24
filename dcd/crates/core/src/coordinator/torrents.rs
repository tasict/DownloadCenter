//! The `.torrent` files in the daemon's own folder, and what is worth knowing
//! about them without reading them again.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use dcd_torrent::{LONGEST_PATHS, Torrent};
use ring::digest;
use serde::{Deserialize, Serialize};

/// The folder with the `.torrent` file of each task, named by the task's id, and
/// of the other sources it could go on with, named by theirs. All functions
/// block.
///
/// A torrent belongs to one task. While that is in the list nobody writes to its
/// file, for the trackers in there are those of its owner.
#[derive(Debug)]
pub struct Torrents {
    dir: PathBuf,
    /// The files somebody holds on to.
    files: Mutex<BTreeMap<String, File>>,
}

#[derive(Debug, Default)]
struct File {
    holders: usize,
    /// It belongs to a task of the list, or somebody is about to add one.
    is_taken: bool,
    /// How often it was written since somebody holds on to it.
    version: u64,
}

/// Keeps the file from being deleted as one that no task has: from before the
/// task is added until it is forgotten. Until the task is removed, nobody else
/// can have the torrent.
#[derive(Debug)]
pub struct Held {
    torrents: Arc<Torrents>,
    hash: String,
    is_owner: bool,
    version: u64,
}

/// Why a `.torrent` file was not stored.
#[derive(Debug)]
pub enum SaveError {
    /// A task of the list has this torrent ([`Handle::whose`]), or somebody is
    /// adding it right now. Nothing was written.
    ///
    /// [`Handle::whose`]: super::Handle::whose
    Taken,
    Failed(io::Error),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::Taken => f.write_str("another task has this torrent"),
            SaveError::Failed(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SaveError {}

impl Torrents {
    pub fn new(dir: &Path) -> Arc<Torrents> {
        Arc::new(Torrents {
            dir: dir.to_owned(),
            files: Mutex::default(),
        })
    }

    /// For a task that was removed.
    pub(super) fn hold(self: &Arc<Torrents>, hash: &str) -> Held {
        let mut files = self.lock();
        let file = files.entry(hash.to_owned()).or_default();
        file.holders += 1;
        Held {
            torrents: self.clone(),
            hash: hash.to_owned(),
            is_owner: false,
            version: file.version,
        }
    }

    /// For a task of the list. `None` when somebody else has the torrent.
    pub(super) fn take(self: &Arc<Torrents>, hash: &str) -> Option<Held> {
        let mut held = self.hold(hash);
        held.take_back().then_some(held)
    }

    /// Stores the file for a task that is about to be added, or for another
    /// source of one. The torrent is taken until what this returns is dropped.
    pub fn save(self: &Arc<Torrents>, hash: &str, content: &[u8]) -> Result<Held, SaveError> {
        let mut held = self.take(hash).ok_or(SaveError::Taken)?;
        self.write(hash, content).map_err(SaveError::Failed)?;
        if let Some(file) = self.lock().get_mut(hash) {
            file.version += 1;
            held.version = file.version;
        }
        // That of a task before this one
        let own = self.path(&format!("{hash}.orig"));
        match own.and_then(fs::remove_file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(SaveError::Failed(error)),
            _ => Ok(held),
        }
    }

    /// `None` when there is none.
    pub fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        match fs::read(self.path(name)?) {
            Ok(content) => Ok(Some(content)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The file to add a task with that has other sources: that of `active`. It
    /// takes the place of the task's own, which is where 1.5.1 looks for it.
    pub(super) fn read_source(&self, hash: &str, active: &str) -> io::Result<Option<Vec<u8>>> {
        let current = self.read(hash)?;
        let is_current = |content: &Vec<u8>| {
            Torrent::parse(&**content).is_ok_and(|torrent| torrent.info_hash() == active)
        };
        if current.as_ref().is_some_and(is_current) {
            return Ok(current);
        }
        let own = format!("{hash}.orig");
        let name = if active == hash { &own } else { active };
        let Some(content) = self.read(name)? else {
            return Ok(current);
        };
        if let Some(current) = current
            && self.read(&own)?.is_none()
        {
            self.write(&own, &current)?;
        }
        self.write(hash, &content)?;
        Ok(Some(content))
    }

    /// Deletes these files, unless somebody holds on to them.
    pub(super) fn delete(&self, hashes: &[String]) {
        let files = self.lock();
        for hash in hashes.iter().filter(|hash| !files.contains_key(*hash)) {
            for name in [hash.clone(), format!("{hash}.orig")] {
                if let Ok(path) = self.path(&name) {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }

    /// Deletes the files that belong to none of these.
    pub(super) fn sweep(&self, known: &BTreeSet<String>) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let names = entries.flatten().filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let hash = name.strip_suffix(".torrent")?;
            Some(hash.strip_suffix(".orig").unwrap_or(hash).to_owned())
        });
        let orphans: BTreeSet<String> = names.filter(|hash| !known.contains(hash)).collect();
        self.delete(&Vec::from_iter(orphans));
    }

    fn write(&self, name: &str, content: &[u8]) -> io::Result<()> {
        let path = self.path(name)?;
        let new = path.with_extension("new");
        fs::create_dir_all(&self.dir)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(content)?;
        file.sync_all()?;
        fs::rename(new, path)
    }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        // Ids come from the database, which a backup may have brought
        let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '.';
        if name.is_empty() || name.starts_with('.') || !name.chars().all(is_plain) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(self.dir.join(format!("{name}.torrent")))
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, File>> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Held {
    /// The task was removed: somebody else can have the torrent now.
    pub(super) fn release(&mut self) {
        if std::mem::take(&mut self.is_owner)
            && let Some(file) = self.torrents.lock().get_mut(&self.hash)
        {
            file.is_taken = false;
        }
    }

    /// The task is brought back. Not when somebody else has the torrent, or when
    /// the file is not the one it had.
    pub(super) fn take_back(&mut self) -> bool {
        let mut files = self.torrents.lock();
        let is_free = |file: &&mut File| !file.is_taken && file.version == self.version;
        if let Some(file) = files.get_mut(&self.hash).filter(is_free) {
            file.is_taken = true;
            self.is_owner = true;
        }
        self.is_owner
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.release();
        let mut files = self.torrents.lock();
        if let Some(file) = files.get_mut(&self.hash) {
            file.holders -= 1;
            if file.holders == 0 {
                files.remove(&self.hash);
            }
        }
    }
}

/// What a `.torrent` file says that is asked for again and again. It is noted
/// beside the task, so that nobody reads the file for a list of tasks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Facts {
    pub private: bool,
    pub trackers: Vec<String>,
    /// Prints of the names and sizes of the files, and of their content, which
    /// only torrents of version 2 tell.
    content: String,
    roots: String,
    /// The infohash, and a print of the whole file.
    hash: String,
    file: String,
}

impl Facts {
    /// The key they are noted under.
    pub(super) const KEY: &str = "torrent";

    pub fn new(torrent: &Torrent) -> Facts {
        let facts = Facts {
            private: torrent.is_private(),
            trackers: torrent.trackers().map(|url| url.into_owned()).collect(),
            hash: torrent.info_hash().to_owned(),
            file: hex(digest::digest(&digest::SHA256, torrent.data())),
            ..Facts::default()
        };
        if torrent.paths_length() > LONGEST_PATHS {
            return facts;
        }
        let mut content = digest::Context::new(&digest::SHA256);
        let mut roots = digest::Context::new(&digest::SHA256);
        let mut has_roots = false;
        content.update(torrent.name().as_bytes());
        for file in torrent.files().filter(|file| !file.is_padding) {
            content.update(b"\0");
            content.update(file.path().as_bytes());
            content.update(b"\0");
            content.update(file.size.to_string().as_bytes());
            let root = file.pieces_root().unwrap_or_default();
            has_roots |= !root.is_empty();
            roots.update(root.as_bytes());
            roots.update(b"\0");
        }
        Facts {
            content: hex(content.finish()),
            roots: if has_roots {
                hex(roots.finish())
            } else {
                String::new()
            },
            ..facts
        }
    }

    /// Whether the task was added with a file. One that was added by a link has
    /// empty facts: what lies there under its name was left by another task.
    pub(super) fn has_file(&self) -> bool {
        !self.hash.is_empty()
    }

    /// Whether this is another file for the same torrent: one with other trackers
    /// or web seeds. It is not the one the task was added with.
    pub(super) fn is_replaced_by(&self, torrent: &Torrent) -> bool {
        self.hash == torrent.info_hash()
            && self.file != hex(digest::digest(&digest::SHA256, torrent.data()))
    }

    /// Whether another torrent has the same files under the same name, so that a
    /// task can go on with it.
    pub fn has_content_of(&self, other: &Facts) -> bool {
        let may_differ = self.roots.is_empty() || other.roots.is_empty();
        !self.content.is_empty()
            && self.content == other.content
            && (may_differ || self.roots == other.roots)
    }
}

fn hex(digest: digest::Digest) -> String {
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}
