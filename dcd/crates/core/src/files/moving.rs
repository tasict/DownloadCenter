//! Moving finished data to its destination.
//!
//! # Cut off anywhere
//!
//! Just before something appears at its destination, its name there and what it
//! is (the number of its inode, and for a file size and time) are written down
//! in the notes of the task, with the number it has in the private folder. The
//! next call asks for each entry of the private folder whether that has arrived;
//! if so only the original is still to be removed, and otherwise it is moved
//! again. A copy that was not finished is in a folder `.dc-part-<task>` only root
//! can enter, and is removed by the next one, or with the task.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::time::SystemTime;

use dcd_safefs::{Dir, Error, Kind, Stat, Take, Taking, carry};
use serde::{Deserialize, Serialize};

use super::clean::leave;
use super::nas::{Nas, is_task_folder, text};
use super::own::{Own, SHORT, is_control_file};
use super::private::{
    DATA_NOT_SAFE, NO_PRIVATE_FOLDER, TEMP_NOT_SAFE, is_swapped, open_work, reason,
};
use super::{Subject, moment};
use crate::state::Kind as TaskKind;
use crate::step::MoveError;
use crate::task::parent;

/// The note in which a move is written down.
const NOTE: &str = "moved";

/// What was moved, or is about to be.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Note {
    /// The folder it goes to.
    pub to: String,
    pub items: Vec<Item>,
}

/// One entry of the private folder, at its destination. The number of a volume
/// is not among this: it can change when the NAS starts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Item {
    /// The inode it has, or had, in the private folder.
    source: u64,
    pub name: String,
    folder: bool,
    pub ino: u64,
    size: u64,
    /// Seconds and nanoseconds since 1970.
    time: (u64, u32),
}

impl Item {
    fn new(source: u64, name: String, st: &Stat) -> Item {
        let folder = st.kind == Kind::Dir;
        Item {
            source,
            name,
            folder,
            ino: st.id.ino,
            size: if folder { 0 } else { st.size },
            time: if folder { (0, 0) } else { time(st) },
        }
    }

    /// Whether it is this entry of its destination. A folder is the same with
    /// whatever is in it.
    pub fn is(&self, st: &Stat) -> bool {
        matches!(st.kind, Kind::File | Kind::Dir)
            && *self == Item::new(self.source, self.name.clone(), st)
    }
}

pub(super) fn time(st: &Stat) -> (u64, u32) {
    let since = st.modified().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or((0, 0), |since| (since.as_secs(), since.subsec_nanos()))
}

impl Note {
    /// What was written down about a move to this folder.
    pub fn read(subject: &Subject<'_>, to: &str) -> Note {
        let note = subject.notes.get(NOTE);
        let note = note.and_then(|note| serde_json::from_str::<Note>(&note).ok());
        note.filter(|note| note.to == to).unwrap_or(Note {
            to: to.to_owned(),
            items: Vec::new(),
        })
    }

    fn put(&mut self, item: Item) {
        match self.items.iter_mut().find(|old| old.source == item.source) {
            Some(old) => *old = item,
            None => self.items.push(item),
        }
    }

    fn write(&self, subject: &Subject<'_>) -> Result<(), Error> {
        let note = serde_json::to_string(self).map_err(io::Error::from)?;
        subject
            .notes
            .set(NOTE, &note)
            .map_err(|why| io::Error::other(why).into())
    }
}

/// A move under way.
struct Delivery<'a> {
    subject: &'a Subject<'a>,
    to: Dir,
    /// The account that gets it.
    owner: Option<(u32, u32)>,
    note: Note,
}

