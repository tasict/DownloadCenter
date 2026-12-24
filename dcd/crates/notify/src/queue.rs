//! What is to be sent, and when.
//!
//! A message is a row of the table, so it survives a restart. It is tried again
//! after a while when it does not arrive, and a channel nothing arrives at is
//! switched off.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use dcd_auth::random_id;
use dcd_compat::url::shorten_addresses;
use dcd_core::EventRecord;
use dcd_i18n::Language;
use dcd_logs::log;
use dcd_store::{Batch, Db, Delivered, DeliveryRow, EventRow, NewDelivery};
use serde_json::{Map, Value};
use tokio::select;

use crate::channel::Channel;
use crate::format::truncate;
use crate::message::{DIGEST, DISABLED, Message, TEST};
use crate::outgoing::Failure;
use crate::{Inner, Notifications, Trouble};

/// How many seconds after each failure it is tried again. Then it is given up.
const RETRIES: [i64; 5] = [60, 5 * 60, 30 * 60, 2 * 3600, 6 * 3600];
/// So many failures without a success between them switch a channel off.
const FAILURES: i64 = 20;
/// How many messages a channel sends before it is looked again what is due.
const AT_ONCE: usize = 20;
/// How many finished deliveries of a channel are kept to be looked at.
const KEPT: usize = 50;
/// How long the part of an error may be that is kept.
const LONGEST_ERROR: usize = 300;
/// Nobody sleeps longer, because the clock on the wall can be set.
const LONGEST_SLEEP: i64 = 3600;
/// How long to wait when the database or QTS fails.
const PAUSE: i64 = 60;
/// The place of the event in a delivery that is a digest.
const IS_DIGEST: i64 = -1;

/// Or why there is none any more, for the user.
type Composed = Result<Message, &'static str>;

impl Notifications {
    /// Reads the events and notes for each channel what it is to say.
    pub(crate) async fn hand_out_events(&self) {
        let mut events = self.0.tasks.events();
        while let Some(events) = events.next().await {
            // They stay in the table until they are handed out
            while let Err(error) = self.hand_out(&events).await {
                log!("notify: events have to wait: {error}");
                self.sleep(PAUSE).await;
            }
        }
    }

    pub(crate) async fn hand_out(&self, events: &[EventRecord]) -> Result<(), Trouble> {
        let mut channels = Vec::new();
        for channel in self.channels().await?.into_iter().filter(|c| c.enabled) {
            let admin = self.0.qts.is_admin(&channel.owner);
            // When QTS does not say, it is asked again before anything is sent
            if self.0.auth.may_use(&channel.owner, admin).await != Ok(false) {
                channels.push((channel, admin));
            }
        }
        let now = self.now();
        let mut batch = Batch::new();
        for event in events {
            for (channel, admin) in &channels {
                if !channel.wants(event, *admin) {
                    continue;
                }
                if channel.digest > 0 && event.kind != DISABLED {
                    batch.collect(&channel.id, event.id);
                } else {
                    let id = random_id("", 24)?;
                    batch.add_delivery(new_delivery(channel, event.id, id, now));
                }
            }
        }
        if !batch.is_empty() {
            self.0.store.write(batch).await?;
            self.0.news.notify_one();
        }
        Ok(())
    }

    /// Sends what is due, and sleeps until something is.
    pub(crate) async fn send_what_is_due(&self) {
        loop {
            let next = self.start_sending().await.unwrap_or_else(|error| {
                log!("notify: nothing can be sent: {error}");
                Some(self.now() + PAUSE)
            });
            let wait = next.map_or(LONGEST_SLEEP, |next| next - self.now());
            select! {
                () = self.0.news.notified() => {}
                () = self.sleep(wait.clamp(1, LONGEST_SLEEP)) => {}
            }
        }
    }

