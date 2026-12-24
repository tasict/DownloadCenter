mod figures;
mod opening;
mod rows;
mod writing;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use rusqlite::Connection;
use rusqlite::types::ValueRef;

use crate::{Batch, Error, Store, TaskRow};

/// A folder that goes away with the test.
pub(crate) struct Folder(PathBuf);

impl Folder {
    pub(crate) fn new() -> Folder {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("dcd-store-{}-{number}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    pub(crate) fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The database as another program sees it.
pub(crate) fn raw(path: &Path) -> Connection {
    Connection::open(path).unwrap()
}

/// The data of old versions, see `tests/fixtures/README.md`.
const OLD: [&str; 4] = ["0.9.1", "1.3.0", "1.4.5", "1.5.1"];

/// Unpacks the database of an old version into `folder`.
fn old_database(folder: &Folder, version: &str) -> PathBuf {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let archive = repository.join(format!("tests/fixtures/data/data-{version}.tar.gz"));
    let into = folder.file(version);
    fs::create_dir_all(&into).unwrap();
    let done = Command::new("tar")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&into)
        .status()
        .unwrap();
    assert!(done.success(), "{} cannot be unpacked", archive.display());
    let path = into.join("share/CACHEDEV1_DATA/.qpkg/DownloadCenter/data/dc.db");
    assert!(path.exists(), "no database in {}", archive.display());
    path
}

/// Every table with every row, each value with its type. The rows are in the
/// order of their row ids, which nothing may change either.
fn dump(path: &Path) -> Vec<(String, Vec<String>)> {
    let db = raw(path);
    let mut names = db
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap();
    let names: Vec<String> = names
        .query_map((), |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let rows = |name: &str| {
        let mut all = db
            .prepare(&format!("SELECT rowid, * FROM {name} ORDER BY rowid"))
            .unwrap();
        let columns = all.column_count();
        let mut rows = all.query(()).unwrap();
        let mut out = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            let cell = |i| match row.get_ref(i).unwrap() {
                ValueRef::Null => "null".to_owned(),
                ValueRef::Integer(n) => format!("int {n}"),
                ValueRef::Real(n) => format!("real {n}"),
                ValueRef::Text(t) => format!("text {}", String::from_utf8(t.to_vec()).unwrap()),
                ValueRef::Blob(b) => format!("blob {b:?}"),
            };
            out.push((0..columns).map(cell).collect::<Vec<_>>().join(" | "));
        }
        out
    };
    names
        .into_iter()
        .map(|name| (name.clone(), rows(&name)))
        .collect()
}

fn set_meta(store: &Store, key: &str, value: &str) -> Result<crate::Applied, Error> {
    let mut batch = Batch::new();
    batch.set_meta(key, value);
    store.write(batch).wait()
}

fn meta(store: &Store, key: &'static str) -> Option<String> {
    store.read(move |db| db.meta(key)).wait().unwrap()
}

fn some_task(hash: &str) -> TaskRow {
    TaskRow {
        hash: hash.into(),
        owner: "alice".into(),
        kind: "http".into(),
        source: "https://example.com/a.iso".into(),
        name: "a.iso".into(),
        engine: "builtin".into(),
        engine_ref: hash.into(),
        state: "queued".into(),
        size: 1 << 40,
        options: r#"{"unknown":{"b":1,"a":[1.0,2]},"check":true}"#.into(),
        created_at: 1_700_000_000,
        ..TaskRow::default()
    }
}