impl Delivery<'_> {
    fn has_arrived(&self, item: &Item) -> bool {
        self.to.lstat(&item.name).is_ok_and(|st| item.is(&st))
    }

    /// The path of the first item that is at its destination.
    fn first(&self) -> Option<String> {
        let mut items = self.note.items.iter();
        let first = items.find(|item| self.has_arrived(item))?;
        Some(crate::task::join(&self.note.to, &first.name))
    }

    /// Moves an entry of a private folder, or finds that it was moved.
    fn send(&mut self, from: &Dir, name: &OsStr, want: &str) -> Result<(), Error> {
        moment();
        let source = from.lstat(name)?.id.ino;
        let earlier = self.note.items.iter().find(|item| item.source == source);
        if let Some(item) = earlier {
            if self.has_arrived(item) {
                return from.remove_all(name);
            }
            self.to.clear_reserved(&item.name)?;
        }
        moment();
        if let Some(owner) = self.owner {
            // While nobody else can put anything into it. Not every volume knows
            // of owners
            let _ = from.chown_all(name, owner, &[0], true);
        }
        // A version before 2.0 can have been stopped while it copied a file to
        // another volume. A folder of this name stays: who can write here could
        // have put anybody's in its place
        let mut unfinished = OsString::from(".dc-part-");
        unfinished.push(name);
        let its = |st: Stat| st.kind == Kind::File && st.uid == 0;
        if self.to.lstat(&unfinished).is_ok_and(its) {
            self.to.remove_file(&unfinished)?;
        }
        let Delivery {
            subject, to, note, ..
        } = self;
        moment();
        from.move_into(
            name,
            to,
            want,
            &subject.task.hash,
            &mut |_| !(subject.stopping)(),
            &mut |name, st| {
                note.put(Item::new(source, text(name), st));
                note.write(subject)?;
                moment();
                Ok(())
            },
        )?;
        Ok(())
    }
}

pub(super) fn deliver(nas: &Nas, subject: &Subject<'_>) -> Result<String, MoveError> {
    let options = &subject.task.options;
    let to = nas.open_destination(Path::new(&options.move_dst), 0o755);
    let delivery = Delivery {
        to: to.map_err(|error| at_destination(&error))?,
        owner: nas.owner_of(
            &subject.task.owner,
            subject.admin,
            Path::new(&options.move_dst),
        ),
        note: Note::read(subject, &options.move_dst),
        subject,
    };
    match subject.task.kind {
        TaskKind::Bt => deliver_torrent(nas, delivery),
        TaskKind::Http | TaskKind::Ftp => deliver_file(nas, delivery),
    }
}

/// The file of a URL, out of its private folder.
fn deliver_file(nas: &Nas, mut delivery: Delivery<'_>) -> Result<String, MoveError> {
    let subject = delivery.subject;
    let source = Path::new(&subject.task.options.move_src);
    let work = if is_task_folder(source) {
        match open_work(source, 0, false) {
            Ok(work) => Some(work),
            Err(error) if error.is_not_found() => None,
            Err(error) if is_swapped(&error) => return Err(failed(TEMP_NOT_SAFE)),
            Err(error) => return Err(failed(&reason(&error))),
        }
    } else {
        // Imported. Once it has arrived, what others have put there since is not
        // the task's
        let work = private_stop(nas, subject)?;
        if delivery.first().is_none() {
            bring_out(nas, subject, source, &work)?;
        }
        Some(work)
    };
    if let Some(work) = &work {
        let entries = work.entries().and_then(Iterator::collect);
        let mut entries: Vec<OsString> = entries.map_err(|error| failed(&reason(&error)))?;
        entries.retain(|name| is_data(name));
        let long = subject.long_name();
        if let Some(long) = long
            && entries.iter().any(|name| name == SHORT)
            && let Some(at) = entries.iter().position(|name| name == long)
        {
            // An older version has begun it once more, and did not finish it
            let removed = work.remove_file(long);
            removed.map_err(|error| failed(&reason(&error)))?;
            entries.remove(at);
        }
        entries.sort();
        for name in entries {
            let want = match long {
                Some(long) if name == SHORT => long.to_owned(),
                _ => text(&name),
            };
            let sent = delivery.send(work, &name, &want);
            sent.map_err(|error| at_destination(&error))?;
        }
    }
    let first = delivery.first();
    let path = first.or_else(|| moved_before(nas, &delivery));
    let path = path.ok_or_else(missing)?;
    moment();
    if let Some(work) = work {
        leave(subject, work.path());
    }
    leave(subject, source);
    Ok(path)
}

