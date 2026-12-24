//! Where a task is downloaded, made ready before its engine gets it.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use dcd_safefs::{Dir, Error, Taking, carry};

use super::clean::leave_old;
use super::delete::Below;
use super::moving::gather;
use super::nas::{Nas, is_task_folder, is_top, plain_name, text};
use super::own::Own;
use super::private::{
    DATA_NOT_SAFE, NO_PRIVATE_FOLDER, NOT_BROUGHT, TEMP_NOT_SAFE, is_swapped, open_to_fill,
    open_work, reason,
};
use super::torrent::{has_to_take_over, place, private_top};
use super::{Files, Subject, moment};
use crate::state::{Kind, State};
use crate::step::{Places, Unprepared};
use crate::task::{Task, join};

/// Makes or checks the folder the engine works in. What an older version left
/// where others can change it is brought into a private one.
///
/// The answer is stored before the engine hears of it. Cut off before that, it
/// is done again from the old places, of which less is left then.
pub(super) fn prepare(nas: &Nas, subject: &Subject<'_>) -> Result<Places, Unprepared> {
    let task = subject.task;
    let mut places = task.places();
    if is_official(task, &places) {
        return prepare_official(nas, subject, places);
    }
    if is_in_place(task, &places) {
        return bring_from_place(nas, subject, places);
    }
    if task.kind == Kind::Bt && places.work_dir.is_empty() && !task.has_arrived() {
        // Of 0.9.x, and complete: no engine seeds from the folder of a user
        return Ok(places);
    }
    if task.kind == Kind::Bt && matches!(task.state, State::Moving(_)) {
        places = bring_to_destination(nas, subject, places)?;
    }
    let mut places = prepare_private(nas, subject, places)?;
    if task.kind == Kind::Bt {
        places.take_over = has_to_take_over(subject, &places);
    }
    Ok(places)
}

/// Whether an older version left the unfinished data of this task where the
/// engine must not go on with it.
pub(super) fn is_misplaced(nas: &Nas, subject: &Subject<'_>) -> bool {
    let task = subject.task;
    let places = task.places();
    if is_official(task, &places) {
        return task.kind == Kind::Bt;
    }
    let old = is_old(nas, subject, Path::new(&places.work_dir));
    old || is_in_place(task, &places)
}

fn prepare_private(
    nas: &Nas,
    subject: &Subject<'_>,
    mut places: Places,
) -> Result<Places, Unprepared> {
    let old = PathBuf::from(&places.work_dir);
    let is_old = is_old(nas, subject, &old);
    if places.work_dir.is_empty() || is_old {
        places.work_dir = private_folder(nas, subject, &places)?;
    }
    if is_old {
        bring(nas, subject, &old, Path::new(&places.work_dir))?;
        places.check |= subject.task.kind == Kind::Bt;
    }
    let work = match subject.task.kind {
        Kind::Bt => make_private(subject, &place(subject, &places)),
        Kind::Http | Kind::Ftp => make_private(subject, Path::new(&places.work_dir)),
    }?;
    let renamed = places.data_path.is_empty() && !places.root.is_empty();
    if renamed && !work.exists(&places.root).unwrap_or(true) {
        // The other name was for a destination it never reached. The engine
        // looks for the data under it when it is told of it
        places.root = String::new();
    }
    Ok(places)
}

/// Whether that is one of the temporary folders versions up to 1.3 made, in a
/// home or at the root of a share.
fn is_old(nas: &Nas, subject: &Subject<'_>, work: &Path) -> bool {
    let base = work.parent().and_then(Path::parent);
    let task = subject.task;
    let wanted = || nas.private_folder(subject.admin, &task.temp_dir, &task.move_dir, &task.hash);
    is_task_folder(work) && !base.is_some_and(is_top) && wanted().as_deref() != Some(work)
}

/// Whether a torrent is being downloaded where its data belongs: one of 0.9.x,
/// or one for which a version up to 1.3 found data at its destination.
fn is_in_place(task: &Task, places: &Places) -> bool {
    task.kind == Kind::Bt
        && task.finished_at == 0
        && !task.options.adopted
        && (places.work_dir.is_empty() || !places.data_path.is_empty())
}

