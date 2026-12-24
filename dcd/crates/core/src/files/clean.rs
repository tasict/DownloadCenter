//! What a task leaves behind. Everything here can be repeated, and what cannot
//! be deleted is left: nobody could do more about it.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use dcd_safefs::{Dir, Kind, Stat, TempRoot};

use super::delete::delete_files;
use super::moving::{Item, Note};
use super::nas::{Nas, clean, is_task_folder, is_top};
use super::own::{Own, below_top, part_file};
use super::private::TEMP;
use super::{Subject, moment};
use crate::state::{Kind as TaskKind, State};
use crate::step::Tidy;

/// Deletes what is left in the folder a task worked in, once its data has left
/// that or nobody wants it any more: a private folder with all that is in it, and
/// of one that others can change only the task's own files. That of the official
/// package stays: the import takes nothing away.
pub(super) fn leave(subject: &Subject<'_>, work: &Path) {
    moment();
    let work = clean(work);
    let (Some(above), Some(name)) = (work.parent(), work.file_name()) else {
        return;
    };
    if !is_task_folder(&work) {
        return;
    }
    let Some(base) = above.parent() else { return };
    if is_top(base) {
        let root = TempRoot {
            base,
            name: TEMP,
            private: true,
        };
        if let Ok(temp) = root.open(false) {
            let _ = temp.remove_all_while(name, &mut || !(subject.stopping)());
        }
        return;
    }
    leave_old(subject, &work, &|_| true);
}

/// The same for a temporary folder of an older version, where others can put
/// something too: only files of the task go, and of those the ones `may` is true
/// for.
pub(super) fn leave_old(subject: &Subject<'_>, work: &Path, may: &dyn Fn(&Path) -> bool) {
    let (Some(above), Some(name)) = (work.parent(), work.file_name()) else {
        return;
    };
    let Ok(temp) = Dir::open(above) else { return };
    if let Ok(dir) = temp.sub(name) {
        let own = Own::of(subject);
        let mut files: Vec<_> = own.files().collect();
        files.sort_unstable();
        // Those of the engines are root's until they have left this folder
        let may = |path: &Path, st: &Stat| own.has(path, st) && st.uid == 0 && may(path);
        delete_files(&dir, files.into_iter(), &may, &|| !(subject.stopping)());
    }
    moment();
    let _ = temp.remove_empty_tree(name);
    if let Some(base) = above.parent()
        && let Ok(base) = Dir::open(base)
    {
        // Of the last task in it
        let _ = base.remove_empty(TEMP);
    }
}

pub(super) fn tidy(subject: &Subject<'_>, tidy: &Tidy) {
    match tidy {
        Tidy::LeaveTemp(work) => leave(subject, Path::new(work)),
        Tidy::PartFiles(folders) => {
            for folder in folders {
                remove_part_file(subject, folder);
            }
        }
    }
}

fn remove_part_file(subject: &Subject<'_>, folder: &str) {
    moment();
    let name = part_file(&subject.task.hash);
    if let Ok(dir) = Dir::open(Path::new(folder))
        && let Ok(st) = dir.lstat(&name)
        && st.kind == Kind::File
        && st.uid == 0
    {
        let _ = dir.remove_file_if(&name, st.id);
    }
}

/// Deletes what a removed task leaves behind. `resumed`: the daemon was started
/// since; what changed after the removal is somebody else's then.
pub(super) fn clean_up(nas: &Nas, subject: &Subject<'_>, resumed: bool) {
    let task = subject.task;
    let removed = Duration::from_secs(task.removed_at.max(0) as u64 + 1);
    let still_ours = |st: &Stat| !resumed || st.modified() < SystemTime::UNIX_EPOCH + removed;
    let work = Path::new(&task.work_dir);
    if is_task_folder(work) {
        leave(subject, work);
        // It is seeded from there once it was handed over, which nobody may have
        // heard of
        let mut seed = task.work_dir.trim_end_matches('/').to_owned();
        seed.push_str(".seed");
        leave(subject, Path::new(&seed));
    }
    if let Ok(to) = Dir::open(Path::new(task.final_dir())) {
        moment();
        // A copy that was cut off
        let _ = to.clear_partial(&task.hash);
    }
    if task.kind == TaskKind::Bt {
        if task.options.data_deleted && !task.in_temp() {
            delete_torrent(nas, subject, &still_ours);
        }
        remove_part_file(subject, task.save_dir());
    } else if task.options.data_deleted {
        delete_file(nas, subject, &still_ours);
    }
}

