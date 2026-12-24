use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use rustix::io::Errno;

use crate::dir::component;
use crate::stat::{FileId, Kind, Stat};
use crate::tree::MAX_DEPTH;
use crate::{Access, Create, Dir, Error, Result, kernel};

/// How many names are tried before giving up.
const MAX_NAMES: u32 = 10_000;
/// How long a name can be, in bytes.
const MAX_NAME: usize = 255;
/// How much is copied before the caller is asked whether to go on.
const CHUNK: u64 = 8 << 20;
/// What a file is called while it is copied into a private folder.
const PARTIAL: &str = ".dc-part";

/// Where something was moved to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    /// The name it got.
    pub name: OsString,
    /// What it is, to recognise it later under that name.
    pub id: FileId,
}

/// What came of taking a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Take {
    Taken,
    /// Not a file the caller may have, or not the same one all the way. It is
    /// where it was, and the caller has nothing of it.
    Left,
}

/// How files are taken out of a folder others can change ([`Dir::take`],
/// [`carry`](crate::carry)).
pub struct Taking<'a> {
    /// The accounts a file can belong to.
    pub owners: &'a [u32],
    /// Whether it is wanted, asked with its path below the folder and with what
    /// the opened file is.
    pub may: &'a mut dyn FnMut(&Path, &Stat) -> bool,
    /// Copy it, and leave the original as it is. A file that has the name
    /// already gives way, unless it is such a copy: it can be one that somebody
    /// else began and did not finish.
    pub leave: bool,
    /// The folders made for it get the permission bits those here have, for
    /// what others are to see like this.
    pub modes: bool,
    /// Asked between files, and every few megabytes of a copy with the bytes
    /// copied so far. The work ends with [`Error::Stopped`] when it says no.
    pub go_on: &'a mut dyn FnMut(u64) -> bool,
}

/// The name for the `n`th attempt to find a free one: `name` itself, then
/// `name (1)`, for a file in front of its extension (`a (1).tar.gz`). A name
/// that would get too long loses the end of its first part.
pub fn unique_name(name: &OsStr, n: u32, folder: bool) -> OsString {
    if n == 0 {
        return name.to_owned();
    }
    let name = name.as_bytes();
    let mut cut = name.len();
    if !folder {
        cut = name.iter().rposition(|b| *b == b'.').unwrap_or(cut);
        if name[..cut].ends_with(b".tar") {
            cut -= b".tar".len();
        }
    }
    let number = format!(" ({n})");
    let room = MAX_NAME - number.len();
    if name.len() - cut >= room {
        // All of it behind a dot near the beginning: that is no extension
        cut = name.len();
    }
    let (stem, extension) = name.split_at(cut);
    let stem = shortened(stem, room - extension.len());
    OsString::from_vec([stem, number.as_bytes(), extension].concat())
}

/// At most `max` bytes of a name, without half a character at the end.
fn shortened(name: &[u8], max: usize) -> &[u8] {
    if name.len() <= max {
        return name;
    }
    let inside = |at: usize| at > 0 && name[at] & 0xc0 == 0x80;
    let end = (max.saturating_sub(3)..=max).rev().find(|at| !inside(*at));
    &name[..end.unwrap_or(max)]
}

impl Dir {
    /// Gives an open file a name in this folder, an error when it is taken.
    /// Whatever has happened to its other names, it is this file.
    pub fn link(&self, file: impl AsFd, name: impl AsRef<OsStr>) -> Result<()> {
        Ok(kernel::link_open(
            file.as_fd(),
            self.as_fd(),
            component(name.as_ref())?,
        )?)
    }

    /// Moves an entry, replacing a file or an empty folder of the new name.
    /// Neither name is followed when it is a link. For folders nobody else can
    /// change; `rename_new` is for all others.
    pub fn rename(&self, name: impl AsRef<OsStr>, to: &Dir, new: impl AsRef<OsStr>) -> Result<()> {
        let (name, new) = (component(name.as_ref())?, component(new.as_ref())?);
        Ok(kernel::rename(self.as_fd(), name, to.as_fd(), new)?)
    }