/// Carries what the task has of an old folder into its private one.
fn bring(nas: &Nas, subject: &Subject<'_>, old: &Path, work: &Path) -> Result<(), Unprepared> {
    let from = match Dir::open(old) {
        Ok(from) => from,
        // Nothing was downloaded yet, unless the whole volume is missing
        Err(error) if error.is_not_found() && nas.share(old).is_some() => return Ok(()),
        Err(error) if is_swapped(&error) => return Err(other(TEMP_NOT_SAFE)),
        Err(_) => return Err(other(NOT_BROUGHT)),
    };
    let to = to_fill(work)?;
    take_own(subject, &from, &to, &[0], false)?;
    // What a copy that was cut off left there as well. A file that is only there
    // could not be taken a moment ago, and stays
    let to = RefCell::new(Below::new(&to));
    leave_old(subject, old, &|path| to.borrow_mut().lstat(path).is_some());
    Ok(())
}

/// Takes the files of the task out of a folder others can change, those of
/// `owners`; `copy` leaves them there as well.
fn take_own(
    subject: &Subject<'_>,
    from: &Dir,
    to: &Dir,
    owners: &[u32],
    copy: bool,
) -> Result<(), Unprepared> {
    let own = Own::of(subject);
    let mut how = Taking {
        owners,
        may: &mut |path, st| own.has(path, st),
        leave: copy,
        modes: false,
        go_on: &mut |_| {
            moment();
            !(subject.stopping)()
        },
    };
    carry(from, to, &mut how).map_err(|_| other(NOT_BROUGHT))
}

/// Gives a torrent a private folder that is downloaded where its data belongs,
/// and brings what the engine wrote into it, under the torrent's own name. Files
/// of others are not touched, also those it was to go on from.
fn bring_from_place(
    nas: &Nas,
    subject: &Subject<'_>,
    mut places: Places,
) -> Result<Places, Unprepared> {
    let task = subject.task;
    let work = private_folder(nas, subject, &places)?;
    let (folder, name) = match places.data_path.rsplit_once('/') {
        Some(at) => at,
        None => (&*places.temp_dir, &*task.name),
    };
    let to = to_fill(Path::new(&work))?;
    if let (Some(name), Some(own_name)) = (plain_name(name), subject.top()) {
        let from = Dir::open(Path::new(folder)).map_err(|_| other(DATA_NOT_SAFE))?;
        let (name, own_name) = (OsStr::new(name), OsStr::new(own_name));
        gather(subject, &from, name, &to, own_name, &[0], false, false).map_err(
            |error| match error {
                error if is_swapped(&error) => other(DATA_NOT_SAFE),
                _ => other(NOT_BROUGHT),
            },
        )?;
        moment();
        let _ = from.remove_empty_tree(name);
    }
    places.work_dir = work;
    places.data_path = String::new();
    // It gets the first free name when it is handed over
    places.root = String::new();
    places.check = true;
    Ok(places)
}

/// Brings a complete torrent to the volume of its destination, for only there
/// its files can get another name. They stay where they were as well until the
/// new place is stored.
///
/// An engine before 2.0 can have been stopped while it did the same: it deleted
/// the files here only once all of them were there. So what is still here counts,
/// and what is not is complete there.
fn bring_to_destination(
    nas: &Nas,
    subject: &Subject<'_>,
    mut places: Places,
) -> Result<Places, Unprepared> {
    let old = place(subject, &places);
    let from = match Dir::open(&old) {
        Ok(from) if is_elsewhere(nas, &places, &from) => from,
        Err(error) if error.is_not_found() => {
            // It was about to write down that all of it is there
            if let Ok(work) = private_folder(nas, subject, &places)
                && let Ok(folder) = open_work(Path::new(&work), subject.engine, false)
                && subject
                    .top()
                    .is_some_and(|top| folder.exists(top).unwrap_or(false))
            {
                places.work_dir = work;
                places.check = true;
            }
            return Ok(places);
        }
        _ => return Ok(places),
    };
    let work = private_folder(nas, subject, &places)?;
    if Path::new(&work) == old {
        return Ok(places);
    }
    let Some(top) = subject.top() else {
        return Err(other(NOT_BROUGHT));
    };
    let to = to_fill(Path::new(&work))?;
    let name = private_top(subject, &from);
    let name = OsStr::new(name.as_deref().unwrap_or(top));
    let owners = [subject.engine, 0];
    let brought = gather(
        subject,
        &from,
        name,
        &to,
        OsStr::new(top),
        &owners,
        true,
        false,
    );
    brought.map_err(|error| match error {
        error if is_swapped(&error) => other(TEMP_NOT_SAFE),
        error => Unprepared::Other(reason(&error)),
    })?;
    places.work_dir = work;
    places.check = true;
    Ok(places)
}

