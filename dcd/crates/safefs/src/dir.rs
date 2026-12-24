use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

use rustix::fs::OFlags;
use rustix::io::Errno;

use crate::stat::{FileId, Kind, Stat};
use crate::{Error, Result, kernel};

const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW);
/// How many of root's links may be on the way to one folder.
const MAX_LINKS: usize = 16;

/// An open folder. It stays the same folder whatever happens to its name, and
/// everything done to its entries is done in it.
pub struct Dir {
    fd: OwnedFd,
    path: PathBuf,
}

/// What a file is opened for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    ReadWrite,
    /// Every write goes to the end.
    Append,
}

/// Whether opening a file may make it, with which permission bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Create {
    Never,
    /// When it is missing.
    Missing(u32),
    /// Always: an entry of that name is an error.
    New(u32),
}

impl Dir {
    /// Opens the folder at an absolute path. No component may be a link.
    pub fn open(path: &Path) -> Result<Dir> {
        Dir::root()?.descend(&components(path)?, |_| Ok(()))
    }

    /// Opens the folder at an absolute path like `open`; every component, the
    /// last one and `/` included, must also belong to root, so that no other
    /// account can have changed what the path leads to.
    pub fn open_root(path: &Path) -> Result<Dir> {
        let roots = |d: &Dir| {
            if d.stat()?.uid == 0 {
                Ok(())
            } else {
                Err(Error::Owner)
            }
        };
        let root = Dir::root()?;
        roots(&root)?;
        root.descend(&components(path)?, roots)
    }

    /// Opens the folder at an absolute path, following only links that nobody
    /// but root can have made: root's own, in a folder of root's that others
    /// cannot write to or in a sticky one (QTS keeps such links, for example
    /// `/share/homes`). `path` of the result is the way without them.
    pub fn open_real(path: &Path) -> Result<Dir> {
        let mut todo = components(path)?;
        todo.reverse();
        // The folders on the way, for the ".." of a link
        let mut way = vec![Dir::root()?];
        let mut links = 0;
        while let Some(name) = todo.pop() {
            if name == ".." {
                if way.len() > 1 {
                    way.pop();
                }
                continue;
            }
            let here = &way[way.len() - 1];
            match here.sub(&name) {
                Ok(next) => {
                    way.push(next);
                    continue;
                }
                Err(Error::Link) => {}
                Err(e) => return Err(e),
            }
            // The folder first: once nobody else can change it, what is read
            // from it afterwards cannot be exchanged
            let folder = here.stat()?;
            let entry = here.lstat(&name)?;
            let shared = folder.mode & 0o022 != 0 && folder.mode & 0o1000 == 0;
            if entry.kind != Kind::Link
                || entry.uid != 0
                || folder.uid != 0
                || shared
                || links == MAX_LINKS
            {
                return Err(Error::Link);
            }
            links += 1;
            let target = PathBuf::from(kernel::readlink(here.as_fd(), &name)?);
            if target.is_absolute() {
                way.truncate(1);
            }
            let parts = target.components().rev().filter_map(|c| match c {
                Component::Normal(n) => Some(n.to_owned()),
                Component::ParentDir => Some("..".into()),
                _ => None,
            });
            todo.extend(parts);
        }
        way.pop().ok_or(Error::Name)
    }

    /// Opens the folder at an absolute path, making the components that are
    /// missing with these permission bits. No component may be a link.
    pub fn create(path: &Path, mode: u32) -> Result<Dir> {
        let mut dir = Dir::root()?;
        for name in components(path)? {
            dir = dir.mkdir(&name, mode)?.0;
        }
        Ok(dir)
    }

    /// Opens the folder an absolute path is in, and returns it with the last
    /// component.
    pub fn open_parent(path: &Path) -> Result<(Dir, OsString)> {
        let mut way = components(path)?;
        let name = way.pop().ok_or(Error::Name)?;
        Ok((Dir::root()?.descend(&way, |_| Ok(()))?, name))
    }