    /// Moves an entry to a name that is free, and to nothing else: when
    /// anything has that name by then, it stays as it is and this is an error
    /// (`Error::is_taken`).
    pub fn rename_new(
        &self,
        name: impl AsRef<OsStr>,
        to: &Dir,
        new: impl AsRef<OsStr>,
    ) -> Result<()> {
        let (name, new) = (component(name.as_ref())?, component(new.as_ref())?);
        if let Some(result) = kernel::rename_new(self.as_fd(), name, to.as_fd(), new) {
            return Ok(result?);
        }
        if self.lstat(name)?.kind == Kind::Dir {
            return self.rename_folder_new(name, to, new);
        }
        // A second name is only given when it is free
        match kernel::link(self.as_fd(), name, to.as_fd(), new) {
            Ok(()) => {}
            Err(Errno::PERM | Errno::OPNOTSUPP | Errno::NOSYS | Errno::MLINK) => {
                return self.rename_file_new(name, to, new);
            }
            Err(e) => return Err(e.into()),
        }
        match self.remove_file(name) {
            Err(e) if !e.is_not_found() => {
                if let Ok(st) = self.lstat(name) {
                    let _ = to.remove_file_if(new, st.id);
                }
                Err(e)
            }
            _ => Ok(()),
        }
    }

    /// Without the kernel's help, a folder: an empty folder reserves the name.
    /// Only an empty folder can be replaced by one, so if somebody uses the
    /// name in the meantime, theirs stays.
    fn rename_folder_new(&self, name: &OsStr, to: &Dir, new: &OsStr) -> Result<()> {
        kernel::mkdir(to.as_fd(), new, 0o700)?;
        let result = kernel::rename(self.as_fd(), name, to.as_fd(), new);
        if result.is_err() {
            let _ = to.remove_empty(new);
        }
        Ok(result?)
    }

    /// Without the kernel's help, a file on a file system without hard links:
    /// an empty file reserves the name, and is replaced when it is still that
    /// one. Whoever could exchange it in between could as well delete what they
    /// put there.
    fn rename_file_new(&self, name: &OsStr, to: &Dir, new: &OsStr) -> Result<()> {
        let hold = to.open_file(new, Access::Write, Create::New(0o600))?;
        let id = kernel::fstat(hold.as_fd())?.id;
        let now = to.lstat(new)?;
        if now.id != id || now.size != 0 {
            return Err(Errno::EXIST.into());
        }
        let result = kernel::rename(self.as_fd(), name, to.as_fd(), new);
        if result.is_err() {
            let _ = to.remove_file_if(new, id);
        }
        Ok(result?)
    }

    /// Removes what an interrupted `rename_new` can have left under the new name
    /// on an older kernel: an empty file or folder of root's that nobody else
    /// can open. Anything else that has the name stays.
    pub fn clear_reserved(&self, name: impl AsRef<OsStr>) -> Result<()> {
        let name = component(name.as_ref())?;
        let st = match self.lstat(name) {
            Err(e) if e.is_not_found() => return Ok(()),
            other => other?,
        };
        let done = match (st.kind, st.uid, st.mode, st.size) {
            (Kind::Dir, 0, 0o700, _) => self.remove_empty(name),
            (Kind::File, 0, 0o600, 0) => self.remove_file_if(name, st.id).map(drop),
            _ => Ok(()),
        };
        match done {
            // Somebody has put something into it
            Err(e) if e.is_taken() => Ok(()),
            other => other,
        }
    }

    /// Moves an entry to `want`, or to the first of `want (1)`, `want (2)` …
    /// that is free, and returns the name. Nothing is ever replaced.
    pub fn rename_unique(
        &self,
        name: impl AsRef<OsStr>,
        to: &Dir,
        want: impl AsRef<OsStr>,
    ) -> Result<OsString> {
        self.rename_noted(name.as_ref(), to, want.as_ref(), &mut |_, _| Ok(()))
    }

