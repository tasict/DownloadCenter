//! Handing the data of a torrent over while it goes on being seeded: every file
//! in the private folder gets a second name at the destination.
//!
//! Neither side is to be trusted. An engine writes to the private folder, and
//! one that was taken over can put anything there, files of other accounts
//! included. At the destination the user can rename and replace whatever is not
//! in a folder of root's.
//!
//! # Cut off anywhere
//!
//! A folder made at the destination stays closed (root's, 0700) until all is in
//! it, so nobody else has touched it when the work goes on. But being closed
//! proves nothing, for whoever may rename a folder of root's can put it there:
//! the caller writes down which one it is before anything is put into it
//! ([`HandOver::made`]), and is asked about it afterwards. One that was not
//! written down any more is empty, and is made again.
//!
//! A file is given to its new owner after it has its new name. One in the private
//! folder that is the user's and has none was given away by an attempt that did
//! not last, which only the caller can know as well ([`HandOver::known`]).

use std::ffi::{OsStr, OsString};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

use rustix::fs::OFlags;
use rustix::io::Errno;

use crate::dir::{component, others_can_read};
use crate::stat::{FileId, Kind, Snapshot, Stat};
use crate::tree::MAX_DEPTH;
use crate::{Access, Create, Dir, Error, Result, kernel};

/// The permission bits of a file that was handed over.
const DELIVERED: u32 = 0o664;

/// A file of a torrent.
#[derive(Clone, Copy, Debug)]
pub struct Part<'a> {
    /// Its path below the top folder.
    pub below: &'a Path,
    /// It has no contents, and may be missing in the private folder.
    pub empty: bool,
}

/// What is at the destination before the work begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Already {
    /// Nothing: the name has to be free.
    Nothing,
    /// The folder an attempt that was cut off had made: [`HandOver::known`] says
    /// whether it is the one.
    Begun,
    /// The data that was complete at the time, handed over in the folder with
    /// this inode, if that is known. Files that were chosen since go beside it,
    /// and whatever has the name of one of them stays.
    Earlier(Option<u64>),
}

/// How the data of a torrent is handed over ([`Dir::hand_over`]).
pub struct HandOver<'a> {
    /// The top folder, or the only file, as it is called in the private folder.
    pub top: &'a OsStr,
    /// What to hand over of the top folder, best one folder after the other.
    /// `None` when the top is the only file.
    pub parts: Option<&'a [Part<'a>]>,
    /// The accounts the engines write as. An engine can put whatever it can
    /// rename into the private folder: with root among these, when it is not
    /// root itself, that would be given away.
    pub owners: &'a [u32],
    /// Whether an earlier attempt gave this file to the user, or had made this
    /// folder.
    pub known: &'a dyn Fn(&Snapshot) -> bool,
    /// The account that gets everything.
    pub to: (u32, u32),
    pub already: Already,
    /// Told what got the new name, and with [`Already::Earlier`] of each folder
    /// made in one of the user's: before anything is put into it. An error ends
    /// the work.
    pub made: &'a mut dyn FnMut(&Snapshot) -> Result<()>,
    /// Asked before each file. The work ends with [`Error::Stopped`] when it says
    /// no, and can be gone on with.
    pub go_on: &'a mut dyn FnMut() -> bool,
}

/// Why nothing was handed over.
#[derive(Debug)]
pub struct NotHanded {
    pub error: Error,
    /// What it is about, below the destination or the private folder.
    pub path: PathBuf,
    /// It is in the private folder.
    pub private: bool,
}

/// What came of one file.
enum Put {
    Done(FileId),
    /// Something else has the name.
    Taken,
    /// It was there before, and the user has removed it.
    Gone,
}

/// A folder at the destination that is being filled, with the one its files
/// are in.
struct Level {
    /// The part of the path it is for.
    name: OsString,
    /// `None` when the engine has not made it, for want of files with contents.
    from: Option<Dir>,
    to: Dir,
    /// Nobody else can change what is in it.
    closed: bool,
    /// It was made for this, and is to be given away.
    ours: bool,
}

