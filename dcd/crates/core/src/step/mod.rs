//! The state machine: what a task becomes when something happens to it, and
//! what has to be done about it. The documentation of the crate describes how
//! it is driven.

mod commands;
mod entry;
mod moving;
mod removal;
mod report;

use std::collections::BTreeMap;
use std::sync::Arc;

use dcd_engine::{self as engine, Caps, Status, Tracker};
use dcd_net::Proxies;
use dcd_store::FileRow;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::event::Notice;
use crate::health::Limits;
use crate::plan::Decision;
use crate::state::{Clock, Failure, Grant, Kind, Late, Link, Mover, State, Ticket};
use crate::task::{Removal, Task};
use crate::watch::NoSearch;

/// Something a task has to deal with.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A user wants something.
    Command(Command),
    /// The time of its pause is over ([`Plan::wakes`](crate::Plan::wakes)).
    Wake,
    Decided(Decision),
    /// Time has passed ([`Task::due_in`]), or the context is another one.
    Due,
    /// The volume its data goes to is nearly full.
    LowSpace,
    /// The settings changed; `seeding`: those about the end of seeding did.
    Settings {
        seeding: bool,
    },
    /// Its unfinished data is where the engine must not go on with it: the
    /// engine drops it, and the job that prepares its folder moves the data.
    Relocate,
    /// The status of an engine. Of the requests about this task, all up to
    /// `seen` had been carried out when it was taken, and none after it.
    Report {
        seen: Ticket,
        status: Box<Status>,
    },
    /// What the trackers say, asked for because of [`Task::wants_trackers`].
    Trackers(Vec<Tracker>),
    /// The connection to its engine is lost, and every open request with it.
    Down,
    /// Its engine is connected, and this is what it knows of the task. Every
    /// task gets it, removed ones too.
    Up(Option<Box<Status>>),
    /// The result of a request or a job.
    Done {
        ticket: Ticket,
        outcome: Outcome,
    },
}

/// What a user can ask for. Whether the user may is decided before.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// `minutes`: goes on by itself after that time (0: it does not).
    Pause {
        minutes: i64,
        by: String,
    },
    /// Also tries a failed task again.
    Resume {
        by: String,
    },
    Retry,
    Remove {
        delete_data: bool,
    },
    /// Bring a removed task back, within a minute.
    Undo,
    /// New priorities by the index of the file, 0 to skip it. `files` is the
    /// list as it is stored, for a task whose engine has not named them yet.
    SetFiles {
        priorities: BTreeMap<i64, i64>,
        files: Arc<[FileRow]>,
    },
    /// Bytes per second, 0 for no limit.
    SetLimits {
        down: i64,
        up: i64,
    },
    SetSequential(bool),
    /// `completed`, `seeded` or empty.
    SetAutoRemove(String),
    /// `auto`, `none` or the id of a proxy.
    SetProxy(String),
    SkipCertificateCheck(bool),
    /// `public` is the public list, when it was asked for. `guard`: whoever
    /// chose the others must not reach the NAS itself.
    AddTrackers {
        manual: Vec<String>,
        public: Vec<String>,
        guard: bool,
    },
    /// The same torrent was added again, with these trackers.
    Merge {
        source: String,
        trackers: Vec<String>,
        guard: bool,
    },
    /// Go on with another torrent that has the same content.
    SwitchSource {
        from: String,
        to: String,
    },
    FindPeers,
    /// The place in the queue ([`rearrange`](crate::rearrange)).
    SetPosition(i64),
}

/// What became of a request to the engine or of a [`Job`].
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// `false` only for a search for peers that was not made, because one is
    /// connected.
    Engine(Result<bool, engine::Error>),
    /// The error is the text for the user, as for the others.
    Resolved(Result<Resolved, String>),
    Prepared(Result<Places, Unprepared>),
    Added(Result<Joined, engine::Error>),
    /// Why nothing is taken over is for the log of the daemon.
    TakenOver(Result<TakenOver, String>),
    HandedOver(Result<HandedOver, NotHandedOver>),
    /// The path of the (first) file at its destination.
    FilesMoved(Result<String, MoveError>),
    CleanedUp,
}

/// Where a file-hosting link leads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    pub url: String,
    pub headers: Vec<String>,
    /// 0 when it does not expire.
    pub expires_at: i64,
    /// A web page instead of a file is an error.
    pub no_pages: bool,
    /// The account that was used, if any.
    pub account: String,
}