    /// `rename_unique`; `arriving` hears the name before each attempt.
    fn rename_noted(
        &self,
        name: &OsStr,
        to: &Dir,
        want: &OsStr,
        arriving: &mut dyn FnMut(&OsStr, &Stat) -> Result<()>,
    ) -> Result<OsString> {
        let want = component(want)?;
        let st = self.lstat(name)?;
        for n in 0..MAX_NAMES {
            let new = unique_name(want, n, st.kind == Kind::Dir);
            if to.exists(&new)? {
                continue;
            }
            arriving(&new, &st)?;
            match self.rename_new(name, to, &new) {
                Ok(()) => return Ok(new),
                Err(e) if e.is_taken() => {}
                Err(e) => return Err(e),
            }
        }
        Err(Errno::EXIST.into())
    }

    /// Moves a file or a folder out of a private folder (this one) into `to`,
    /// where others can write, under the first free name. On another volume it
    /// is copied first, with its owner, permission bits and time, and removed
    /// here once the copy is on the disk; links and special files are not
    /// copied.
    ///
    /// The copy is made in a folder only root can enter, `.dc-part-<tag>`
    /// beside the destination. What an interrupted copy left there is removed
    /// by the next one with the same tag, or by `clear_partial`. `go_on` is
    /// asked every few megabytes, with the bytes copied so far.
    ///
    /// `arriving` hears under which name something is about to appear at the
    /// destination, and what it is, so that it can be recognised there even if
    /// this call never returns. Only the last time counts: an attempt fails when
    /// somebody takes the name first. An error of it ends the move.
    pub fn move_into(
        &self,
        name: impl AsRef<OsStr>,
        to: &Dir,
        want: impl AsRef<OsStr>,
        tag: &str,
        go_on: &mut dyn FnMut(u64) -> bool,
        arriving: &mut dyn FnMut(&OsStr, &Stat) -> Result<()>,
    ) -> Result<Moved> {
        let (name, want) = (component(name.as_ref())?, want.as_ref());
        let st = self.lstat(name)?;
        let id = st.id;
        // Known to be on another volume before anybody is told of a name
        let same = st.id.dev == to.stat()?.id.dev;
        let renamed = if same {
            self.rename_noted(name, to, want, arriving)
        } else {
            Err(Errno::XDEV.into())
        };
        match renamed {
            Ok(name) => return Ok(Moved { name, id }),
            Err(e) if e.is_other_volume() => {}
            Err(e) => return Err(e),
        }
        let part = Partial::make(to, tag)?;
        let result = part.fill(self, name, go_on).and_then(|id| {
            let name = part.dir.rename_noted(OsStr::new(tag), to, want, arriving)?;
            Ok(Moved { name, id })
        });
        part.remove(to);
        let moved = result?;
        kernel::sync(to.as_fd())?;
        // It has arrived. What cannot be removed here goes with this folder
        let _ = self.remove_all(name);
        Ok(moved)
    }

    /// Removes what an interrupted `move_into` with this tag left in this
    /// folder. Anything else that has the name stays.
    pub fn clear_partial(&self, tag: &str) -> Result<()> {
        for n in 0..Partial::NAMES {
            let name = Partial::name(tag, n)?;
            if !self.exists(&name)? {
                return Ok(());
            }
            if let Ok(dir) = self.sub(&name)
                && Partial::usable(self, &dir, tag)?
            {
                Partial {
                    dir,
                    name,
                    tag: tag.into(),
                }
                .remove(self);
            }
        }
        Ok(())
    }