impl Dir {
    /// Gives the files of a torrent in this private folder a name in `to` as
    /// well, under the top folder or name `new`, and makes them the user's.
    /// Nothing that is there is replaced, and no link is followed.
    ///
    /// Returns what was left out because something else has its name: only with
    /// [`Already::Earlier`], otherwise that is an error, and what was handed over
    /// until then is taken back.
    ///
    /// Both folders have to be on the same volume, and that has to know hard
    /// links.
    pub fn hand_over(
        &self,
        to: &Dir,
        new: impl AsRef<OsStr>,
        how: &mut HandOver<'_>,
    ) -> std::result::Result<Vec<PathBuf>, NotHanded> {
        let new = new.as_ref();
        let result = match how.parts {
            None => how.hand_file(self, to, new),
            Some(parts) => how.hand_folder(self, to, new, parts),
        };
        result.map_err(|mut failed| {
            let top = if failed.private { how.top } else { new };
            failed.path = if failed.path.as_os_str().is_empty() {
                top.into()
            } else {
                Path::new(top).join(&failed.path)
            };
            failed
        })
    }

    /// Makes sure that everything on the volume of this folder survives a loss
    /// of power.
    pub fn sync_volume(&self) -> Result<()> {
        Ok(kernel::sync_volume(self.as_fd())?)
    }
}

type Handed<T> = std::result::Result<T, NotHanded>;

/// Something about the destination.
fn there(path: &Path, error: impl Into<Error>) -> NotHanded {
    NotHanded {
        error: error.into(),
        path: path.to_owned(),
        private: false,
    }
}

/// Something about the private folder.
fn here(path: &Path, error: impl Into<Error>) -> NotHanded {
    NotHanded {
        private: true,
        ..there(path, error)
    }
}

