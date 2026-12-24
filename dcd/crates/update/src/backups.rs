use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use dcd_store::Store;

use crate::files::{beginning, make_folder};

/// Backups that stay whatever their age.
const ALWAYS: usize = 2;
/// No more than this.
const MOST: usize = 8;
/// The passwords and tokens a user has deleted are still in the backups, so
/// these do not stay for ever.
const SECONDS: i64 = 30 * 86_400;

/// The folder with the copies of the database: `dc-<version>-s<layout>-<time>.db`
/// made before each update, and `dc-replaced-<time>.db`, what going back put
/// aside.
#[derive(Clone, Debug)]
pub(crate) struct Backups(PathBuf);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Backup {
    pub(crate) path: PathBuf,
    pub(crate) schema: i64,
    pub(crate) at: i64,
}

impl Backups {
    pub(crate) fn new(data: &Path) -> Backups {
        Backups(data.join("backups"))
    }

    /// Where going back puts the database, `started` being the time of it.
    pub(crate) fn replaced(&self, started: i64) -> PathBuf {
        self.0.join(format!("dc-replaced-{started}.db"))
    }

    /// The backups, newest first. Only files with a name this package gives:
    /// the name gets into the script.
    pub(crate) fn list(&self) -> Vec<Backup> {
        self.find(backup_of)
    }

    /// The newest one that a version with this layout can read.
    pub(crate) fn newest_for(&self, schema: i64) -> Option<Backup> {
        let mut list = self.list().into_iter();
        list.find(|backup| backup.schema <= schema && is_whole(&backup.path))
    }

    /// Copies the database into a new backup. A copy that was not finished does
    /// not look like one.
    pub(crate) async fn make(
        &self,
        store: &Store,
        version: &str,
        schema: i64,
        now: i64,
    ) -> Result<(), String> {
        let text = |error: io::Error| error.to_string();
        make_folder(&self.0).map_err(text)?;
        let new = self.unfinished();
        let copied = store.backup(&new).await.map_err(|error| error.to_string());
        let version: String = version
            .chars()
            .map(|c| if is_plain(c) { c } else { '_' })
            .collect();
        let name = format!("dc-{version}-s{schema}-{now}.db");
        let named = copied.and_then(|()| {
            File::open(&new)
                .and_then(|file| file.sync_all())
                .and_then(|()| fs::rename(&new, self.0.join(name)))
                .map_err(text)
        });
        if named.is_err() {
            let _ = fs::remove_file(&new);
        }
        named
    }

    /// Deletes what is too old or too much, except for `needed`.
    pub(crate) fn prune(&self, now: i64, needed: Option<&Path>) {
        let old = |at: i64| now.saturating_sub(at) > SECONDS;
        for (index, backup) in self.list().iter().enumerate() {
            let goes = index >= MOST || index >= ALWAYS && old(backup.at);
            if goes && Some(&*backup.path) != needed {
                remove(&backup.path);
            }
        }
        let replaced = self.find(replaced_of);
        for (_, backup) in replaced.iter().enumerate().skip(ALWAYS) {
            if old(backup.at) {
                remove(&backup.path);
                remove(&beside(&backup.path, "-wal"));
            }
        }
    }

    /// Removes the copy a dcd was making when it ended.
    pub(crate) fn clear(&self) {
        let _ = fs::remove_file(self.unfinished());
    }

    fn unfinished(&self) -> PathBuf {
        self.0.join("unfinished.db")
    }

    fn find(&self, read: fn(&str) -> Option<(i64, i64)>) -> Vec<Backup> {
        let files = fs::read_dir(&self.0).into_iter().flatten().flatten();
        let mut list: Vec<Backup> = files
            .filter(|file| file.file_type().is_ok_and(|kind| kind.is_file()))
            .filter_map(|file| {
                let (schema, at) = read(file.file_name().to_str()?)?;
                let path = file.path();
                Some(Backup { path, schema, at })
            })
            .collect();
        list.sort_by(|a, b| (b.at, &b.path).cmp(&(a.at, &a.path)));
        list
    }
}

/// The file SQLite keeps beside a database.
pub(crate) fn beside(database: &Path, end: &str) -> PathBuf {
    let mut path = database.as_os_str().to_owned();
    path.push(end);
    path.into()
}

fn remove(path: &Path) {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            dcd_logs::log!("update: an old copy of the database cannot be deleted: {error}");
        }
        _ => {}
    }
}

/// Layout and time from the name of a backup.
fn backup_of(name: &str) -> Option<(i64, i64)> {
    let name = name.strip_prefix("dc-")?.strip_suffix(".db")?;
    let mut parts = name.split('-');
    let (version, schema, at) = (parts.next()?, parts.next()?, parts.next()?);
    let named = !version.is_empty() && version.chars().all(|c| is_plain(c) || c == '_');
    let schema = number(schema.strip_prefix('s')?)?;
    (named && parts.next().is_none()).then_some((schema, number(at)?))
}

fn replaced_of(name: &str) -> Option<(i64, i64)> {
    let at = name.strip_prefix("dc-replaced-")?.strip_suffix(".db")?;
    Some((0, number(at)?))
}

/// Digits only, not even a sign.
fn number(text: &str) -> Option<i64> {
    let digits = text.bytes().all(|c| c.is_ascii_digit());
    text.parse().ok().filter(|_| digits)
}

fn is_plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '.'
}

/// Whether a file is a database of the size its first page says. Versions 1.x
/// leave a part of one under the name of a backup when the disk is full.
fn is_whole(path: &Path) -> bool {
    let Ok(head) = beginning(path, 100) else {
        return false;
    };
    let field = |at: usize, len: usize| {
        let bytes = head.get(at..at + len).unwrap_or_default();
        bytes.iter().fold(0, |n, byte| n << 8 | u64::from(*byte))
    };
    let page = match field(16, 2) {
        1 => 65_536,
        size => size,
    };
    let size = page * field(28, 4);
    let there = fs::metadata(path).map_or(0, |found| found.len());
    head.starts_with(b"SQLite format 3\0") && size > 0 && there >= size
}
