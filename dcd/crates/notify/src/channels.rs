//! What the API does with channels. Everybody has their own; an administrator
//! in a session can change those of others too.

use std::collections::BTreeMap;
use std::fmt;

use dcd_auth::{Admin, Principal, random_id};
use dcd_compat::encoding::hex;
use dcd_i18n::{Language, translate};
use dcd_store::{Batch, Db, DeliveryRow, Error};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;

use crate::adapters::Adapter;
use crate::channel::{Channel, ChannelInput, Rules};
use crate::pairing::{ChatLink, Link, Pair, all_links};
use crate::send::{read_adapters, secret_key};
use crate::services::{ADAPTER, Field, FieldKind, Kind, SERVICES};
use crate::{Notifications, Trouble};

pub(crate) const WEBHOOK: &str = "webhook";
/// How many channels an account can have that is no administrator.
const MOST: usize = 10;
/// How many deliveries are shown.
const SHOWN: usize = 50;

/// Why a request about channels is refused. The texts are for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// There is no such channel, or it is somebody else's.
    NotFound,
    /// Only its owner can do that.
    NotOwner,
    TooMany,
    NoService,
    Invalid(String),
    /// Something failed here.
    Failed(String),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refused::NotFound => "Channel not found",
            Refused::NotOwner => "Only the channel owner can generate a pairing code",
            Refused::TooMany => "An account can have up to 10 notification channels",
            Refused::NoService => "Select a service",
            Refused::Invalid(why) | Refused::Failed(why) => why,
        })
    }
}

impl std::error::Error for Refused {}

impl From<Trouble> for Refused {
    fn from(trouble: Trouble) -> Refused {
        Refused::Failed(trouble.to_string())
    }
}

impl From<Error> for Refused {
    fn from(error: Error) -> Refused {
        Refused::Failed(error.to_string())
    }
}

/// A channel as the API shows it.
#[derive(Serialize)]
pub struct ChannelView {
    pub id: String,
    pub owner: String,
    pub service: String,
    pub name: String,
    config: BTreeMap<String, String>,
    /// The fields that have a secret.
    secret_fields_set: Vec<String>,
    events: Vec<String>,
    operate: bool,
    scope: String,
    quiet: String,
    digest: i64,
    template: String,
    enabled: bool,
    fail_count: i64,
    /// How many chat accounts are linked to it.
    linked: usize,
    created_at: i64,
    /// Where LINE has to send what is written.
    #[serde(skip_serializing_if = "Option::is_none")]
    inbound_url: Option<String>,
    lang: String,
}

/// A channel that was made or changed.
pub struct Made {
    pub channel: ChannelView,
    /// The key that a new webhook is signed with. It is not shown again.
    pub secret: Option<String>,
    /// For its owner, who may write to it from now on.
    pub pair: Option<Pair>,
}

/// A delivery as the API shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Sent {
    pub id: i64,
    pub event_id: i64,
    /// Empty when the event is no longer there.
    pub event_type: String,
    pub delivery: String,
    pub status: String,
    pub http_status: i64,
    pub duration_ms: i64,
    pub error: String,
    pub time: i64,
    pub attempt: i64,
    /// Of what is still to be sent.
    #[serde(skip_serializing_if = "is_zero")]
    pub next_at: i64,
}

fn is_zero(number: &i64) -> bool {
    *number == 0
}

/// A service as the page offers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServiceView {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    adapter: bool,
    fields: Option<Vec<Field<String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    help: Option<String>,
    id: String,
    ops: String,
    title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AdapterView {
    pub fields: Option<Vec<Field<String>>>,
    pub id: String,
    pub method: String,
    pub title: String,
}

