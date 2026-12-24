//! Data of a torrent that is at its destination already, before there is any in
//! the private folder: which files there are the torrent's, and giving those a
//! second name in the private folder, for the engine to go on with.
//!
//! The files are the user's, and what the engine does to its copy it does to
//! them. So a file is only taken over when its contents say that it is the
//! torrent's:
//!
//! - It is a regular file with a single name that belongs to an account the data
//!   is given to, and is not larger than the torrent's. Links are not followed.
//! - Every piece that is there as a whole matches its hash. One that goes past
//!   the end of a file, or into one that is not there, says nothing.
//! - At least one of the pieces that match is not the same byte all over: that
//!   much has many a file that is something else.
//! - All or nothing. When a file has the name of one of the torrent but does not
//!   qualify, the user has changed the data, and nothing of it is taken over. A
//!   file that has no piece to tell it by is only left out.
//!
//! What is still missing, the engine writes into the user's file, also when that
//! is only the part of a piece which a neighbour lacks. Only root can do that. An
//! engine that is not gets a copy of such a file instead of another name for it,
//! see `complete.rs`, and also of one that others cannot read.
//!
//! Reading takes hours at worst, and meanwhile the user goes on using the files.
//! So each is looked at again whenever it is opened again, and right before it
//! gets the other name, which it gets through its descriptor: it has to be the
//! same file, and nothing of it may have changed.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{File, Permissions};
use std::io::{self, Read};
use std::os::unix::fs::{FileExt, PermissionsExt, fchown};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use dcd_safefs::{Access, Create, Dir, Error, FileId, Result, Snapshot, Stat, is_open_to_all};
use dcd_torrent::{LONGEST_PATHS, Torrent};
use sha1::{Digest, Sha1};

use super::delete::Below;
use super::moment;
use super::private::open_work;

const HASH: usize = 20;
const BLOCK: usize = 1 << 20;
/// What a copy is called in the private folder until all of it is there.
const COPY: &str = ".dc-copy";

/// What a torrent is made of. The files are those the engine lists, with the
/// names it gives them, and in its order.
#[derive(Clone, Copy)]
pub(super) struct Layout<'a> {
    pub piece_length: u64,
    /// The SHA-1 hashes of the pieces, one after the other.
    pub pieces: &'a [u8],
    pub files: &'a [Part],
}

#[derive(Clone, Debug, Default)]
pub(super) struct Part {
    /// With the top folder in front, if it has one.
    pub path: PathBuf,
    pub size: u64,
    /// It is not a file, only zeros between two of them.
    pub is_padding: bool,
    pub wanted: bool,
}

/// What a check may cost at most.
#[derive(Clone, Copy, Debug)]
pub(super) struct Budget {
    pub bytes: u64,
    pub opens: u32,
    pub time: Duration,
}

impl Default for Budget {
    fn default() -> Budget {
        Budget {
            bytes: 2 << 40,
            opens: 2_000_000,
            time: Duration::from_secs(6 * 3600),
        }
    }
}

/// Where to look, and what is taken over from there.
#[derive(Clone, Copy)]
pub(super) struct Adoption<'a> {
    pub layout: Layout<'a>,
    pub private: &'a Dir,
    /// The other one of the two an older version can have left (see `place`).
    pub other: Option<&'a Dir>,
    pub to: &'a Dir,
    /// What the top folder or the only file is called there.
    pub root: &'a OsStr,
    /// The accounts the files may belong to.
    pub owners: &'a [u32],
    /// The engine can write to files of these accounts.
    pub completes: bool,
    /// Whether the private folder has a copy of this file, made here.
    pub has_copy: &'a dyn Fn(&Path, &Snapshot) -> bool,
    /// What is known of the file with this number, should the private folder have
    /// a name of it.
    pub knows: &'a dyn Fn(usize) -> Known,
    /// Told what is going to be copied, by the paths in the torrent, before
    /// anything gets a name in the private folder.
    pub copies: &'a dyn Fn(&[Copied<'_>]) -> Result<()>,
    pub budget: Budget,
    /// Asked before every megabyte.
    pub go_on: &'a dyn Fn() -> bool,
}

/// What is known of a file that has a name in the private folder from earlier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Known {
    Complete,
    /// Pieces of it are missing.
    Short,
    /// It is what a task left that is gone, or a run of an older version that was
    /// cut off: it is read like the others.
    Nothing,
}

