//! The diagnostic export: a ZIP file with the logs and the state of the
//! package, for somebody who looks for a fault. What was downloaded, from where
//! and by whom is not in it.
//!
//! A task is shown by a code that only this NAS can turn back into the task, so
//! that the lines about it can be followed.

#![forbid(unsafe_code)]

mod known;
mod names;
mod redact;
mod system;
#[cfg(test)]
mod tests;
mod zip;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use dcd_core::{Proxy, diagnostic_code};
use dcd_logs::log;
use dcd_qts::Qts;
use dcd_store::{Batch, Store};
use dcd_sys::LocalTime;
use dcd_torrent::is_hash;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::known::{Places, Rows};
use crate::redact::Redactor;
use crate::zip::Zip;

/// The files the export has, in this order. No others are ever read.
const LOGS: [&str; 9] = [
    "dcd.log",
    "dcd.log.1",
    "dcd.log.crash",
    "watchdog.log",
    "dc-dl.log",
    "dc-dl.log.1",
    "dc-bt.log",
    "dc-bt.log.1",
    "update.log",
];
/// Of the end of each, and of all of them.
const OF_ONE: u64 = 2 << 20;
const OF_ALL: usize = 16 << 20;

const KEY: &str = "diag_key";
const KEY_LENGTH: usize = 32;

/// What the export is made from.
pub struct Setup {
    pub store: Store,
    pub qts: Qts,
    /// The folder the package is installed in.
    pub package: PathBuf,
    pub data: PathBuf,
}

/// What only the daemon knows, at the time of an export.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub version: &'static str,
    pub memory_profile: &'static str,
    /// How long removed tasks are known. Older lines of a log are left out:
    /// nobody could tell any more what the names in them are.
    pub history_days: i64,
    /// The engines by the names of their programs, and how they are.
    pub engines: Vec<(&'static str, &'static str)>,
    pub proxy: Proxy,
}

/// The task a code stands for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Found {
    pub id: String,
    /// 0 while it is in the list.
    pub removed_at: i64,
}

#[derive(Clone)]
pub struct Diagnostics(Arc<Inner>);

struct Inner {
    setup: Setup,
    /// The one of QTS, and a small one in the tests.
    root: PathBuf,
    key: Vec<u8>,
    started: SystemTime,
    busy: Arc<Semaphore>,
}

/// Everything an export needs from others. While it is there, there is no other
/// one.
pub struct Export {
    logs: PathBuf,
    redactor: Redactor,
    history_days: i64,
    events: String,
    kernel: String,
    summary: String,
    _busy: OwnedSemaphorePermit,
}

impl Diagnostics {
    pub async fn open(setup: Setup) -> Result<Diagnostics, dcd_store::Error> {
        Diagnostics::at(setup, "/".into()).await
    }

    async fn at(setup: Setup, root: PathBuf) -> Result<Diagnostics, dcd_store::Error> {
        let key = key(&setup.store).await?;
        Ok(Diagnostics(Arc::new(Inner {
            setup,
            root,
            key,
            started: SystemTime::now(),
            busy: Arc::new(Semaphore::new(1)),
        })))
    }

    /// How the export calls a task.
    pub fn code(&self, hash: &str) -> String {
        diagnostic_code(&self.0.key, hash)
    }

    /// The task with this code, in the list or in the history.
    pub async fn find(&self, code: &str) -> Result<Option<Found>, dcd_store::Error> {
        let code = code.trim().to_ascii_lowercase();
        if !is_hash(&code, 8) {
            return Ok(None);
        }
        let read = self.0.setup.store.read(|db| {
            let mut tasks = db.tasks()?;
            tasks.extend(db.removed_tasks(None, usize::MAX)?);
            let found = |task: dcd_store::TaskRow| Found {
                id: task.hash,
                removed_at: task.removed_at,
            };
            Ok(tasks.into_iter().map(found).collect::<Vec<_>>())
        });
        let tasks = read.await?;
        Ok(tasks.into_iter().find(|task| self.code(&task.id) == code))
    }