/// For the routes under `/channels`, and under `/webhooks` with that `service`:
/// then there are no others.
impl Notifications {
    /// `everybody`: also those of others, for an administrator with a session.
    pub async fn list(
        &self,
        by: &Principal,
        service: Option<&str>,
        everybody: bool,
    ) -> Result<Vec<ChannelView>, Refused> {
        let everybody = everybody && reaches_all(by);
        let is_meant = |channel: &Channel| {
            (everybody || channel.owner == by.user())
                && service.is_none_or(|service| channel.service == service)
        };
        let channels = self.channels().await?.into_iter().filter(is_meant);
        let channels = Vec::from_iter(channels);
        let base = self.public_base();
        let read = move |db: &Db<'_>| {
            let adapters = read_adapters(db)?;
            let views = channels.into_iter();
            views
                .map(|channel| view(db, channel, &adapters, base.as_deref()))
                .collect()
        };
        Ok(self.0.store.read(read).await?)
    }

    /// Whether the caller has this channel, or may at least change it.
    pub async fn check(
        &self,
        by: &Principal,
        id: &str,
        service: Option<&str>,
    ) -> Result<(), Refused> {
        self.own(by, id, service).await.map(drop)
    }

    pub async fn add(
        &self,
        by: &Principal,
        mut input: ChannelInput,
        service: Option<&str>,
    ) -> Result<Made, Refused> {
        let service = match (service, input.service.take()) {
            (Some(service), _) => service.to_owned(),
            (None, Some(service)) => service,
            (None, None) => return Err(Refused::NoService),
        };
        if service == WEBHOOK && input.name.is_none() {
            input.name = Some("Webhook".to_owned());
        }
        let _changes = self.0.changes.lock().await;
        if !by.is_admin() {
            let channels = self.channels().await?;
            let own = channels.iter().filter(|channel| channel.owner == by.user());
            if own.count() >= MOST {
                return Err(Refused::TooMany);
            }
        }
        let id = random_id("ch_", 10).map_err(Trouble::from)?;
        let channel = Channel::new(id, by.user(), service, self.now());
        self.put(channel, input, by, by, true).await
    }

    pub async fn change(
        &self,
        by: &Principal,
        id: &str,
        service: Option<&str>,
        input: ChannelInput,
    ) -> Result<Made, Refused> {
        let _changes = self.0.changes.lock().await;
        let channel = self.own(by, id, service).await?;
        // It keeps the rights of its owner, whoever changes it
        let owner = match by.admin() {
            Some(admin) if channel.owner != by.user() => {
                let owner = self.0.auth.on_behalf_of(admin, &channel.owner).await;
                owner.ok()
            }
            _ => None,
        };
        self.put(channel, input, by, owner.as_ref().unwrap_or(by), false)
            .await
    }

    /// Changes a channel for its owner and stores it.
    ///
    /// A chat account that is linked to it acts with rights of its own, not
    /// with those of the token that made or changed the channel, and goes on
    /// when that is revoked. So a program gets no code, and when it changes a
    /// secret, by which the chat service or its messages are known, whoever is
    /// linked has to do that again.
    async fn put(
        &self,
        mut channel: Channel,
        input: ChannelInput,
        by: &Principal,
        owner: &Principal,
        is_new: bool,
    ) -> Result<Made, Refused> {
        let (kind, stored) = {
            let channel = channel.clone();
            let read = move |db: &Db<'_>| {
                let kind = Kind::find(&channel.service, &read_adapters(db)?);
                let secrets = stored_secrets(db, &channel.id, kind.as_ref())?;
                Ok((kind, secrets))
            };
            self.0.store.read(read).await?
        };
        let (id, was_operating) = (channel.id.clone(), channel.operate);
        let rules = Rules {
            kind: kind.as_ref(),
            admin: owner.is_admin(),
            sees_all: owner.sees_all(),
            is_new,
            secrets: &stored,
            is_public: self.public_base().is_some(),
        };
        let mut secrets = channel.change(input, &rules).map_err(Refused::Invalid)?;
        let is_webhook = is_new && channel.service == WEBHOOK;
        if is_webhook && !secrets.contains_key("secret") {
            secrets.insert("secret".to_owned(), new_secret()?);
        }
        let shown = secrets.get("secret").filter(|_| is_webhook).cloned();
        let links_end = !is_new && !secrets.is_empty() && by.session().is_none();
        let row = channel.clone().into_row().map_err(Trouble::from)?;
        let mut batch = Batch::new();
        batch.put_channel(row);
        if links_end {
            batch.delete_links_of(&id);
        }
        for (field, secret) in secrets {
            batch.set_secret(secret_key(&id, &field), secret);
        }
        if links_end || was_operating && !channel.operate {
            batch.delete_pair_codes_of(&id);
        }
        self.0.store.write(batch).await?;
        let in_person = by.session().is_some() && channel.owner == by.user();
        let pair = if channel.operate && !was_operating && in_person {
            // Somebody who may do nothing gets none, but has the channel
            self.new_pair(&channel, by, &[]).await.ok()
        } else {
            None
        };
        self.0.changed.notify_one();
        self.0.news.notify_one();
        let base = self.public_base();
        let read = move |db: &Db<'_>| view(db, channel, &read_adapters(db)?, base.as_deref());
        Ok(Made {
            channel: self.0.store.read(read).await?,
            secret: shown,
            pair,
        })
    }

    pub async fn remove(
        &self,
        by: &Principal,
        id: &str,
        service: Option<&str>,
    ) -> Result<(), Refused> {
        let _changes = self.0.changes.lock().await;
        let channel = self.own(by, id, service).await?;
        let mut batch = Batch::new();
        batch.delete_channel(channel.id);
        self.0.store.write(batch).await?;
        self.0.changed.notify_one();
        Ok(())
    }

    /// Sends a message to try a channel out. The answer is what went wrong.
    pub async fn test(
        &self,
        by: &Principal,
        id: &str,
        service: Option<&str>,
    ) -> Result<Option<String>, Refused> {
        let channel = self.own(by, id, service).await?;
        Ok(self.send_test(&channel).await?)
    }

    /// The last messages, newest first.
    pub async fn deliveries(
        &self,
        by: &Principal,
        id: &str,
        service: Option<&str>,
    ) -> Result<Vec<Sent>, Refused> {
        let channel = self.own(by, id, service).await?;
        let read = move |db: &Db<'_>| db.deliveries(&channel.id, SHOWN);
        let rows = self.0.store.read(read).await?;
        Ok(rows.into_iter().map(Sent::from).collect())
    }

    /// A code with which the caller links their chat account. Nobody can make
    /// one for somebody else.
    pub async fn pair(&self, by: &Principal, id: &str, scopes: &[String]) -> Result<Pair, Refused> {
        let channel = self.own(by, id, None).await?;
        if channel.owner != by.user() {
            return Err(Refused::NotOwner);
        }
        self.new_pair(&channel, by, scopes).await
    }

    pub async fn links(&self, by: &Principal, id: &str) -> Result<Vec<Link>, Refused> {
        let channel = self.own(by, id, None).await?;
        let links = self.0.store.read(move |db| db.links(&channel.id));
        Ok(links.await?.into_iter().map(Link::from).collect())
    }

    pub async fn unlink(&self, by: &Principal, id: &str, chat_user: &str) -> Result<(), Refused> {
        let channel = self.own(by, id, None).await?;
        let mut batch = Batch::new();
        batch.delete_link(channel.id, chat_user);
        self.0.store.write(batch).await?;
        Ok(())
    }

    /// The chat accounts of everybody.
    pub async fn chat_links(&self, _: Admin<'_>) -> Result<Vec<ChatLink>, Refused> {
        Ok(self.0.store.read(all_links).await?)
    }

    /// The services the caller can choose from.
    pub async fn services(
        &self,
        by: &Principal,
        language: Language,
    ) -> Result<Vec<ServiceView>, Refused> {
        let say = |text: &str| translate(language, text).into_owned();
        let offered = SERVICES
            .iter()
            .filter(|service| by.is_admin() || !service.only_administrators);
        let mut views = Vec::from_iter(offered.map(|service| ServiceView {
            adapter: false,
            fields: Some(service.fields.iter().map(|field| field.with(say)).collect()),
            help: Some(say(service.help)),
            id: service.id.to_owned(),
            ops: service.ops.to_owned(),
            title: say(service.title),
        }));
        views.extend(
            self.adapters()
                .await?
                .into_iter()
                .map(|adapter| ServiceView {
                    adapter: true,
                    fields: adapter.fields,
                    help: None,
                    id: format!("{ADAPTER}{}", adapter.id),
                    ops: "no".to_owned(),
                    title: adapter.title,
                }),
        );
        Ok(views)
    }

    pub async fn adapters(&self) -> Result<Vec<AdapterView>, Refused> {
        let adapters = self.0.store.read(read_adapters).await?;
        Ok(adapters.into_iter().map(AdapterView::from).collect())
    }

    /// Takes over the description of a service, or a new one of it.
    pub async fn add_adapter(&self, _: Admin<'_>, manifest: &[u8]) -> Result<AdapterView, Refused> {
        let adapter = Adapter::parse(manifest).map_err(Refused::Invalid)?;
        let mut batch = Batch::new();
        batch.put_adapter(adapter.row(self.now()).map_err(Trouble::from)?);
        self.0.store.write(batch).await?;
        Ok(adapter.into())
    }

    /// Its channels are switched off with it.
    pub async fn remove_adapter(&self, _: Admin<'_>, id: &str) -> Result<(), Refused> {
        let _changes = self.0.changes.lock().await;
        let mut batch = Batch::new();
        batch.delete_adapter(id);
        self.0.store.write(batch).await?;
        Ok(())
    }

    /// The channel, if the caller may change it.
    async fn own(
        &self,
        by: &Principal,
        id: &str,
        service: Option<&str>,
    ) -> Result<Channel, Refused> {
        let is_own = |channel: &Channel| {
            (channel.owner == by.user() || reaches_all(by))
                && service.is_none_or(|service| channel.service == service)
        };
        let channel = self.channel(id).await?.filter(is_own);
        channel.ok_or(Refused::NotFound)
    }

    pub(crate) async fn channel(&self, id: &str) -> Result<Option<Channel>, Error> {
        let id = id.to_owned();
        let row = self.0.store.read(move |db| db.channel(&id)).await?;
        Ok(row.map(Channel::from_row))
    }

    pub(crate) async fn channels(&self) -> Result<Vec<Channel>, Error> {
        let rows = self.0.store.read(|db| db.channels()).await?;
        Ok(rows.into_iter().map(Channel::from_row).collect())
    }
}