    fn root() -> Result<Dir> {
        Ok(Dir {
            fd: kernel::open_root()?,
            path: "/".into(),
        })
    }

    fn descend(self, way: &[OsString], check: impl Fn(&Dir) -> Result<()>) -> Result<Dir> {
        let mut dir = self;
        for name in way {
            dir = dir.sub(name)?;
            check(&dir)?;
        }
        Ok(dir)
    }

    /// The path the folder was opened as. No component of it was a link then;
    /// since then it may lead somewhere else, so it is only for showing.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Opens a folder in this one. A link or a file of that name gives
    /// `Error::Link`.
    pub fn sub(&self, name: impl AsRef<OsStr>) -> Result<Dir> {
        let name = component(name.as_ref())?;
        let fd = kernel::open(self.as_fd(), name, FOLDER, 0).map_err(|e| match e {
            Errno::LOOP | Errno::NOTDIR => Error::Link,
            e => e.into(),
        })?;
        Ok(Dir {
            fd,
            path: self.path.join(name),
        })
    }

    /// Opens the folder at a relative path below this one. `..` is refused.
    pub fn walk(&self, path: impl AsRef<Path>) -> Result<Dir> {
        let way: Vec<_> = path
            .as_ref()
            .components()
            .filter(|c| *c != Component::CurDir)
            .map(|c| match c {
                Component::Normal(n) => component(n),
                _ => Err(Error::Name),
            })
            .collect::<Result<_>>()?;
        let (first, rest) = way.split_first().ok_or(Error::Name)?;
        let mut dir = self.sub(first)?;
        for name in rest {
            dir = dir.sub(name)?;
        }
        Ok(dir)
    }

    /// Opens a folder in this one, making it with these permission bits when
    /// it is missing. The second value says whether this call made one; what
    /// was opened can still be another folder, if somebody who may change this
    /// one was quick: `is_new` is to be asked before it is given to anybody.
    pub fn mkdir(&self, name: impl AsRef<OsStr>, mode: u32) -> Result<(Dir, bool)> {
        let name = component(name.as_ref())?;
        let made = match kernel::mkdir(self.as_fd(), name, mode) {
            Ok(()) => true,
            Err(Errno::EXIST) => false,
            Err(e) => return Err(e.into()),
        };
        Ok((self.sub(name)?, made))
    }

    /// Whether it can be one that was made just now: root's, and empty.
    pub fn is_new(&self) -> bool {
        let is_empty = || Ok::<_, Error>(self.entries()?.next().is_none());
        self.stat().is_ok_and(|st| st.uid == 0) && is_empty().unwrap_or(false)
    }

    /// The status of the folder itself.
    pub fn stat(&self) -> Result<Stat> {
        Ok(kernel::fstat(self.as_fd())?)
    }

    /// Whether anything can be written into the folder: not on a volume that is
    /// read-only.
    pub fn takes_writes(&self) -> bool {
        kernel::can_write(self.as_fd()).is_ok()
    }

    /// The bytes that are free for data on the volume of the folder.
    pub fn free_space(&self) -> Result<u64> {
        Ok(kernel::free_space(self.as_fd())?)
    }

    /// The open folder itself, for somebody who works in it without knowing where
    /// it is. It can be read from, so its volume can be synced through it.
    pub fn into_fd(self) -> OwnedFd {
        self.fd
    }

    /// Sets the permission bits of the folder itself.
    pub fn chmod(&self, mode: u32) -> Result<()> {
        Ok(kernel::chmod(self.as_fd(), mode)?)
    }

    /// Gives the folder itself to an account.
    pub fn chown(&self, uid: u32, gid: u32) -> Result<()> {
        Ok(kernel::chown(self.as_fd(), uid, gid)?)
    }

    /// The status of an entry; a link is reported as a link.
    pub fn lstat(&self, name: impl AsRef<OsStr>) -> Result<Stat> {
        Ok(kernel::lstat(self.as_fd(), component(name.as_ref())?)?)
    }