    /// Starts a task for every channel that has something to send and is not at
    /// it already. The answer is when to look again.
    pub(crate) async fn start_sending(&self) -> Result<Option<i64>, Trouble> {
        let next_digest = self.make_digests().await?;
        let now = self.now();
        let read = move |db: &Db<'_>| Ok((db.channels_due(now)?, db.next_delivery(now)?));
        let (due, next) = self.0.store.read(read).await?;
        for channel in due {
            let Some(turn) = Turn::take(&self.0, channel) else {
                continue;
            };
            let notifications = self.clone();
            tokio::spawn(async move { notifications.send_from(turn).await });
        }
        Ok([next, next_digest].into_iter().flatten().min())
    }

    async fn send_from(&self, turn: Turn) {
        if let Err(error) = self.send_some(&turn.channel).await {
            log!("notify: channel {}: {error}", turn.channel);
            // What could not be noted would be sent again at once
            let mut stopping = self.0.stopping.subscribe();
            select! {
                () = self.sleep(PAUSE) => {}
                _ = stopping.wait_for(|stopping| *stopping) => {}
            }
        }
    }

    async fn send_some(&self, channel: &str) -> Result<(), Trouble> {
        let (now, id) = (self.now(), channel.to_owned());
        let due = move |db: &Db<'_>| db.deliveries_due(&id, now, AT_ONCE);
        for row in self.0.store.read(due).await? {
            if *self.0.stopping.borrow() {
                break;
            }
            self.deliver(row).await?;
        }
        Ok(())
    }

    /// Sends a message, unless there is a reason not to any more.
    async fn deliver(&self, row: DeliveryRow) -> Result<(), Trouble> {
        let channel = self.channel(&row.channel_id).await?;
        let Some(channel) = channel.filter(|channel| channel.enabled) else {
            return self.cancel(&row, "").await;
        };
        let admin = self.0.qts.is_admin(&channel.owner);
        match self.0.auth.may_use(&channel.owner, admin).await {
            Ok(true) => {}
            Ok(false) => return self.cancel(&row, "").await,
            Err(_) => {
                let mut batch = Batch::new();
                batch.postpone_delivery(row.id, self.now() + PAUSE);
                self.0.store.write(batch).await?;
                return Ok(());
            }
        }
        let message = match self.message(&channel, admin, &row).await? {
            Ok(message) => message,
            Err(reason) => return self.cancel(&row, reason).await,
        };
        let start = Instant::now();
        let sent = self.send(&channel, admin, &message, &row.delivery).await;
        self.note(&channel, &row, sent, milliseconds(start)).await
    }

    async fn cancel(&self, row: &DeliveryRow, reason: &str) -> Result<(), Trouble> {
        let mut batch = Batch::new();
        batch.cancel_delivery(row.id, reason);
        self.0.store.write(batch).await?;
        Ok(())
    }

    /// What a delivery says. The owner of the channel may have lost the right to
    /// see an event since it happened.
    async fn message(
        &self,
        channel: &Channel,
        admin: bool,
        row: &DeliveryRow,
    ) -> Result<Composed, Trouble> {
        if row.event_id == IS_DIGEST {
            return self.digest(channel, admin, &row.delivery).await;
        }
        let id = row.event_id;
        let Some(event) = self.0.store.read(move |db| db.event(id)).await? else {
            return Ok(Err("event expired"));
        };
        let event = EventRecord::from(event).seen_by(channel.viewer(admin));
        let Some(event) = event else {
            return Ok(Err(""));
        };
        Ok(Ok(self.about(channel, event).await))
    }

    async fn about(&self, channel: &Channel, event: EventRecord) -> Message {
        let language = self.language(channel).await;
        let nas = self.0.qts.hostname();
        let message = Message::about_event(language, event, &nas, &self.ui())
            .with_template(&channel.template);
        if channel.operate {
            message.with_buttons(language)
        } else {
            message
        }
    }

    /// The language a channel speaks: its own, or that of whoever has it.
    pub(crate) async fn language(&self, channel: &Channel) -> Language {
        match channel.own_language() {
            Some(language) => language,
            None => self.language_of(&channel.owner).await,
        }
    }

