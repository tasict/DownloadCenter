use rusqlite::params;

use crate::database::{Columns, Db, Result};
use crate::writer::{Batch, Op};

/// Where notifications go to. Its passwords and keys are the secrets
/// `channel:<id>:<field>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelRow {
    pub id: String,
    pub owner: String,
    pub service: String,
    pub name: String,
    /// JSON object of strings.
    pub config: String,
    /// JSON array of strings.
    pub events: String,
    pub operate: bool,
    pub scope: String,
    pub quiet: String,
    /// Minutes; 0: every event at once.
    pub digest: i64,
    pub template: String,
    pub enabled: bool,
    pub fail_count: i64,
    /// JSON object.
    pub state: String,
    pub created_at: i64,
}

/// A chat account that may use a channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkRow {
    pub channel_id: String,
    pub chat_user: String,
    pub qts_user: String,
    /// JSON array of strings.
    pub scopes: String,
    pub created_at: i64,
}

/// A code with which a chat account links itself to a channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairCodeRow {
    pub code: String,
    pub channel_id: String,
    pub qts_user: String,
    /// JSON array of strings.
    pub scopes: String,
    pub expires_at: i64,
}

/// A notification to be sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewDelivery {
    pub channel_id: String,
    /// 0: a test. -1: a digest, see [`Batch::send_digest`].
    pub event_id: i64,
    /// The id the receiver sees.
    pub delivery: String,
    /// Not before this time.
    pub next_at: i64,
    pub time: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryRow {
    pub id: i64,
    pub channel_id: String,
    pub event_id: i64,
    /// Empty when the event is no longer there.
    pub event_kind: String,
    pub delivery: String,
    pub attempt: i64,
    pub next_at: i64,
    /// `pending`, `ok`, `failed` or `cancelled`.
    pub status: String,
    pub http_status: i64,
    pub duration_ms: i64,
    pub error: String,
    pub time: i64,
}

/// What became of an attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivered {
    pub status: String,
    pub attempt: i64,
    pub http_status: i64,
    pub duration_ms: i64,
    pub error: String,
    /// For the next attempt, when it stays `pending`.
    pub next_at: i64,
    pub time: i64,
}

/// A chat service described by an administrator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterRow {
    pub id: String,
    pub title: String,
    /// JSON object.
    pub manifest: String,
    pub created_at: i64,
}

fn channel(c: &mut Columns<'_>) -> rusqlite::Result<ChannelRow> {
    Ok(ChannelRow {
        id: c.text()?,
        owner: c.text()?,
        service: c.text()?,
        name: c.text()?,
        config: c.text()?,
        events: c.text()?,
        operate: c.flag()?,
        scope: c.text()?,
        quiet: c.text()?,
        digest: c.int()?,
        template: c.text()?,
        enabled: c.flag()?,
        fail_count: c.int()?,
        state: c.text()?,
        created_at: c.int()?,
    })
}

fn link(c: &mut Columns<'_>) -> rusqlite::Result<LinkRow> {
    Ok(LinkRow {
        channel_id: c.text()?,
        chat_user: c.text()?,
        qts_user: c.text()?,
        scopes: c.text()?,
        created_at: c.int()?,
    })
}

fn delivery(c: &mut Columns<'_>) -> rusqlite::Result<DeliveryRow> {
    Ok(DeliveryRow {
        id: c.int()?,
        channel_id: c.text()?,
        event_id: c.int()?,
        event_kind: c.text()?,
        delivery: c.text()?,
        attempt: c.int()?,
        next_at: c.int()?,
        status: c.text()?,
        http_status: c.int()?,
        duration_ms: c.int()?,
        error: c.text()?,
        time: c.int()?,
    })
}

