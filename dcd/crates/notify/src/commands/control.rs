//! Pauses, resumes, retries and removes tasks.

use dcd_core::{Asking, Command, Error, State, Task};
use dcd_i18n::translate;

use super::{Reply, Talk};
use crate::message::button;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Control {
    Pause,
    Resume,
    Retry,
}

impl Control {
    fn command(self) -> Command {
        let by = "chat".to_owned();
        match self {
            Control::Pause => Command::Pause { minutes: 0, by },
            Control::Resume => Command::Resume { by },
            Control::Retry => Command::Retry,
        }
    }

    /// Whether it changes anything about a task when it is meant for all.
    fn is_for(self, task: &Task) -> bool {
        let is_moving_or_done = matches!(task.state, State::Done | State::Moving(_));
        let is_failed = matches!(task.state, State::Failed(_));
        !is_moving_or_done
            && match self {
                Control::Pause => !task.user_paused,
                Control::Resume | Control::Retry => task.user_paused || is_failed,
            }
    }
}

impl Talk<'_> {
    pub async fn control(&self, control: Control, which: &str) -> Reply {
        if which.eq_ignore_ascii_case("all") {
            return match control {
                Control::Pause => self.control_all(control, "Paused {0} tasks").await,
                Control::Resume => self.control_all(control, "Resumed {0} tasks").await,
                Control::Retry => Reply::no(self.say("/retry needs one task number.")),
            };
        }
        let task = match self.find(which) {
            Ok(task) => task,
            Err(why) => return Reply::no(why),
        };
        if let Err(error) = self.command(&task, control.command()).await {
            return self.failed(&error);
        }
        let done = match control {
            Control::Pause => "Paused: {0}",
            Control::Resume => "Resumed: {0}",
            Control::Retry => "Retried: {0}",
        };
        let (label, back) = match control {
            Control::Pause => ("Resume", "/resume"),
            Control::Resume | Control::Retry => ("Pause", "/pause"),
        };
        Reply::yes(self.fill(done, &[&task.name]))
            .about(&task)
            .with_button(button(self.language, label, back, &task.hash))
    }

    async fn control_all(&self, control: Control, done: &str) -> Reply {
        let tasks = self.tasks();
        let tasks = tasks.iter().filter(|task| control.is_for(task));
        // All are asked before the first answer is waited for
        let answers = tasks.map(|task| self.command(task, control.command()));
        let mut count = 0;
        for answer in Vec::from_iter(answers) {
            count += u32::from(answer.await.is_ok());
        }
        Reply::yes(self.fill(done, &[&count.to_string()]))
    }

    /// Removes a task from the list, but only when it is asked to twice.
    pub async fn delete(&self, rest: &str) -> Reply {
        let mut words = rest.split_whitespace();
        let Some(which) = words.next() else {
            return Reply::no(self.say("Usage: /del <number>"));
        };
        let task = match self.find(which) {
            Ok(task) => task,
            Err(why) => return Reply::no(why),
        };
        let is_sure = words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("confirm"));
        if !is_sure {
            return self.ask_to_confirm(&task, which);
        }
        let remove = Command::Remove { delete_data: false };
        if let Err(error) = self.command(&task, remove).await {
            return self.failed(&error);
        }
        const REMOVED: &str = "Removed from the list: {0} (the files are kept)";
        Reply::yes(self.fill(REMOVED, &[&task.name]))
    }

    fn ask_to_confirm(&self, task: &Task, which: &str) -> Reply {
        const QUESTION: &str =
            "Remove “{0}” from the list? The files are kept. To confirm, send {1}";
        let command = format!("/del {which} confirm");
        // The number may be another task by the time it is tapped, the id not
        let mut confirm = button(self.language, "Confirm removal", "/del", &task.hash);
        confirm.command.push_str(" confirm");
        Reply::yes(self.fill(QUESTION, &[&task.name, &command]))
            .about(task)
            .with_button(confirm)
    }

    fn command(&self, task: &Task, command: Command) -> Asking<()> {
        self.notifications.0.tasks.command(&task.hash, command)
    }

    pub fn failed(&self, error: &Error) -> Reply {
        let why = translate(self.language, &error.to_string()).into_owned();
        Reply::no(self.fill("Failed: {0}", &[&why]))
    }
}