/// Takes the file of an imported task out of the folder of the official
/// package, now that it is complete.
fn bring_out(nas: &Nas, subject: &Subject<'_>, from: &Path, work: &Dir) -> Result<(), MoveError> {
    let from = match Dir::open(from) {
        Ok(from) => from,
        Err(error) if error.is_not_found() => return Ok(()),
        Err(_) => return Err(failed(TEMP_NOT_SAFE)),
    };
    let own = Own::of(subject);
    let owners = nas.owners(subject, None);
    carry(
        &from,
        work,
        &mut Taking {
            owners: &owners,
            may: &mut |path, st| own.has(path, st),
            leave: false,
            modes: true,
            go_on: &mut |_| {
                moment();
                !(subject.stopping)()
            },
        },
    )
    .map_err(|error| failed(&reason(&error)))
}

/// The private folder of the task on the volume of its destination.
fn private_stop(nas: &Nas, subject: &Subject<'_>) -> Result<Dir, MoveError> {
    let task = subject.task;
    let to = &task.options.move_dst;
    let work = nas.private_folder(subject.admin, to, to, &task.hash);
    let work = work.ok_or_else(|| failed(NO_PRIVATE_FOLDER))?;
    open_work(&work, 0, true).map_err(|error| match error {
        error if is_swapped(&error) => failed(TEMP_NOT_SAFE),
        error => failed(&reason(&error)),
    })
}

/// The data of a torrent of 0.9.x, which was downloaded and seeded in a
/// shared folder. Its files come into a private folder first: the folder they
/// are in can hold others, which stay.
fn deliver_torrent(nas: &Nas, mut delivery: Delivery<'_>) -> Result<String, MoveError> {
    let subject = delivery.subject;
    let source = Path::new(&subject.task.options.move_src);
    let (Some(folder), Some(top)) = (source.parent(), source.file_name()) else {
        return Err(missing());
    };
    let from = match Dir::open(folder) {
        Ok(from) => Some(from),
        Err(error) if error.is_not_found() => None,
        Err(_) => return Err(failed(DATA_NOT_SAFE)),
    };
    let mut path = delivery.first();
    if path.is_none() {
        let work = private_stop(nas, subject)?;
        if let Some(from) = &from {
            let owners = nas.owners(subject, Some(from));
            gather(subject, from, top, &work, top, &owners, false, true)
                .map_err(|error| failed(&reason(&error)))?;
        }
        // Folders alone are no data
        let _ = work.remove_empty_tree(top);
        if work.exists(top).is_ok_and(|there| there) {
            let sent = delivery.send(&work, top, &text(top));
            sent.map_err(|error| at_destination(&error))?;
        }
        path = delivery.first();
    }
    let path = path.or_else(|| moved_before(nas, &delivery));
    let path = path.ok_or_else(missing)?;
    moment();
    if let Some(from) = from {
        let _ = from.remove_empty_tree(top);
    }
    let to = &subject.task.options.move_dst;
    if let Some(work) = nas.private_folder(subject.admin, to, to, &subject.task.hash) {
        leave(subject, &work);
    }
    Ok(path)
}

