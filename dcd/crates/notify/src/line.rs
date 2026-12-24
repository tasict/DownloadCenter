//! What people write to a LINE account. LINE sends it to an address of this NAS
//! that anybody can reach, so nothing counts but its signature.

use dcd_compat::encoding::hex;
use dcd_compat::json::decode;
use ring::digest::{SHA256, digest};
use serde_json::json;

use crate::channel::Channel;
use crate::chat::Writer;
use crate::outgoing::{is_from_line, line_message, line_request};
use crate::{Notifications, Trouble, lock};

/// Where its interface is.
pub const BASE: &str = "https://api.line.me";
/// So many seconds an event is remembered, because LINE sends one again that it
/// got no answer for. Whoever has seen a request can send it again too: an event
/// older than that would be done twice, so it is not done at all.
const REPLAY: i64 = 10 * 60;

/// Why a request is refused that says it is from LINE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unheard {
    NoChannel,
    BadSignature,
}

#[derive(Default)]
struct Payload {
    events: Vec<Event>,
}

#[derive(Default)]
struct Event {
    kind: String,
    id: String,
    /// When it happened, in milliseconds.
    timestamp: i64,
    reply_token: String,
    source: Source,
    message: Message,
}

#[derive(Default)]
struct Source {
    user: String,
}

#[derive(Default)]
struct Message {
    kind: String,
    text: String,
}

dcd_compat::json_fields!(Payload { events });
dcd_compat::json_fields!(Event {
    kind => "type",
    id => "webhookEventId",
    timestamp,
    reply_token => "replyToken",
    source,
    message
});
dcd_compat::json_fields!(Source { user => "userId" });
dcd_compat::json_fields!(Message { kind => "type", text });

impl Notifications {
    /// Takes what LINE sent for a channel. It wants an answer at once, so what
    /// the commands say comes later, in requests of their own.
    pub async fn hear_line(
        &self,
        channel: &str,
        signature: &str,
        body: &[u8],
    ) -> Result<Result<(), Unheard>, dcd_store::Error> {
        let channel = self.channel(channel).await?;
        let is_there = |channel: &Channel| channel.service == "line" && channel.enabled;
        let Some(channel) = channel.filter(is_there) else {
            return Ok(Err(Unheard::NoChannel));
        };
        let config = self.config(&channel).await?;
        let secret = config.get("channel_secret");
        if secret.is_empty() || !is_from_line(secret, body, signature) {
            return Ok(Err(Unheard::BadSignature));
        }
        if channel.operate {
            let events = self.new_events(&channel.id, body);
            let notifications = self.clone();
            tokio::spawn(async move { notifications.answer_line(&channel, events).await });
        }
        Ok(Ok(()))
    }

    /// The events in a request that were not here before.
    fn new_events(&self, channel: &str, body: &[u8]) -> Vec<Event> {
        let mut payload = Payload::default();
        // What can be read of it counts
        let _ = decode(body, &mut payload);
        let now = self.now();
        let print = hex(digest(&SHA256, body).as_ref());
        let mut seen = lock(&self.0.seen);
        seen.retain(|_, at| now - *at <= REPLAY);
        let mut new = Vec::new();
        for (index, event) in payload.events.into_iter().enumerate() {
            let key = match event.id.as_str() {
                "" => format!("{channel}/{print}/{index}"),
                id => format!("{channel}/{id}"),
            };
            let is_old = event.timestamp != 0 && now - event.timestamp / 1000 > REPLAY;
            if !is_old && seen.insert(key, now).is_none() {
                new.push(event);
            }
        }
        new
    }

    async fn answer_line(&self, channel: &Channel, events: Vec<Event>) {
        for event in events {
            let is_text = event.kind == "message" && event.message.kind == "text";
            if is_text && !event.source.user.is_empty() {
                // Whoever wrote sees that there is no answer, and can write again
                let _ = self.answer_line_event(channel, &event).await;
            }
        }
    }

    async fn answer_line_event(&self, channel: &Channel, event: &Event) -> Result<(), Trouble> {
        let writer = Writer {
            notifications: self,
            channel,
            kind: "line",
            user: &event.source.user,
        };
        let reply = writer.run(&event.message.text).await;
        let config = self.config(channel).await?;
        let body = json!({
            "replyToken": event.reply_token,
            "messages": [line_message(&reply.reply, &reply.buttons)],
        });
        let outgoing = line_request(&self.0.places.line, "reply", &config, &body).named();
        let admin = self.0.qts.is_admin(&channel.owner);
        let sent = self.0.client.deliver(&outgoing, admin).await;
        sent.map(drop).map_err(|failure| failure.text.into())
    }
}