impl HandOver<'_> {
    fn hand_file(&mut self, from: &Dir, to: &Dir, new: &OsStr) -> Handed<Vec<PathBuf>> {
        let whole = Path::new("");
        if !(self.go_on)() {
            return Err(there(whole, Error::Stopped));
        }
        let left = || Ok(vec![PathBuf::from(new)]);
        let earlier = matches!(self.already, Already::Earlier(_));
        let id = match self.put(from, self.top, to, new, whole)? {
            Put::Done(id) => id,
            Put::Gone => return Ok(Vec::new()),
            Put::Taken if earlier => return left(),
            Put::Taken => return Err(there(whole, Errno::EXIST)),
        };
        let result = match to.lstat(new) {
            Ok(now) if now.id == id => (self.made)(&now.into()),
            Ok(_) => Err(Error::Changed),
            Err(e) if e.is_not_found() => Err(Error::Changed),
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => Ok(Vec::new()),
            Err(error) => {
                let _ = to.remove_file_if(new, id);
                Err(there(whole, error))
            }
        }
    }

    fn hand_folder(
        &mut self,
        from: &Dir,
        to: &Dir,
        new: &OsStr,
        parts: &[Part<'_>],
    ) -> Handed<Vec<PathBuf>> {
        let whole = Path::new("");
        let source = source(from, self.top).map_err(|e| here(whole, e))?;
        let Some(mut top) = self.open_top(to, new).map_err(|e| there(whole, e))? else {
            let all = parts.iter().map(|part| Path::new(new).join(part.below));
            return Ok(all.collect());
        };
        let id = top.to.stat().map_err(|e| there(whole, e))?.id;
        if !top.closed && matches!(self.already, Already::Begun) {
            // It is given away last, so all is in it
            let mut top = vec![top];
            return self.close(&mut top, 0, whole).map(|()| Vec::new());
        }
        top.from = source;
        let ours = top.ours;
        let mut levels = vec![top];
        let mut left = Vec::new();
        let filled = self.fill(&mut levels, parts, &mut left);
        let filled = filled.and_then(|()| self.close(&mut levels, 1, whole));
        if let Err(failed) = filled {
            if !ours {
                // What is there already is the user's, and so is this
                let _ = self.close(&mut levels, 0, whole);
            } else if !matches!(failed.error, Error::Stopped) {
                take_back(&levels[0].to, to, new, id);
            }
            return Err(failed);
        }
        // Another name since: the data is not where it will be looked for. It is
        // the user's nevertheless
        let still = to.lstat(new).is_ok_and(|now| now.id == id);
        self.close(&mut levels, 0, whole)?;
        if !still && ours {
            return Err(there(whole, Error::Changed));
        }
        for path in &mut left {
            *path = Path::new(new).join(&*path);
        }
        Ok(left)
    }

    /// The folder all goes to. `None` when something else has its name and all is
    /// to be left out.
    fn open_top(&mut self, to: &Dir, new: &OsStr) -> Result<Option<Level>> {
        let level = |to: Dir, (closed, ours): (bool, bool)| Level {
            name: new.to_owned(),
            from: None,
            to,
            closed,
            ours,
        };
        let there = match self.already {
            Already::Nothing => None,
            Already::Begun => match to.sub(new) {
                Err(e) if e.is_not_found() => return Err(Error::Changed),
                other => Some(other?),
            },
            Already::Earlier(_) => match to.sub(new) {
                Err(Error::Link) => return Ok(None),
                Err(e) if e.is_not_found() => None,
                other => Some(other?),
            },
        };
        let Some(there) = there else {
            return match self.make(to, new) {
                Err(e) if is_in_the_way(&e) && matches!(self.already, Already::Earlier(_)) => {
                    Ok(None)
                }
                made => Ok(Some(level(made?, (true, true)))),
            };
        };
        let now = Snapshot::of(&there)?;
        match (self.already, self.standing(&now)) {
            (Already::Begun, _) if !(self.known)(&now) => Err(Error::Changed),
            (_, Some(how)) => Ok(Some(level(there, how))),
            (Already::Begun, None) => Ok(Some(level(there, (false, false)))),
            (Already::Earlier(inode), None) if inode == Some(now.stat.id.ino) => {
                Ok(Some(level(there, (false, false))))
            }
            _ => Ok(None),
        }
    }

    /// Whether a folder that is there is closed, and whether it was made for
    /// this and is still to be given away. `None`: it is neither that nor the
    /// user's.
    fn standing(&self, folder: &Snapshot) -> Option<(bool, bool)> {
        let st = &folder.stat;
        let closed = is_closed(st);
        // Not closed any more, but not the user's yet: cut off between the two
        if st.uid == 0 && (closed || self.to.0 != 0) && (self.known)(folder) {
            return Some((closed, true));
        }
        (st.uid == self.to.0).then_some((false, false))
    }

    /// Makes a folder that is closed to everybody else, in one that is not.
    /// Whoever may change that can put another in its place at once.
    fn make(&mut self, to: &Dir, name: &OsStr) -> Result<Dir> {
        let name = component(name)?;
        match kernel::mkdir(to.as_fd(), name, 0o700) {
            Err(Errno::EXIST) => {
                // One that was made, and nobody was told: that is empty
                let there = to.lstat(name)?;
                if there.kind != Kind::Dir || !is_closed(&there) {
                    return Err(Errno::EXIST.into());
                }
                to.remove_empty(name)?;
                kernel::mkdir(to.as_fd(), name, 0o700)?;
            }
            other => other?,
        }
        let made = match to.sub(name) {
            Err(e) if e.is_not_found() => return Err(Error::Changed),
            other => other?,
        };
        let is_new = |made: &Dir| Ok::<_, Error>(made.entries()?.next().is_none());
        let st = made.stat()?;
        if st.uid != 0 || !is_new(&made)? {
            return Err(Error::Changed);
        }
        if st.mode & 0o077 != 0 {
            // What the folder it is in passes on to new ones
            made.chmod(0o700)?;
            if !is_new(&made)? {
                return Err(Error::Changed);
            }
        }
        if let Err(error) = Snapshot::of(&made).and_then(|now| (self.made)(&now)) {
            take_back(&made, to, name, st.id);
            return Err(error);
        }
        Ok(made)
    }

    fn fill(
        &mut self,
        levels: &mut Vec<Level>,
        parts: &[Part<'_>],
        left: &mut Vec<PathBuf>,
    ) -> Handed<()> {
        for part in parts {
            let path = part.below;
            if !(self.go_on)() {
                return Err(there(path, Error::Stopped));
            }
            let plain = path.components().all(|c| matches!(c, Component::Normal(_)));
            let (Some(name), true) = (path.file_name(), plain) else {
                left.push(path.to_owned());
                continue;
            };
            if !self.enter(levels, path)? {
                left.push(path.to_owned());
                continue;
            }
            let level = levels.last().ok_or_else(|| there(path, Error::Name))?;
            let put = if part.empty {
                let made = self.put_empty(level, name);
                made.map_err(|e| there(path, e))?
            } else {
                let from = level.from.as_ref();
                let from = from.ok_or_else(|| here(path, Errno::NOENT))?;
                self.put(from, name, &level.to, name, path)?
            };
            match put {
                Put::Done(_) | Put::Gone => {}
                Put::Taken if matches!(self.already, Already::Earlier(_)) => {
                    left.push(path.to_owned());
                }
                Put::Taken => return Err(there(path, Errno::EXIST)),
            }
        }
        Ok(())
    }

    /// Goes to the folder a file is for, leaving those it is not in. `false`
    /// when something else is in the place of one.
    fn enter(&mut self, levels: &mut Vec<Level>, path: &Path) -> Handed<bool> {
        let folders = path.parent().unwrap_or(Path::new(""));
        let mut wanted = folders.components().peekable();
        // The first level is the top folder
        let mut same = 1;
        while let (Some(level), Some(name)) = (levels.get(same), wanted.peek()) {
            if level.name != name.as_os_str() {
                break;
            }
            same += 1;
            wanted.next();
        }
        self.close(levels, same, path)?;
        for name in wanted {
            let name = name.as_os_str();
            if levels.len() > MAX_DEPTH {
                return Err(there(path, Error::Depth));
            }
            let Some(above) = levels.last() else {
                return Ok(false);
            };
            let from = match &above.from {
                Some(from) => source(from, name).map_err(|e| here(path, e))?,
                None => None,
            };
            let level = self.open_level(above, name).map_err(|e| there(path, e))?;
            let Some(level) = level else { return Ok(false) };
            levels.push(Level { from, ..level });
        }
        Ok(true)
    }

    fn open_level(&mut self, above: &Level, name: &OsStr) -> Result<Option<Level>> {
        let level = |to: Dir, (closed, ours): (bool, bool)| Level {
            name: name.to_owned(),
            from: None,
            to,
            closed,
            ours,
        };
        if above.closed {
            // Whatever is in there was made for this, now or before it was cut
            // off
            let to = above.to.mkdir(name, 0o700)?.0;
            return Ok(Some(level(to, (true, true))));
        }
        match above.to.sub(name) {
            Ok(to) => {
                if let Some(how) = self.standing(&Snapshot::of(&to)?) {
                    return Ok(Some(level(to, how)));
                }
            }
            Err(e) if is_in_the_way(&e) || e.is_not_found() => {}
            Err(e) => return Err(e),
        }
        match self.make(&above.to, name) {
            Err(e) if is_in_the_way(&e) => Ok(None),
            made => Ok(Some(level(made?, (true, true)))),
        }
    }

    /// Gives away the folders that were made below the first `keep`.
    fn close(&self, levels: &mut Vec<Level>, keep: usize, path: &Path) -> Handed<()> {
        while levels.len() > keep {
            let Some(level) = levels.pop() else { break };
            if level.ours {
                self.release(&level.to).map_err(|e| there(path, e))?;
            }
        }
        Ok(())
    }

    fn release(&self, folder: &Dir) -> Result<()> {
        without_owners(kernel::chmod(folder.as_fd(), 0o775))?;
        without_owners(kernel::chown(folder.as_fd(), self.to.0, self.to.1))
    }

    /// Gives a file of the private folder its new name, then its new owner.
    fn put(&self, from: &Dir, name: &OsStr, to: &Dir, new: &OsStr, path: &Path) -> Handed<Put> {
        let new = component(new).map_err(|e| there(path, e))?;
        let held = match from.hold(name) {
            // A link, for a kernel that does not know O_PATH
            Err(e) if e.errno() == Some(Errno::LOOP) => Err(Error::NotRegular),
            other => other,
        };
        let held = held.map_err(|e| here(path, e))?;
        let st = from.look(held.as_fd(), name).map_err(|e| here(path, e))?;
        if st.kind != Kind::File {
            return Err(here(path, Error::NotRegular));
        }
        let is_there = || match to.lstat(new) {
            Ok(now) => Ok(Some(now.id == st.id)),
            Err(e) if e.is_not_found() => Ok(None),
            Err(e) => Err(there(path, e)),
        };
        let is_engines = self.owners.contains(&st.uid);
        if !is_engines {
            let given = st.uid == self.to.0;
            match is_there()? {
                Some(true) => return Ok(Put::Done(st.id)),
                _ if given && (self.known)(&st.into()) => {}
                None if given && matches!(self.already, Already::Earlier(_)) => {
                    return Ok(Put::Gone);
                }
                Some(false) if given && matches!(self.already, Already::Earlier(_)) => {
                    return Ok(Put::Taken);
                }
                _ => return Err(here(path, Error::Owner)),
            }
        }
        let is_usual = || match st.mode & 0o7777 {
            DELIVERED => others_can_read(held.as_fd(), &st),
            _ => Ok(false),
        };
        if is_engines && !is_usual().map_err(|e| here(path, e))? {
            // Made in a folder that passes an access control list on, or by an
            // engine that is up to something. It goes on reading the file, and is
            // one of the others once that is the user's
            let opened = reopen(from, name, st.id).and_then(|file| {
                kernel::remove_acl(file.as_fd())?;
                without_owners(kernel::chmod(file.as_fd(), DELIVERED))
            });
            opened.map_err(|e| here(path, e))?;
        }
        match kernel::link_open(held.as_fd(), to.as_fd(), new) {
            Ok(()) => {}
            Err(Errno::EXIST) if is_there()? == Some(true) => {}
            Err(Errno::EXIST) => return Ok(Put::Taken),
            Err(e) => return Err(there(path, e)),
        }
        // One that was given away before keeps the group it has as well
        if is_engines && (st.uid, st.gid) != self.to {
            let given = self.give(held.as_fd(), from, name, st.id);
            given.map_err(|e| there(path, e))?;
        }
        Ok(Put::Done(st.id))
    }

    /// Makes a held file the user's.
    fn give(&self, held: BorrowedFd<'_>, from: &Dir, name: &OsStr, id: FileId) -> Result<()> {
        let (uid, gid) = self.to;
        match kernel::chown_path(held, uid, gid) {
            // A kernel that needs the file open for reading
            Err(Errno::INVAL | Errno::NOSYS | Errno::BADF) => {
                let file = reopen(from, name, id)?;
                without_owners(kernel::chown(file.as_fd(), uid, gid))
            }
            other => without_owners(other),
        }
    }

    fn put_empty(&self, level: &Level, name: &OsStr) -> Result<Put> {
        let file = match level
            .to
            .open_file(name, Access::Write, Create::New(DELIVERED))
        {
            Err(e) if e.is_taken() && level.closed => {
                // From before it was cut off
                level.to.open_file(name, Access::Write, Create::Never)?
            }
            Err(e) if e.is_taken() => {
                // Without contents one is as good as the other
                let st = level.to.lstat(name)?;
                let same = st.kind == Kind::File && st.size == 0;
                return Ok(if same { Put::Done(st.id) } else { Put::Taken });
            }
            other => other?,
        };
        let st = kernel::fstat(file.as_fd())?;
        if st.size != 0 {
            return Ok(Put::Taken);
        }
        // Like the files that were downloaded, whatever the umask
        without_owners(kernel::chmod(file.as_fd(), DELIVERED))?;
        without_owners(kernel::chown(file.as_fd(), self.to.0, self.to.1))?;
        Ok(Put::Done(st.id))
    }
}

/// Opens a file that was looked at, for what O_PATH does not allow.
fn reopen(from: &Dir, name: &OsStr, id: FileId) -> Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = kernel::open(from.as_fd(), component(name)?, flags, 0)?;
    match kernel::fstat(file.as_fd())?.id == id {
        true => Ok(file),
        false => Err(Error::Changed),
    }
}

