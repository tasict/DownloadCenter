//! Tasks: the state machine, the coordinator that owns them, the scheduler
//! (queue, limits, timetable, seeding slots), staging and moving of files,
//! settings and events.
//!
//! State machine and scheduler are plain functions without I/O, and have no
//! clock of their own. Engines are handed in through the `engine` interface;
//! this crate names none of them.
//!
//! # How the coordinator drives them
//!
//! The coordinator is one task (of the runtime) that owns every [`Task`]. It
//! takes one message after the other: a request of a user, a status or an
//! answer of an engine, the result of background work, a timer. For each it
//!
//! 1. calls [`step`] for the task it is about, or for each task of an engine
//!    that was lost or came back, and keeps the task it gets;
//! 2. carries out the [`Effects`];
//! 3. calls [`plan`] when something changed that slots depend on. The tasks in
//!    [`Plan::wakes`] get [`Event::Wake`], then each task whose [`Decision`] is
//!    new gets [`Event::Decided`];
//! 4. sleeps until the next message, or until the earliest of [`Plan::next`],
//!    [`Task::due_in`] and [`Written::due`]. A task that is due gets
//!    [`Event::Due`]; right after the start that can be at once.
//!
//! It never waits for a disk, an engine or the network. Whatever takes time is
//! an action with a [`Ticket`], and its result comes back as an event that
//! names the ticket. A task remembers which ticket it waits for, so a result it
//! no longer wants changes nothing, and nothing is asked for twice. A task has
//! one [`Job`] at a time; only looking up a link can be overtaken.
//!
//! **What is stored.** The log lines, notices and files of one step and the row
//! of its task are one batch: an event is sent if and only if the change it
//! tells of is stored. [`Save`] says when. With [`Save::First`] the actions
//! wait until the batch is stored, and if it fails, they wait until it was
//! tried again; so nothing is moved or deleted before the database says so.
//! With [`Save::Now`] they need not wait for the batch. With
//! [`Save::Later`] there is no batch, and [`Written`] tells when the row is worth
//! writing. The actions of one task are carried out in their order.
//!
//! After a start the coordinator takes back what is in the list, and those
//! removed tasks of which something is still to be deleted
//! ([`Options::cleanup`]). The others are history.
//!
//! **What an engine owes.** Requests to one engine are carried out in the order
//! of their tickets, and each is answered once. An answer of
//! [`Unreachable`] means that the connection is lost: every open request is
//! void then, and the coordinator tells each task of that engine
//! ([`Event::Down`]). Once it is back, [`Event::Up`] says of each task, removed
//! ones too, what the engine has of it. An engine that has a task already
//! answers when it is added again like the first time.
//!
//! [`Remove`] is the exception. It is owed: the coordinator stores it in the
//! batch of the step that asks for it, repeats it until it is done, and only
//! then answers it and forgets it. When an engine is back, or the daemon has
//! started, what is owed comes first, before any [`Event::Up`]; after a start
//! [`Task::from_row`] gets the new ticket. What an engine has and no task
//! knows, the coordinator removes itself: the daemon may have ended between a
//! request and its answer.
//!
//! **What a status is worth.** It names the last request it knows of. A task
//! that was told something since lets an older status change its figures and
//! nothing else. Every task has a status at least once a minute, and one right
//! after it was added or told something. The first one names its files.
//!
//! **What makes a task go on** is not an event that must not be missed. Each
//! step ends by comparing what the task is with what it should be: not in the
//! engine but wanted there, running but not allowed to, done but still in the
//! engine, a hand-over nobody asked for. If something is missing and nothing is
//! under way, it is asked for now. `tests/random.rs` holds this against engines
//! that crash, refuse and answer late, and a daemon that ends at any moment.
//!
//! ## A torrent whose engine restarts while its data is handed over, and the user removes it
//!
//! 1. The engine reports the torrent complete. The task becomes `moving`
//!    ([`HandOver::Open`]), and a place for the data is looked for
//!    ([`Job::PrepareHandOver`]). `task.completed` is not sent yet.
//! 2. There is one. Where the data goes is stored first ([`Save::First`]), then
//!    the engine is asked to move it: [`HandOver::Asked`].
//! 3. The engine crashes: [`Event::Down`]. The link becomes [`Link::Lost`], the
//!    hand-over is open again, the rates are 0. The state stays `moving`.
//! 4. The user removes the task: refused with `task_moving`, as always while
//!    files move, for nobody can say where they are. Nothing changes.
//! 5. The engine is back and says where the data is ([`Event::Up`]). At the
//!    destination: the hand-over is over, and `task.completed` is sent, once.
//!    Still in the private folder: it is handed over again. The engine does not
//!    know the torrent: it is added again, and the first status says where the
//!    data is. It is never handed over on a guess, which would leave the user a
//!    second copy.
//! 6. The user removes the task again, now seeding. The row says so first, with
//!    `task.removed` ([`Save::First`]); then the engine is asked to drop it,
//!    and when it has, what is left is deleted ([`Job::CleanUp`]). If the
//!    engine crashes just now, the removal is owed, and the files go at once:
//!    nobody writes to them any more. A user who changes their mind within a
//!    minute gets the task back, and it is added again.
//!
//! ## A torrent whose engine only works in the folder it is given
//!
//! Such an engine ([`leaves_files`]) never touches the destination. The daemon
//! does it:
//!
//! 1. Something of that name is at the destination of a new torrent. Before the
//!    engine hears of it, the daemon compares it with the torrent
//!    ([`Job::TakeOver`]) and gives what is the torrent's a second name in the
//!    private folder. That can take hours: it has threads of its own, one for an
//!    account, and is given up ([`Action::Cancel`]) when nobody wants it. The row
//!    says before it begins that the engine has to check the data. An engine that
//!    is not root cannot write into a file of the user's that lacks something: it
//!    gets a copy, and what is new in that is written into the file at the
//!    hand-over.
//! 2. The engine reports the torrent complete, and goes on seeding. The task is
//!    `moving`; the row says so ([`Save::First`]), and only then the daemon gives
//!    every file its name at the destination ([`Job::HandOver`]:
//!    [`HandOver::Giving`]). What the engine says meanwhile is kept for later.
//! 3. The daemon ends in the middle of it. The row says that it had begun, so
//!    names that are there are its own; it goes on from there once the engine
//!    says again that all of it is there.
//! 4. On another volume no file can get a second name. The torrent leaves the
//!    engine, its private folder is made anew on that volume
//!    ([`Job::Prepare`]), the engine checks the copy, and 2 begins again.
//! 5. The user chooses more files. The task is `downloading` again, its data
//!    stays where it is, and what is new follows when it is complete; until then
//!    the seeding does not end, and the row says that something is to follow.
//!
//! ## A URL that fails, waits for its retry, and is paused, moved in the queue and resumed meanwhile
//!
//! 1. The engine reports a timeout. The task is `queued` with a time for the
//!    next try, and the engine is asked to drop it: [`Link::Leaving`], then
//!    [`Link::Out`]. [`Task::due_in`] tells the coordinator when to look again.
//! 2. The user pauses it: `paused`. The time and the number of tries stay.
//! 3. The user moves it to the top. That is its position and nothing else; it
//!    takes no slot from others, for it is not scheduled
//!    ([`Task::is_scheduled`]).
//! 4. The user resumes it: `queued` again, still waiting ([`Wait::Retry`]). It
//!    does not start earlier; the server that was busy gets its time. (Trying
//!    a *failed* task again starts at once.)
//! 5. The time has come: [`Event::Due`]. It is added, paused; the scheduler
//!    gives it the first slot, because it is at the top now; it runs. Had the
//!    user not resumed it, it would be in the engine too, but stay paused.
//! 6. A megabyte later the count of tries starts again from 0. If it fails
//!    before that, the next wait is twice as long, and after six tries the task
//!    fails.
//!
//! [`leaves_files`]: dcd_engine::Caps::leaves_files
//! [`Remove`]: dcd_engine::Command::Remove
//! [`Unreachable`]: dcd_engine::Error::Unreachable

