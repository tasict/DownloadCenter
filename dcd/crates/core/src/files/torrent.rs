//! What the daemon does around an engine that only works in the folder it is
//! given: which folder that is, what comes into it from the destination, and
//! what goes there.
//!
//! The private folder of a task is `<task>`, and once its data was handed over
//! `<task>.seed`. Versions before 2.0 left both when they took data over again.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dcd_engine::Folder;
use dcd_safefs::{Dir, Error, Stat};
use dcd_store::FileRow;
use dcd_torrent::Torrent;

use super::adopt::{Known, NotAdopted, Wanted, adopt};
use super::clean::leave;
use super::complete::{Copied, complete};
use super::delete::{Below, delete_files};
use super::handing::{Complete, Handing, NotDone, SEED, hand_over};
use super::nas::{Nas, text};
use super::own::inner;
use super::prepare::is_official;
use super::private::{TEMP_NOT_SAFE, is_swapped, open_work, reason};
use super::{Subject, moment};
use crate::step::{HandedOver, NotHandedOver, Places, TakenOver};
use crate::task::parent;

/// Where engines put what only fills a piece up, below the top folder.
const PADDING: &str = ".pad";

/// The private folder the data of a torrent is in, or is to be made in.
pub(super) fn place(subject: &Subject<'_>, places: &Places) -> PathBuf {
    let work = places.work_dir.trim_end_matches('/');
    let (work, seed) = (PathBuf::from(work), PathBuf::from(format!("{work}{SEED}")));
    if is_official(subject.task, places) {
        return work;
    }
    let is_there = |folder: &Path| folder.symlink_metadata().is_ok();
    if places.data_path.is_empty() {
        // Data that has not arrived is only in the other one when the daemon
        // ended before it could write down that it has
        return match !is_there(&work) && is_there(&seed) {
            true => seed,
            false => work,
        };
    }
    let has_all = |folder: &Path| !is_any(subject, folder, &mut |_, copy, _| copy.is_none());
    match !has_all(&seed) && (has_all(&work) || !is_there(&seed)) {
        true => work,
        false => seed,
    }
}

/// Whether something at the destination has to be taken over before the engine
/// gets the task.
pub(super) fn has_to_take_over(subject: &Subject<'_>, places: &Places) -> bool {
    if places.data_path.is_empty() {
        return !places.adopt_from.is_empty();
    }
    let folder = place(subject, places);
    if is_empty(subject, &folder) {
        return true;
    }
    let (to, name) = split(&places.data_path);
    let Ok(to) = Dir::open(Path::new(to)) else {
        return false;
    };
    let mut there = Below::new(&to);
    let short: HashSet<&Path> = short(subject).map(|(_, path)| path).collect();
    is_any(subject, &folder, &mut |path, copy, is_open| {
        // It is the user's file as well, who can close it to others at any time.
        // And versions up to 1.5.1 wrote what it lacks into it as root
        let is_useless = |copy: &Stat| {
            let is_theirs = subject.engine != 0 && copy.uid != subject.engine;
            is_theirs && (short.contains(path) || !is_open())
        };
        copy.is_none_or(is_useless) && there.lstat(&under(Some(name), path)).is_some()
    })
}