/// Root's, and nobody else can enter it.
fn is_closed(folder: &Stat) -> bool {
    folder.uid == 0 && folder.mode & 0o077 == 0
}

/// Something else has the name, or got it at once.
fn is_in_the_way(error: &Error) -> bool {
    error.is_taken() || matches!(error, Error::Changed | Error::Link)
}

/// The private folder something is in, if the engine has made it.
fn source(from: &Dir, name: &OsStr) -> Result<Option<Dir>> {
    match from.sub(name) {
        Ok(dir) => Ok(Some(dir)),
        Err(e) if e.is_not_found() => Ok(None),
        Err(e) => Err(e),
    }
}

/// Some file systems know neither owners nor permission bits.
fn without_owners(result: std::result::Result<(), Errno>) -> Result<()> {
    match result {
        Ok(()) | Err(Errno::PERM | Errno::OPNOTSUPP) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Removes a closed folder with what was put into it. It is emptied through its
/// descriptor: its name can lead to somebody else's by now.
fn take_back(folder: &Dir, to: &Dir, new: &OsStr, id: FileId) {
    let names = folder
        .entries()
        .and_then(Iterator::collect::<Result<Vec<_>>>);
    for name in names.unwrap_or_default() {
        let _ = folder.remove_all(&name);
    }
    if to.lstat(new).is_ok_and(|now| now.id == id) {
        let _ = to.remove_empty(new);
    }
}
