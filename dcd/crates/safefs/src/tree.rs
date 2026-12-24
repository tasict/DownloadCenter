use std::ffi::OsStr;
use std::os::fd::AsFd;

use rustix::fs::OFlags;
use rustix::io::Errno;

use crate::dir::component;
use crate::stat::{Kind, Stat};
use crate::{Dir, Error, Result, kernel};

/// How deep a tree may be. One descriptor is open for each level.
pub(crate) const MAX_DEPTH: usize = 256;
/// How often a folder that fills again is emptied.
const MAX_PASSES: usize = 16;

/// Keeps the first error, for work that goes on after one.
#[derive(Default)]
struct First(Option<Error>);

impl First {
    fn note(&mut self, result: Result<()>) {
        if let Err(e) = result {
            self.0.get_or_insert(e);
        }
    }

    fn result(self) -> Result<()> {
        self.0.map_or(Ok(()), Err)
    }
}

impl Dir {
    /// Removes an entry and, when it is a folder, everything below it. A link
    /// is removed itself; nothing is ever followed. A missing entry is fine.
    ///
    /// The folder is found by its name: where others can change this one, it
    /// can be theirs or somebody else's by then. Such folders are removed with
    /// `remove_file` and `remove_empty` only.
    ///
    /// A folder that is lent to an engine ([`Dir::lend`]) is emptied of what is
    /// the engine's: a folder of anybody else's in it was brought there.
    pub fn remove_all(&self, name: impl AsRef<OsStr>) -> Result<()> {
        self.remove_all_while(name, &mut || true)
    }

    /// `remove_all` for what can take long: `go_on` is asked before each entry,
    /// and the rest stays when it says no.
    pub fn remove_all_while(
        &self,
        name: impl AsRef<OsStr>,
        go_on: &mut dyn FnMut() -> bool,
    ) -> Result<()> {
        self.remove_tree(component(name.as_ref())?, 0, None, go_on)
    }

    fn remove_tree(
        &self,
        name: &OsStr,
        depth: usize,
        engine: Option<u32>,
        go_on: &mut dyn FnMut() -> bool,
    ) -> Result<()> {
        if !go_on() {
            return Err(Error::Stopped);
        }
        let refused = match kernel::unlink(self.as_fd(), name) {
            Ok(()) | Err(Errno::NOENT) => return Ok(()),
            // A folder; also a file that is marked immutable
            Err(e @ (Errno::ISDIR | Errno::PERM)) => e,
            Err(e) => return Err(e.into()),
        };
        if depth == MAX_DEPTH {
            return Err(Error::Depth);
        }
        let sub = match self.sub(name) {
            Ok(sub) => sub,
            Err(Error::Link) => return Err(refused.into()),
            Err(e) if e.is_not_found() => return Ok(()),
            Err(e) => return Err(e),
        };
        let st = sub.stat()?;
        if engine.is_some_and(|engine| st.uid != engine) {
            return self.remove_empty(name);
        }
        let engine = match depth {
            0 => st.lent_to(),
            _ => engine,
        };
        for pass in 1.. {
            let mut first = First::default();
            let mut removed = false;
            for entry in sub.entries()? {
                let result = sub.remove_tree(&entry?, depth + 1, engine, go_on);
                if matches!(result, Err(Error::Stopped)) {
                    return result;
                }
                removed |= result.is_ok();
                first.note(result);
            }
            match kernel::rmdir(self.as_fd(), name) {
                Ok(()) | Err(Errno::NOENT) => return first.result(),
                // Entries that came, or that the file system left out of the
                // list, while others were being removed
                Err(Errno::NOTEMPTY | Errno::EXIST)
                    if removed && first.0.is_none() && pass < MAX_PASSES => {}
                Err(e) => {
                    first.note(Err(e.into()));
                    return first.result();
                }
            }
        }
        Ok(())
    }

    /// Removes a folder and the folders below it as far as they hold nothing
    /// else, without following links. Files stay, with the folders they are in.
    pub fn remove_empty_tree(&self, name: impl AsRef<OsStr>) -> Result<()> {
        self.remove_hollow(component(name.as_ref())?, 0)
    }

