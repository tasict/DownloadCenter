//! Giving a complete torrent to its destination: each file gets a second name
//! there, and the engine goes on seeding from the private folder.
//!
//! # Cut off anywhere
//!
//! Before anything is changed, the notes of the task say which name the data
//! gets and what each of its files is, and, before anything is put into it,
//! which folder was made for it. The next call goes on under that name and with
//! those files. If something else has taken the place meanwhile it begins again
//! under another name, and what was moved away stays with whoever did that.
//!
//! When all is there and on the disk, that is written down too, and the private
//! folder is called `<task>.seed`, which is where versions before 2.0 keep it as
//! well. From then on the data is the user's: it is not put back if somebody
//! moves it before the task knows that it has arrived.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::path::Path;

use dcd_safefs::{
    Already, Dir, Error, HandOver, Kind, NotHanded, Part, Snapshot, Stat, unique_name,
};
use serde::{Deserialize, Serialize};

use super::delete::{Below, delete_files};
use super::moving::time;
use super::nas::{Nas, text};
use super::own::{below_top, inner};
use super::private::{DATA_NOT_SAFE, TEMP_NOT_SAFE, is_swapped, open_work, reason, temp_of};
use super::{Subject, moment};
use crate::task::{join, parent};

/// Names that are tried until one is free.
const MAX_NAMES: u32 = 10_000;
/// How often it begins again because somebody else was faster.
const MAX_ATTEMPTS: usize = 10;
/// The notes: where it goes, and what the files are.
const PLACE: &str = "handing";
const FILES: &str = "handing.files";
/// What the name of a private folder ends with once its data is handed over.
pub(super) const SEED: &str = ".seed";

/// What is handed over.
pub(super) struct Handing<'a> {
    /// The private folder the engine has it in.
    pub from: &'a str,
    /// The complete files that were asked for, by their paths in the torrent.
    /// Without those that only fill a piece up.
    pub files: &'a [Complete<'a>],
    /// The account the engine writes as.
    pub engine: u32,
    /// A version before 2.0 was at it when it ended, and wrote nothing down.
    pub was_begun: bool,
}

