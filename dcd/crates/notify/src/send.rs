//! Sends a message through a channel.

use dcd_core::EventRecord;
use dcd_store::Db;

use crate::adapters::Adapter;
use crate::channel::Channel;
use crate::client::PATIENCE;
use crate::message::{About, Message};
use crate::outgoing::{Config, Envelope, Failure, compose};
use crate::services::{ADAPTER, FieldKind, Kind};
use crate::{Notifications, event_log, telegram};

/// The key of a secret of a channel.
pub(crate) fn secret_key(channel: &str, field: &str) -> String {
    format!("channel:{channel}:{field}")
}

pub(crate) fn read_adapters(db: &Db<'_>) -> Result<Vec<Adapter>, dcd_store::Error> {
    let adapters = db.adapters()?;
    Ok(adapters.iter().filter_map(Adapter::from_row).collect())
}

/// Everything a channel was told, with the secrets and what is usual.
fn read_config(
    db: &Db<'_>,
    channel: &Channel,
    adapters: &[Adapter],
) -> Result<Config, dcd_store::Error> {
    let mut config = Config::default();
    for (key, value) in &channel.config {
        config.set(key, value);
    }
    let kind = Kind::find(&channel.service, adapters);
    for field in kind.iter().flat_map(|kind| &kind.fields) {
        if field.kind == FieldKind::Secret {
            let secret = db.secret(&secret_key(&channel.id, &field.key))?;
            config.set(&field.key, secret.unwrap_or_default());
        }
        config.fill(&field.key, &field.default);
    }
    Ok(config)
}

impl Notifications {
    pub(crate) async fn config(&self, channel: &Channel) -> Result<Config, dcd_store::Error> {
        let channel = channel.clone();
        let read = move |db: &Db<'_>| read_config(db, &channel, &read_adapters(db)?);
        self.0.store.read(read).await
    }

    /// Sends a message at once. The answer is the status, 0 when there is none.
    /// `admin`: the owner of the channel is an administrator, and may reach more
    /// of the network.
    pub(crate) async fn send(
        &self,
        channel: &Channel,
        admin: bool,
        message: &Message,
        delivery: &str,
    ) -> Result<u16, Failure> {
        let broken = |error: dcd_store::Error| Failure::new(error.to_string());
        let config = self.config(channel).await.map_err(broken)?;
        let outgoing = match channel.service.as_str() {
            "qts" => {
                event_log::write(&self.0.places.event_log, message).await?;
                return Ok(0);
            }
            "telegram" => return self.send_to_chats(channel, admin, message, &config).await,
            service if service.starts_with(ADAPTER) => {
                let adapters = self.0.store.read(read_adapters).await.map_err(broken)?;
                let id = &service[ADAPTER.len()..];
                let adapter = adapters.iter().find(|adapter| adapter.id == id);
                let adapter = adapter.ok_or_else(|| Failure::new(Adapter::GONE))?;
                adapter.compose(&message.vars, &config)?
            }
            service => {
                let envelope = Envelope {
                    config: &config,
                    ui: &self.ui(),
                    now: self.now(),
                    delivery,
                    line: &self.0.places.line,
                };
                compose(service, message, &envelope)?
            }
        };
        self.0.client.deliver(&outgoing, admin).await
    }

    /// Sends it to the chat that was chosen, or to every linked account that may
    /// know of the event.
    async fn send_to_chats(
        &self,
        channel: &Channel,
        admin: bool,
        message: &Message,
        config: &Config,
    ) -> Result<u16, Failure> {
        let chats = match config.get("chat_id") {
            "" => self.linked_chats(channel, message).await?,
            chat => vec![chat.to_owned()],
        };
        if chats.is_empty() {
            return Err(Failure::new(telegram::NO_RECIPIENT));
        }
        let mut result = Ok(200);
        for chat in chats {
            let body = telegram::text_message(&chat, &message.text(), &message.buttons);
            let sent = self.call_telegram(config, admin, "sendMessage", &body, PATIENCE);
            let sent = sent.await.map(|_| 200);
            // Of several failures the first is told
            result = result.and(sent);
        }
        result
    }

    /// The private chat of an account has the number of the account.
    async fn linked_chats(
        &self,
        channel: &Channel,
        message: &Message,
    ) -> Result<Vec<String>, Failure> {
        let id = channel.id.clone();
        let links = self.0.store.read(move |db| db.links(&id)).await;
        let links = links.map_err(|error| Failure::new(error.to_string()))?;
        let owner = match &message.about {
            About::Event(EventRecord { owner, .. }) => owner.as_str(),
            About::Digest { .. } => "",
        };
        let may_know =
            |account: &str| owner.is_empty() || owner == account || self.0.qts.is_admin(account);
        let links = links.into_iter().filter(|link| may_know(&link.qts_user));
        Ok(links.map(|link| link.chat_user).collect())
    }
}