    /// Takes a file out of this folder, which others can change, into `to`,
    /// which only root can: a regular file with a single name that belongs to
    /// one of the owners in `how` and that is wanted. The file is opened first;
    /// what was checked is what gets the new name, whatever happens to the old
    /// one meanwhile.
    ///
    /// On another volume it is copied, and removed here once the copy is on the
    /// disk. What an interrupted copy left in `to` is removed by the next one.
    pub fn take(
        &self,
        name: impl AsRef<OsStr>,
        to: &Dir,
        new: impl AsRef<OsStr>,
        how: &mut Taking<'_>,
    ) -> Result<Take> {
        let name = name.as_ref();
        self.take_known(name, to, new.as_ref(), name.as_ref(), how)
    }

    /// `take`; `path` is what the file is called when `how` is asked about it.
    pub(crate) fn take_known(
        &self,
        name: &OsStr,
        to: &Dir,
        new: &OsStr,
        path: &Path,
        how: &mut Taking<'_>,
    ) -> Result<Take> {
        let (name, new) = (component(name)?, component(new)?);
        let owners = how.owners;
        let wanted = |st: &Stat| st.kind == Kind::File && st.links == 1 && owners.contains(&st.uid);
        let held = match self.hold(name) {
            // A link, for a kernel that does not know O_PATH
            Err(e) if e.errno() == Some(Errno::LOOP) => return Ok(Take::Left),
            other => other?,
        };
        let before = self.look(held.as_fd(), name)?;
        if !wanted(&before) || !(how.may)(path, &before) {
            return Ok(Take::Left);
        }
        if how.leave || before.id.dev != to.stat()?.id.dev {
            return self.take_copy(name, to, new, before.id, wanted, how);
        }
        match kernel::link_open(held.as_fd(), to.as_fd(), new) {
            Ok(()) => {}
            // Deleted since it was opened
            Err(Errno::NOENT) => return Ok(Take::Left),
            // The same volume, mounted twice
            Err(Errno::XDEV) => return self.take_copy(name, to, new, before.id, wanted, how),
            Err(Errno::PERM | Errno::OPNOTSUPP | Errno::NOSYS | Errno::MLINK) => {
                return self.take_by_name(name, to, new, before.id, wanted);
            }
            Err(e) => return Err(e.into()),
        }
        let removed = self.remove_file_if(name, before.id);
        // The new name is now its only one, or it is still known elsewhere:
        // it was renamed, or linked, by somebody else
        match to.lstat(new) {
            Ok(st) if wanted(&st) && st.id == before.id => removed.map(|_| Take::Taken),
            other => {
                to.remove_file(new)?;
                removed?;
                other.map(|_| Take::Left)
            }
        }
    }

    /// `take` by copying. The original is opened once more, for reading this
    /// time, and has to be the same file before and after.
    fn take_copy(
        &self,
        name: &OsStr,
        to: &Dir,
        new: &OsStr,
        id: FileId,
        wanted: impl Fn(&Stat) -> bool,
        how: &mut Taking<'_>,
    ) -> Result<Take> {
        let source = match self.open_file(name, Access::Read, Create::Never) {
            Err(Error::NotRegular) => return Ok(Take::Left),
            Err(e) if e.is_not_found() => return Ok(Take::Left),
            other => other?,
        };
        let still = |st: &Stat| st.id == id && wanted(st);
        let before = kernel::fstat(source.as_fd())?;
        if !still(&before) {
            return Ok(Take::Left);
        }
        match to.lstat(new) {
            Ok(there) if how.leave => {
                let as_copied = |st: &Stat| (st.kind, st.size, st.modified());
                if as_copied(&there) == as_copied(&before) {
                    return Ok(Take::Taken);
                }
            }
            Ok(_) => return Err(Errno::EXIST.into()),
            Err(e) if e.is_not_found() => {}
            Err(e) => return Err(e),
        }
        to.remove_all(PARTIAL)?;
        let mut copied = || -> Result<Take> {
            let copy_of = to.open_file(PARTIAL, Access::Write, Create::New(0o600))?;
            let go_on = &mut *how.go_on;
            copy_data(&source, &copy_of, &mut Progress { go_on, done: 0 })?;
            settle(copy_of.as_fd(), &before)?;
            kernel::sync(copy_of.as_fd())?;
            // As for a file that is not copied
            if !still(&kernel::fstat(source.as_fd())?) {
                return Ok(Take::Left);
            }
            to.rename(PARTIAL, to, new)?;
            Ok(Take::Taken)
        };
        let copied = copied();
        if !matches!(copied, Ok(Take::Taken)) {
            let _ = to.remove_file(PARTIAL);
            return copied;
        }
        kernel::sync(to.as_fd())?;
        if !how.leave {
            // It has arrived, whether or not this one can go
            let _ = self.remove_file_if(name, id);
        }
        Ok(Take::Taken)
    }