pub(super) struct Complete<'a> {
    pub path: &'a str,
    pub is_empty: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Handed {
    /// The top folder, or the only file, at its destination.
    pub path: String,
    /// The private folder, as it is called now.
    pub seed: String,
    /// Files that have no name there, because something else has it.
    pub left: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum NotDone {
    /// The destination is on another volume: the data has to be brought there
    /// first.
    OtherVolume,
    /// The daemon stops.
    Stopped,
    Failed(String),
}

/// A folder that was made: its inode and generation. The number of a volume is
/// not among this: it can change when the NAS starts.
type Folder = (u64, Option<u32>);
/// Inode, size, and time of the last change in seconds and nanoseconds.
pub(super) type Noted = (u64, u64, u64, u32);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Place {
    /// The folder it goes to.
    to: String,
    /// The name it gets there, if one was found.
    name: String,
    /// The top folder, or the only file, and then folders made in it since.
    made: Vec<Folder>,
    /// The private folder it comes from. With another one the task has begun
    /// again since.
    work: Option<Folder>,
    /// It has arrived.
    is_done: bool,
}

impl Place {
    /// What was written down about the data in this private folder.
    fn read(subject: &Subject<'_>, to: &str, work: Folder) -> Option<Place> {
        let place: Option<Place> = read(subject, PLACE);
        place.filter(|place| place.to == to && place.work == Some(work))
    }

    fn write(&self, subject: &Subject<'_>) -> Result<(), Error> {
        write(subject, PLACE, self)
    }
}

pub(super) fn read<T: for<'a> Deserialize<'a>>(subject: &Subject<'_>, key: &str) -> Option<T> {
    serde_json::from_str(&subject.notes.get(key)?).ok()
}

pub(super) fn write(subject: &Subject<'_>, key: &str, what: &impl Serialize) -> Result<(), Error> {
    let what = serde_json::to_string(what).map_err(io::Error::from)?;
    let stored = subject.notes.set(key, &what);
    stored.map_err(|why| io::Error::other(why).into())
}

pub(super) fn file(what: &Snapshot) -> Noted {
    let (seconds, nanos) = time(&what.stat);
    (what.stat.id.ino, what.stat.size, seconds, nanos)
}

fn folder(what: &Snapshot) -> Folder {
    (what.stat.id.ino, what.generation)
}

impl From<NotHanded> for NotDone {
    fn from(failed: NotHanded) -> NotDone {
        match failed {
            NotHanded {
                error: Error::Stopped,
                ..
            } => NotDone::Stopped,
            failed if failed.private => in_private(&failed.error),
            failed => at_destination(&failed.error),
        }
    }
}

fn in_private(error: &Error) -> NotDone {
    NotDone::Failed(if is_swapped(error) {
        TEMP_NOT_SAFE.to_owned()
    } else {
        reason(error)
    })
}

fn at_destination(error: &Error) -> NotDone {
    NotDone::Failed(if is_swapped(error) {
        DATA_NOT_SAFE.to_owned()
    } else {
        reason(error)
    })
}

/// Hands over what is complete. Data that was handed over or taken over before
/// is joined by the files that were chosen since, in the folder it is in now.
pub(super) fn hand_over(
    nas: &Nas,
    subject: &Subject<'_>,
    how: &Handing<'_>,
) -> Result<Handed, NotDone> {
    let task = subject.task;
    let is_later = !task.data_path.is_empty();
    let to = match is_later {
        true => parent(&task.data_path),
        false => task.final_dir(),
    };
    let Some(top) = subject.top() else {
        return Err(at_destination(&Error::Name));
    };
    let there = nas
        .open_destination(Path::new(to), 0o775)
        .map_err(|error| at_destination(&error))?;
    let work = open(how).map_err(|error| in_private(&error))?;
    let status = there.stat().map_err(|error| at_destination(&error))?;
    if work.stat().map_err(|error| in_private(&error))?.id.dev != status.id.dev {
        return Err(NotDone::OtherVolume);
    }
    let owner = nas.owner_of(&task.owner, subject.admin, Path::new(to));
    let owner = owner.unwrap_or((status.uid, status.gid));

    let id = Snapshot::of(&work).map_err(|error| in_private(&error))?;
    let noted = Place::read(subject, to, folder(&id));
    let mut is_noted = noted.is_some();
    // Such a version wrote nothing down. What this one has begun is written down
    let by_older = how.was_begun && !is_noted;
    let mut place = noted.unwrap_or(Place {
        to: to.to_owned(),
        work: Some(folder(&id)),
        ..Place::default()
    });
    if place.is_done && !is_later {
        return Ok(Handed {
            path: join(to, &place.name),
            seed: settle(subject, how.from)?,
            left: Vec::new(),
        });
    }
    if is_later {
        place.name = text(task.data_path.rsplit('/').next().unwrap_or_default());
    } else if how.was_begun && place.name.is_empty() {
        take_back(subject, &work, &there, top);
    }
    let paths = how.files.iter().filter_map(|file| inner(file.path));
    let is_folder = paths.clone().any(|path| below_top(path).is_some());
    // 1.5.1 gave it its new name there as well
    let private = match &*task.options.root {
        root if !root.is_empty() && !exists(&work, top) && exists(&work, root) => root,
        _ => top,
    };
    let parts = is_folder.then(|| parts(how.files));
    // A single file is there, or was removed since
    let before = match is_noted && (is_folder || !is_later) {
        true => read(subject, FILES).unwrap_or_default(),
        false => HashSet::new(),
    };
    let is_ours = |what: &Snapshot| {
        what.stat.uid == how.engine
            || before.contains(&file(what))
            || (by_older && what.stat.uid == owner.0)
    };
    let files = look(subject, &work, private, parts.as_deref(), &is_ours)?;
    if files != before {
        moment();
        write(subject, FILES, &files).map_err(|error| at_destination(&error))?;
    }

    let place = RefCell::new(place);
    let known = |what: &Snapshot| match what.stat.kind {
        Kind::Dir => place.borrow().made.contains(&folder(what)),
        _ => files.contains(&file(what)),
    };
    let mut attempts = 0;
    loop {
        attempts += 1;
        if place.borrow().name.is_empty() {
            let name = free_name(&there, top, is_folder);
            place.borrow_mut().name = name.map_err(|error| at_destination(&error))?;
            is_noted = false;
        }
        if !is_noted {
            let noted = place.borrow().write(subject);
            noted.map_err(|error| at_destination(&error))?;
            is_noted = true;
        }
        let name = place.borrow().name.clone();
        let made = place.borrow().made.first().copied();
        let already = match made {
            made if is_later => Already::Earlier(made.map(|(inode, _)| inode)),
            Some(_) => Already::Begun,
            None => Already::Nothing,
        };
        moment();
        let handed = work.hand_over(
            &there,
            &name,
            &mut HandOver {
                top: private.as_ref(),
                parts: parts.as_deref(),
                owners: &[how.engine],
                known: &known,
                to: owner,
                already,
                made: &mut |what| {
                    let mut place = place.borrow_mut();
                    if !place.made.contains(&folder(what)) {
                        place.made.push(folder(what));
                        place.write(subject)?;
                    }
                    moment();
                    Ok(())
                },
                go_on: &mut || !(subject.stopping)(),
            },
        );
        let left = match handed {
            Ok(left) => left,
            // Somebody was faster, or has taken away what there was of it
            Err(failed)
                if attempts < MAX_ATTEMPTS
                    && !(is_later || failed.private)
                    && is_lost(&failed.error) =>
            {
                let mut place = place.borrow_mut();
                place.name.clear();
                place.made.clear();
                continue;
            }
            Err(failed) => return Err(failed.into()),
        };
        moment();
        let mut place = place.borrow_mut();
        let synced = there.sync_volume().and_then(|()| {
            if place.is_done {
                return Ok(());
            }
            place.is_done = true;
            place.write(subject)
        });
        synced.map_err(|error| at_destination(&error))?;
        let seed = settle(subject, how.from)?;
        moment();
        if is_folder {
            // From now on what has no name there was removed by somebody
            write(subject, FILES, &[(); 0]).map_err(|error| at_destination(&error))?;
        }
        return Ok(Handed {
            path: join(to, &name),
            seed,
            left: left.iter().map(text).collect(),
        });
    }
}

/// Whether something else is where the data was to go, or had begun to.
fn is_lost(error: &Error) -> bool {
    error.is_taken() || matches!(error, Error::Changed | Error::Link)
}

/// The private folder, also when it has got its other name already.
fn open(how: &Handing<'_>) -> Result<Dir, Error> {
    let from = how.from.trim_end_matches('/');
    match open_work(Path::new(from), how.engine, false) {
        Err(error) if error.is_not_found() && !from.ends_with(SEED) => {
            open_work(Path::new(&format!("{from}{SEED}")), how.engine, false)
        }
        other => other,
    }
}

fn exists(dir: &Dir, name: &str) -> bool {
    dir.exists(name).unwrap_or(false)
}

/// The files below the top folder, one folder after the other.
fn parts<'a>(files: &[Complete<'a>]) -> Vec<Part<'a>> {
    let mut parts: Vec<Part<'a>> = files
        .iter()
        .filter_map(|file| {
            Some(Part {
                below: below_top(inner(file.path)?)?,
                empty: file.is_empty,
            })
        })
        .collect();
    parts.sort_unstable_by_key(|part| part.below);
    parts
}