    async fn digest(
        &self,
        channel: &Channel,
        admin: bool,
        delivery: &str,
    ) -> Result<Composed, Trouble> {
        let delivery = delivery.to_owned();
        let read = move |db: &Db<'_>| {
            let ids = db.sent_digest(&delivery)?.unwrap_or_default();
            let ids: Vec<i64> = serde_json::from_str(&ids).unwrap_or_default();
            let events = ids.iter().map(|id| db.event(*id));
            let events: Vec<Option<EventRow>> = events.collect::<Result<_, _>>()?;
            // Its own number is the last. In a digest that 1.x made this is
            // the last event
            Ok((ids.last().copied().unwrap_or(0), events))
        };
        let (id, events) = self.0.store.read(read).await?;
        let events = events.into_iter().flatten().map(EventRecord::from);
        let events: Vec<_> = events
            .filter_map(|event| event.seen_by(channel.viewer(admin)))
            .collect();
        if events.is_empty() {
            return Ok(Err(""));
        }
        Ok(Ok(Message::digest(
            self.language(channel).await,
            (id, no_event(id, DIGEST, "", self.now()).time),
            events,
            &channel.owner,
            &self.0.qts.hostname(),
            &self.ui(),
        )))
    }

    /// Notes what became of an attempt, and what comes of that.
    async fn note(
        &self,
        channel: &Channel,
        row: &DeliveryRow,
        sent: Result<u16, Failure>,
        duration_ms: i64,
    ) -> Result<(), Trouble> {
        let (http_status, error) = outcome(&sent);
        let now = self.now();
        let mut next_at = row.next_at;
        let mut status = "ok";
        if sent.is_err() {
            let retry = usize::try_from(row.attempt)
                .ok()
                .and_then(|n| RETRIES.get(n));
            (status, next_at) = match retry {
                Some(delay) => ("pending", now + delay),
                None => ("failed", next_at),
            };
        }
        let _changes = self.0.changes.lock().await;
        let mut batch = Batch::new();
        batch.set_delivered(
            row.id,
            Delivered {
                status: status.to_owned(),
                attempt: row.attempt + 1,
                http_status,
                duration_ms,
                error: error.clone(),
                next_at,
                time: now,
            },
        );
        batch.count_failure(&channel.id, sent.is_err());
        batch.trim_deliveries(&channel.id, KEPT);
        self.0.store.write(batch).await?;
        if sent.is_err() {
            self.give_up(&channel.id, &error).await?;
        }
        Ok(())
    }

    /// Switches a channel off that has failed too often.
    async fn give_up(&self, id: &str, error: &str) -> Result<(), Trouble> {
        let channel = self.channel(id).await?;
        let hopeless = |channel: &Channel| channel.enabled && channel.fail_count >= FAILURES;
        let Some(channel) = channel.filter(hopeless) else {
            return Ok(());
        };
        let mut batch = Batch::new();
        batch.disable_channel(id);
        self.0.store.write(batch).await?;
        self.0.changed.notify_one();
        let count = channel.fail_count;
        log!("notify: channel {id} disabled after {count} failures");
        let details = [
            ("channel", channel.name),
            ("service", channel.service),
            ("error", error.to_owned()),
        ];
        let details = details.map(|(name, value)| (name.to_owned(), Value::from(value)));
        let details = Map::from_iter(details);
        self.0.tasks.emit(DISABLED, &channel.owner, details);
        Ok(())
    }

    /// Makes digests of what channels collected for long enough. The answer is
    /// when the next one is due.
    async fn make_digests(&self) -> Result<Option<i64>, Trouble> {
        let now = self.now();
        let mut next = None;
        for (id, due) in self.0.store.read(|db| db.digests_due()).await? {
            if due <= now {
                self.make_digest(&id, now).await?;
            } else {
                next = Some(next.map_or(due, |next: i64| next.min(due)));
            }
        }
        Ok(next)
    }

    async fn make_digest(&self, id: &str, now: i64) -> Result<(), Trouble> {
        let collected = {
            let id = id.to_owned();
            self.0.store.read(move |db| db.digest(&id)).await?
        };
        let (Some(channel), Some(last)) = (self.channel(id).await?, collected.last().copied())
        else {
            return Ok(());
        };
        let mut ids = collected;
        ids.push(self.take_number().await?);
        let delivery = random_id("digest-", 24)?;
        let mut batch = Batch::new();
        batch.forget_digests();
        batch.send_digest(
            new_delivery(&channel, IS_DIGEST, delivery, now),
            serde_json::to_string(&ids)?,
            last,
        );
        self.0.store.write(batch).await?;
        Ok(())
    }

    /// A number for a message that is about no event. Receivers tell messages
    /// apart by it, so it comes from the same row as those of events.
    async fn take_number(&self) -> Result<i64, dcd_store::Error> {
        let mut batch = Batch::new();
        let number = batch.take_event_id();
        Ok(self.0.store.write(batch).await?.id(number))
    }

    /// Sends a test and notes it. The answer is what went wrong.
    pub(crate) async fn send_test(&self, channel: &Channel) -> Result<Option<String>, Trouble> {
        let now = self.now();
        let event = no_event(self.take_number().await?, TEST, &channel.owner, now);
        let message = self.about(channel, event).await;
        let delivery = random_id("test-", 24)?;
        let admin = self.0.qts.is_admin(&channel.owner);
        let start = Instant::now();
        let sent = self.send(channel, admin, &message, &delivery).await;
        let duration_ms = milliseconds(start);
        let (http_status, error) = outcome(&sent);
        let mut batch = Batch::new();
        batch.add_delivered(
            NewDelivery {
                next_at: 0,
                ..new_delivery(channel, 0, delivery, now)
            },
            Delivered {
                status: if sent.is_ok() { "ok" } else { "failed" }.to_owned(),
                attempt: 1,
                http_status,
                duration_ms,
                error: error.clone(),
                next_at: 0,
                time: self.now(),
            },
        );
        batch.trim_deliveries(&channel.id, KEPT);
        self.0.store.write(batch).await?;
        Ok(sent.is_err().then_some(error))
    }
}