    fn remove_hollow(&self, name: &OsStr, depth: usize) -> Result<()> {
        if depth < MAX_DEPTH {
            let sub = self.sub(name)?;
            for entry in sub.entries()? {
                let entry = entry?;
                if sub.lstat(&entry).is_ok_and(|st| st.kind == Kind::Dir) {
                    // One that is not empty keeps this one as well
                    let _ = sub.remove_hollow(&entry, depth + 1);
                }
            }
        }
        self.remove_empty(name)
    }

    /// Gives an entry to `uid` and `gid` and, with `recursive`, everything
    /// below it. Changed is only what belongs to one of the accounts in `from`
    /// (or to `uid` already), so that something of a third account in there
    /// stays theirs. Links and special files are left alone, and so is a file
    /// with another name that is not `uid`'s already: it is known elsewhere.
    ///
    /// Every change goes through a descriptor of what was checked. But what is
    /// *in* a folder is only certain where nobody else can put things: change
    /// the owner before data leaves its private folder, not at the place it
    /// goes to.
    pub fn chown_all(
        &self,
        name: impl AsRef<OsStr>,
        (uid, gid): (u32, u32),
        from: &[u32],
        recursive: bool,
    ) -> Result<()> {
        let to = Handover {
            uid,
            gid,
            from,
            recursive,
            only_open: false,
        };
        self.chown_tree(component(name.as_ref())?, &to, 0)
    }

    pub(crate) fn chown_tree(&self, name: &OsStr, to: &Handover<'_>, depth: usize) -> Result<()> {
        let folder = match self.sub(name) {
            Ok(folder) => folder,
            Err(Error::Link) => return self.chown_file(name, to),
            Err(e) => return Err(e),
        };
        if !to.concerns(&folder.stat()?) {
            return Ok(());
        }
        let mut first = First::default();
        if to.recursive {
            if depth == MAX_DEPTH {
                return Err(Error::Depth);
            }
            for entry in folder.entries()? {
                match folder.chown_tree(&entry?, to, depth + 1) {
                    // Gone meanwhile
                    Err(e) if e.is_not_found() => {}
                    other => first.note(other),
                }
            }
        }
        // The folder itself last: until then only root can change a new one
        first.note(folder.chown(to.uid, to.gid));
        first.result()
    }

    fn chown_file(&self, name: &OsStr, to: &Handover<'_>) -> Result<()> {
        let held = self.hold(name)?;
        match kernel::fstat_path(held.as_fd()) {
            Ok(st) if !to.takes(&st) => Ok(()),
            Ok(_) => match kernel::chown_path(held.as_fd(), to.uid, to.gid) {
                Err(Errno::INVAL | Errno::NOSYS) => self.chown_opened(name, to),
                other => Ok(other?),
            },
            Err(Errno::BADF | Errno::INVAL) => self.chown_opened(name, to),
            Err(e) => Err(e.into()),
        }
    }

    /// For kernels that cannot do it with a descriptor that is only held: the
    /// file is opened for reading and changed through that.
    fn chown_opened(&self, name: &OsStr, to: &Handover<'_>) -> Result<()> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
        let file = match kernel::open(self.as_fd(), name, flags, 0) {
            // A link, a socket
            Err(Errno::LOOP | Errno::NXIO) => return Ok(()),
            other => other?,
        };
        if to.takes(&kernel::fstat(file.as_fd())?) {
            kernel::chown(file.as_fd(), to.uid, to.gid)?;
        }
        Ok(())
    }
}

/// See [`Dir::chown_all`].
pub(crate) struct Handover<'a> {
    pub uid: u32,
    pub gid: u32,
    pub from: &'a [u32],
    pub recursive: bool,
    /// Not the files that others cannot read.
    pub only_open: bool,
}

impl Handover<'_> {
    fn concerns(&self, st: &Stat) -> bool {
        st.uid == self.uid || self.from.contains(&st.uid)
    }

    fn takes(&self, st: &Stat) -> bool {
        let is_closed = self.only_open && st.mode & 0o004 == 0;
        let is_known = st.links == 1 && !is_closed;
        st.kind == Kind::File && self.concerns(st) && (is_known || st.uid == self.uid)
    }
}