fn free_name(there: &Dir, top: &str, is_folder: bool) -> Result<String, Error> {
    let mut names = (0..MAX_NAMES).map(|n| unique_name(OsStr::new(top), n, is_folder));
    let free = names.find(|name| !there.exists(name).unwrap_or(true));
    free.map(text).ok_or(Error::Name)
}

/// Which files may belong to their new owner already when the work goes on:
/// those the engine has written, and those that were noted before.
fn look(
    subject: &Subject<'_>,
    work: &Dir,
    private: &str,
    parts: Option<&[Part<'_>]>,
    is_ours: &dyn Fn(&Snapshot) -> bool,
) -> Result<HashSet<Noted>, NotDone> {
    let mut files = HashSet::new();
    let mut add = |st: Option<Stat>| {
        let what = st.filter(|st| st.kind == Kind::File).map(Snapshot::from);
        files.extend(what.filter(is_ours).map(|what| file(&what)));
    };
    let Some(parts) = parts else {
        add(work.lstat(private).ok());
        return Ok(files);
    };
    let Ok(top) = work.sub(private) else {
        return Ok(files);
    };
    let mut below = Below::new(&top);
    for part in parts.iter().filter(|part| !part.empty) {
        if (subject.stopping)() {
            return Err(NotDone::Stopped);
        }
        add(below.lstat(part.below));
    }
    Ok(files)
}

/// Gives the private folder the name it has while it is only seeded from.
fn settle(subject: &Subject<'_>, from: &str) -> Result<String, NotDone> {
    let from = from.trim_end_matches('/');
    if from.ends_with(SEED) {
        return Ok(from.to_owned());
    }
    let seed = format!("{from}{SEED}");
    let fails = |error: Error| match error {
        Error::Stopped => NotDone::Stopped,
        error => in_private(&error),
    };
    let Some((temp, name)) = temp_of(Path::new(from)) else {
        // Not one of ours, such as that of the official package
        return Ok(from.to_owned());
    };
    let temp = temp.open(false).map_err(fails)?;
    if !exists(&temp, name) {
        return Ok(seed);
    }
    let new = format!("{name}{SEED}");
    if exists(&temp, &new) {
        // Of an earlier time, or what 1.5.1 had moved of it when it was cut off.
        // All that was asked for has two names by now, and none is in there
        moment();
        let go_on = &mut || !(subject.stopping)();
        temp.remove_all_while(&new, go_on).map_err(fails)?;
    }
    moment();
    temp.rename_new(name, &temp, &new).map_err(fails)?;
    Ok(seed)
}

/// Takes back what a version before 2.0 had handed over when it was cut off: names of the
/// very files that are still in the private folder. Otherwise they would stay
/// beside the data as a second, maybe incomplete, set.
fn take_back(subject: &Subject<'_>, work: &Dir, to: &Dir, own_name: &str) {
    let name = match &*subject.task.options.root {
        "" => own_name,
        root => root,
    };
    // In the private folder it can have the new name already
    let tops = [own_name, name].map(Path::new);
    let private = RefCell::new(Below::new(work));
    let is_private = |below: &Path, st: &dcd_safefs::Stat| {
        let mut private = private.borrow_mut();
        tops.iter().any(|top| {
            let path = top.join(below);
            let copy = private.lstat(&path);
            copy.is_some_and(|copy| copy.id == st.id)
        })
    };
    let go_on = || !(subject.stopping)();
    let paths = subject.paths();
    if subject.paths().all(|path| below_top(path).is_none()) {
        let name = [Path::new(name)];
        delete_files(
            to,
            name.into_iter(),
            &|_, st| is_private(Path::new(""), st),
            &go_on,
        );
    } else if let Ok(data) = to.sub(name) {
        delete_files(&data, paths.filter_map(below_top), &is_private, &go_on);
        moment();
        let _ = to.remove_empty(name);
    }
}