/// The files of a torrent that was never complete which lack something, should
/// the private folder have the user's own: by their numbers. Only versions up to
/// 1.5.1 left such there. What this one took over is known by its notes, the
/// progress of the task is not until the engine has checked it.
fn short<'a>(subject: &Subject<'a>) -> impl Iterator<Item = (i64, &'a Path)> + use<'a> {
    let was_complete = subject.task.finished_at != 0;
    let noted = Copied::noted(subject);
    let files = wanted(subject).filter(move |_| !was_complete);
    let files = files.filter_map(|file| Some((file, inner(&file.path)?)));
    let files = files.filter(move |(file, path)| match &noted {
        Some(noted) => noted.names(path),
        None => file.done < file.size,
    });
    files.map(|(file, path)| (file.index, path))
}

/// The folder data is in, and its name there.
fn split(path: &str) -> (&str, &str) {
    (parent(path), path.rsplit('/').next().unwrap_or_default())
}

/// Asked about a file: its path in the torrent, what there is of it, and
/// something to ask whether everybody can read that.
type IsSo<'a> = dyn FnMut(&Path, Option<&Stat>, &mut dyn FnMut() -> bool) -> bool + 'a;

/// Whether something is true of any file that was asked for, as it is in a
/// private folder; also when that cannot be opened.
fn is_any(subject: &Subject<'_>, folder: &Path, is_so: &mut IsSo<'_>) -> bool {
    let Ok(folder) = open_work(folder, subject.engine, false) else {
        return true;
    };
    let top = private_top(subject, &folder);
    let mut below = Below::new(&folder);
    data(subject).any(|path| {
        let copy = under(top.as_deref(), path);
        let now = below.lstat(&copy);
        is_so(path, now.as_ref(), &mut || below.is_open_to_all(&copy))
    })
}

fn is_empty(subject: &Subject<'_>, folder: &Path) -> bool {
    let Ok(folder) = open_work(folder, subject.engine, false) else {
        return true;
    };
    let top = private_top(subject, &folder);
    if data(subject).next().is_none() {
        // The list was never stored
        let name = top.as_deref().or(subject.top());
        return !name.is_some_and(|name| folder.exists(name).unwrap_or(true));
    }
    let mut below = Below::new(&folder);
    !data(subject).any(|path| below.lstat(&under(top.as_deref(), path)).is_some())
}

/// The files that were asked for and have contents.
fn data<'a>(subject: &Subject<'a>) -> impl Iterator<Item = &'a Path> + use<'a> {
    let files = subject.files.iter();
    let files = files.filter(|file| file.priority > 0 && file.size > 0);
    files
        .filter_map(|file| inner(&file.path))
        .filter(|path| !is_padding(path))
}

/// Without the `.torrent` file only the folder says so.
fn is_padding(path: &Path) -> bool {
    path.components()
        .nth(1)
        .is_some_and(|part| part.as_os_str() == PADDING)
}

/// What the data is called in a private folder, if that is not its own name.
/// Versions before 2.0 gave it the name it has at its destination there too.
pub(super) fn private_top(subject: &Subject<'_>, folder: &Dir) -> Option<String> {
    let root = &subject.task.options.root;
    let exists = |name: &str| folder.exists(name).unwrap_or(false);
    let is_so = !root.is_empty() && !subject.top().is_some_and(exists) && exists(root);
    is_so.then(|| root.clone())
}

pub(super) fn under(top: Option<&str>, path: &Path) -> PathBuf {
    let Some(top) = top else {
        return path.to_owned();
    };
    let mut parts = path.components();
    parts.next();
    PathBuf::from_iter(Path::new(top).components().chain(parts))
}

/// The folder as the engine gets it.
pub(super) fn folder(nas: &Nas, subject: &Subject<'_>) -> Result<Folder, String> {
    let places = subject.task.places();
    if is_official(subject.task, &places) {
        // It is lent to nobody
        return Err(TEMP_NOT_SAFE.to_owned());
    }
    let path = place(subject, &places);
    if !places.data_path.is_empty() {
        leave_other(subject, &places, &path);
    }
    let work = open_work(&path, subject.engine, false).and_then(|work| {
        if subject.engine != 0 && !work.is_lent_to(subject.engine)? {
            take_back_half_given(nas, subject, &work);
        }
        moment();
        work.lend(subject.engine).map(|()| work)
    });
    let work = work.map_err(|error| unusable(&error))?;
    let options = &subject.task.options;
    Ok(Folder {
        top: private_top(subject, &work).unwrap_or_default(),
        // Those of a hand-over that was cut off are the user's as well
        has_theirs: !subject.task.data_path.is_empty() || options.move_at != 0,
        path: text(path),
        opened: Arc::new(work.into_fd()),
    })
}