    /// The status of an entry that is held open.
    pub(crate) fn look(&self, held: BorrowedFd<'_>, name: &OsStr) -> Result<Stat> {
        match kernel::fstat_path(held) {
            // Before Linux 2.6.39: by name
            Err(Errno::BADF | Errno::INVAL) => self.lstat(name),
            other => Ok(other?),
        }
    }

    /// `take` on a file system without hard links: moved by its name, and
    /// looked at once nobody else can change it any more. Something else goes
    /// back to where it came from.
    fn take_by_name(
        &self,
        name: &OsStr,
        to: &Dir,
        new: &OsStr,
        id: FileId,
        wanted: impl Fn(&Stat) -> bool,
    ) -> Result<Take> {
        // Nobody else can take the name in there, and one that is reserved first
        // would be taken for the file after an interruption
        if to.exists(new)? {
            return Err(Errno::EXIST.into());
        }
        match self.rename(name, to, new) {
            Err(e) if e.is_not_found() => return Ok(Take::Left),
            other => other?,
        }
        let now = to.lstat(new)?;
        if now.id == id && wanted(&now) {
            return Ok(Take::Taken);
        }
        if to.rename_unique(new, self, name).is_err() {
            // The folder it came from is gone. It must not stay with what the
            // engines wrote
            to.remove_all(new)?;
        }
        Ok(Take::Left)
    }
}

/// A folder beside a destination in which a copy is made. Only root can enter
/// it, so nobody can change what is in there, and one that holds exactly one
/// entry named like the task can only be ours.
struct Partial {
    dir: Dir,
    name: OsString,
    tag: OsString,
}

impl Partial {
    /// Other names are used when somebody has taken the first.
    const NAMES: u32 = 100;

    fn name(tag: &str, n: u32) -> Result<OsString> {
        component(OsStr::new(tag))?;
        Ok(match n {
            0 => format!(".dc-part-{tag}"),
            n => format!(".dc-part-{tag}-{n}"),
        }
        .into())
    }

    fn make(to: &Dir, tag: &str) -> Result<Partial> {
        for n in 0..Partial::NAMES {
            let name = Partial::name(tag, n)?;
            let dir = match to.mkdir(&name, 0o700) {
                Ok((dir, _)) => dir,
                // Something else has the name, or took it at once
                Err(Error::Link) => continue,
                Err(e) if e.is_not_found() => continue,
                Err(e) => return Err(e),
            };
            if Partial::usable(to, &dir, tag)? {
                let part = Partial {
                    dir,
                    name,
                    tag: tag.into(),
                };
                part.dir.remove_all(tag)?;
                return Ok(part);
            }
        }
        Err(Errno::EXIST.into())
    }

