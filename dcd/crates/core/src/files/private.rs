//! The private folders downloads are made in.

use std::path::Path;

use dcd_safefs::{Dir, Error, Result, TempRoot};

use super::moment;
use super::nas::is_top;

/// Holds the folders of the tasks, at the root of a volume. Versions up to 1.3
/// also made it at the root of shared folders and in the users' Download.
pub(super) const TEMP: &str = "@DownloadCenterTemp";

// What the user is told. They are keys of translations.
pub(super) const NO_PRIVATE_FOLDER: &str =
    "No private temporary folder can be made for this download on the volume of its destination";
pub(super) const TEMP_NOT_SAFE: &str = "The temporary folder of this task was replaced by a link or by a folder of another account; it is not used";
pub(super) const DATA_NOT_SAFE: &str =
    "The folder of this task's files was replaced by a link; it is not used";
pub(super) const NOT_BROUGHT: &str =
    "The partly downloaded files could not be moved to the private temporary folder";

/// 40 hexadecimal digits, for its seeding copy with `.seed`.
pub(super) fn is_task_name(name: &str) -> bool {
    let id = name.strip_suffix(".seed").unwrap_or(name);
    id.len() == 40 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Opens the folder a task works in, with `create` making it at the root of its
/// volume, and checks from `/` down that no other account can have changed what
/// it leads to.
///
/// One of the official package can only be checked for links. One that is lent to
/// this `engine` stays so.
pub(super) fn open_work(work: &Path, engine: u32, create: bool) -> Result<Dir> {
    moment();
    let Some((root, task)) = temp_of(work) else {
        return Dir::open(work);
    };
    // Where a volume is not mounted, its folders would be made on the system's
    let create = create && root.private;
    // An engine that is root needs nothing lent
    let engine = Some(engine).filter(|engine| *engine != 0);
    match root.open_task(task, engine, create) {
        // The sweep removed the empty folder it is in at this moment
        Err(error) if create && error.is_not_found() => root.open_task(task, engine, true),
        other => other,
    }
}

/// The same, to put files into it that an engine is to go on with. It has to be
/// lent again after that, which gives them to the engine.
pub(super) fn open_to_fill(work: &Path) -> Result<Dir> {
    let dir = open_work(work, 0, true)?;
    if temp_of(work).is_some_and(|(root, _)| root.private) {
        dir.take_back()?;
    }
    Ok(dir)
}

/// The folder a private one is in, and its name there. `None` for others.
pub(super) fn temp_of(work: &Path) -> Option<(TempRoot<'_>, &str)> {
    let base = work.parent().filter(|above| above.ends_with(TEMP))?;
    let base = base.parent()?;
    let root = TempRoot {
        base,
        name: TEMP,
        private: is_top(base),
    };
    Some((root, work.file_name()?.to_str()?))
}

/// Whether somebody else has a hand in this, and nothing is to be done there.
pub(super) fn is_swapped(error: &Error) -> bool {
    matches!(error, Error::Link | Error::Owner)
}

/// What the system said, in the words of versions before 2.0: without the
/// number.
pub(super) fn reason(error: &Error) -> String {
    let text = error.to_string();
    let text = text.split(" (os error").next().unwrap_or_default();
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}
