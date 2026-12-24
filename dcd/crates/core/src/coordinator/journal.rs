//! The events, for everybody who has to hear of them. They are read from the
//! table, where each has its number, so nobody misses one: not who is slow, and
//! not who comes after the start.

use std::sync::Arc;
use std::time::Duration;

use dcd_logs::log;
use dcd_store::{Error, Store};
use tokio::sync::watch;
use tokio::time::sleep;

use crate::event::{EventRecord, Viewer};

/// How many are read at a time.
const PAGE: usize = 100;
const MOST: usize = 500;

/// The table of events, and who waits for new ones.
#[derive(Clone)]
pub struct Journal {
    store: Store,
    /// Changes whenever events were stored.
    news: Arc<watch::Sender<u64>>,
}

/// A reader with a place in the table.
pub struct Events {
    store: Store,
    news: watch::Receiver<u64>,
    after: i64,
}

/// An answer for somebody who asks now and then.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub events: Vec<EventRecord>,
    /// What to ask for next time.
    pub last_id: i64,
}

impl Journal {
    pub fn new(store: Store) -> Journal {
        Journal {
            store,
            news: Arc::new(watch::Sender::new(0)),
        }
    }

    /// Events were stored, by whomever.
    pub fn announce(&self) {
        self.news
            .send_modify(|count| *count = count.wrapping_add(1));
    }

    /// All events after this number, from the table and then as they come.
    pub fn after(&self, id: i64) -> Events {
        Events {
            store: self.store.clone(),
            news: self.news.subscribe(),
            after: id,
        }
    }

    /// The number of the newest event.
    pub async fn last_id(&self) -> Result<i64, Error> {
        self.store.read(|db| db.last_event_id()).await
    }

    /// The events after a number, or from the oldest one, that this user may see.
    /// `limit` as it was asked for; out of its bounds it is 100.
    pub async fn page(
        &self,
        after: Option<i64>,
        limit: i64,
        viewer: Viewer<'_>,
    ) -> Result<Page, Error> {
        let limit = match usize::try_from(limit) {
            Ok(limit @ 1..=MOST) => limit,
            _ => PAGE,
        };
        let from = after.unwrap_or(0);
        let read =
            move |db: &dcd_store::Db<'_>| Ok((db.events_after(from, limit)?, db.last_event_id()?));
        let (rows, newest) = self.store.read(read).await?;
        // There may be more after a full page, and whoever goes on after the
        // newest of all would miss them
        let last_id = match rows.last() {
            Some(last) if after.is_some() && rows.len() == limit => last.id,
            _ => newest,
        };
        let events = rows.into_iter().map(EventRecord::from);
        Ok(Page {
            events: events.filter_map(|event| event.seen_by(viewer)).collect(),
            last_id,
        })
    }
}

impl Events {
    /// The next events, at least one, in their order. `None` when the database is
    /// closed.
    pub async fn next(&mut self) -> Option<Vec<EventRecord>> {
        loop {
            let after = self.after;
            match self
                .store
                .read(move |db| db.events_after(after, PAGE))
                .await
            {
                Ok(rows) if !rows.is_empty() => {
                    self.after = rows.last().map_or(after, |row| row.id);
                    return Some(rows.into_iter().map(EventRecord::from).collect());
                }
                // Returns at once if something was stored while it looked
                Ok(_) => self.news.changed().await.ok()?,
                Err(Error::Closed) => return None,
                Err(error) => {
                    log!("the events cannot be read: {error}");
                    sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }

    /// The number of the last event it gave.
    pub fn position(&self) -> i64 {
        self.after
    }
}