/// Where the data of a task is and goes. A job that prepares its folder may
/// change this, for example when it moves the data of an older version.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    pub temp_dir: String,
    pub move_dir: String,
    pub work_dir: String,
    pub data_path: String,
    pub root: String,
    pub adopt_from: String,
    /// The data has to be checked.
    pub check: bool,
    /// There is data at the destination that the private folder lacks: it has to
    /// be taken over first ([`Job::TakeOver`]). Not a part of the task.
    pub take_over: bool,
}

/// Why there is no folder to work in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unprepared {
    /// The folder of the official package that an imported task continues in is
    /// not there, though its volume is: it had only waited there. The task then
    /// gets a private folder like any other, and is prepared once more.
    NoOfficialFolder,
    /// The text for the user.
    Other(String),
}

/// A task the engine took.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Joined {
    pub added: engine::Added,
    /// The name of the engine.
    pub engine: String,
    /// The proxy it was added with, as a URL; empty for none.
    pub proxy: String,
    pub guard: bool,
}

/// What the engine goes on with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakenOver {
    /// The private folder had it already.
    Kept,
    /// Files at the destination got a name in the private folder.
    New,
}

/// The data of a torrent is at its destination.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HandedOver {
    /// The top folder, or the only file.
    pub path: String,
    /// The name of that, if it is not the torrent's own.
    pub root: String,
    /// What the private folder is called now that the data is only seeded from
    /// there.
    pub seed: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotHandedOver {
    /// The destination is on another volume: the data has to be brought there
    /// first, which [`Job::Prepare`] does.
    OtherVolume,
    /// The text for the user.
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MoveError {
    /// There is nothing to move, and nothing at the destination either.
    pub missing: bool,
    pub text: String,
}

/// Work that takes time. It is done with the task as the step left it that
/// started the job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    /// Look up the address behind its file-hosting link, through the proxy it
    /// will be downloaded with. This is the only job that can still be under
    /// way when the task starts another: nobody waits for it then, and it may
    /// be cancelled.
    Resolve,
    /// Make or check its folder. Also moves there what an older version keeps
    /// elsewhere, and gives up [`Options::root`](crate::Options::root) when no
    /// data has that name.
    Prepare,
    /// Have the engine add it, paused. Everything the engine has to know is in
    /// the task, its `.torrent` file and the settings.
    Add,
    /// Find out what of the data at the destination is the torrent's, and give
    /// it a second name in the private folder. It can take hours, and can be
    /// cancelled ([`Action::Cancel`]).
    TakeOver,
    /// Give the data in the private folder a second name at its destination.
    /// What was handed over or taken over before is joined by the files that
    /// were chosen since. `was_begun`: it may be, in part, by a version before
    /// 2.0, which wrote nothing down.
    HandOver { was_begun: bool },
    /// Move the files from `move_src` to `move_dst` and give them to their
    /// owner. When there are none left but the data is at the destination, that
    /// was done before.
    MoveFiles,
    /// Delete what a removed task leaves behind: always what is unfinished, and
    /// the data too when [`Options::data_deleted`](crate::Options::data_deleted)
    /// says so.
    CleanUp,
}

/// Something small to do, about which nobody needs to hear again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tidy {
    /// Delete this private folder, which the data has left.
    LeaveTemp(String),
    /// Delete the part files that older versions left in these folders.
    PartFiles(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Engine {
        ticket: Ticket,
        reference: String,
        command: engine::Command,
    },
    Start {
        ticket: Ticket,
        job: Job,
    },
    /// Nobody waits for that job any more.
    Cancel(Ticket),
    Tidy(Tidy),
}

/// When the row of the task is stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Save {
    /// When [`Written::due`](crate::Written::due) says so.
    #[default]
    Later,
    Now,
    /// Now, and nothing is done before it is stored.
    First,
}

/// What a step asks for. The records and the row are one batch for the store.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Effects {
    /// Lines for the log of the task.
    pub log: Vec<String>,
    pub notices: Vec<Notice>,
    /// The list of files, in place of the stored one.
    pub files: Option<Arc<[FileRow]>>,
    pub save: Save,
    /// In their order.
    pub actions: Vec<Action>,
}

/// What to tell the user.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Done,
    /// The engine has the last word: whoever asked gets the outcome of this
    /// ticket.
    Asked(Ticket),
    NoSearch(NoSearch),
    /// So many trackers were new, and some of the public list were.
    Trackers {
        added: i64,
        public: bool,
    },
}

