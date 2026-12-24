//! Out of the list, and back into it.

use super::{Answer, Event, Job, Outcome, Save, Turn};
use crate::error::Error;
use crate::event::Notice;
use crate::state::{Kind, Link, Phase, State, Ticket};
use crate::task::{Removal, Task};

/// So long can a removed task be brought back, in seconds.
const UNDO_WITHIN: i64 = 60;

impl Turn<'_> {
    pub(super) fn remove(&mut self, delete_data: bool, auto: bool) -> Result<Answer, Error> {
        if matches!(self.task.state, State::Moving(_)) {
            return Err(Error::Moving);
        }
        self.task.removed_at = self.now();
        self.task.options.data_deleted = delete_data;
        if !self.task.is_restoring() {
            self.task.removal = Removal::Engine;
        }
        self.task.leaves_at = None;
        self.no_rates();
        self.publish(Notice::Removed {
            data_deleted: delete_data,
            auto,
        });
        self.save(Save::First);
        self.leave();
        if let Link::Resolving(_) = self.task.link {
            self.task.link = Link::Out;
        }
        Ok(Answer::Done)
    }

    pub(super) fn leave_when_time_comes(&mut self) {
        if self.task.leaves_at.is_some_and(|at| at <= self.steady()) {
            self.task.leaves_at = None;
            if !self.task.is_removed() {
                // Refused while its files move: it leaves when it is done
                let _ = self.remove(false, true);
            }
        }
    }

    /// Brings a task back that was removed a moment ago, with its data.
    pub(super) fn undo(&mut self) -> Result<Answer, Error> {
        let is_over = self.now() - self.task.removed_at > UNDO_WITHIN;
        if !self.task.is_removed() || self.task.options.data_deleted || is_over {
            return Err(Error::NotFound);
        }
        self.task.removed_at = 0;
        self.task.removal = match self.task.removal {
            // Its folder is still there
            Removal::None | Removal::Engine => {
                self.check_what_is_there();
                Removal::None
            }
            Removal::Files(ticket) | Removal::Undone(ticket) => {
                // Should the daemon end before it hears what is left
                self.check_what_is_there();
                Removal::Undone(ticket)
            }
            Removal::Gone => {
                self.start_over();
                Removal::None
            }
        };
        self.task.grant = None;
        self.save(Save::First);
        Ok(Answer::Done)
    }

    /// What was unfinished has been deleted.
    fn start_over(&mut self) {
        let task = &mut self.task;
        if task.state != State::Done && (task.kind != Kind::Bt || task.in_temp()) {
            task.done = 0;
            task.options.check = false;
        }
        self.check_what_is_there();
    }

    fn check_what_is_there(&mut self) {
        let task = &mut self.task;
        if task.state != State::Done && task.kind == Kind::Bt && task.done > 0 {
            task.options.check = true;
        }
    }

    /// Events a removed task still listens to.
    pub(super) fn concerns_removal(&self, event: &Event) -> bool {
        match event {
            Event::Due | Event::Down | Event::Up(_) => true,
            Event::Done { outcome, .. } => matches!(
                outcome,
                Outcome::Engine(_)
                    | Outcome::Prepared(_)
                    | Outcome::Added(_)
                    | Outcome::HandedOver(_)
                    | Outcome::CleanedUp
            ),
            _ => false,
        }
    }

    pub(super) fn settle_removal(&mut self) {
        if self.task.removal != Removal::Engine {
            return;
        }
        match &self.task.link {
            Link::Out if self.is_torrent() => self.forget(),
            Link::Out => return self.clean_up(),
            Link::Adding(adding) if adding.phase == Phase::Preparing => {}
            Link::In(_) | Link::Lost(_) | Link::Adding(_) | Link::Leaving(_) => self.leave(),
            Link::Resolving(_) => {
                self.task.link = Link::Out;
                return self.clean_up();
            }
        }
        // Without a connection there is hardly an engine that writes there. It is
        // told to drop the task when it is back
        if matches!(self.task.link, Link::Leaving(_)) && self.context.engine.is_none() {
            self.clean_up();
        }
    }

    /// Nobody writes to its folders any more.
    pub(super) fn clean_up(&mut self) {
        self.task.removal = Removal::Files(self.start(Job::CleanUp));
        self.save(Save::First);
    }

    pub(super) fn cleaned_up(&mut self, ticket: Ticket) {
        if self.task.removal == Removal::Files(ticket) {
            self.task.removal = Removal::Gone;
        } else if self.task.removal == Removal::Undone(ticket) {
            if self.task.is_removed() {
                // Once more, and this time its data may have to go as well
                self.task.removal = Removal::Engine;
                return;
            }
            self.task.removal = Removal::None;
            self.start_over();
            self.save(Save::Now);
        }
    }
}

impl Task {
    /// Brought back while what it left behind is being deleted.
    pub(super) fn is_restoring(&self) -> bool {
        matches!(self.removal, Removal::Undone(_))
    }
}
