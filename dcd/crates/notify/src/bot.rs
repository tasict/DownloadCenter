//! Hears what people write to the bots of Telegram channels.
//!
//! Telegram is asked for it, so the NAS need not be reachable from outside. A
//! request waits there until somebody writes something.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use dcd_auth::Scope;
use dcd_compat::json::Any;
use dcd_compat::text::lower;
use dcd_compat::url::{Part, escape};
use dcd_i18n::{text, translate};
use dcd_logs::log;
use dcd_store::{Batch, Error};
use http::Method;
use serde_json::{Value, json};
use tokio::select;
use tokio::task::{AbortHandle, JoinSet};

use crate::channel::{Channel, state_with};
use crate::chat::Writer;
use crate::client::PATIENCE;
use crate::message::Button;
use crate::outgoing::{Config, Failure, Outgoing};
use crate::telegram::{self, text_message};
use crate::{Notifications, Trouble};

/// How many seconds Telegram waits for something to be written before it says
/// that nothing was.
const WAITS: u32 = 50;
/// So a request that waits takes longer than any other. So may a file.
const LONG_PATIENCE: Duration = Duration::from_secs(70);
/// How many seconds to wait after a failure. Twice as long after each further
/// one, up to about five minutes.
const FIRST_PAUSE: i64 = 5;
const LONGEST_PAUSE: i64 = 5 * 60;
/// Bytes of a torrent file.
const LARGEST_TORRENT: u32 = 16 << 20;

#[derive(Default)]
struct Update {
    update_id: i64,
    message: Option<Written>,
    callback_query: Option<Tapped>,
}

/// Somebody tapped a button.
#[derive(Default)]
struct Tapped {
    id: String,
    from: Number,
    /// The command of the button.
    data: String,
    /// The message the button is below.
    message: Option<Written>,
}

#[derive(Default)]
struct Written {
    from: Number,
    chat: Number,
    text: String,
    /// What is written below a picture or a file.
    caption: String,
    document: Option<Document>,
}

/// A person or a chat.
#[derive(Default)]
struct Number {
    id: i64,
}

#[derive(Default)]
struct Document {
    file_id: String,
    file_name: String,
    file_size: i64,
}

#[derive(Default)]
struct Stored {
    file_path: String,
}

dcd_compat::json_fields!(Update {
    update_id,
    message,
    callback_query
});
dcd_compat::json_fields!(Tapped {
    id,
    from,
    data,
    message
});
dcd_compat::json_fields!(Written {
    from,
    chat,
    text,
    caption,
    document
});
dcd_compat::json_fields!(Number { id });
dcd_compat::json_fields!(Document {
    file_id,
    file_name,
    file_size
});
dcd_compat::json_fields!(Stored { file_path });

/// The bot of a channel.
struct Bot {
    notifications: Notifications,
    channel: Channel,
    config: Config,
    /// The owner of the channel is an administrator.
    admin: bool,
}

/// What asks for the messages of each channel, by its id. All of it ends when
/// this is dropped.
#[derive(Default)]
struct Listeners {
    running: JoinSet<()>,
    by_channel: HashMap<String, AbortHandle>,
}

impl Listeners {
    /// Ends those that are no longer wanted and starts those that are missing.
    fn follow(&mut self, notifications: &Notifications, channels: Vec<Channel>) {
        let ids = channels.into_iter().filter(Channel::is_listening);
        let ids: HashSet<String> = ids.map(|channel| channel.id).collect();
        self.by_channel.retain(|id, listener| {
            let stays = ids.contains(id) && !listener.is_finished();
            if !stays {
                listener.abort();
            }
            stays
        });
        for id in ids {
            let listener = notifications.clone().listen(id.clone());
            let start = || self.running.spawn(listener);
            self.by_channel.entry(id).or_insert_with(start);
        }
    }
}

impl Notifications {
    /// Hears what is written to the bots of all channels that take commands.
    pub(crate) async fn listen_to_chats(&self) {
        let mut listeners = Listeners::default();
        loop {
            match self.channels().await {
                Ok(channels) => listeners.follow(self, channels),
                Err(error) => {
                    log!("notify: telegram: {error}");
                    self.sleep(FIRST_PAUSE).await;
                    continue;
                }
            }
            select! {
                () = self.0.changed.notified() => {}
                // Its channel may have been switched on again meanwhile
                Some(_) = listeners.running.join_next() => {}
            }
        }
    }

    /// Hears what is written to one bot, until its channel wants to know no more.
    pub(crate) async fn listen(self, id: String) {
        let mut pause = FIRST_PAUSE;
        let mut offset = 0;
        loop {
            match self.hear(&id, &mut offset).await {
                Ok(true) => pause = FIRST_PAUSE,
                Ok(false) => return,
                Err(why) => {
                    log!("notify: telegram {id}: {why}");
                    self.sleep(pause).await;
                    if pause < LONGEST_PAUSE {
                        pause *= 2;
                    }
                }
            }
        }
    }

