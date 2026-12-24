use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use dcd_logs::log;
use dcd_store::{AuditRow, Batch, TokenUse};
use serde::Serialize;

use crate::{Address, Admin, Auth, Session, lock};

/// Rows that are kept of one token: the oldest go. A program that asks every
/// five seconds fills this in a day.
const ROWS: usize = 20_000;
/// They are counted only now and then.
const TRIM: usize = 1000;
/// Rows that wait at most, when the database cannot be written.
const WAITING: usize = 20_000;
/// Bytes of a method and of a path that are kept: they wait in memory, and no
/// route is that long.
const METHOD: usize = 32;
const PATH: usize = 1024;

/// The requests that were made with tokens. They are written together every
/// half minute, so that a program that asks regularly does not keep the disk
/// busy.
#[derive(Default)]
pub(crate) struct Audit {
    waiting: Mutex<Waiting>,
    /// Held while rows are on their way, so that they stay in order and a
    /// reader does not miss them.
    writing: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Waiting {
    rows: VecDeque<AuditRow>,
    uses: HashMap<String, TokenUse>,
    /// Rows of a token since the last time its old ones were removed. A token
    /// that is not here was not looked at since the start.
    since: HashMap<String, usize>,
    lost: u64,
}

/// A request that was made with a token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AuditEntry {
    pub time: i64,
    pub token_id: String,
    pub owner: String,
    pub ip: String,
    pub method: String,
    pub path: String,
    pub status: i64,
}

impl Waiting {
    fn used(&mut self, used: TokenUse) {
        match self.uses.get_mut(&used.token_id) {
            Some(before) => {
                let count = before.count + used.count;
                if used.time >= before.time {
                    *before = used;
                }
                before.count = count;
            }
            None => {
                self.uses.insert(used.token_id.clone(), used);
            }
        }
    }

    fn limit(&mut self) {
        while self.rows.len() > WAITING {
            self.rows.pop_front();
            self.lost += 1;
        }
    }

    fn batch(
        rows: &VecDeque<AuditRow>,
        uses: &HashMap<String, TokenUse>,
        trim: &[String],
    ) -> Batch {
        let mut batch = Batch::new();
        for row in rows {
            batch.add_audit(row.clone());
        }
        for used in uses.values() {
            // Changes nothing when the token is gone
            batch.token_used(used.clone());
        }
        for token in trim {
            batch.trim_audit(token.as_str(), ROWS);
        }
        batch
    }
}

fn beginning(text: &str, most: usize) -> String {
    text[..text.floor_char_boundary(most)].to_owned()
}

impl Auth {
    /// Records a request that was made with a token, or that concerns one.
    pub fn audit(
        &self,
        token_id: &str,
        owner: &str,
        from: &Address,
        method: &str,
        path: &str,
        status: u16,
    ) {
        let mut waiting = lock(&self.0.audit.waiting);
        waiting.rows.push_back(AuditRow {
            time: self.unix(),
            token_id: token_id.to_owned(),
            owner: owner.to_owned(),
            ip: from.as_str().to_owned(),
            method: beginning(method, METHOD),
            path: beginning(path, PATH),
            status: status.into(),
        });
        waiting.limit();
    }

    pub(crate) fn token_used(&self, token_id: &str, from: &Address) {
        lock(&self.0.audit.waiting).used(TokenUse {
            token_id: token_id.to_owned(),
            time: self.unix(),
            ip: from.as_str().to_owned(),
            count: 1,
        });
    }

    /// Writes what waits. What cannot be written waits for the next time. To be
    /// called once more before the database is closed.
    pub async fn flush(&self) -> Result<(), dcd_store::Error> {
        // On its own: what could not be written has to be put back also when
        // the request that asked for it went away
        let this = self.clone();
        let done = tokio::spawn(async move { this.write_waiting().await }).await;
        done.unwrap_or(Err(dcd_store::Error::Closed))
    }

    async fn write_waiting(&self) -> Result<(), dcd_store::Error> {
        let audit = &self.0.audit;
        let _writing = audit.writing.lock().await;
        let (rows, uses, trim, lost) = {
            let mut waiting = lock(&audit.waiting);
            let rows = std::mem::take(&mut waiting.rows);
            let uses = std::mem::take(&mut waiting.uses);
            for row in &rows {
                // One that was not seen yet may have come with too many
                *waiting.since.entry(row.token_id.clone()).or_insert(TRIM) += 1;
            }
            let trim = |(token, rows): (&String, &mut usize)| {
                (*rows >= TRIM).then(|| {
                    *rows = 0;
                    token.clone()
                })
            };
            let trim: Vec<String> = waiting.since.iter_mut().filter_map(trim).collect();
            (rows, uses, trim, std::mem::take(&mut waiting.lost))
        };
        if lost > 0 {
            log!(
                "auth: {lost} token requests are missing in the audit log: the database could not be written"
            );
        }
        let batch = Waiting::batch(&rows, &uses, &trim);
        if batch.is_empty() {
            return Ok(());
        }
        let written = self.0.store.write(batch).await;
        if written.is_err() {
            let mut waiting = lock(&audit.waiting);
            let newer = std::mem::replace(&mut waiting.rows, rows);
            waiting.rows.extend(newer);
            waiting.limit();
            for used in uses.into_values() {
                waiting.used(used);
            }
            for token in trim {
                waiting.since.remove(&token);
            }
        }
        written.map(drop)
    }

    /// The last requests with the caller's tokens, newest first.
    pub async fn audit_log(
        &self,
        by: Session<'_>,
        limit: usize,
    ) -> Result<Vec<AuditEntry>, dcd_store::Error> {
        self.read_audit(Some(by.user().to_owned()), limit).await
    }

    /// The last requests with the tokens of all accounts, newest first.
    pub async fn whole_audit_log(
        &self,
        _: Admin<'_>,
        limit: usize,
    ) -> Result<Vec<AuditEntry>, dcd_store::Error> {
        self.read_audit(None, limit).await
    }

    async fn read_audit(
        &self,
        owner: Option<String>,
        limit: usize,
    ) -> Result<Vec<AuditEntry>, dcd_store::Error> {
        // Up to this moment, as if every row were written at once
        let _ = self.flush().await;
        let rows = self
            .0
            .store
            .read(move |db| db.audit(owner.as_deref(), limit));
        let entry = |row: AuditRow| AuditEntry {
            time: row.time,
            token_id: row.token_id,
            owner: row.owner,
            ip: row.ip,
            method: row.method,
            path: row.path,
            status: row.status,
        };
        Ok(rows.await?.into_iter().map(entry).collect())
    }
}