/// Why nothing is taken over.
#[derive(Debug)]
pub(super) enum NotAdopted {
    Stopped,
    /// It has no SHA-1 hashes, or not as many as its files have pieces.
    NoHashes,
    OtherVolume,
    Folder(Error),
    /// None of the files is there.
    Nothing,
    /// None of those that are there has a piece to tell it by.
    Unknown,
    /// This one is not a file to be taken over.
    Unfit(PathBuf),
    /// This one is not what the torrent says.
    Differs(PathBuf),
    /// Somebody did something to this one while it was looked at.
    Changed(PathBuf),
    TooMuch,
    /// It cannot get another name in the private folder.
    NotLinked(PathBuf, Error),
}

impl fmt::Display for NotAdopted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            NotAdopted::Stopped => "the check was stopped",
            NotAdopted::NoHashes => "the torrent has no SHA-1 hashes that fit its files",
            NotAdopted::OtherVolume => "the private folder is on another volume",
            NotAdopted::Folder(error) => return write!(f, "{error}"),
            NotAdopted::Nothing => "none of the torrent's files is there",
            NotAdopted::Unknown => "no file there can be checked against the torrent",
            NotAdopted::Unfit(path) => return write!(f, "{path:?} cannot be taken over"),
            NotAdopted::Differs(path) => return write!(f, "{path:?} differs from the torrent"),
            NotAdopted::Changed(path) => {
                return write!(f, "{path:?} changed while it was checked");
            }
            NotAdopted::TooMuch => "there is too much to be checked",
            NotAdopted::NotLinked(path, error) => return write!(f, "{path:?}: {error}"),
        };
        f.write_str(text)
    }
}

/// A file, and what it is copied from.
pub type Copied<'a> = (&'a Path, &'a Snapshot);

type Checked<T> = std::result::Result<T, NotAdopted>;

/// A file at the destination.
#[derive(Clone, Debug)]
struct Found {
    /// Below the destination.
    path: PathBuf,
    now: Snapshot,
    /// It is the copy of an earlier time, and is not checked here.
    ours: bool,
    /// The private folder has it already. It is replaced there when the engine
    /// has to get a copy.
    is_linked: bool,
    /// The private folder has a copy already.
    has_copy: bool,
    is_complete: bool,
    /// An account that has nothing to do with it can read it.
    is_open: bool,
    /// Otherwise it is only read, for the sake of its neighbours.
    wanted: bool,
    /// A piece has shown that it is the torrent's.
    told: bool,
    /// How much of it is in pieces that match.
    right: u64,
    /// The engine gets a copy.
    copied: bool,
}

/// What is there, by its place in the torrent.
type Present = BTreeMap<usize, Found>;

/// What is the torrent's, and can be taken over.
#[derive(Debug)]
pub(super) struct Adoptable(Present);

/// What a check has cost.
struct Cost {
    bytes: u64,
    opens: u32,
    since: Instant,
}

/// What an engine is to go on from, in the words of a task.
pub(super) struct Wanted<'a> {
    pub torrent: &'a Torrent,
    /// Whether the file with this number is downloaded.
    pub wants: &'a dyn Fn(usize) -> bool,
    /// The private folder; it is there.
    pub work: &'a Path,
    pub to: &'a Path,
    pub root: &'a str,
    /// The account the data is given to; 0 for the owner of the folder, whose
    /// files may then also be root's, which older versions left.
    pub owner: u32,
    /// The account of the engine.
    pub engine: (u32, u32),
    pub has_copy: &'a dyn Fn(&Path, &Snapshot) -> bool,
    pub knows: &'a dyn Fn(usize) -> Known,
    pub copies: &'a dyn Fn(&[Copied<'_>]) -> Result<()>,
    pub go_on: &'a dyn Fn() -> bool,
}