/// Brings the files of a torrent out of a folder others can change into a
/// private one, where its top is called `new`. The folders they were in stay.
///
/// Only files of `owners`. `copy` leaves them there as well; with `modes` the
/// folders look as they do now.
#[expect(clippy::too_many_arguments, reason = "two of each: folder and name")]
pub(super) fn gather(
    subject: &Subject<'_>,
    from: &Dir,
    top: &OsStr,
    to: &Dir,
    new: &OsStr,
    owners: &[u32],
    copy: bool,
    modes: bool,
) -> Result<(), Error> {
    let st = match from.lstat(top) {
        Err(error) if error.is_not_found() => return Ok(()),
        other => other?,
    };
    let own = Own::below_top(subject);
    let mut go_on = |_| {
        moment();
        !(subject.stopping)()
    };
    if st.kind == Kind::Dir {
        let (from, to) = (from.sub(top)?, to.mkdir(new, 0o755)?.0);
        if modes {
            to.chmod(from.stat()?.mode & 0o777)?;
        }
        let mut how = Taking {
            owners,
            may: &mut |path, st| own.has(path, st),
            leave: copy,
            modes,
            go_on: &mut go_on,
        };
        return carry(&from, &to, &mut how);
    }
    if !copy && to.exists(new)? {
        return Ok(());
    }
    let mut how = Taking {
        owners,
        may: &mut |_, st| own.is_single() && (st.uid != 0 || st.mode & 0o004 != 0),
        leave: copy,
        modes,
        go_on: &mut go_on,
    };
    match from.take(top, to, new, &mut how) {
        Ok(Take::Taken | Take::Left) => Ok(()),
        Err(error) => Err(error),
    }
}

/// A version before 2.0 can have moved the data and ended before it said so.
/// It wrote down nothing about it, so it has to be exactly where it belongs,
/// and look like it. Nothing is given to anybody then.
fn moved_before(nas: &Nas, delivery: &Delivery<'_>) -> Option<String> {
    let subject = delivery.subject;
    let task = subject.task;
    if !delivery.note.items.is_empty() {
        return None;
    }
    let name = match task.kind {
        TaskKind::Bt => task.options.move_src.rsplit('/').next()?,
        _ => subject.names().into_iter().next()?,
    };
    let st = delivery.to.lstat(name).ok()?;
    let owners = nas.owners(subject, None);
    let fits = match st.kind {
        Kind::File => st.links == 1 && (task.size <= 0 || st.size == task.size as u64),
        Kind::Dir => task.kind == TaskKind::Bt,
        _ => false,
    };
    (fits && owners.contains(&st.uid)).then(|| crate::task::join(&delivery.note.to, name))
}

impl Nas {
    /// The accounts the files of a task can belong to: root, whoever gets them,
    /// and for a torrent the owner of the folder it is in, for that is who the
    /// engine gives them to when nobody else does.
    pub fn owners(&self, subject: &Subject<'_>, folder: Option<&Dir>) -> Vec<u32> {
        let task = subject.task;
        let folders = [&*task.temp_dir, &task.move_dir, parent(&task.data_path)];
        let mut owners = vec![0];
        for folder in folders {
            let owner = self.owner_of(&task.owner, subject.admin, Path::new(folder));
            owners.extend(owner.map(|(uid, _)| uid));
        }
        if task.kind == TaskKind::Bt {
            owners.extend(folder.and_then(|folder| Some(folder.stat().ok()?.uid)));
        }
        owners.dedup();
        owners
    }
}

/// Whether an entry of a private folder is something that was downloaded.
fn is_data(name: &OsStr) -> bool {
    let bytes = name.as_encoded_bytes();
    let unfinished = bytes.starts_with(b".") && bytes.ends_with(b".dcdl.tmp");
    !is_control_file(name) && !unfinished && bytes != b".dc-part"
}

fn failed(text: &str) -> MoveError {
    MoveError {
        missing: false,
        text: text.to_owned(),
    }
}

fn missing() -> MoveError {
    MoveError {
        missing: true,
        text: "The downloaded files are missing".to_owned(),
    }
}

fn at_destination(error: &Error) -> MoveError {
    if is_swapped(error) {
        failed(DATA_NOT_SAFE)
    } else {
        failed(&reason(error))
    }
}
