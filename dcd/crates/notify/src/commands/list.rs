//! What there is, and which task somebody means.

use std::sync::Arc;

use dcd_core::{State, Task};
use dcd_i18n::{Language, text, translate};

use super::{Reply, Talk};
use crate::format::{duration, speed};
use crate::lock;

/// How many tasks a list shows.
const SHOWN: usize = 30;
/// How long the numbers of a list count, in seconds.
const LIFETIME: i64 = 10 * 60;
/// So much of an id is enough to name a task. What is shorter is a number of
/// the list.
const PREFIX: usize = 4;

/// The tasks somebody was told the numbers of.
pub struct Listed {
    ids: Vec<String>,
    until: i64,
}

impl Talk<'_> {
    pub fn list(&self, filter: &str) -> Reply {
        let mut tasks = self.tasks();
        tasks.retain(|task| is_wanted(&task.state, filter));
        if tasks.is_empty() {
            return Reply::yes(self.say("No matching tasks."));
        }
        let mut lines = Vec::new();
        for (index, task) in tasks.iter().take(SHOWN).enumerate() {
            let progress = progress(self.language, task);
            lines.push(format!("{}. {} — {progress}", index + 1, task.name));
        }
        if tasks.len() > SHOWN {
            let more = (tasks.len() - SHOWN).to_string();
            lines.push(self.fill("…and {0} more tasks", &[&more]));
        }
        let ids = tasks.iter().take(SHOWN).map(|task| task.hash.clone());
        self.remember(ids.collect());
        Reply::yes(lines.join("\n").trim().to_owned())
    }

    fn remember(&self, ids: Vec<String>) {
        let now = self.notifications.now();
        let mut lists = lock(&self.notifications.0.lists);
        lists.retain(|_, list| list.until >= now);
        let until = now + LIFETIME;
        lists.insert(self.place.to_owned(), Listed { ids, until });
    }

    /// The task with that number in the last list, or with an id that starts
    /// like that. The error is the text for whoever asks.
    pub fn find(&self, which: &str) -> Result<Arc<Task>, String> {
        let found = if which.is_empty() {
            Err("Give a task number (list them with /list first)")
        } else if let Some(number) = which.parse().ok().filter(|_| which.len() < PREFIX) {
            self.by_number(number)
        } else {
            self.by_id(&which.to_lowercase())
        };
        found.map_err(|why| self.say(why))
    }

    fn by_number(&self, number: i64) -> Result<Arc<Task>, &'static str> {
        let id = {
            let lists = lock(&self.notifications.0.lists);
            let list = lists.get(self.place);
            let list = list.filter(|list| list.until >= self.notifications.now());
            let list = list.ok_or("The numbers have expired; send /list again")?;
            let index = usize::try_from(number).ok().and_then(|n| n.checked_sub(1));
            let id = index.and_then(|index| list.ids.get(index));
            id.ok_or("There is no such number")?.clone()
        };
        let task = self.tasks().into_iter().find(|task| task.hash == id);
        task.ok_or("This task is no longer on the list")
    }

    fn by_id(&self, start: &str) -> Result<Arc<Task>, &'static str> {
        let mut tasks = self.tasks();
        tasks.retain(|task| start.len() >= PREFIX && task.hash.starts_with(start));
        match tasks.pop() {
            None => Err("Task not found"),
            Some(task) if tasks.is_empty() => Ok(task),
            Some(_) => Err("More than one task matches; type a few more characters"),
        }
    }
}

/// The words are English and those of the versions before other languages.
fn is_wanted(state: &State, filter: &str) -> bool {
    match filter {
        "downloading" | "下載中" | "下载中" => {
            !matches!(state, State::Done | State::Failed(_) | State::Seeding)
        }
        "done" | "completed" | "已完成" | "完成" => {
            matches!(state, State::Done | State::Seeding)
        }
        "error" | "failed" | "錯誤" | "错误" => matches!(state, State::Failed(_)),
        _ => true,
    }
}

/// How far a task is.
pub fn progress(language: Language, task: &Task) -> String {
    let percent = format!("{:.0}%", task.progress());
    match &task.state {
        State::Downloading => {
            let line = format!("{percent} {}", speed(task.live.down_rate));
            match task.eta() {
                ..0 => line,
                left => {
                    let left = duration(language, left);
                    text(language, "{0}, {1} left", &[&line, &left])
                }
            }
        }
        State::Seeding => {
            let ratio = format!("{:.2}", task.ratio());
            let speed = speed(task.live.up_rate);
            text(language, "Seeding ↑{0}, ratio {1}", &[&speed, &ratio])
        }
        State::Failed(failure) => {
            let why = translate(language, &failure.message);
            text(language, "Error: {0}", &[&why])
        }
        State::Done => text(language, "Completed", &[]),
        state => {
            let state = if task.user_paused {
                &State::Paused
            } else {
                state
            };
            let name = text(language, state_name(state), &[]);
            if task.size > 0 {
                format!("{name} {percent}")
            } else {
                name
            }
        }
    }
}

fn state_name(state: &State) -> &'static str {
    match state {
        State::Queued => "Waiting",
        State::Metadata => "Fetching the file list",
        State::Downloading => "Downloading",
        State::Checking => "Checking",
        State::Paused => "Paused",
        State::Seeding => "Seeding",
        State::Moving(_) => "Moving",
        State::Done => "Completed",
        State::Failed(_) => "Error",
    }
}