/// Whether it is an administrator who has a hand in everybody's channels:
/// a token only has those of its owner.
fn reaches_all(by: &Principal) -> bool {
    by.is_admin() && by.session().is_some()
}

/// The fields of a channel that have a secret, in the order of the service.
fn stored_secrets(db: &Db<'_>, channel: &str, kind: Option<&Kind>) -> Result<Vec<String>, Error> {
    let mut stored = Vec::new();
    let fields = kind.iter().flat_map(|kind| &kind.fields);
    for field in fields.filter(|field| field.kind == FieldKind::Secret) {
        let secret = db.secret(&secret_key(channel, &field.key))?;
        if secret.is_some_and(|secret| !secret.is_empty()) {
            stored.push(field.key.clone());
        }
    }
    Ok(stored)
}

fn view(
    db: &Db<'_>,
    channel: Channel,
    adapters: &[Adapter],
    base: Option<&str>,
) -> Result<ChannelView, Error> {
    let kind = Kind::find(&channel.service, adapters);
    let base = base.filter(|_| channel.service == "line");
    Ok(ChannelView {
        secret_fields_set: stored_secrets(db, &channel.id, kind.as_ref())?,
        linked: db.links(&channel.id)?.len(),
        inbound_url: base.map(|base| format!("{base}/DownloadCenter/api/v1/line/{}", channel.id)),
        id: channel.id,
        owner: channel.owner,
        service: channel.service,
        name: channel.name,
        config: channel.config,
        events: channel.events,
        operate: channel.operate,
        scope: channel.scope,
        quiet: channel.quiet,
        digest: channel.digest,
        template: channel.template,
        enabled: channel.enabled,
        fail_count: channel.fail_count,
        created_at: channel.created_at,
        lang: channel.language,
    })
}

impl From<DeliveryRow> for Sent {
    fn from(row: DeliveryRow) -> Sent {
        Sent {
            id: row.id,
            event_id: row.event_id,
            event_type: match row.event_id {
                0 => "test".to_owned(),
                -1 => "digest".to_owned(),
                _ => row.event_kind,
            },
            delivery: row.delivery,
            next_at: if row.status == "pending" {
                row.next_at
            } else {
                0
            },
            status: row.status,
            http_status: row.http_status,
            duration_ms: row.duration_ms,
            error: row.error,
            time: row.time,
            attempt: row.attempt,
        }
    }
}

impl From<Adapter> for AdapterView {
    fn from(adapter: Adapter) -> AdapterView {
        AdapterView {
            fields: adapter.fields,
            id: adapter.id,
            method: adapter.request.method,
            title: adapter.title,
        }
    }
}

/// A key to sign with.
fn new_secret() -> Result<String, Refused> {
    let mut bytes = [0; 24];
    let filled = SystemRandom::new().fill(&mut bytes);
    filled.map_err(|_| Refused::Failed("no random numbers".to_owned()))?;
    Ok(hex(&bytes))
}