/// Takes over what is the torrent's at its destination, and tells how many files
/// the private folder did not have yet. It can take hours: for a thread of its
/// own.
pub(super) fn adopt(wanted: &Wanted<'_>) -> Checked<usize> {
    let torrent = wanted.torrent;
    if torrent.paths_length() > LONGEST_PATHS {
        return Err(NotAdopted::TooMuch);
    }
    let size = |size: i64| u64::try_from(size).map_err(|_| NotAdopted::NoHashes);
    let parts = torrent.files().map(|file| {
        Ok(Part {
            path: file.path().into(),
            size: size(file.size)?,
            is_padding: file.is_padding,
            wanted: (wanted.wants)(file.index),
        })
    });
    let parts = parts.collect::<Checked<Vec<Part>>>()?;
    let private = open_work(wanted.work, wanted.engine.0, false).map_err(NotAdopted::Folder)?;
    // Of a run that was cut off
    let _ = private.remove_file(COPY);
    let to = Dir::open_real(wanted.to).map_err(NotAdopted::Folder)?;
    let other = match wanted.work.extension() {
        Some(_) => wanted.work.with_extension(""),
        None => wanted.work.with_extension("seed"),
    };
    let other = open_work(&other, wanted.engine.0, false).ok();
    let owners = match wanted.owner {
        0 => vec![to.stat().map_err(NotAdopted::Folder)?.uid, 0],
        owner => vec![owner],
    };
    let adoption = Adoption {
        layout: Layout {
            piece_length: size(torrent.piece_length())?,
            pieces: torrent.pieces().ok_or(NotAdopted::NoHashes)?,
            files: &parts,
        },
        private: &private,
        other: other.as_ref(),
        to: &to,
        root: OsStr::new(wanted.root),
        owners: &owners,
        completes: wanted.engine.0 == 0,
        has_copy: wanted.has_copy,
        knows: wanted.knows,
        copies: wanted.copies,
        budget: Budget::default(),
        go_on: wanted.go_on,
    };
    let adoptable = adoption.check()?;
    adoption.link(&adoptable, wanted.engine)
}

impl Layout<'_> {
    /// Where each file begins, and the end of the last one. `None` when the
    /// hashes are not those of so much data.
    fn starts(&self) -> Option<Vec<u64>> {
        let mut starts = Vec::with_capacity(self.files.len() + 1);
        let mut end = 0_u64;
        starts.push(end);
        for file in self.files {
            end = end.checked_add(file.size)?;
            starts.push(end);
        }
        let hashes = (self.pieces.len() / HASH) as u64;
        let fits = self.piece_length > 0
            && self.pieces.len().is_multiple_of(HASH)
            && end.div_ceil(self.piece_length) == hashes;
        fits.then_some(starts)
    }
}