    /// Waits for updates once and does what they say. `offset` is the first one
    /// to ask for. The answer is whether the channel still listens.
    pub(crate) async fn hear(&self, id: &str, offset: &mut i64) -> Result<bool, Trouble> {
        let channel = self.channel(id).await?;
        let Some(channel) = channel.filter(Channel::is_listening) else {
            return Ok(false);
        };
        let bot = Bot {
            config: self.config(&channel).await?,
            admin: self.0.qts.is_admin(&channel.owner),
            notifications: self.clone(),
            channel,
        };
        *offset = bot.channel.offset().max(*offset);
        let updates = bot.updates(*offset).await.map_err(|failure| failure.text)?;
        let after = updates
            .iter()
            .map(|update| update.update_id.saturating_add(1));
        if let Some(after) = after.max() {
            *offset = after.max(*offset);
            // What was begun is done to its end when the channel changes
            tokio::spawn(Arc::new(bot).answer_all(updates, *offset)).await??;
        }
        Ok(true)
    }
}

impl Bot {
    async fn call(&self, method: &str, body: &Value) -> Result<Any, Failure> {
        let notifications = &self.notifications;
        notifications
            .call_telegram(&self.config, self.admin, method, body, PATIENCE)
            .await
    }

    /// What was written since. It takes as long as it takes until somebody
    /// writes, up to a minute.
    async fn updates(&self, offset: i64) -> Result<Vec<Update>, Failure> {
        let body = json!({
            "offset": offset,
            "timeout": WAITS,
            "allowed_updates": ["message", "callback_query"],
        });
        let result = self
            .notifications
            .call_telegram(&self.config, self.admin, "getUpdates", &body, LONG_PATIENCE)
            .await?;
        telegram::read(&result)
    }

    /// Does what was written, and then notes that nobody has to ask for it again.
    async fn answer_all(self: Arc<Self>, updates: Vec<Update>, offset: i64) -> Result<(), Error> {
        for update in updates {
            let bot = self.clone();
            // One that breaks does not end the others
            let _ = tokio::spawn(async move { bot.answer(update).await }).await;
        }
        let _changes = self.notifications.0.changes.lock().await;
        let mut batch = Batch::new();
        batch.set_channel_state(&self.channel.id, state_with(offset));
        self.notifications.0.store.write(batch).await?;
        Ok(())
    }

    async fn answer(&self, update: Update) {
        if let Some(tapped) = update.callback_query {
            self.answer_tap(tapped).await;
        } else if let Some(written) = update.message {
            self.answer_message(written).await;
        }
    }

    async fn answer_tap(&self, tapped: Tapped) {
        // The button stops waiting
        let body = json!({ "callback_query_id": tapped.id });
        let _ = self.call("answerCallbackQuery", &body).await;
        if let Some(message) = tapped.message {
            let user = tapped.from.id.to_string();
            self.obey(&user, message.chat.id, &tapped.data).await;
        }
    }

    async fn answer_message(&self, written: Written) {
        let (user, chat) = (written.from.id.to_string(), written.chat.id);
        let document = written.document.unwrap_or_default();
        if lower(&document.file_name).ends_with(".torrent") {
            let reply = self.add_torrent(&user, &document).await;
            self.say(chat, &reply, &[]).await;
            return;
        }
        let text = match written.text {
            text if text.is_empty() => written.caption,
            text => text,
        };
        if !text.is_empty() {
            self.obey(&user, chat, &text).await;
        }
    }

    /// Does what a command says, and answers.
    async fn obey(&self, user: &str, chat: i64, command: &str) {
        let reply = self.writer(user).run(command).await;
        self.say(chat, &reply.reply, &reply.buttons).await;
    }

    async fn say(&self, chat: i64, text: &str, buttons: &[Button]) {
        let body = text_message(&chat.to_string(), text, buttons);
        // Whoever wrote sees that there is no answer, and can write again
        let _ = self.call("sendMessage", &body).await;
    }

    fn writer<'a>(&'a self, user: &'a str) -> Writer<'a> {
        Writer {
            notifications: &self.notifications,
            channel: &self.channel,
            kind: "tg",
            user,
        }
    }

    /// Adds a torrent somebody sent as a file. The answer is for them.
    async fn add_torrent(&self, user: &str, document: &Document) -> String {
        let writer = self.writer(user);
        let Some(by) = writer.account().await else {
            return writer.stranger().await;
        };
        let language = writer.language(Some(by.user())).await;
        if !by.can(Scope::TasksAdd) || !by.may_add_from("torrent") {
            return text(language, "You may not add torrents.", &[]);
        }
        if document.file_size > i64::from(LARGEST_TORRENT) {
            return text(language, "The torrent file is too large.", &[]);
        }
        let data = match self.fetch(&document.file_id).await {
            Ok(Some(data)) => data,
            Ok(None) => return text(language, "Could not download the file", &[]),
            Err(failure) => {
                let why = translate(language, &failure.text);
                return text(language, "Could not get the file: {0}", &[&why]);
            }
        };
        self.notifications.add_file(language, &by, data).await
    }

    /// The contents of a file. An error is what Telegram says about it.
    async fn fetch(&self, id: &str) -> Result<Option<Vec<u8>>, Failure> {
        let result = self.call("getFile", &json!({ "file_id": id })).await?;
        let stored: Stored = telegram::read(&result)?;
        let base = &self.notifications.0.places.telegram;
        let token = self.config.get("bot_token");
        let path = escape(&stored.file_path, Part::Path);
        let outgoing = Outgoing::new(Method::GET, format!("{base}/file/bot{token}/{path}"));
        let client = &self.notifications.0.client;
        let answer = client.ask(
            &outgoing,
            self.admin,
            LONG_PATIENCE,
            u64::from(LARGEST_TORRENT),
        );
        Ok(answer.await.ok().map(|answer| answer.body))
    }
}