    /// Whether an account that has nothing to do with a file can read it, given
    /// that it gets as far as the folder ([`is_open_to_all`]).
    pub fn is_open_to_all(&self, name: impl AsRef<OsStr>) -> Result<bool> {
        let name = component(name.as_ref())?;
        let file = self.hold(name)?;
        let st = self.look(file.as_fd(), name)?;
        others_can_read(file.as_fd(), &st)
    }

    /// Whether there is an entry of that name, of any kind. For choosing a
    /// name to try, not a promise that it stays that way.
    pub fn exists(&self, name: impl AsRef<OsStr>) -> Result<bool> {
        match self.lstat(name) {
            Ok(_) => Ok(true),
            Err(e) if e.is_not_found() => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The names of the entries, in no order, read as they are asked for: a
    /// folder of somebody else can hold any number of them.
    pub fn entries(&self) -> Result<Entries> {
        Ok(Entries(kernel::read_dir(self.as_fd())?))
    }

    /// Opens a regular file in this folder without following a link. Anything
    /// but a regular file is refused, and so is writing to a file that is also
    /// known by another name: that could be anyone's.
    pub fn open_file(
        &self,
        name: impl AsRef<OsStr>,
        access: Access,
        create: Create,
    ) -> Result<File> {
        let name = component(name.as_ref())?;
        let mut flags = match access {
            Access::Read => OFlags::RDONLY,
            Access::Write => OFlags::WRONLY,
            Access::ReadWrite => OFlags::RDWR,
            Access::Append => OFlags::WRONLY | OFlags::APPEND,
        };
        // Without NONBLOCK opening a pipe somebody put there would hang
        flags |= OFlags::NOFOLLOW | OFlags::NOCTTY | OFlags::NONBLOCK;
        let mode = match create {
            Create::Never => 0,
            Create::Missing(mode) => {
                flags |= OFlags::CREATE;
                mode
            }
            Create::New(mode) => {
                flags |= OFlags::CREATE | OFlags::EXCL;
                mode
            }
        };
        let fd = kernel::open(self.as_fd(), name, flags, mode).map_err(|e| match e {
            // A link; a folder, or a pipe without a reader, opened for writing
            Errno::LOOP | Errno::ISDIR | Errno::NXIO => Error::NotRegular,
            e => e.into(),
        })?;
        let st = kernel::fstat(fd.as_fd())?;
        if st.kind != Kind::File {
            return Err(Error::NotRegular);
        }
        if access != Access::Read && st.links > 1 {
            return Err(Error::OtherNames);
        }
        kernel::set_blocking(fd.as_fd())?;
        Ok(fd.into())
    }

    /// Reads a regular file in this folder, `TooLarge` when it has more than
    /// `max` bytes.
    pub fn read_file(&self, name: impl AsRef<OsStr>, max: u64) -> Result<Vec<u8>> {
        let file = self.open_file(name, Access::Read, Create::Never)?;
        let mut data = Vec::new();
        file.take(max.saturating_add(1)).read_to_end(&mut data)?;
        if data.len() as u64 > max {
            return Err(Error::TooLarge);
        }
        Ok(data)
    }

    /// Opens an entry without following a link and without touching what it
    /// is, only to look at it, to link it or to change its owner.
    pub(crate) fn hold(&self, name: &OsStr) -> Result<OwnedFd> {
        let flags = OFlags::PATH | OFlags::NOFOLLOW;
        Ok(kernel::open(self.as_fd(), component(name)?, flags, 0)?)
    }

    /// Removes a file or a link, never a folder.
    pub fn remove_file(&self, name: impl AsRef<OsStr>) -> Result<()> {
        Ok(kernel::unlink(self.as_fd(), component(name.as_ref())?)?)
    }

    /// Removes a file or a link when it is the one with this identity, and
    /// says whether it was. Between the look and the removal the name can
    /// still change hands, but only by those who may remove it themselves.
    pub fn remove_file_if(&self, name: impl AsRef<OsStr>, id: FileId) -> Result<bool> {
        let name = component(name.as_ref())?;
        match self.lstat(name) {
            Ok(st) if st.id == id => {}
            Ok(_) => return Ok(false),
            Err(e) if e.is_not_found() => return Ok(false),
            Err(e) => return Err(e),
        }
        match self.remove_file(name) {
            Err(e) if e.is_not_found() => Ok(false),
            other => other.map(|()| true),
        }
    }

    /// Removes an empty folder, nothing else.
    pub fn remove_empty(&self, name: impl AsRef<OsStr>) -> Result<()> {
        Ok(kernel::rmdir(self.as_fd(), component(name.as_ref())?)?)
    }
}

impl AsFd for Dir {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl fmt::Debug for Dir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Dir").field(&self.path).finish()
    }
}

/// See [`Dir::entries`].
pub struct Entries(rustix::fs::Dir);

impl Iterator for Entries {
    type Item = Result<OsString>;