    /// Collects what an export needs. `None` while there is another one.
    pub async fn export(&self, facts: Facts) -> Result<Option<Export>, dcd_store::Error> {
        let own = &*self.0;
        let Ok(busy) = own.busy.clone().try_acquire_owned() else {
            return Ok(None);
        };
        let rows = own.setup.store.read(Rows::read).await?;
        let root = &own.root;
        let kernel = system::kernel(root).await;
        let (package, data) = (&own.setup.package, &own.setup.data);
        let states = rows.states();
        let summary = system::summary(root, package, data, own.started, &facts, &states).await;
        let own = self.0.clone();
        let collected = tokio::task::spawn_blocking(move || {
            let places = Places {
                folders: &own.setup.qts.folders(),
                accounts: &own.setup.qts.accounts(),
                proxy: &facts.proxy,
                torrents: &own.setup.data.join("torrents"),
                key: &own.key,
            };
            let names = known::collect(rows, &places);
            let days = u64::try_from(facts.history_days).unwrap_or(0);
            let since = Duration::from_secs(days.saturating_mul(86_400));
            let since = SystemTime::now().checked_sub(since);
            let since = system::stamp(since.unwrap_or(SystemTime::UNIX_EPOCH).into());
            Export {
                logs: own.setup.data.join("logs"),
                redactor: Redactor::new(names, since.replace('-', "/")),
                history_days: facts.history_days,
                events: system::events(&own.root),
                kernel,
                summary,
                _busy: busy,
            }
        });
        collected
            .await
            .map(Some)
            .map_err(|_| dcd_store::Error::Closed)
    }
}

/// The key of the codes, which is made when there is none.
async fn key(store: &Store) -> Result<Vec<u8>, dcd_store::Error> {
    let known = store.read(|db| db.secret(KEY)).await?;
    let known = known.filter(|key| is_hash(&key.to_ascii_lowercase(), 2 * KEY_LENGTH));
    if let Some(key) = known {
        let digits = |place: usize| u8::from_str_radix(&key[place..place + 2], 16).unwrap_or(0);
        return Ok((0..key.len()).step_by(2).map(digits).collect());
    }
    let mut key = vec![0; KEY_LENGTH];
    if SystemRandom::new().fill(&mut key).is_err() {
        // Without one the codes would tell everybody which torrent it is
        return Err(dcd_store::Error::Closed);
    }
    let mut batch = Batch::new();
    batch.set_secret(KEY, dcd_compat::encoding::hex(&key));
    store.write(batch).await?;
    Ok(key)
}

impl Export {
    /// What to call the file.
    pub fn file_name(version: &str) -> String {
        let now = LocalTime::now();
        format!(
            "DownloadCenter-logs-{version}-{:04}{:02}{:02}-{:02}{:02}.zip",
            now.year, now.month, now.day, now.hour, now.minute
        )
    }

    /// Writes the file. Blocks: it reads and searches up to 16 MiB of logs.
    pub fn write(mut self, to: impl Write) -> io::Result<()> {
        let mut zip = Zip::new(to, LocalTime::now());
        let mut sizes = String::new();
        let mut read = 0;
        for name in LOGS {
            let path = self.logs.join(name);
            let Some(size) = size(&path) else {
                continue;
            };
            sizes += &format!("  {name}: {size} bytes\n");
            if read >= OF_ALL {
                continue;
            }
            match dcd_logs::tail(&path, OF_ONE) {
                Ok(text) => {
                    read += text.len();
                    self.add(&mut zip, name, &text)?;
                }
                Err(error) => log!("diagnostic export: {name}: {error}"),
            }
        }
        let (events, kernel) = (
            std::mem::take(&mut self.events),
            std::mem::take(&mut self.kernel),
        );
        self.add(&mut zip, "system-log", events.as_bytes())?;
        self.add(&mut zip, "kernel-oom", kernel.as_bytes())?;

        let counts = self.redactor.counts;
        let summary = format!(
            "{}Files in data/logs:\n{sizes}\nExport: {} lines older than {} days left out; {} names from the database and {} other links, hashes, addresses or paths replaced.\n",
            self.summary, counts.lines, self.history_days, counts.names, counts.rules
        );
        let summary = self.redactor.text(&summary);
        zip.file(&in_zip("summary"), |to| to.write_all(summary.as_bytes()))?;
        zip.finish()
    }

    fn add(&mut self, zip: &mut Zip<impl Write>, name: &str, text: &[u8]) -> io::Result<()> {
        self.redactor.next_file();
        zip.file(&in_zip(name), |to| {
            for line in text.split(|byte| *byte == b'\n') {
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                // Of a line that is not there nothing is counted
                if line.is_empty() {
                    continue;
                }
                if let Some(line) = self.redactor.line(line) {
                    to.write_all(line.as_bytes())?;
                    to.write_all(b"\n")?;
                }
            }
            Ok(())
        })
    }
}

fn in_zip(name: &str) -> String {
    format!("DownloadCenter-logs/{name}.txt")
}

/// Of a regular file.
fn size(path: &Path) -> Option<u64> {
    let file = fs::symlink_metadata(path).ok()?;
    file.is_file().then_some(file.len())
}
