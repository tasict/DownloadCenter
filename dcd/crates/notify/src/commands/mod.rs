//! The commands of chats. Programs send them too, without a chat.

mod add;
mod control;
pub(crate) mod list;
mod status;

use std::sync::Arc;

use dcd_auth::{Principal, Scope};
use dcd_core::Task;
use dcd_i18n::{Language, text};
use serde::Serialize;

use crate::Notifications;
use crate::message::Button;

/// The lines of the help, each a text of its own.
const HELP: [&str; 8] = [
    "Commands you can use:",
    "/list [downloading|done|error] List tasks",
    "/add <URL or magnet link> Add downloads (several lines allowed)",
    "/pause <number|all>, /resume <number|all>, /retry <number> Pause, resume, retry",
    "/del <number> Remove from the list (the files are kept)",
    "/speed Current speed, /disk Free space",
    "/limit <2M|500K|off> Download speed limit, /sched on|off Schedule on or off",
    "/help This help",
];

/// The answer to a command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Reply {
    pub ok: bool,
    pub reply: String,
    /// The task it is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskReference>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<Button>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TaskReference {
    pub id: String,
    pub name: String,
    /// `None` when it is gone already.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<&'static str>,
}

/// Somebody who writes, and the place where they do.
struct Talk<'a> {
    notifications: &'a Notifications,
    language: Language,
    by: &'a Principal,
    /// The numbers of the last list count only there.
    place: &'a str,
}

#[derive(Clone, Copy)]
enum Word {
    Help,
    List,
    Add,
    Pause,
    Resume,
    Retry,
    Delete,
    Speed,
    Disk,
    Limit,
    Schedule,
    Link,
}

impl Reply {
    pub(crate) fn yes(reply: String) -> Reply {
        Reply {
            ok: true,
            ..Reply::no(reply)
        }
    }

    pub(crate) fn no(reply: String) -> Reply {
        Reply {
            ok: false,
            reply,
            task: None,
            buttons: Vec::new(),
        }
    }

    fn about(self, task: &Task) -> Reply {
        let task = TaskReference {
            id: task.hash.clone(),
            name: task.name.clone(),
            state: Some(task.state.name()),
        };
        Reply {
            task: Some(task),
            ..self
        }
    }

    fn with_button(self, button: Button) -> Reply {
        Reply {
            buttons: vec![button],
            ..self
        }
    }
}

impl Word {
    fn parse(word: &str) -> Option<Word> {
        Some(match word {
            "/help" | "/start" => Word::Help,
            "/list" => Word::List,
            "/add" => Word::Add,
            "/pause" => Word::Pause,
            "/resume" => Word::Resume,
            "/retry" => Word::Retry,
            "/del" | "/delete" | "/rm" => Word::Delete,
            "/speed" => Word::Speed,
            "/disk" => Word::Disk,
            "/limit" => Word::Limit,
            "/sched" => Word::Schedule,
            "/link" => Word::Link,
            _ => return None,
        })
    }

    /// The name it is counted by.
    fn counter(self) -> &'static str {
        match self {
            Word::Help => "chat_help",
            Word::List => "chat_list",
            Word::Add => "chat_add",
            Word::Pause => "chat_pause",
            Word::Resume => "chat_resume",
            Word::Retry => "chat_retry",
            Word::Delete => "chat_del",
            Word::Speed => "chat_speed",
            Word::Disk => "chat_disk",
            Word::Limit => "chat_limit",
            Word::Schedule => "chat_sched",
            Word::Link => "chat_link",
        }
    }

    /// What it takes to use it.
    fn scope(self) -> Option<Scope> {
        match self {
            Word::Help | Word::Link => None,
            Word::List => Some(Scope::TasksRead),
            Word::Add => Some(Scope::TasksAdd),
            Word::Pause | Word::Resume | Word::Retry => Some(Scope::TasksControl),
            Word::Delete => Some(Scope::TasksRemove),
            Word::Speed | Word::Disk => Some(Scope::StatsRead),
            Word::Limit | Word::Schedule => Some(Scope::SettingsWrite),
        }
    }
}

/// The command, and what stands behind it.
fn split(message: &str) -> (String, String) {
    let (command, rest) = message.split_once(' ').unwrap_or((message, ""));
    let (command, rest) = match command.split_once('\n') {
        Some((command, line)) => (command, format!("{line} {rest}")),
        None => (command, rest.to_owned()),
    };
    // Telegram can put the name of the bot behind it
    let command = match command.split_once('@') {
        Some((command, _)) if !command.is_empty() => command,
        _ => command,
    };
    (command.to_lowercase(), rest.trim().to_owned())
}

impl Notifications {
    /// Does what a program says for its account. `language` is that of the
    /// request, if it names one.
    pub async fn command(
        &self,
        by: &Principal,
        language: Option<Language>,
        message: &str,
    ) -> Reply {
        let language = match language {
            Some(language) => language,
            None => self.language_of(by.user()).await,
        };
        let place = match by.token() {
            Some(token) => format!("tok:{}", token.id),
            None => format!("user:{}", by.user()),
        };
        self.obey(language, by, &place, message).await
    }

    /// Does what somebody writes, with their rights.
    pub(crate) async fn obey(
        &self,
        language: Language,
        by: &Principal,
        place: &str,
        message: &str,
    ) -> Reply {
        let talk = Talk {
            notifications: self,
            language,
            by,
            place,
        };
        let message = message.trim();
        if message.is_empty() {
            return Reply::no(talk.help());
        }
        let (command, mut rest) = split(message);
        let mut word = Word::parse(&command);
        // A link alone is to be added
        if !command.starts_with('/') && add::links(message).next().is_some() {
            (word, rest) = (Some(Word::Add), message.to_owned());
        }
        (self.0.count)(word.map_or("chat_unknown", Word::counter));
        let Some(word) = word else {
            return Reply::no(talk.say("Unknown command. Send /help to see the commands."));
        };
        if let Some(scope) = word.scope().filter(|scope| !by.can(*scope)) {
            return Reply::no(talk.fill(
                "You do not have permission for this command (it needs {0}).",
                &[scope.name()],
            ));
        }
        talk.run(word, &rest).await
    }
}

impl Talk<'_> {
    async fn run(&self, word: Word, rest: &str) -> Reply {
        match word {
            Word::Help => Reply::yes(self.help()),
            Word::List => self.list(rest),
            Word::Add => self.add(rest).await,
            Word::Pause => self.control(control::Control::Pause, rest).await,
            Word::Resume => self.control(control::Control::Resume, rest).await,
            Word::Retry => self.control(control::Control::Retry, rest).await,
            Word::Delete => self.delete(rest).await,
            Word::Speed => self.speed(),
            Word::Disk => self.disk().await,
            Word::Limit => self.limit(rest).await,
            Word::Schedule => self.schedule(rest).await,
            Word::Link => Reply::no(self.say("This account is already linked.")),
        }
    }

    fn help(&self) -> String {
        HELP.map(|line| self.say(line)).join("\n")
    }

    fn say(&self, key: &str) -> String {
        text(self.language, key, &[])
    }

    fn fill(&self, key: &str, arguments: &[&str]) -> String {
        text(self.language, key, arguments)
    }

    /// The tasks they may see, in the order of the queue.
    fn tasks(&self) -> Vec<Arc<Task>> {
        let mut tasks = self.notifications.0.tasks.list();
        tasks.retain(|task| self.by.sees_owner(&task.owner));
        tasks
    }
}
