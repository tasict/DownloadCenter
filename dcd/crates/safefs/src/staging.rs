use std::ffi::OsString;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::moves::Taking;
use crate::stat::{Kind, Stat};
use crate::tree::{Handover, MAX_DEPTH};
use crate::{Dir, Error, Result, kernel};

/// The folder downloads are made in: `<base>/<name>/<task>`.
#[derive(Clone, Copy, Debug)]
pub struct TempRoot<'a> {
    pub base: &'a Path,
    pub name: &'a str,
    /// At the root of a volume, out of reach of every share: each folder on
    /// the way belongs to root, and the two last ones are closed to everybody
    /// else (0700). Otherwise at the root of a share (0775): the two last ones
    /// belong to root and nobody else can write to them.
    pub private: bool,
}

impl TempRoot<'_> {
    /// Opens `<base>/<name>`, with `create` making it when it is missing.
    /// A link, a folder of another account or one that others can write to is
    /// refused.
    pub fn open(&self, create: bool) -> Result<Dir> {
        let base = if self.private {
            Dir::open_root(self.base)?
        } else {
            Dir::open(self.base)?
        };
        self.guarded(&base, self.name, None, create)
    }

    /// Opens the folder of one task, like `open`. A private one that was lent to
    /// this engine ([`Dir::lend`]) stays so; for others that is over.
    pub fn open_task(&self, task: &str, engine: Option<u32>, create: bool) -> Result<Dir> {
        self.guarded(&self.open(create)?, task, engine, create)
    }

    fn guarded(&self, dir: &Dir, name: &str, engine: Option<u32>, create: bool) -> Result<Dir> {
        let sub = if create {
            dir.mkdir(name, if self.private { 0o700 } else { 0o775 })?.0
        } else {
            dir.sub(name)?
        };
        let st = sub.stat()?;
        let is_lent = |st: &Stat| engine.is_some_and(|engine| st.is_lent_to(engine));
        if self.private {
            if st.uid != 0 {
                return Err(Error::Owner);
            }
            if st.mode & 0o077 != 0 && !is_lent(&st) {
                sub.chmod(0o700)?;
            }
        } else if !st.only_roots() && !is_lent(&st) {
            return Err(Error::Owner);
        }
        Ok(sub)
    }
}

/// The permission bits of a private folder an engine works in.
const LENT: u32 = 0o770;

impl Dir {
    /// Lets an engine work in this private folder: whoever has the group with the
    /// number of its account. The folder stays root's, as everything on the way to
    /// it, which nobody else can enter. 0 is an engine that is root.
    ///
    /// What is in it and belongs to root, or to an engine that had it before, is
    /// given to the engine first. Files of others stay theirs, and so does what
    /// has another name elsewhere, or what only root can read: an engine that
    /// had the folder before can have brought that in. Cut off, it is done again.
    ///
    /// Once it is lent nothing is given to it any more: from then on the engine
    /// decides what is in it.
    pub fn lend(&self, engine: u32) -> Result<()> {
        let st = self.stat()?;
        if st.is_lent_to(engine) || (engine, st.gid) == (0, 0) {
            return Ok(());
        }
        // Whoever had it, though nobody can enter it now
        self.chmod(0o700)?;
        let to = Handover {
            uid: engine,
            gid: engine,
            from: &[0, st.gid],
            recursive: true,
            only_open: true,
        };
        for name in self.entries()? {
            self.chown_tree(&name?, &to, 0)?;
        }
        self.chown(0, engine)?;
        // One it inherited can shut out the group, and let in somebody else
        kernel::remove_acl(self.as_fd())?;
        match engine {
            0 => Ok(()),
            _ => self.chmod(LENT),
        }
    }

    /// Whether it was lent to that engine.
    pub fn is_lent_to(&self, engine: u32) -> Result<bool> {
        Ok(self.stat()?.is_lent_to(engine))
    }

    /// Makes it root's alone again.
    pub fn take_back(&self) -> Result<()> {
        self.chmod(0o700)?;
        self.chown(0, 0)
    }
}

impl Stat {
    /// The engine that has this folder, if one that is not root has it.
    pub fn lent_to(&self) -> Option<u32> {
        (self.gid != 0 && self.is_lent_to(self.gid)).then_some(self.gid)
    }

    fn is_lent_to(&self, engine: u32) -> bool {
        (self.uid, self.gid, self.mode & 0o7777) == (0, engine, LENT)
    }
}