fn new_delivery(channel: &Channel, event_id: i64, delivery: String, now: i64) -> NewDelivery {
    NewDelivery {
        channel_id: channel.id.clone(),
        event_id,
        delivery,
        next_at: channel.speaks_at(now),
        time: now,
    }
}

/// The status and the error to be kept. Addresses hold keys, so only their hosts
/// are left of them.
fn outcome(sent: &Result<u16, Failure>) -> (i64, String) {
    match sent {
        Ok(status) => (i64::from(*status), String::new()),
        Err(failure) => {
            let error = truncate(&shorten_addresses(&failure.text, |_| true), LONGEST_ERROR);
            (i64::from(failure.status), error)
        }
    }
}

fn milliseconds(since: Instant) -> i64 {
    i64::try_from(since.elapsed().as_millis()).unwrap_or(i64::MAX)
}

/// Something that is not in the table, but looks like an event.
fn no_event(id: i64, kind: &str, owner: &str, time: i64) -> EventRecord {
    EventRecord::from(EventRow {
        id,
        kind: kind.to_owned(),
        time,
        owner: owner.to_owned(),
        data: "{}".to_owned(),
    })
}

/// The right to send from a channel: only one task has it at a time.
struct Turn {
    inner: Arc<Inner>,
    channel: String,
}

impl Turn {
    fn take(inner: &Arc<Inner>, channel: String) -> Option<Turn> {
        let take = |busy: &mut HashSet<String>| busy.insert(channel.clone());
        inner.busy.send_if_modified(take).then(|| Turn {
            inner: inner.clone(),
            channel,
        })
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let end = |busy: &mut HashSet<String>| busy.remove(&self.channel);
        self.inner.busy.send_if_modified(end);
        // There may be more. Not after a panic: the same message would break the
        // next task at once
        if !std::thread::panicking() {
            self.inner.news.notify_one();
        }
    }
}