impl Db<'_> {
    pub fn channel(&self, id: &str) -> Result<Option<ChannelRow>> {
        self.row(
            "SELECT id, owner, service, name, config, events, operate, scope, quiet, digest,
             template, enabled, fail_count, state, created_at FROM channels WHERE id = ?1",
            [id],
            channel,
        )
    }

    /// Every channel, oldest first.
    pub fn channels(&self) -> Result<Vec<ChannelRow>> {
        self.rows(
            "SELECT id, owner, service, name, config, events, operate, scope, quiet, digest,
             template, enabled, fail_count, state, created_at FROM channels ORDER BY created_at",
            (),
            channel,
        )
    }

    pub fn link(&self, channel_id: &str, chat_user: &str) -> Result<Option<LinkRow>> {
        self.row(
            "SELECT channel_id, chat_user, qts_user, scopes, created_at
             FROM chat_links WHERE channel_id = ?1 AND chat_user = ?2",
            [channel_id, chat_user],
            link,
        )
    }

    /// The chat accounts linked to a channel, oldest first.
    pub fn links(&self, channel_id: &str) -> Result<Vec<LinkRow>> {
        self.rows(
            "SELECT channel_id, chat_user, qts_user, scopes, created_at
             FROM chat_links WHERE channel_id = ?1 ORDER BY created_at",
            [channel_id],
            link,
        )
    }

    pub fn pair_code(&self, channel_id: &str, code: &str) -> Result<Option<PairCodeRow>> {
        self.row(
            "SELECT code, channel_id, qts_user, scopes, expires_at
             FROM pair_codes WHERE channel_id = ?1 AND code = ?2",
            [channel_id, code],
            |c| {
                Ok(PairCodeRow {
                    code: c.text()?,
                    channel_id: c.text()?,
                    qts_user: c.text()?,
                    scopes: c.text()?,
                    expires_at: c.int()?,
                })
            },
        )
    }

    /// The channels with something to send at `now`, the one with the oldest
    /// first.
    pub fn channels_due(&self, now: i64) -> Result<Vec<String>> {
        self.rows(
            "SELECT channel_id FROM deliveries WHERE status = 'pending' AND next_at <= ?1
             GROUP BY channel_id ORDER BY MIN(id)",
            [now],
            |c| c.text(),
        )
    }

    /// What a channel has to send at `now`, oldest first.
    pub fn deliveries_due(
        &self,
        channel_id: &str,
        now: i64,
        limit: usize,
    ) -> Result<Vec<DeliveryRow>> {
        self.rows(
            "SELECT d.id, d.channel_id, d.event_id, COALESCE(e.type, ''), d.delivery, d.attempt,
             d.next_at, d.status, d.http_status, d.duration_ms, d.error, d.time
             FROM deliveries d LEFT JOIN events e ON e.id = d.event_id
             WHERE d.channel_id = ?1 AND d.status = 'pending' AND d.next_at <= ?2
             ORDER BY d.id LIMIT ?3",
            params![channel_id, now, limit as i64],
            delivery,
        )
    }

    /// When the next delivery after `now` is due.
    pub fn next_delivery(&self, now: i64) -> Result<Option<i64>> {
        self.row(
            "SELECT next_at FROM deliveries WHERE status = 'pending' AND next_at > ?1
             ORDER BY next_at LIMIT 1",
            [now],
            |c| c.int(),
        )
    }

    /// The last deliveries of a channel, newest first.
    pub fn deliveries(&self, channel_id: &str, limit: usize) -> Result<Vec<DeliveryRow>> {
        self.rows(
            "SELECT d.id, d.channel_id, d.event_id, COALESCE(e.type, ''), d.delivery, d.attempt,
             d.next_at, d.status, d.http_status, d.duration_ms, d.error, d.time
             FROM deliveries d LEFT JOIN events e ON e.id = d.event_id
             WHERE d.channel_id = ?1 ORDER BY d.id DESC LIMIT ?2",
            params![channel_id, limit as i64],
            delivery,
        )
    }

    /// The channels that are on and collect for a digest, and when it is due:
    /// as long after the first event as they want. At once when that is no
    /// longer there.
    pub fn digests_due(&self) -> Result<Vec<(String, i64)>> {
        self.rows(
            "SELECT c.id, c.digest * 60 + COALESCE(e.time, 0)
             FROM (SELECT channel_id, MIN(event_id) AS first FROM notify_digest GROUP BY channel_id) d
             JOIN channels c ON c.id = d.channel_id LEFT JOIN events e ON e.id = d.first
             WHERE c.enabled = 1 AND c.digest > 0",
            (),
            |c| Ok((c.text()?, c.int()?)),
        )
    }

    /// The events a channel collects for its next digest.
    pub fn digest(&self, channel_id: &str) -> Result<Vec<i64>> {
        self.rows(
            "SELECT event_id FROM notify_digest WHERE channel_id = ?1 ORDER BY event_id",
            [channel_id],
            |c| c.int(),
        )
    }

    /// The events of a digest that is being sent: a JSON array of numbers.
    pub fn sent_digest(&self, delivery: &str) -> Result<Option<String>> {
        self.row(
            "SELECT event_ids FROM notify_digest_sent WHERE delivery = ?1",
            [delivery],
            |c| c.text(),
        )
    }

    /// Every adapter, by title.
    pub fn adapters(&self) -> Result<Vec<AdapterRow>> {
        self.rows(
            "SELECT id, title, manifest, created_at FROM adapters ORDER BY title",
            (),
            |c| {
                Ok(AdapterRow {
                    id: c.text()?,
                    title: c.text()?,
                    manifest: c.text()?,
                    created_at: c.int()?,
                })
            },
        )
    }
}