/// What `sweep` removes.
pub struct Sweep<'a> {
    /// Only what was last changed before this.
    pub older_than: SystemTime,
    /// Never what this says yes to, asked with the name of the folder, and
    /// again before each entry in it: with a yes the rest stays.
    pub keep: &'a dyn Fn(&str) -> bool,
}

/// Removes the folders of tasks nobody knows any more from an open temporary
/// folder, and returns their names.
///
/// Only from a folder of root's that nobody else can write to, or else
/// anybody could have it empty a folder of theirs, or somebody else's, by
/// calling that the temporary folder. Only entries whose name is a task's (40
/// hexadecimal digits, with `.seed` for the copy a torrent is seeded from),
/// and only real folders of root's that are closed to others: whoever can write
/// to a share can give any folder in it the name of the temporary one, also one
/// that they could not empty themselves.
pub fn sweep(temp: &Dir, what: &Sweep<'_>) -> Result<Vec<OsString>> {
    if !temp.stat()?.only_roots() {
        return Err(Error::Owner);
    }
    let mut removed = Vec::new();
    // The whole list first: it is short, and removing goes on meanwhile
    for name in temp.entries()?.collect::<Result<Vec<_>>>()? {
        let Some(text) = name.to_str().filter(|n| is_task_name(n)) else {
            continue;
        };
        if (what.keep)(text) {
            continue;
        }
        let Ok(st) = temp.lstat(&name) else { continue };
        let is_ours = st.kind == Kind::Dir && st.uid == 0 && st.mode & 0o007 == 0;
        if !is_ours || st.modified() >= what.older_than {
            continue;
        }
        let mut go_on = || !(what.keep)(text);
        if temp.remove_all_while(&name, &mut go_on).is_ok() {
            removed.push(name);
        }
    }
    Ok(removed)
}

fn is_task_name(name: &str) -> bool {
    let id = name.strip_suffix(".seed").unwrap_or(name);
    id.len() == 40 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Moves the files of a task from a folder others can change (`from`) into a
/// private one, with the folders they are in, each as [`Dir::take`] does.
/// [`Taking::may`] is also asked for each folder, before that is entered. A name
/// that exists in `to` is left alone, so an interrupted run can be continued; for
/// copies see [`Taking::leave`]. Everything else stays where it is.
///
/// Root's files are not all the engines': whoever can rename a file of root's
/// in a folder of their own can put it here. `may` sees the permission bits
/// for that reason.
pub fn carry(from: &Dir, to: &Dir, how: &mut Taking<'_>) -> Result<()> {
    carry_folder(from, to, how, &mut PathBuf::new(), 0)
}

fn carry_folder(
    from: &Dir,
    to: &Dir,
    how: &mut Taking<'_>,
    path: &mut PathBuf,
    depth: usize,
) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::Depth);
    }
    for name in from.entries()? {
        let name = name?;
        if !(how.go_on)(0) {
            return Err(Error::Stopped);
        }
        // Gone, or out of reach: not ours to worry about
        let Ok(st) = from.lstat(&name) else { continue };
        path.push(&name);
        match st.kind {
            Kind::Dir if (how.may)(path, &st) => {
                if let Ok(sub) = from.sub(&name) {
                    let target = to.mkdir(&name, 0o755)?.0;
                    if how.modes {
                        target.chmod(sub.stat()?.mode & 0o777)?;
                    }
                    carry_folder(&sub, &target, how, path, depth + 1)?;
                }
            }
            // Whether it is wanted is decided once it is open: until then the
            // name can come to mean another file
            Kind::File if how.leave || !to.exists(&name)? => {
                match from.take_known(&name, to, &name, path, how) {
                    Ok(_) => {}
                    Err(e) if e.is_not_found() => {}
                    Err(e) => return Err(e),
                }
            }
            _ => {}
        }
        path.pop();
    }
    Ok(())
}

/// The top folder of the file system a path is on, `None` when that is the
/// file system of `/`. No component of the path may be a link: links are not
/// followed here, and would give their own file system.
pub fn mount_root(path: &Path) -> Result<Option<PathBuf>> {
    let mut dir = Dir::open(path)?;
    let dev = dir.stat()?.id.dev;
    let whole = dir.path().to_owned();
    for path in whole.ancestors().skip(1) {
        let above = Dir::open(path)?;
        if above.stat()?.id.dev != dev {
            return Ok(Some(dir.path().to_owned()));
        }
        dir = above;
    }
    Ok(None)
}