impl Adoption<'_> {
    /// Finds out which files can be taken over. It only reads.
    pub fn check(&self) -> Checked<Adoptable> {
        let mut root = Path::new(self.root).components();
        let is_name = matches!(root.next(), Some(Component::Normal(name)) if name == self.root);
        if !is_name {
            return Err(NotAdopted::Folder(Error::Name));
        }
        let starts = self.layout.starts().ok_or(NotAdopted::NoHashes)?;
        let volume = |dir: &Dir| dir.stat().map(|st| st.id.dev).map_err(NotAdopted::Folder);
        if volume(self.private)? != volume(self.to)? {
            return Err(NotAdopted::OtherVolume);
        }
        let mut cost = Cost {
            bytes: 0,
            opens: 0,
            since: Instant::now(),
        };
        let mut present = self.look(&mut cost)?;
        if !present.values().any(|file| file.wanted) {
            return Err(NotAdopted::Nothing);
        }
        Reader {
            adoption: self,
            starts: &starts,
            below: Below::new(self.to),
            open: None,
            cost,
            block: vec![0; BLOCK],
        }
        .read(&mut present)?;
        let files = self.layout.files;
        present.retain(|_, file| file.wanted && (file.ours || file.told));
        for (index, file) in &mut present {
            file.is_complete |= file.right == files[*index].size;
            let is_of_use = file.is_complete && file.is_open;
            file.copied = !(self.completes || file.has_copy || is_of_use);
        }
        if present.is_empty() {
            return Err(NotAdopted::Unknown);
        }
        Ok(Adoptable(present))
    }

    fn look(&self, cost: &mut Cost) -> Checked<Present> {
        let files = self.layout.files;
        let top = files.first().and_then(|file| file.path.iter().next());
        let mut below = Below::new(self.to);
        let mut private = Below::new(self.private);
        let mut other = self.other.map(Below::new);
        let mut present = Present::new();
        for (index, file) in files.iter().enumerate() {
            self.go_on(cost)?;
            let mut names = file.path.components();
            let is_plain = |name: Component<'_>| matches!(name, Component::Normal(_));
            if file.is_padding
                || file.size == 0
                || !names.clone().all(is_plain)
                || names.next().map(|name| name.as_os_str()) != top
            {
                continue;
            }
            let path = Path::new(self.root).join(names.as_path());
            // Without the slash that joining nothing leaves
            let path = PathBuf::from_iter(path.components());
            cost.opens += 1;
            moment();
            let opened = below.file(&path);
            let seen = opened.and_then(|file| Ok((Snapshot::of(&file)?, is_open_to_all(&file)?)));
            let (now, is_open) = match seen {
                Ok(seen) => seen,
                Err(error) if error.is_not_found() || !file.wanted => continue,
                Err(_) => return Err(NotAdopted::Unfit(path)),
            };
            let is_this = |copy: Option<Stat>| copy.is_some_and(|copy| copy.id == now.stat.id);
            let copy = private.lstat(&file.path);
            let is_linked = is_this(copy);
            // It was written down before the copy was made
            let has_copy = copy.is_some() && !is_linked && (self.has_copy)(&file.path, &now);
            if copy.is_some() && !is_linked && !has_copy && file.wanted {
                // The engine goes on with that one
                continue;
            }
            let other = other.as_mut().and_then(|dir| dir.lstat(&file.path));
            let is_in_other = is_this(other);
            let was_ours = file.wanted && (is_linked || is_in_other);
            let known = match was_ours {
                true => (self.knows)(index),
                false => Known::Nothing,
            };
            let ours = file.wanted && has_copy || known != Known::Nothing;
            let Stat {
                uid, links, size, ..
            } = now.stat;
            // Its other names are the task's own
            let own = if file.wanted {
                u64::from(is_linked) + u64::from(is_in_other)
            } else {
                0
            };
            let is_one = links == 1 || links <= 1 + own;
            if is_one && self.owners.contains(&uid) && size <= file.size {
                let found = Found {
                    path,
                    now,
                    ours,
                    is_linked,
                    has_copy,
                    is_complete: known == Known::Complete,
                    is_open,
                    wanted: file.wanted,
                    // Nobody else could give it a name there
                    told: was_ours,
                    right: 0,
                    copied: false,
                };
                present.insert(index, found);
            } else if file.wanted {
                return Err(NotAdopted::Unfit(path));
            }
        }
        Ok(present)
    }

    fn go_on(&self, cost: &Cost) -> Checked<()> {
        if !(self.go_on)() {
            return Err(NotAdopted::Stopped);
        }
        let Budget { bytes, opens, time } = self.budget;
        if cost.bytes > bytes || cost.opens > opens || cost.since.elapsed() > time {
            return Err(NotAdopted::TooMuch);
        }
        Ok(())
    }

    /// Gives what was found a name in the private folder too, or a copy, if
    /// nobody has done anything to it since; otherwise none of it. The folders
    /// that are made for that are `engine`'s. Tells how many it did not have
    /// there yet.
    pub fn link(&self, adoptable: &Adoptable, engine: (u32, u32)) -> Checked<usize> {
        let Adoptable(files) = adoptable;
        let is_in = |file: &Found| file.has_copy || file.is_linked && !file.copied;
        let files = files.iter().filter(|(_, file)| !is_in(file));
        let files = files.map(|(index, file)| (&*self.layout.files[*index].path, file));
        let copied = files.clone();
        // One that was complete and is closed now has nothing to be completed
        let copied =
            copied.filter(|(_, file)| file.copied && !(file.is_linked && file.is_complete));
        let copied = Vec::from_iter(copied.map(|(below, file)| (below, &file.now)));
        moment();
        (self.copies)(&copied).map_err(NotAdopted::Folder)?;
        let (mut made, mut count) = (Vec::new(), 0);
        for (below, file) in files {
            moment();
            let linked = match (self.go_on)() {
                true => self.link_one(file, below, engine),
                false => Err(NotAdopted::Stopped),
            };
            match linked {
                // It had this one before
                Ok(_) if file.is_linked => count += 1,
                Ok(id) => made.push((below, id)),
                Err(error) => {
                    if file.copied {
                        let _ = self.private.remove_file(COPY);
                    }
                    for (below, id) in made.into_iter().rev() {
                        let _ = in_folder(self.private, below, |dir, name| {
                            dir.remove_file_if(name, id)
                        });
                    }
                    return Err(error);
                }
            }
        }
        Ok(made.len() + count)
    }

    fn link_one(&self, file: &Found, below: &Path, engine: (u32, u32)) -> Checked<FileId> {
        let changed = || NotAdopted::Changed(file.path.clone());
        // From the destination down once more: it has to be where the user
        // sees it
        let held = in_folder(self.to, &file.path, |dir, name| {
            dir.open_file(name, Access::Read, Create::Never)
        });
        let held = held.map_err(|_| changed())?;
        if !Snapshot::of(&held).is_ok_and(|now| now == file.now) {
            return Err(changed());
        }
        moment();
        let copy = match file.copied {
            true => Some(self.copy(file, &held, engine)?),
            false => None,
        };
        moment();
        let link = || {
            let mut folder = None;
            for name in below.parent().unwrap_or(Path::new("")) {
                let above = folder.as_ref().unwrap_or(self.private);
                let (inner, made) = above.mkdir(name, 0o700)?;
                if inner.is_new() {
                    // Also one that an interruption left
                    inner.chown(engine.0, engine.1)?;
                } else if made {
                    return Err(Error::Changed);
                }
                folder = Some(inner);
            }
            let folder = folder.as_ref().unwrap_or(self.private);
            let name = below.file_name().ok_or(Error::Name)?;
            match &copy {
                Some(_) => {
                    if file.is_linked {
                        folder.remove_file_if(name, file.now.stat.id)?;
                    }
                    self.private.rename_new(COPY, folder, name)
                }
                None => folder.link(&held, name),
            }
        };
        let linked = link().map_err(|error| NotAdopted::NotLinked(file.path.clone(), error));
        linked.map(|()| copy.unwrap_or(file.now.stat.id))
    }

    /// Makes a copy that belongs to the engine. It has no name of the torrent's
    /// yet: only then is it known to be all there.
    fn copy(&self, file: &Found, held: &File, engine: (u32, u32)) -> Checked<FileId> {
        let failed = |error: Error| NotAdopted::NotLinked(file.path.clone(), error);
        let create = Create::New(0o600);
        let copy = self.private.open_file(COPY, Access::Write, create);
        let copy = copy.map_err(failed)?;
        loop {
            let copied = io::copy(&mut held.take(BLOCK as u64), &mut &copy);
            match copied.map_err(|error| failed(error.into()))? {
                0 => break,
                _ if (self.go_on)() => {}
                _ => return Err(NotAdopted::Stopped),
            }
        }
        moment();
        if !Snapshot::of(held).is_ok_and(|now| now == file.now) {
            return Err(NotAdopted::Changed(file.path.clone()));
        }
        let give = || {
            fchown(&copy, Some(engine.0), Some(engine.1))?;
            copy.set_permissions(Permissions::from_mode(0o644))?;
            Ok(Snapshot::of(&copy)?.stat.id)
        };
        give().map_err(failed)
    }
}