/// What a step needs to know besides the task.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
    pub clock: Clock,
    /// The first ticket that is free.
    pub ticket: Ticket,
    /// What its engine can do; `None` while it is not connected.
    pub engine: Option<Caps>,
    /// The owner is an administrator.
    pub admin: bool,
    pub proxies: &'a Proxies,
    pub health: Limits,
    /// When seeding ends: the ratio, and the time in minutes.
    pub seeding: (f64, i64),
    /// The trackers in its `.torrent` file, and whether that says it is
    /// private. Nothing for a magnet link: it names its own.
    pub trackers: &'a [String],
    pub private: bool,
}

/// What came of an event.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub task: Task,
    pub effects: Effects,
    /// Only a [`Command`] can be refused. It changes nothing then, but there can
    /// be effects all the same: what was due anyway.
    pub answer: Result<Answer, Error>,
    /// The first ticket that is free now.
    pub ticket: Ticket,
}

/// What `task` becomes when `event` happens.
pub fn step(task: Task, event: Event, context: &Context<'_>) -> Step {
    let mut turn = Turn {
        task,
        effects: Effects::default(),
        next: context.ticket,
        context,
    };
    let answer = turn.take(event);
    turn.settle();
    turn.finish(answer)
}

/// What becomes of a task whose step panicked: it fails, and nothing else is
/// done about it.
pub(crate) fn broken(task: Task, context: &Context<'_>) -> Step {
    let mut turn = Turn {
        task,
        effects: Effects::default(),
        next: context.ticket,
        context,
    };
    if !matches!(turn.task.state, State::Failed(_)) {
        turn.fail("internal", INTERNAL);
    }
    let answer = Err(Error::Other(INTERNAL.to_owned()));
    turn.finish(answer)
}

/// The failure of a task that is not to blame.
pub(crate) const INTERNAL: &str = "The download stopped because of an internal error";

/// A step under way.
struct Turn<'a> {
    task: Task,
    effects: Effects,
    next: Ticket,
    context: &'a Context<'a>,
}

