//! What is to be stored, and when it is.

use std::collections::BTreeMap;
use std::sync::Arc;

use dcd_logs::log;
use dcd_store::{
    Applied, Batch, FileRow, NewEngineOp, NewEvent, Pending, SourceRow, Store, TaskRow,
};

use super::journal::Journal;

/// The longest wait before a batch that failed is written again, in seconds.
const LONGEST_WAIT: i64 = 30;
/// How many lines of the log of a task are kept.
const LOG_LINES: usize = 200;
const DAY: i64 = 86_400;

/// What is stored together. A batch of the store can be written once; this is
/// what it is made from, as often as it takes.
#[derive(Clone, Default)]
pub(super) struct Records {
    /// Ids whose removed task makes room for a new one. With the row of that one
    /// when it is not stored yet, for the store only lets go of a task when it
    /// knows that it was removed.
    pub replaced: BTreeMap<String, Option<TaskRow>>,
    pub rows: BTreeMap<String, TaskRow>,
    pub files: BTreeMap<String, Arc<[FileRow]>>,
    /// Notes about tasks, by the id and the key. `None` for one to delete.
    pub notes: BTreeMap<(String, &'static str), Option<String>>,
    pub settings: Option<String>,
    /// Empty for one to delete.
    pub secrets: BTreeMap<String, String>,
    pub events: Vec<NewEvent>,
    pub others: Vec<Record>,
}

#[derive(Clone)]
pub(super) enum Record {
    Log {
        hash: String,
        time: i64,
        line: String,
    },
    /// The engine has to drop a task, over restarts of either side.
    Owed {
        engine: &'static str,
        reference: String,
    },
    Settled {
        engine: &'static str,
        reference: String,
    },
    Source(SourceRow),
    ActiveSource {
        hash: String,
        source: String,
    },
    /// Nobody can bring the task back any more. `with_torrent`: nothing is left
    /// of it that its `.torrent` file could be of use for.
    Forgotten {
        hash: String,
        with_torrent: bool,
    },
    /// The history up to a time, and what else is only kept for a while.
    Expired {
        history: Option<i64>,
        now: i64,
    },
}

impl Records {
    fn is_empty(&self) -> bool {
        self.replaced.is_empty()
            && self.rows.is_empty()
            && self.files.is_empty()
            && self.notes.is_empty()
            && self.settings.is_none()
            && self.secrets.is_empty()
            && self.events.is_empty()
            && self.others.is_empty()
    }

    fn batch(&self) -> Batch {
        let mut batch = Batch::new();
        for (hash, removed) in &self.replaced {
            if let Some(row) = removed {
                batch.put_task(row.clone());
            }
            batch.delete_removed_task(hash);
        }
        for row in self.rows.values() {
            batch.put_task(row.clone());
        }
        for (hash, files) in &self.files {
            batch.put_files(hash, files.to_vec());
        }
        // They go by the row as it is now
        for ((hash, key), value) in &self.notes {
            match value {
                Some(value) => batch.set_extra(hash, *key, value),
                None => batch.delete_extra(hash, *key),
            };
        }
        if let Some(settings) = &self.settings {
            batch.set_setting("config", settings);
        }
        for record in &self.others {
            record.add_to(&mut batch);
        }
        // After the ones of a task before it with the same id are gone
        for (key, value) in &self.secrets {
            batch.set_secret(key, value);
        }
        for event in &self.events {
            batch.add_event(event.clone());
        }
        batch
    }

    /// A new task takes the place of a removed one: nothing more of that is
    /// stored.
    pub fn replace(&mut self, hash: &str) {
        let removed = self.rows.remove(hash);
        self.replaced.insert(hash.to_owned(), removed);
        self.files.remove(hash);
        self.notes.retain(|(of, _), _| of != hash);
        self.secrets.remove(&login_of(hash));
        self.others
            .retain(|record| !matches!(record, Record::Log { hash: of, .. } if of == hash));
        self.others.push(Record::Forgotten {
            hash: hash.to_owned(),
            with_torrent: true,
        });
    }