/// Versions before 2.0 gave a file its new name first and its new owner then.
/// One that was cut off between the two is still root's and has two names. It
/// loses the one at the destination, and so becomes the engine's with the
/// others, to be handed over once more. Later it could not be told from a file
/// of root's that the engine has brought in.
fn take_back_half_given(nas: &Nas, subject: &Subject<'_>, work: &Dir) {
    let task = subject.task;
    let (to, name) = match (&*task.data_path, &*task.options.root) {
        ("", _) if task.options.move_at == 0 => return,
        ("", "") => (task.final_dir(), subject.top().unwrap_or_default()),
        ("", root) => (task.final_dir(), root),
        (path, _) => split(path),
    };
    let to = Path::new(to);
    let Ok(there) = Dir::open(to) else { return };
    let owner = nas.owner_of(&task.owner, subject.admin, to);
    let owner = owner.or_else(|| there.stat().ok().map(|st| (st.uid, st.gid)));
    if name.is_empty() || owner.is_none_or(|(uid, _)| uid == 0) {
        return;
    }
    let top = private_top(subject, work);
    let top = top.as_deref().or(subject.top());
    let private = RefCell::new(Below::new(work));
    let is_half_given = |path: &Path, st: &Stat| {
        let copy = || private.borrow_mut().lstat(&under(top, path));
        st.uid == 0 && copy().is_some_and(|copy| copy.id == st.id)
    };
    let paths = Vec::from_iter(data(subject).map(|path| under(Some(name), path)));
    let paths = paths.iter().map(PathBuf::as_path);
    delete_files(&there, paths, &is_half_given, &|| !(subject.stopping)());
}

/// An older version that takes data over again makes a folder for it, and leaves
/// the one there was. With two of them the files have one name more than it
/// accepts, should it get the task back once more: one of them goes when the
/// engine has everything in the other.
fn leave_other(subject: &Subject<'_>, places: &Places, used: &Path) {
    let work = places.work_dir.trim_end_matches('/');
    let seed = PathBuf::from(format!("{work}{SEED}"));
    let other = match used == seed {
        true => Path::new(work),
        false => &seed,
    };
    if other.symlink_metadata().is_ok() && !is_any(subject, used, &mut |_, copy, _| copy.is_none())
    {
        leave(subject, other);
    }
}

fn unusable(error: &Error) -> String {
    match is_swapped(error) {
        true => TEMP_NOT_SAFE.to_owned(),
        false => reason(error),
    }
}

/// Gives what is the torrent's at its destination a name in the private folder.
pub(super) fn take_over(
    nas: &Nas,
    subject: &Subject<'_>,
    torrent: &Torrent,
) -> Result<TakenOver, String> {
    let task = subject.task;
    let is_new = task.in_temp();
    let (to, root) = match is_new {
        true => (&*task.options.adopt_from, &*task.name),
        false => split(&task.data_path),
    };
    let work = place(subject, &task.places());
    // It can be missing when versions up to 1.3 seeded from the destination
    open_work(&work, subject.engine, true).map_err(|error| unusable(&error))?;
    let to = Path::new(to);
    let owner = nas.owner_of(&task.owner, subject.admin, to);
    let wanted: HashSet<i64> = wanted(subject).map(|file| file.index).collect();
    let noted = Copied::noted(subject);
    let is_unknown = is_new && noted.is_none();
    let copied = noted.unwrap_or_default();
    let short: HashSet<i64> = short(subject).map(|(index, _)| index).collect();
    let taken = adopt(&Wanted {
        torrent,
        // Without a list all of it is
        wants: &|index| wanted.is_empty() || wanted.contains(&(index as i64)),
        work: &work,
        to,
        root,
        owner: owner.map_or(0, |(uid, _)| uid),
        engine: (subject.engine, subject.engine),
        has_copy: &|path, now| copied.has(path, now),
        knows: &|index| match short.contains(&(index as i64)) {
            _ if is_unknown => Known::Nothing,
            true => Known::Short,
            false => Known::Complete,
        },
        copies: &|files| copied.clone().add(subject, files),
        go_on: &|| !(subject.stopping)(),
    });
    match taken {
        Ok(count) if count > 0 || is_new => Ok(TakenOver::New),
        Ok(_) => Ok(TakenOver::Kept),
        Err(why) if is_new => {
            if !matches!(why, NotAdopted::Stopped) {
                give_up(subject, &work, to, root);
            }
            Err(why.to_string())
        }
        // The engine has the rest, and goes on with that
        Err(_) if !is_empty(subject, &work) => Ok(TakenOver::Kept),
        Err(why) => Err(why.to_string()),
    }
}

