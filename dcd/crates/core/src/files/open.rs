//! Showing people the files of a task.

use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use dcd_safefs::{Dir, is_open_to_all, open_owned};

use super::Files;
use super::nas::{Nas, clean, is_private, plain_name, text};
use super::own::{SHORT, below_top, inner};
use crate::state::{Kind, State};
use crate::task::Task;

/// Why a file is not shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotOpened {
    /// It does not exist, or not yet.
    NotFound,
    /// It is none of the task's own: behind a link, or somebody else's.
    Foreign,
}

/// What "open folder" leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub folder: PathBuf,
    /// The file to select there.
    pub file: Option<String>,
}

impl Files {
    /// Opens a file of a task for reading. `path` is the one in the list of its
    /// files ([`FileRow::path`](dcd_store::FileRow)).
    ///
    /// The file of a regular user's task must belong to that user, or, where it
    /// is downloaded, to whoever downloads it.
    pub fn open_file(&self, task: &Task, admin: bool, path: &str) -> Result<File, NotOpened> {
        let nas = self.nas();
        let mut result = Err(NotOpened::NotFound);
        for path in places_of(task, path) {
            result = self.open(&nas, task, admin, &path);
            if result.as_ref().err() != Some(&NotOpened::NotFound) {
                break;
            }
        }
        result
    }

    /// The folder the data of a task is in right now. A private folder cannot be
    /// opened by people: the destination stands in for it. This looks at the
    /// disks, so it is for when somebody asks, not for lists.
    pub fn folder_of(&self, task: &Task) -> Shown {
        let folder = |path: &str| Shown {
            folder: path.into(),
            file: None,
        };
        let name = match &*task.options.out {
            out if task.kind != Kind::Bt && !out.is_empty() => out,
            _ => &task.name,
        };
        let data = match &*task.data_path {
            "" if name.is_empty() => None,
            "" => Some(Path::new(task.save_dir()).join(name)),
            path => Some(path.into()),
        };
        if let Some(data) = data.filter(|data| !is_private(data))
            && let Ok(st) = data.metadata()
        {
            return match data.parent() {
                Some(above) if !st.is_dir() => Shown {
                    folder: above.to_owned(),
                    file: data.file_name().map(text),
                },
                _ => Shown {
                    folder: data,
                    file: None,
                },
            };
        }
        let folders = [task.save_dir(), task.final_dir()].into_iter();
        let mut there = folders.filter(|path| Path::new(path).is_dir());
        let first = there.find(|path| !is_private(Path::new(path)));
        folder(first.unwrap_or(&task.temp_dir))
    }

    fn open(&self, nas: &Nas, task: &Task, admin: bool, path: &Path) -> Result<File, NotOpened> {
        let path = clean(path);
        let work = Path::new(&task.work_dir);
        let in_work = !task.work_dir.is_empty() && path.starts_with(work);
        let folder = match &*task.data_path {
            "" => Path::new(&task.temp_dir),
            data => Path::new(data),
        };
        let in_task = in_work || (!folder.as_os_str().is_empty() && path.starts_with(folder));
        if !in_task {
            return Err(NotOpened::Foreign);
        }
        let file = open_owned(&path, None).map_err(|error| {
            if error.is_not_found() {
                NotOpened::NotFound
            } else {
                NotOpened::Foreign
            }
        })?;
        // Only administrators see the tasks of administrators
        if admin {
            return Ok(file);
        }
        let st = file.metadata().map_err(|_| NotOpened::Foreign)?;
        let theirs = nas.ids(&task.owner).is_some_and(|(uid, _)| uid == st.uid());
        // Others can change the folder an imported task goes on in, so there a file
        // of root's must be one that everybody may read anyway
        let open_to_all = st.nlink() == 1 && is_open_to_all(&file).unwrap_or(false);
        let being_made = in_work
            && if task.kind == Kind::Bt && self.engine != 0 {
                // What is root's there was not made by this engine. It was given
                // to it with the folder; another one has no business in there
                let is_lent = || {
                    let now = Dir::open(work).and_then(|work| work.stat());
                    now.is_ok_and(|now| now.lent_to().is_some())
                };
                st.uid() == self.engine || st.uid() == 0 && open_to_all && !is_lent()
            } else {
                st.uid() == 0 && (is_private(work) || open_to_all)
            };
        if theirs || being_made {
            Ok(file)
        } else {
            Err(NotOpened::Foreign)
        }
    }
}

/// Where a file of a task can be, by its path in the list.
fn places_of(task: &Task, path: &str) -> Vec<PathBuf> {
    if task.kind != Kind::Bt {
        if task.state == State::Done && !task.data_path.is_empty() {
            return vec![task.data_path.clone().into()];
        }
        let name = path.rsplit('/').next().and_then(plain_name);
        let work = Path::new(&task.work_dir);
        let names = name.into_iter().chain([SHORT]);
        return names.map(|name| work.join(name)).collect();
    }
    let Some(path) = inner(path) else {
        return Vec::new();
    };
    let below = |top: &Path| match below_top(path) {
        Some(below) => top.join(below),
        None => top.to_owned(),
    };
    if !task.data_path.is_empty() {
        // Its top can have another name there
        return vec![below(Path::new(&task.data_path))];
    }
    let folder = Path::new(task.save_dir());
    let mut places = vec![folder.join(path)];
    if let Some(root) = plain_name(&task.options.root) {
        places.push(below(&folder.join(root)));
    }
    places
}