// Imported downloads from URLs go on in the temporary folder of the official
// package, which others may still use: nothing is taken away there before they are
// complete. The engine for torrents works in private folders only, and gets a copy.

pub(super) fn is_official(task: &Task, places: &Places) -> bool {
    let work = &places.work_dir;
    task.options.official && !work.is_empty() && !is_task_folder(Path::new(work))
}

fn prepare_official(
    nas: &Nas,
    subject: &Subject<'_>,
    mut places: Places,
) -> Result<Places, Unprepared> {
    let official = Path::new(&places.work_dir);
    let from = match Dir::open(official) {
        Ok(from) => from,
        Err(error) if error.is_not_found() => {
            return Err(if nas.share(official).is_some() {
                Unprepared::NoOfficialFolder
            } else {
                cannot_create(&error)
            });
        }
        Err(_) => return Err(other(TEMP_NOT_SAFE)),
    };
    let task = subject.task;
    if task.kind == Kind::Bt {
        let work = private_folder(nas, subject, &places)?;
        let to = to_fill(Path::new(&work))?;
        let owners = nas.owners(subject, None);
        take_own(subject, &from, &to, &owners, true)?;
        places.work_dir = work;
        places.check = true;
    }
    Ok(places)
}

/// Whether a folder is on another volume than the destination of the task.
fn is_elsewhere(nas: &Nas, places: &Places, work: &Dir) -> bool {
    let to = match &places.move_dir {
        to if to.is_empty() => &places.temp_dir,
        to => to,
    };
    let to = nas.share(Path::new(to)).and_then(|share| share.stat().ok());
    match (to, work.stat()) {
        (Some(to), Ok(work)) => to.id.dev != work.id.dev,
        _ => false,
    }
}

fn private_folder(nas: &Nas, subject: &Subject<'_>, places: &Places) -> Result<String, Unprepared> {
    let (temp, to) = (&places.temp_dir, &places.move_dir);
    let work = nas.private_folder(subject.admin, temp, to, &subject.task.hash);
    let work = work.and_then(|work| work.into_os_string().into_string().ok());
    work.ok_or_else(|| other(NO_PRIVATE_FOLDER))
}

fn make_private(subject: &Subject<'_>, work: &Path) -> Result<Dir, Unprepared> {
    let engine = match subject.task.kind {
        Kind::Bt => subject.engine,
        Kind::Http | Kind::Ftp => 0,
    };
    open_work(work, engine, true).map_err(|error| unusable(&error))
}

/// For files that an older version downloaded, or that are copied.
fn to_fill(work: &Path) -> Result<Dir, Unprepared> {
    open_to_fill(work).map_err(|error| unusable(&error))
}

fn unusable(error: &Error) -> Unprepared {
    match is_swapped(error) {
        true => other(TEMP_NOT_SAFE),
        false => cannot_create(error),
    }
}

fn cannot_create(error: &Error) -> Unprepared {
    Unprepared::Other(format!("Cannot create temporary folder: {}", reason(error)))
}

fn other(text: &str) -> Unprepared {
    Unprepared::Other(text.to_owned())
}

/// Where a new task is downloaded, and for a torrent the folder whose data is to
/// be taken over, because something of its name is there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Start {
    /// Empty when there is no private folder on the volume of its destination:
    /// the task fails with that once it is prepared.
    pub work_dir: String,
    pub adopt_from: String,
}

impl Files {
    /// For the task as it is about to be added, with its name and folders.
    pub fn start(&self, task: &Task, admin: bool) -> Start {
        let mut start = Start::default();
        let nas = self.nas();
        let work = nas.private_folder(admin, &task.temp_dir, &task.move_dir, &task.hash);
        start.work_dir = work.map(text).unwrap_or_default();
        let adopts = task.kind == Kind::Bt && !task.is_magnet();
        if adopts && let Some(name) = plain_name(&task.name) {
            let to = task.final_dir();
            if Path::new(&join(to, name)).symlink_metadata().is_ok() {
                start.adopt_from = to.to_owned();
            }
        }
        start
    }
}