/// Takes away what was linked before the daemon ended in the middle of it: the
/// files are the user's, and the engine must not write to them.
fn give_up(subject: &Subject<'_>, work: &Path, to: &Path, root: &str) {
    // It may go on from the copies, but the files stay as they are
    let _ = Copied::forget(subject);
    let (Ok(work), Ok(to)) = (open_work(work, subject.engine, false), Dir::open(to)) else {
        return;
    };
    let there = RefCell::new(Below::new(&to));
    let is_theirs = |path: &Path, copy: &Stat| {
        let at = there.borrow_mut().lstat(&under(Some(root), path));
        at.is_some_and(|st| st.id == copy.id)
    };
    delete_files(&work, data(subject), &is_theirs, &|| true);
}

fn wanted<'a>(subject: &Subject<'a>) -> impl Iterator<Item = &'a FileRow> + use<'a> {
    subject.files.iter().filter(|file| file.priority > 0)
}

/// Gives the data to its destination. `is_known`: the list of files says which
/// of them are complete; otherwise all are that were asked for.
pub(super) fn give(
    nas: &Nas,
    subject: &Subject<'_>,
    torrent: Option<&Torrent>,
    is_known: bool,
    was_begun: bool,
) -> Result<HandedOver, NotHandedOver> {
    let padding: Option<HashSet<String>> = torrent.map(|torrent| {
        let padding = torrent.files().filter(|file| file.is_padding);
        padding.map(|file| file.path()).collect()
    });
    let fills_up = |file: &FileRow| match &padding {
        Some(padding) => padding.contains(&file.path),
        None => is_padding(Path::new(&file.path)),
    };
    let files = wanted(subject).filter(|file| !fills_up(file));
    let files = files.filter(|file| !is_known || file.done >= file.size);
    let files: Vec<Complete<'_>> = files
        .map(|file| Complete {
            path: &file.path,
            is_empty: file.size == 0,
        })
        .collect();
    let from = text(place(subject, &subject.task.places()));
    let handed = hand_over(
        nas,
        subject,
        &Handing {
            from: &from,
            files: &files,
            engine: subject.engine,
            was_begun,
        },
    );
    let handed = handed.map_err(|why| match why {
        NotDone::OtherVolume => NotHandedOver::OtherVolume,
        // Nobody hears of it
        NotDone::Stopped => NotHandedOver::Failed(String::new()),
        NotDone::Failed(why) => NotHandedOver::Failed(why),
    })?;
    let (to, name) = split(&handed.path);
    if !handed.left.is_empty() {
        let paths = files.iter().map(|file| file.path).collect();
        let seed = Path::new(&handed.seed);
        let completed = open_work(seed, subject.engine, false).and_then(|from| {
            let top = private_top(subject, &from);
            let to = Dir::open_real(Path::new(to))?;
            complete(
                subject,
                &paths,
                (&from, top.as_deref()),
                (&to, name),
                &handed.left,
            )
        });
        let count = completed.map_err(|error| match error {
            Error::Stopped => NotHandedOver::Failed(String::new()),
            error => NotHandedOver::Failed(reason(&error)),
        })?;
        if count < handed.left.len() {
            dcd_logs::log!(
                "{}: {} of its files have no name at the destination: something else has it",
                subject.task.hash,
                handed.left.len() - count,
            );
        }
    }
    let root = match subject.top() == Some(name) {
        true => String::new(),
        false => name.to_owned(),
    };
    Ok(HandedOver {
        root,
        path: handed.path,
        seed: handed.seed,
    })
}