    fn next(&mut self) -> Option<Result<OsString>> {
        loop {
            match self.0.read()? {
                Ok(entry) => {
                    let name = entry.file_name().to_bytes();
                    if name != b"." && name != b".." {
                        return Some(Ok(OsString::from_vec(name.to_vec())));
                    }
                }
                Err(e) => return Some(Err(e.into())),
            }
        }
    }
}

/// The path the kernel has for an open file or folder now, links resolved. A
/// deleted one ends in ` (deleted)`.
pub fn fd_path(file: impl AsFd) -> Result<PathBuf> {
    Ok(std::fs::read_link(format!(
        "/proc/self/fd/{}",
        file.as_fd().as_raw_fd()
    ))?)
}

/// Whether an account that has nothing to do with a file can read it. The
/// permission bits alone do not say so: with an access control list the kernel
/// of QTS lets in only those who are in it.
pub fn is_open_to_all(file: &File) -> Result<bool> {
    others_can_read(file.as_fd(), &kernel::fstat(file.as_fd())?)
}

/// The same for what is held open with O_PATH, of which old kernels do not tell
/// the status that way.
pub(crate) fn others_can_read(file: BorrowedFd<'_>, st: &Stat) -> Result<bool> {
    Ok(st.mode & 0o004 != 0 && !kernel::has_acl(file)?)
}

/// Opens the regular file at an absolute path for reading, for somebody who may
/// only see what belongs to them. No component may be a link, the file must
/// belong to one of `owners` (`None`: to anyone), and it must still be at this
/// path once it is open.
pub fn open_owned(path: &Path, owners: Option<&[u32]>) -> Result<File> {
    let (dir, name) = Dir::open_parent(path)?;
    let file = dir.open_file(&name, Access::Read, Create::Never)?;
    if let Some(owners) = owners
        && !owners.contains(&kernel::fstat(file.as_fd())?.uid)
    {
        return Err(Error::Owner);
    }
    // The folders were opened one after the other; one of them can have been
    // moved to another place meanwhile
    let mut want: PathBuf = "/".into();
    want.extend(components(path)?);
    if fd_path(&file)? != want {
        return Err(Error::Link);
    }
    Ok(file)
}

/// A single component, good to be handed to the kernel with an open folder.
pub(crate) fn component(name: &OsStr) -> Result<&OsStr> {
    match name.as_bytes() {
        b"" | b"." | b".." => Err(Error::Name),
        n if n.contains(&b'/') || n.contains(&0) => Err(Error::Name),
        _ => Ok(name),
    }
}

/// The components of an absolute path; `..` takes back the one before it, by
/// name, before anything is opened.
pub(crate) fn components(path: &Path) -> Result<Vec<OsString>> {
    if !path.is_absolute() {
        return Err(Error::Name);
    }
    let mut out = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(n) => out.push(component(n)?.to_owned()),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    Ok(out)
}