/// The folders data of a task can be in.
fn folders<'a>(subject: &Subject<'a>) -> [&'a str; 3] {
    let task = subject.task;
    [&task.temp_dir, &task.move_dir, &task.work_dir]
}

/// Deletes what a URL task put at its destination.
fn delete_file(nas: &Nas, subject: &Subject<'_>, still_ours: &dyn Fn(&Stat) -> bool) {
    let task = subject.task;
    let note = Note::read(subject, task.final_dir());
    let owners = nas.owners(subject, None);
    let mut files: Vec<(PathBuf, Option<&Item>)> = Vec::new();
    for item in &note.items {
        let path = Path::new(&note.to).join(&item.name);
        files.push((path, Some(item)));
    }
    if files.is_empty() && task.state == State::Done && !task.data_path.is_empty() {
        // Moved by a version before 2.0, which did not write down what it was
        files.push((task.data_path.clone().into(), None));
    }
    for (path, item) in files {
        moment();
        if nas.may_delete(&folders(subject), &path)
            && let Ok((dir, name)) = Dir::open_parent(&path)
            && let Ok(st) = dir.lstat(&name)
            && st.kind == Kind::File
            && item.is_none_or(|item| item.ino == st.id.ino)
            // One that is as it was moved is the task's, whoever it was given to
            // since
            && (item.is_some_and(|item| item.is(&st)) || owners.contains(&st.uid))
            && still_ours(&st)
        {
            let _ = dir.remove_file_if(&name, st.id);
        }
    }
}

/// Deletes the files of a torrent at its destination, or of one of 0.9.x where it
/// was downloaded.
fn delete_torrent(nas: &Nas, subject: &Subject<'_>, still_ours: &dyn Fn(&Stat) -> bool) {
    let task = subject.task;
    let base = Path::new(task.save_dir());
    let Ok(dir) = Dir::open(base) else { return };
    let owners = nas.owners(subject, Some(&dir));
    let may = |st: &Stat| owners.contains(&st.uid) && still_ours(st);
    let go_on = || !(subject.stopping)();
    // It can have another name there
    let top = match task.data_path.rsplit('/').next() {
        Some(top) if !top.is_empty() => Some(top),
        _ => subject.top(),
    };
    let Some(top) = top else { return };
    let whole = base.join(top);
    let mut folders = folders(subject).to_vec();
    // An empty folder can be the last trace of a share's own
    folders.retain(|folder| !folder.is_empty());
    if nas.may_delete(&folders, &whole) {
        let only_file = subject.paths().all(|path| below_top(path).is_none());
        if only_file {
            let files = [Path::new(top)];
            delete_files(&dir, files.into_iter(), &|_, st| may(st), &go_on);
        } else if let Ok(data) = dir.sub(top) {
            let files = subject.paths().filter_map(below_top);
            delete_files(&data, files, &|_, st| may(st), &go_on);
            moment();
            let _ = dir.remove_empty(top);
        }
    }
    if task.data_path.is_empty() {
        // What aria2 kept beside the data of a torrent of 0.9.0
        let control = PathBuf::from(format!("{top}.aria2"));
        if nas.may_delete(&folders, &base.join(&control)) {
            let files = [control.as_path()];
            delete_files(&dir, files.into_iter(), &|_, st| may(st), &go_on);
        }
    }
}