/// Does something in the folder a file is in, opened from the first one down.
fn in_folder<T>(base: &Dir, path: &Path, f: impl FnOnce(&Dir, &OsStr) -> Result<T>) -> Result<T> {
    let name = path.file_name().ok_or(Error::Name)?;
    match path.parent() {
        Some(folder) if folder != Path::new("") => f(&base.walk(folder)?, name),
        _ => f(base, name),
    }
}

/// Reads the pieces, each at most once.
struct Reader<'a> {
    adoption: &'a Adoption<'a>,
    starts: &'a [u64],
    below: Below<'a>,
    /// The file that was read last.
    open: Option<(usize, File)>,
    cost: Cost,
    block: Vec<u8>,
}

/// The part of a file that is in a piece.
#[derive(Clone, Copy)]
struct Slice {
    file: usize,
    from: u64,
    len: u64,
}

impl Reader<'_> {
    /// Reads what tells the wanted files. What a piece shows counts for all the
    /// files it is in.
    fn read(&mut self, present: &mut Present) -> Checked<()> {
        let Layout { piece_length, .. } = self.adoption.layout;
        let is_read = |file: &Found| file.wanted && !file.ours && file.now.stat.size > 0;
        let to_read = present.iter().filter(|(_, file)| is_read(file));
        let to_read = Vec::from_iter(to_read.map(|(index, file)| (*index, file.now.stat.size)));
        // Those before it are done
        let mut next = 0;
        for (index, size) in to_read {
            let start = self.starts[index];
            let last = (start + size - 1) / piece_length;
            for piece in next.max(start / piece_length)..=last {
                self.adoption.go_on(&self.cost)?;
                self.read_piece(piece, present)?;
            }
            next = next.max(last + 1);
        }
        Ok(())
    }

    /// The files a piece is in, those without contents left out.
    fn slices(&self, piece: u64) -> impl Iterator<Item = Slice> + use<'_> {
        let from = piece * self.adoption.layout.piece_length;
        let end = self.starts[self.starts.len() - 1];
        let to = end.min(from.saturating_add(self.adoption.layout.piece_length));
        let first = self.starts.partition_point(|start| *start <= from) - 1;
        let files = self.starts[first..].windows(2).enumerate();
        let slices = files.map(move |(i, bounds)| {
            let (start, end) = (bounds[0], bounds[1]);
            Slice {
                file: first + i,
                from: from.max(start) - start,
                len: end.min(to).saturating_sub(from.max(start)),
            }
        });
        let starts = &self.starts[first..];
        let in_piece = starts.iter().take_while(move |start| **start < to).count();
        slices.take(in_piece).filter(|slice| slice.len > 0)
    }

    fn read_piece(&mut self, piece: u64, present: &mut Present) -> Checked<()> {
        let files = self.adoption.layout.files;
        let is_there = |slice: Slice| {
            let there = present.get(&slice.file).map(|file| file.now.stat.size);
            files[slice.file].is_padding || there.is_some_and(|size| slice.from + slice.len <= size)
        };
        if !self.slices(piece).all(is_there) {
            return Ok(());
        }
        let slices = Vec::from_iter(self.slices(piece));
        let length = slices.iter().map(|slice| slice.len).sum();
        self.cost.bytes = self.cost.bytes.saturating_add(length);
        let mut contents = Contents::default();
        for slice in &slices {
            self.read_slice(*slice, present, &mut contents)?;
        }
        let at = piece as usize * HASH;
        let matches = contents.hash.finalize()[..] == self.adoption.layout.pieces[at..at + HASH];
        for slice in &slices {
            let Some(file) = present.get_mut(&slice.file) else {
                continue;
            };
            if file.wanted && !file.ours {
                if !matches {
                    return Err(NotAdopted::Differs(file.path.clone()));
                }
                file.told |= !contents.is_uniform;
                file.right += slice.len;
            }
        }
        Ok(())
    }

    fn read_slice(
        &mut self,
        slice: Slice,
        present: &Present,
        contents: &mut Contents,
    ) -> Checked<()> {
        let Slice {
            file,
            mut from,
            len: mut left,
        } = slice;
        // Without one it is padding
        let found = present.get(&file);
        if let Some(found) = found
            && self.open.as_ref().is_none_or(|(open, _)| *open != file)
        {
            self.open = None;
            self.cost.opens += 1;
            moment();
            let opened = self.below.file(&found.path);
            let is_same = |file: &File| Snapshot::of(file).is_ok_and(|now| now == found.now);
            let opened = opened.ok().filter(is_same);
            let opened = opened.ok_or_else(|| NotAdopted::Changed(found.path.clone()))?;
            self.open = Some((file, opened));
        }
        while left > 0 {
            self.adoption.go_on(&self.cost)?;
            let block = left.min(BLOCK as u64) as usize;
            match (found, &self.open) {
                (Some(found), Some((_, open))) => {
                    let read = open.read_exact_at(&mut self.block[..block], from);
                    read.map_err(|_| NotAdopted::Changed(found.path.clone()))?;
                }
                _ => self.block[..block].fill(0),
            }
            contents.add(&self.block[..block]);
            from += block as u64;
            left -= block as u64;
        }
        Ok(())
    }
}

/// What a piece is made of.
struct Contents {
    hash: Sha1,
    first: Option<u8>,
    /// The same byte all over.
    is_uniform: bool,
}

impl Default for Contents {
    fn default() -> Contents {
        Contents {
            hash: Sha1::new(),
            first: None,
            is_uniform: true,
        }
    }
}

impl Contents {
    fn add(&mut self, block: &[u8]) {
        self.hash.update(block);
        if self.is_uniform
            && let Some((first, rest)) = block.split_first()
        {
            // Shifted by one it is the same: faster than byte by byte
            self.is_uniform =
                *self.first.get_or_insert(*first) == *first && *rest == block[..rest.len()];
        }
    }
}
