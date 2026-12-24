//! What 0.9.1 to 1.5.1 stored, from the data in `tests/fixtures`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use dcd_store::{Store, TaskRow};
use serde_json::{Value, json};

use crate::memory::MemoryProfile;
use crate::settings::Settings;
use crate::task::Task;

/// The old data, and what 1.5.1 made of it.
fn data() -> PathBuf {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3);
    repository.unwrap().join("tests/fixtures/data")
}

struct Old {
    folder: PathBuf,
    /// Those in the list and those in the history.
    tasks: Vec<TaskRow>,
    settings: Option<String>,
}

impl Old {
    fn open(version: &str) -> Old {
        let archive = data().join(format!("data-{version}.tar.gz"));
        // Tests run at the same time
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("dcd-core-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir_all(&folder).unwrap();
        let mut old = Old {
            folder,
            tasks: Vec::new(),
            settings: None,
        };
        let done = Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&old.folder)
            .status()
            .unwrap();
        assert!(done.success(), "{} cannot be unpacked", archive.display());
        let database = "share/CACHEDEV1_DATA/.qpkg/DownloadCenter/data/dc.db";
        let store = Store::open(&old.folder.join(database)).unwrap();
        let read = store.read(|db| {
            let tasks = [db.tasks()?, db.removed_tasks(None, 1000)?].concat();
            Ok((tasks, db.setting("config")?))
        });
        (old.tasks, old.settings) = read.wait().unwrap();
        old
    }
}

impl Drop for Old {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

const OLD: [&str; 4] = ["0.9.1", "1.3.0", "1.4.5", "1.5.1"];

/// A task that is read and written again is the same, its options as JSON.
#[test]
fn tasks_are_what_they_were() {
    for version in OLD {
        let old = Old::open(version);
        assert!(!old.tasks.is_empty(), "{version}");
        for row in &old.tasks {
            let mut again = Task::from_row(row.clone(), None).row();
            let options =
                |row: &TaskRow| serde_json::from_str::<Value>(&row.options).unwrap_or(json!({}));
            assert_eq!(options(&again), options(row), "{version}: {}", row.name);
            again.options.clone_from(&row.options);
            if row.state == "moving" && row.data_path.is_empty() && row.options == "{}" {
                // It did not write down where to, so the end is seen again
                assert_eq!(again.state, "downloading");
                again.state.clone_from(&row.state);
            }
            assert_eq!(&again, row, "{version}");
        }
    }
}

/// They are read as 1.5.1 reads them.
#[test]
fn settings_are_what_they_were() {
    for version in OLD {
        let old = Old::open(version);
        let defaults = Settings::new(MemoryProfile::Normal, "/share/Public");
        let loaded = Settings::load(old.settings.as_deref(), &defaults, false);
        assert_eq!(loaded.migrated, version == "0.9.1");
        let result = data().join(format!("{version}.txt"));
        let result = fs::read_to_string(result).unwrap();
        let answer = result
            .lines()
            .find_map(|line| line.strip_prefix("settings: "));
        let answer: Value = serde_json::from_str(answer.unwrap()).unwrap();
        let mut settings: Value = serde_json::from_str(&loaded.settings.to_json()).unwrap();
        // The answer shows folders as users know them
        let folder = settings.as_object_mut().unwrap().remove("temp_dir");
        assert_eq!(folder, Some(json!("/share/CACHEDEV1_DATA/Download")));
        same(&settings, &answer, version);
    }
}

/// The answer says all of it, and more.
fn same(settings: &Value, answer: &Value, path: &str) {
    match (settings, answer) {
        (Value::Object(names), _) => {
            for (name, value) in names {
                same(value, &answer[name], &format!("{path}.{name}"));
            }
        }
        (Value::Array(list), Value::Array(others)) if list.len() == others.len() => {
            for (value, other) in list.iter().zip(others) {
                same(value, other, path);
            }
        }
        _ => assert_eq!(settings, answer, "{path}"),
    }
}