    /// Whether a folder with such a name is one of ours, empty or left behind.
    fn usable(to: &Dir, dir: &Dir, tag: &str) -> Result<bool> {
        let st = dir.stat()?;
        let private = st.uid == 0 && st.mode & 0o077 == 0;
        if !private && keeps_owners(to, tag)? {
            return Ok(false);
        }
        for entry in dir.entries()? {
            if entry? != tag {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn fill(&self, from: &Dir, name: &OsStr, go_on: &mut dyn FnMut(u64) -> bool) -> Result<FileId> {
        copy(
            from,
            name,
            &self.dir,
            &self.tag,
            &mut Progress { go_on, done: 0 },
            0,
        )?;
        Ok(self.dir.lstat(&self.tag)?.id)
    }

    /// Removes the copy, if it is still in there, and the folder.
    fn remove(self, to: &Dir) {
        let _ = self.dir.remove_all(&self.tag);
        let _ = to.remove_empty(&self.name);
    }
}

/// Whether the file system of a folder remembers owners and permission bits.
/// External drives often have one that does not: there everything belongs to
/// everyone, and a new folder never looks private.
fn keeps_owners(dir: &Dir, tag: &str) -> Result<bool> {
    let name = format!(".dc-part-{tag}.probe");
    let file = match dir.open_file(&name, Access::Write, Create::New(0o600)) {
        // Somebody has the name: no reason to trust the folder in question
        Err(e) if e.is_taken() => return Ok(true),
        other => other?,
    };
    let st = kernel::fstat(file.as_fd())?;
    dir.remove_file_if(&name, st.id)?;
    Ok(st.uid == 0 && st.mode & 0o077 == 0)
}

struct Progress<'a> {
    go_on: &'a mut dyn FnMut(u64) -> bool,
    done: u64,
}

impl Progress<'_> {
    fn copied(&mut self, n: u64) -> Result<()> {
        self.done += n;
        if (self.go_on)(self.done) {
            Ok(())
        } else {
            Err(Error::Stopped)
        }
    }
}

fn copy(
    from: &Dir,
    name: &OsStr,
    to: &Dir,
    new: &OsStr,
    progress: &mut Progress<'_>,
    depth: usize,
) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::Depth);
    }
    match from.lstat(name)?.kind {
        Kind::Dir => {
            let source = from.sub(name)?;
            let (copy_of, made) = to.mkdir(new, 0o700)?;
            if !made {
                return Err(Errno::EXIST.into());
            }
            for entry in source.entries()? {
                let entry = entry?;
                copy(&source, &entry, &copy_of, &entry, progress, depth + 1)?;
            }
            settle(copy_of.as_fd(), &source.stat()?)?;
            Ok(kernel::sync(copy_of.as_fd())?)
        }
        Kind::File => {
            let source = from.open_file(name, Access::Read, Create::Never)?;
            let copy_of = to.open_file(new, Access::Write, Create::New(0o600))?;
            copy_data(&source, &copy_of, progress)?;
            settle(copy_of.as_fd(), &kernel::fstat(source.as_fd())?)?;
            Ok(kernel::sync(copy_of.as_fd())?)
        }
        Kind::Link | Kind::Other => Ok(()),
    }
}

fn copy_data(mut source: &File, mut to: &File, progress: &mut Progress<'_>) -> Result<()> {
    let mut total = 0;
    loop {
        // Lets the kernel copy where it can
        let n = io::copy(&mut (&mut source).take(CHUNK), &mut to)?;
        if n == 0 {
            break;
        }
        total += n;
        progress.copied(n)?;
    }
    // The original is deleted after this: an end that came too early must not
    // pass for a complete copy
    if total < kernel::fstat(source.as_fd())?.size {
        return Err(Error::Io(io::ErrorKind::UnexpectedEof.into()));
    }
    Ok(())
}

/// Gives a copy the owner, the permission bits and the time of the original.
fn settle(fd: BorrowedFd<'_>, st: &Stat) -> Result<()> {
    match kernel::chown(fd, st.uid, st.gid).and_then(|()| kernel::chmod(fd, st.mode & 0o777)) {
        // A file system that has neither
        Ok(()) | Err(Errno::PERM | Errno::OPNOTSUPP) => {}
        Err(e) => return Err(e.into()),
    }
    let _ = kernel::set_modified(fd, st.mtime);
    Ok(())
}