    /// Puts what could not be stored before what came since.
    fn put_before(&mut self, older: Records) {
        let newer = std::mem::replace(self, older);
        for (hash, removed) in newer.replaced {
            self.replace(&hash);
            if removed.is_some() {
                self.replaced.insert(hash, removed);
            }
        }
        self.rows.extend(newer.rows);
        self.files.extend(newer.files);
        self.notes.extend(newer.notes);
        self.secrets.extend(newer.secrets);
        self.settings = newer.settings.or(self.settings.take());
        self.events.extend(newer.events);
        self.others.extend(newer.others);
    }
}

impl Record {
    fn add_to(&self, batch: &mut Batch) {
        match self.clone() {
            Record::Log { hash, time, line } => {
                batch.add_log(hash, time, line);
            }
            Record::Owed { engine, reference } => {
                batch.add_engine_op(NewEngineOp {
                    engine: engine.to_owned(),
                    engine_ref: reference,
                    op: "remove".to_owned(),
                });
            }
            Record::Settled { engine, reference } => {
                batch.delete_engine_ops(engine, reference);
            }
            Record::Source(row) => {
                batch.add_source(row);
            }
            Record::ActiveSource { hash, source } => {
                batch.activate_source(hash, source);
            }
            Record::Forgotten { hash, with_torrent } => {
                batch.delete_secrets(login_of(&hash));
                if with_torrent {
                    batch.delete_sources(hash);
                }
            }
            Record::Expired { history, now } => {
                if let Some(before) = history {
                    batch.delete_tasks_removed_before(before);
                }
                batch.trim_logs(LOG_LINES);
                batch.delete_events_before(now - 30 * DAY);
                batch.delete_audit_before(now - 90 * DAY);
                batch.delete_deliveries_before(now - 30 * DAY);
                batch.delete_pair_codes_before(now);
            }
        }
    }
}

/// The name of the secret with the login that was typed in for a task.
pub(super) fn login_of(hash: &str) -> String {
    format!("task:{hash}")
}

/// Writes one batch after the other. What comes up while one is written is the
/// next one. A batch that failed is not lost: it is written again, together with
/// what came since, until it is stored.
pub(super) struct Saver {
    store: Store,
    journal: Journal,
    /// What the next batch holds, and its number.
    pub next: Records,
    number: u64,
    writing: Option<Records>,
    /// Everything up to this batch is stored.
    stored: u64,
    failures: u32,
    /// Not before that second of the steady clock.
    not_before: i64,
}

impl Saver {
    pub fn new(store: Store, journal: Journal) -> Saver {
        Saver {
            store,
            journal,
            next: Records::default(),
            number: 1,
            writing: None,
            stored: 0,
            failures: 0,
            not_before: 0,
        }
    }

    /// The number of the batch that holds what was recorded last.
    pub fn last(&self) -> u64 {
        self.number - u64::from(self.next.is_empty())
    }

    pub fn has_stored(&self, number: u64) -> bool {
        self.stored >= number
    }

    pub fn is_idle(&self) -> bool {
        self.writing.is_none() && self.next.is_empty()
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// Hands the next batch to the store, if there is one and it is time.
    pub fn write(&mut self, now: i64) -> Option<Pending<Applied>> {
        if self.writing.is_some() || self.next.is_empty() || now < self.not_before {
            return None;
        }
        let records = std::mem::take(&mut self.next);
        let pending = self.store.write(records.batch());
        self.writing = Some(records);
        self.number += 1;
        Some(pending)
    }

    /// The second in which there is something to write.
    pub fn due(&self) -> Option<i64> {
        (self.writing.is_none() && !self.next.is_empty()).then_some(self.not_before)
    }

    /// What became of the batch.
    pub fn written(&mut self, result: Result<(), dcd_store::Error>, now: i64) {
        let Some(records) = self.writing.take() else {
            return;
        };
        match result {
            Ok(()) => {
                if self.failures > 0 {
                    log!("the database can be written again");
                }
                (self.failures, self.not_before) = (0, 0);
                self.stored = self.number - 1;
                if !records.events.is_empty() {
                    self.journal.announce();
                }
            }
            Err(error) => {
                if self.failures == 0 {
                    log!("the database cannot be written, and is tried again: {error}");
                }
                let wait = 1 << self.failures.min(10);
                self.not_before = now + LONGEST_WAIT.min(wait);
                self.failures = self.failures.saturating_add(1);
                self.next.put_before(records);
            }
        }
    }
}
