//! What in a folder belongs to a task.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Component, Path};

use dcd_safefs::{Kind, Stat};

use super::Subject;
use super::nas::plain_name;
use crate::state::Kind as TaskKind;

/// What the engine calls the data of a file with a very long name. Versions
/// before 2.0 take it for something the engines keep beside the data, and leave
/// it behind when they have downloaded the file once more.
pub(super) const SHORT: &str = "..dcdl";

/// The files of a task, and the folders these are in, as paths below the folder
/// it works in, or below the top folder of its data.
pub(super) struct Own<'a> {
    files: HashSet<Cow<'a, Path>>,
    folders: HashSet<&'a Path>,
}

impl<'a> Own<'a> {
    /// In the folder it works in: also what the engines keep beside the data.
    pub fn of(subject: &Subject<'a>) -> Own<'a> {
        let task = subject.task;
        let mut own = Own {
            files: HashSet::new(),
            folders: HashSet::new(),
        };
        if task.kind == TaskKind::Bt {
            own.list(subject.paths());
            own.files
                .insert(Path::new(&part_file(&task.hash)).to_owned().into());
            return own;
        }
        let mut names = subject.names();
        if subject.long_name().is_some() {
            names.push(SHORT);
        }
        for name in names {
            for name in [
                name.to_owned(),
                format!(".{name}.dcdl"),
                format!("{name}.aria2"),
            ] {
                own.files.insert(Path::new(&name).to_owned().into());
            }
        }
        own
    }

    /// In the top folder of a torrent, which can have another name than in the
    /// torrent.
    pub fn below_top(subject: &Subject<'a>) -> Own<'a> {
        let mut own = Own {
            files: HashSet::new(),
            folders: HashSet::new(),
        };
        own.list(subject.paths().filter_map(below_top));
        own
    }

    fn list(&mut self, paths: impl Iterator<Item = &'a Path>) {
        for path in paths {
            self.files.insert(path.into());
            let above = path.ancestors().skip(1);
            for folder in above.take_while(|folder| !folder.as_os_str().is_empty()) {
                if !self.folders.insert(folder) {
                    break;
                }
            }
        }
    }

    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|path| &**path)
    }

    /// Whether it is a single file, without a folder of its own.
    pub fn is_single(&self) -> bool {
        self.files.is_empty()
    }

    /// Whether the entry at that path is one of them. A file of root's that not
    /// everybody may read is none the engines downloaded: whoever can rename it
    /// could have put it there to be given it.
    pub fn has(&self, path: &Path, st: &Stat) -> bool {
        if st.kind == Kind::Dir {
            return self.folders.contains(path);
        }
        let readable = st.uid != 0 || st.mode & 0o004 != 0;
        self.files.contains(path) && (readable || is_control_file(path))
    }
}

impl<'a> Subject<'a> {
    /// The paths of the files of a torrent, as they are in it.
    pub fn paths(&self) -> impl Iterator<Item = &'a Path> + use<'a> {
        self.files.iter().filter_map(|file| inner(&file.path))
    }

    /// The names the file of a URL can have, the most likely one first.
    pub fn names(&self) -> Vec<&'a str> {
        let task = self.task;
        let files = self.files.iter().map(|file| {
            let name = file.path.rsplit('/').next();
            name.unwrap_or_default()
        });
        let names = [&*task.options.out, &task.name].into_iter().chain(files);
        let mut found = Vec::new();
        for name in names.filter_map(plain_name) {
            if !found.contains(&name) {
                found.push(name);
            }
        }
        found
    }

    /// The name of the file when it is too long for the name of its control file:
    /// the data is called [`SHORT`] until it is complete then.
    pub fn long_name(&self) -> Option<&'a str> {
        let mut names = self.names().into_iter();
        names.find(|name| (246..=255).contains(&name.len()))
    }

    /// The name of the top folder, or the only file, in the torrent itself.
    pub fn top(&self) -> Option<&'a str> {
        let first = self.paths().next();
        match first.and_then(|path| path.components().next()) {
            Some(top) => top.as_os_str().to_str(),
            None => plain_name(&self.task.name),
        }
    }
}

/// A path that stays inside the folder it starts from.
pub(super) fn inner(path: &str) -> Option<&Path> {
    let path = Path::new(path);
    let mut parts = path.components();
    let plain = parts.all(|part| matches!(part, Component::Normal(_)));
    (plain && !path.as_os_str().is_empty()).then_some(path)
}

/// What is left of the path of a torrent's file without its top folder. Nothing
/// for the only file of one without.
pub(super) fn below_top(path: &Path) -> Option<&Path> {
    let mut parts = path.components();
    parts.next();
    let rest = parts.as_path();
    (!rest.as_os_str().is_empty()).then_some(rest)
}

/// What an engine keeps about a download beside its data.
pub(super) fn is_control_file(name: impl AsRef<Path>) -> bool {
    let name = name.as_ref().as_os_str().as_encoded_bytes();
    let ours = name.starts_with(b".") && name.ends_with(b".dcdl") && name != SHORT.as_bytes();
    ours || name.ends_with(b".aria2")
}

/// Where a torrent keeps pieces that belong to files nobody wants as well.
pub(super) fn part_file(hash: &str) -> String {
    format!(".{hash}.parts")
}