#![forbid(unsafe_code)]

mod adding;
mod answer;
mod coordinator;
mod create;
mod error;
mod event;
mod failure;
mod files;
mod health;
mod memory;
mod names;
mod options;
mod plan;
mod priority;
mod queue;
mod rates;
mod request;
mod row;
mod selection;
mod settings;
mod state;
mod step;
mod task;
mod timetable;
mod trackers;
mod watch;
mod watches;
mod writes;

#[cfg(test)]
mod tests;

pub use adding::{
    AccountChoice, Added, Adder, Asked, Asking, Checked, Choices, Found, FoundLink, HosterLink,
    LinkOutcome, Links, Looked, PageError, Prober, Refused, Setup as AdderSetup, Ways, Who,
};
pub use answer::{ErrorAnswer, TaskAnswer, sort};
pub use coordinator::{
    EngineView, Events, Facts, FileWork, Handed, Handle, Held, Host, Journal, NewSource, NewTask,
    Notes, Page, Pulse, Resolving, SaveError, Setup, Sites, Snapshot, SystemClocks, Time, Torrents,
    Totals, TrackerInfo, Work,
};
pub use create::New;
pub use error::{Error, Way};
pub use event::{EventRecord, EventTask, Notice, Viewer, is_visible};
pub use failure::{describe, is_transient};
pub use files::{Files, Folder, FolderError, NotOpened, Shown, Start};
pub use health::{DhtReport, Health, HealthReport, Level, Limits, Reason, Seen, TrackerReport};
pub use memory::{MemoryProfile, total_mib};
pub use names::{clean_name, unique_name};
pub use options::Options;
pub use plan::{Carry, Decision, KindRules, Plan, Rules, in_order, plan};
pub use priority::{Candidate, Priorities, automatic, by_index, main_video};
pub use queue::{Moved, Near, Place, Positions, anchor, move_near, ranks, rearrange};
pub use rates::RateHistory;
pub use request::Inputs;
pub use selection::{Entry, missing, same_files, size, union, valid};
pub use settings::{
    DEFAULT_NO_PROXY, Days, KindSettings, Loaded, MergeError, Proxy, ProxyProfile, Schedule,
    Settings, Torrent,
};
pub use state::{
    Adding, Cause, Clock, Failure, FileMove, Grant, HandOver, Hold, Kind, Leaving, Link, Lost,
    Mover, Phase, Seat, State, Ticket, Wait,
};
pub use step::{
    Action, Answer, Command, Context, Effects, Event, Job, Joined, MoveError, Outcome, Places,
    Resolved, Save, Step, Tidy, Unprepared, proxy_url, step,
};
pub use task::{AutoRemove, Live, Removal, Task, diagnostic_code, group, is_certificate_failure};
pub use timetable::{Mode, Phase as TimetablePhase, Timetable};
pub use trackers::{TrackerState, TrackerSummary};
pub use watch::NoSearch;
pub use watches::{LowSpace, Presence, SpaceCheck};
pub use writes::Written;