impl Turn<'_> {
    fn take(&mut self, event: Event) -> Result<Answer, Error> {
        match event {
            Event::Command(command) => return self.command(command),
            // A removed task only waits until it is gone
            _ if self.task.is_removed() && !self.concerns_removal(&event) => {}
            Event::Wake => self.wake(),
            Event::Decided(decision) => self.decided(decision),
            Event::Due => {}
            Event::LowSpace => self.low_space(),
            Event::Settings { seeding } => self.settings_changed(seeding),
            Event::Relocate => {
                self.task.options.check |= self.is_torrent() && self.task.done > 0;
                self.renew();
            }
            Event::Report { seen, status } => self.report(seen, &status),
            Event::Trackers(trackers) => self.sum_up_trackers(&trackers),
            Event::Down => self.engine_lost(),
            Event::Up(status) => self.engine_back(status.as_deref()),
            Event::Done { ticket, outcome } => self.done(ticket, outcome),
        }
        Ok(Answer::Done)
    }

    fn done(&mut self, ticket: Ticket, outcome: Outcome) {
        match outcome {
            Outcome::Engine(result) => self.answered(ticket, result),
            Outcome::Resolved(result) => self.resolved(ticket, result),
            Outcome::Prepared(result) => self.prepared(ticket, result),
            Outcome::Added(result) => self.added(ticket, result),
            Outcome::TakenOver(result) => self.taken_over(ticket, result),
            Outcome::HandedOver(result) => self.given(ticket, result),
            Outcome::FilesMoved(result) => self.files_moved(ticket, result),
            Outcome::CleanedUp => self.cleaned_up(ticket),
        }
    }

    /// Asks for whatever is missing between what the task is and what it should
    /// be. It runs at the end of every step, so that nothing depends on having
    /// seen a particular event.
    fn settle(&mut self) {
        self.leave_when_time_comes();
        if self.task.is_removed() || self.task.is_restoring() {
            return self.settle_removal();
        }
        if self.task.state == State::Done {
            return self.leave();
        }
        match &self.task.link {
            Link::Out if matches!(self.task.state, State::Moving(Mover::Files(_))) => {
                self.start_moving_files();
            }
            Link::Out => self.enter(false),
            Link::In(_) => self.steer(),
            Link::Resolving(_) | Link::Adding(_) | Link::Lost(_) | Link::Leaving(_) => {}
        }
    }

    fn finish(mut self, answer: Result<Answer, Error>) -> Step {
        let Effects {
            log,
            notices,
            files,
            save,
            actions,
        } = &mut self.effects;
        // An event is only sent together with the change it is about
        if !(log.is_empty() && notices.is_empty() && files.is_none()) {
            *save = (*save).max(Save::Now);
        }
        // A removal is owed from now on, whatever happens to the engine
        let owes = |action: &Action| {
            let Action::Engine { command, .. } = action else {
                return false;
            };
            command.is_removal()
        };
        if actions.iter().any(owes) {
            *save = (*save).max(Save::Now);
        }
        self.task.options.untold = self.task.link.has_untold();
        self.task.options.follows = self.task.late != Late::None;
        self.task.options.wanted = self.task.expected.map_or(0, |(wanted, _)| wanted);
        self.task.options.cleanup = self.task.is_removed() && self.task.removal != Removal::Gone;
        Step {
            task: self.task,
            effects: self.effects,
            answer,
            ticket: self.next,
        }
    }

    fn now(&self) -> i64 {
        self.context.clock.unix
    }

    fn steady(&self) -> i64 {
        self.context.clock.steady
    }

    fn ticket(&mut self) -> Ticket {
        let ticket = self.next;
        self.next = Ticket(ticket.0 + 1);
        ticket
    }

    fn save(&mut self, save: Save) {
        self.effects.save = self.effects.save.max(save);
    }

    /// Adds a line to the log of the task, unless it says again what it said in
    /// the last ten minutes.
    fn log(&mut self, line: impl Into<String>) {
        let line = line.into();
        let now = self.now();
        let last = self.task.last_line.as_ref();
        if last.is_some_and(|(text, at)| *text == line && now - at < 600) {
            return;
        }
        self.task.last_line = Some((line.clone(), now));
        self.effects.log.push(line);
    }

    fn publish(&mut self, notice: Notice) {
        self.effects.notices.push(notice);
    }

    fn start(&mut self, job: Job) -> Ticket {
        let ticket = self.ticket();
        self.effects.actions.push(Action::Start { ticket, job });
        ticket
    }

    fn tidy(&mut self, tidy: Tidy) {
        self.effects.actions.push(Action::Tidy(tidy));
    }

    /// Asks the engine for something, by its name for the task.
    fn ask(&mut self, reference: String, command: engine::Command) -> Ticket {
        let ticket = self.ticket();
        self.effects.actions.push(Action::Engine {
            ticket,
            reference,
            command,
        });
        ticket
    }

    fn no_rates(&mut self) {
        self.task.live.down_rate = 0;
        self.task.live.up_rate = 0;
    }

    /// The task cannot go on without the user.
    fn fail(&mut self, code: impl Into<String>, message: impl Into<String>) {
        let failure = Failure {
            code: code.into(),
            message: message.into(),
        };
        self.no_rates();
        self.log(format!("Error: {}", failure.message));
        self.publish(Notice::Failed {
            code: failure.code.clone(),
            message: failure.message.clone(),
        });
        self.task.failed_at = self.task.down_total;
        self.task.state = State::Failed(failure);
    }

    /// Whether the scheduler or the user keeps it from running.
    fn is_held(&self) -> bool {
        self.task.user_paused || matches!(self.task.grant, Some(Grant::Hold(_)))
    }

    fn is_torrent(&self) -> bool {
        self.task.kind == Kind::Bt
    }

    /// The proxy its download goes through, as the settings are now.
    fn proxy(&self) -> Result<Option<String>, Error> {
        let Context { proxies, admin, .. } = self.context;
        let link = self.task.proxy_link().as_bytes();
        let profile = proxies.choose(&self.task.options.proxy, link, *admin)?;
        profile.map(proxy_url).transpose()
    }
}

/// The URL of a proxy for the engine, with its login.
pub fn proxy_url(profile: &dcd_net::Profile) -> Result<String, Error> {
    let dcd_net::Profile {
        kind,
        host,
        port,
        user,
        password,
        ..
    } = profile;
    let proxy = dcd_net::Proxy::new(*kind, host, *port, user, password);
    // Never a direct connection in its place
    proxy
        .map(|proxy| proxy.url())
        .map_err(|error| Error::Other(error.to_string()))
}
