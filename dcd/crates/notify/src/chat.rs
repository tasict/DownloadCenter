//! Who writes in a chat, and what they may do.

use dcd_auth::Principal;
use dcd_i18n::{Language, text};
use dcd_logs::log;

use crate::Notifications;
use crate::channel::Channel;
use crate::commands::Reply;

const STRANGER: &str = "This chat account is not linked to Download Center yet. In Download Center, open Settings › Notifications & integrations, click “Link my account”, then send me /link and the 6-digit pairing code.";

/// Somebody who writes to a channel.
pub(crate) struct Writer<'a> {
    pub notifications: &'a Notifications,
    pub channel: &'a Channel,
    /// The service, in short.
    pub kind: &'static str,
    /// The account at the service.
    pub user: &'a str,
}

impl Writer<'_> {
    /// Does what a message says: anybody can link their account, everything else
    /// is done with the rights of the account it is linked to.
    pub async fn run(&self, message: &str) -> Reply {
        let message = message.trim();
        let (command, rest) = message.split_once(' ').unwrap_or((message, ""));
        // Telegram can put the name of the bot behind it
        let command = command.split('@').next().unwrap_or(command);
        if command.eq_ignore_ascii_case("/link") {
            return self.link(rest.trim()).await;
        }
        let Some(by) = self.account().await else {
            return Reply::no(self.stranger().await);
        };
        let language = self.language(Some(by.user())).await;
        let place = format!("{}:{}:{}", self.kind, self.channel.id, self.user);
        self.notifications
            .obey(language, &by, &place, message)
            .await
    }

    async fn link(&self, code: &str) -> Reply {
        const LINKED: &str = "Linked to the Download Center account {0}. Send /help to see the commands you can use.";
        const WRONG: &str =
            "The pairing code is wrong or has expired. Create a new one in Download Center.";
        let linked = self.notifications.link(&self.channel.id, self.user, code);
        let account = match linked.await {
            Ok(account) => account,
            Err(error) => {
                log!("notify: channel {}: {error}", self.channel.id);
                None
            }
        };
        let language = self.language(account.as_deref()).await;
        match account {
            Some(account) => Reply::yes(text(language, LINKED, &[&account])),
            None => Reply::no(text(language, WRONG, &[])),
        }
    }

    /// Who it is in Download Center, with the rights of now.
    pub async fn account(&self) -> Option<Principal> {
        self.notifications.linked(&self.channel.id, self.user).await
    }

    /// The answer to somebody whose account is not linked.
    pub async fn stranger(&self) -> String {
        text(self.language(None).await, STRANGER, &[])
    }

    /// The language of the channel, or else that of the account that writes, or
    /// that of the owner while nobody knows who writes.
    pub async fn language(&self, account: Option<&str>) -> Language {
        match (self.channel.own_language(), account) {
            (None, Some(account)) => self.notifications.language_of(account).await,
            _ => self.notifications.language(self.channel).await,
        }
    }
}
