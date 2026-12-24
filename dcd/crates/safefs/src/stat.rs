use std::os::fd::AsFd;
use std::time::{Duration, SystemTime};

use rustix::fs::FileType;

use crate::{Result, kernel};

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Link,
    /// A pipe, a socket, a device.
    Other,
}

/// Which file or folder it is, whatever it is called. Only good for comparing
/// while something keeps it from being deleted, such as an open descriptor: a
/// file system gives the number of a deleted file to the next new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
}

/// The status of a file, folder or link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub kind: Kind,
    /// Permission bits, with set-id and sticky.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// How many names it has.
    pub links: u64,
    pub size: u64,
    pub id: FileId,
    pub(crate) mtime: (i64, u32),
    pub(crate) ctime: (i64, u32),
}

impl Stat {
    /// When the contents last changed.
    pub fn modified(&self) -> SystemTime {
        let (secs, nanos) = self.mtime;
        let whole = Duration::from_secs(secs.unsigned_abs());
        let whole = if secs < 0 {
            SystemTime::UNIX_EPOCH.checked_sub(whole)
        } else {
            SystemTime::UNIX_EPOCH.checked_add(whole)
        };
        whole
            .and_then(|t| t.checked_add(Duration::from_nanos(nanos.into())))
            .unwrap_or(SystemTime::UNIX_EPOCH)
    }

    /// Nobody but root can change what is in this folder or what it is called
    /// from the inside: root's, and not writable by others. The group may
    /// write when it is root's.
    pub(crate) fn only_roots(&self) -> bool {
        self.uid == 0 && self.mode & 0o002 == 0 && (self.mode & 0o020 == 0 || self.gid == 0)
    }
}

impl From<rustix::fs::Stat> for Stat {
    // The width of these fields depends on the processor
    #[allow(clippy::unnecessary_cast)]
    fn from(s: rustix::fs::Stat) -> Stat {
        Stat {
            kind: match FileType::from_raw_mode(s.st_mode as _) {
                FileType::RegularFile => Kind::File,
                FileType::Directory => Kind::Dir,
                FileType::Symlink => Kind::Link,
                _ => Kind::Other,
            },
            mode: s.st_mode as u32 & 0o7777,
            uid: s.st_uid as u32,
            gid: s.st_gid as u32,
            links: s.st_nlink as u64,
            size: s.st_size as u64,
            id: FileId {
                dev: s.st_dev as u64,
                ino: s.st_ino as u64,
            },
            mtime: (s.st_mtime as i64, s.st_mtime_nsec as u32),
            ctime: (s.st_ctime as i64, s.st_ctime_nsec as u32),
        }
    }
}

/// An open file as it is now: equal to a later one only when it is the same
/// file and nothing of it (contents, owner, names) has changed in between.
/// The generation tells a file from a new one that was given its number, on
/// the file systems that have one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub stat: Stat,
    pub generation: Option<u32>,
}

/// Of a file that is not open.
impl From<Stat> for Snapshot {
    fn from(stat: Stat) -> Snapshot {
        Snapshot {
            stat,
            generation: None,
        }
    }
}

impl Snapshot {
    pub fn of(file: impl AsFd) -> Result<Snapshot> {
        Ok(Snapshot {
            stat: kernel::fstat(file.as_fd())?,
            generation: kernel::generation(file.as_fd()),
        })
    }
}