impl Batch {
    /// Adds a channel, or changes all of it but its owner, service and age.
    pub fn put_channel(&mut self, row: ChannelRow) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO channels (id, owner, service, name, config, events, operate, scope,
                 quiet, digest, template, enabled, fail_count, state, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, config = excluded.config,
                 events = excluded.events, operate = excluded.operate, scope = excluded.scope,
                 quiet = excluded.quiet, digest = excluded.digest, template = excluded.template,
                 enabled = excluded.enabled, fail_count = excluded.fail_count,
                 state = excluded.state",
                params![
                    row.id,
                    row.owner,
                    row.service,
                    row.name,
                    row.config,
                    row.events,
                    row.operate,
                    row.scope,
                    row.quiet,
                    row.digest,
                    row.template,
                    row.enabled,
                    row.fail_count,
                    row.state,
                    row.created_at
                ],
            )
        })
    }

    pub fn set_channel_state(&mut self, id: impl Into<String>, json: impl Into<String>) -> Op {
        let (id, json) = (id.into(), json.into());
        self.push(move |db| {
            db.change(
                "UPDATE channels SET state = ?2 WHERE id = ?1",
                params![id, json],
            )
        })
    }

    /// Counts a failure, or starts over after a success.
    pub fn count_failure(&mut self, id: impl Into<String>, failed: bool) -> Op {
        let id = id.into();
        self.push(move |db| match failed {
            true => db.change(
                "UPDATE channels SET fail_count = fail_count + 1 WHERE id = ?1",
                [id],
            ),
            false => db.change(
                "UPDATE channels SET fail_count = 0 WHERE id = ?1 AND fail_count != 0",
                [id],
            ),
        })
    }

    /// Switches a channel off and drops what it still had to send.
    pub fn disable_channel(&mut self, id: impl Into<String>) -> Op {
        let id = id.into();
        self.push(move |db| {
            db.change(
                "UPDATE deliveries SET status = 'cancelled'
                 WHERE channel_id = ?1 AND status = 'pending'",
                [&id],
            )?;
            db.change("UPDATE channels SET enabled = 0 WHERE id = ?1", [&id])
        })
    }

    /// Takes away a channel with everything that belongs to it.
    pub fn delete_channel(&mut self, id: impl Into<String>) -> Op {
        let id = id.into();
        self.push(move |db| {
            db.change("DELETE FROM deliveries WHERE channel_id = ?1", [&id])?;
            db.change("DELETE FROM chat_links WHERE channel_id = ?1", [&id])?;
            db.change("DELETE FROM pair_codes WHERE channel_id = ?1", [&id])?;
            db.change("DELETE FROM notify_digest WHERE channel_id = ?1", [&id])?;
            db.change(
                "DELETE FROM secrets
                 WHERE substr(key, 1, length(?1) + 9) = 'channel:' || ?1 || ':'",
                [&id],
            )?;
            db.change("DELETE FROM channels WHERE id = ?1", [&id])
        })
    }

    /// Links a chat account, or links it anew.
    pub fn put_link(&mut self, row: LinkRow) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO chat_links (channel_id, chat_user, qts_user, scopes, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(channel_id, chat_user) DO UPDATE SET qts_user = excluded.qts_user,
                 scopes = excluded.scopes, created_at = excluded.created_at",
                params![
                    row.channel_id,
                    row.chat_user,
                    row.qts_user,
                    row.scopes,
                    row.created_at
                ],
            )
        })
    }

    pub fn delete_link(&mut self, channel_id: impl Into<String>, user: impl Into<String>) -> Op {
        let (channel, user) = (channel_id.into(), user.into());
        self.push(move |db| {
            db.change(
                "DELETE FROM chat_links WHERE channel_id = ?1 AND chat_user = ?2",
                params![channel, user],
            )
        })
    }

    pub fn delete_links_of(&mut self, channel_id: impl Into<String>) -> Op {
        let id = channel_id.into();
        self.push(move |db| db.change("DELETE FROM chat_links WHERE channel_id = ?1", [id]))
    }

    /// Fails with [`Error::Exists`](crate::Error::Exists) when the code is in
    /// use.
    pub fn add_pair_code(&mut self, row: PairCodeRow) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO pair_codes (code, channel_id, qts_user, scopes, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    row.code,
                    row.channel_id,
                    row.qts_user,
                    row.scopes,
                    row.expires_at
                ],
            )
        })
    }

    pub fn delete_pair_code(&mut self, code: impl Into<String>) -> Op {
        let code = code.into();
        self.push(move |db| db.change("DELETE FROM pair_codes WHERE code = ?1", [code]))
    }

    pub fn delete_pair_codes_of(&mut self, channel_id: impl Into<String>) -> Op {
        let id = channel_id.into();
        self.push(move |db| db.change("DELETE FROM pair_codes WHERE channel_id = ?1", [id]))
    }

    pub fn delete_pair_codes_before(&mut self, time: i64) -> Op {
        self.push(move |db| db.change("DELETE FROM pair_codes WHERE expires_at < ?1", [time]))
    }

    pub fn add_delivery(&mut self, row: NewDelivery) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO deliveries (channel_id, event_id, delivery, attempt, next_at, status, time)
                 VALUES (?1, ?2, ?3, 0, ?4, 'pending', ?5)",
                params![row.channel_id, row.event_id, row.delivery, row.next_at, row.time],
            )
        })
    }

    /// Notes a delivery that was made at once, as a test is.
    pub fn add_delivered(&mut self, row: NewDelivery, result: Delivered) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO deliveries (channel_id, event_id, delivery, attempt, next_at, status,
                 http_status, duration_ms, error, time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    row.channel_id,
                    row.event_id,
                    row.delivery,
                    result.attempt,
                    result.next_at,
                    result.status,
                    result.http_status,
                    result.duration_ms,
                    result.error,
                    result.time
                ],
            )
        })
    }

    pub fn set_delivered(&mut self, id: i64, result: Delivered) -> Op {
        self.push(move |db| {
            db.change(
                "UPDATE deliveries SET status = ?2, attempt = ?3, http_status = ?4,
                 duration_ms = ?5, error = ?6, next_at = ?7, time = ?8 WHERE id = ?1",
                params![
                    id,
                    result.status,
                    result.attempt,
                    result.http_status,
                    result.duration_ms,
                    result.error,
                    result.next_at,
                    result.time
                ],
            )
        })
    }

    /// Not before this time. It is no attempt.
    pub fn postpone_delivery(&mut self, id: i64, next_at: i64) -> Op {
        self.push(move |db| {
            db.change(
                "UPDATE deliveries SET next_at = ?2 WHERE id = ?1 AND status = 'pending'",
                [id, next_at],
            )
        })
    }

    /// It cannot be sent any more. An empty `reason` leaves the error there is.
    pub fn cancel_delivery(&mut self, id: i64, reason: impl Into<String>) -> Op {
        let reason = reason.into();
        self.push(move |db| {
            db.change(
                "UPDATE deliveries SET status = 'cancelled',
                 error = CASE WHEN ?2 = '' THEN error ELSE ?2 END WHERE id = ?1",
                params![id, reason],
            )
        })
    }

    /// Keeps the last `keep` finished deliveries of a channel.
    pub fn trim_deliveries(&mut self, channel_id: impl Into<String>, keep: usize) -> Op {
        let id = channel_id.into();
        self.push(move |db| {
            db.change(
                "DELETE FROM deliveries WHERE channel_id = ?1 AND status != 'pending' AND id NOT IN
                 (SELECT id FROM deliveries WHERE channel_id = ?1 AND status != 'pending'
                 ORDER BY id DESC LIMIT ?2)",
                params![id, keep as i64],
            )
        })
    }

    /// Deletes finished deliveries.
    pub fn delete_deliveries_before(&mut self, time: i64) -> Op {
        self.push(move |db| {
            db.change(
                "DELETE FROM deliveries WHERE time < ?1 AND status != 'pending'",
                [time],
            )
        })
    }

    /// Keeps an event for the next digest of a channel.
    pub fn collect(&mut self, channel_id: impl Into<String>, event_id: i64) -> Op {
        let id = channel_id.into();
        self.push(move |db| {
            db.change(
                "INSERT OR IGNORE INTO notify_digest (channel_id, event_id) VALUES (?1, ?2)",
                params![id, event_id],
            )
        })
    }

    /// Forgets the digests that were sent, or will never be.
    pub fn forget_digests(&mut self) -> Op {
        self.push(|db| {
            db.change(
                "DELETE FROM notify_digest_sent WHERE delivery NOT IN
                 (SELECT delivery FROM deliveries WHERE status = 'pending')",
                (),
            )
        })
    }

    /// Turns what a channel collected up to the event `last` into a delivery.
    /// `event_ids` is a JSON array of numbers.
    pub fn send_digest(&mut self, row: NewDelivery, event_ids: impl Into<String>, last: i64) -> Op {
        let (event_ids, id, delivery) = (
            event_ids.into(),
            row.channel_id.clone(),
            row.delivery.clone(),
        );
        self.push(move |db| {
            db.change(
                "INSERT INTO notify_digest_sent (delivery, event_ids) VALUES (?1, ?2)",
                params![delivery, event_ids],
            )?;
            db.change(
                "DELETE FROM notify_digest WHERE channel_id = ?1 AND event_id <= ?2",
                params![id, last],
            )
        });
        let row = NewDelivery {
            event_id: -1,
            ..row
        };
        self.add_delivery(row)
    }

    /// Adds an adapter, or replaces it but for its age.
    pub fn put_adapter(&mut self, row: AdapterRow) -> Op {
        self.push(move |db| {
            db.change(
                "INSERT INTO adapters (id, title, manifest, created_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET title = excluded.title, manifest = excluded.manifest",
                params![row.id, row.title, row.manifest, row.created_at],
            )
        })
    }

    /// Takes away an adapter and switches its channels off.
    pub fn delete_adapter(&mut self, id: impl Into<String>) -> Op {
        let id = id.into();
        self.push(move |db| {
            db.change(
                "UPDATE channels SET enabled = 0 WHERE service = 'adapter:' || ?1",
                [&id],
            )?;
            db.change("DELETE FROM adapters WHERE id = ?1", [&id])
        })
    }
}
