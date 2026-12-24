//! Where a task is in its life.

use std::fmt;

use dcd_engine::Command;

/// The kind of a task: which engine downloads it, and which queue and limits
/// count for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    #[default]
    Http,
    /// FTP, FTPS, SFTP and SCP.
    Ftp,
    /// Torrents and magnet links.
    Bt,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Http, Kind::Ftp, Kind::Bt];

    /// As it is stored and answered.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Http => "http",
            Kind::Ftp => "ftp",
            Kind::Bt => "bt",
        }
    }

    pub fn from_name(name: &str) -> Kind {
        match name {
            "bt" => Kind::Bt,
            "ftp" => Kind::Ftp,
            _ => Kind::Http,
        }
    }
}

/// The number of a request. Greater ones were made later. The answer to a
/// request, and the status of an engine, name it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticket(pub u64);

/// The state of a task. What belongs to one state only is part of it, so that
/// it cannot be left behind.
///
/// Three things are not part of it, because they exist beside every state: that
/// the user paused the task ([`Task::user_paused`]), how it stands with its engine
/// ([`Link`]) and what the scheduler decided ([`Grant`]). Why a task is queued
/// follows from them, see [`Task::waits_for`].
///
/// [`Task::user_paused`]: crate::Task::user_paused
/// [`Task::waits_for`]: crate::Task::waits_for
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Queued,
    /// Getting the file list of a magnet link.
    Metadata,
    Downloading,
    /// The data that is there is being checked.
    Checking,
    Paused,
    Seeding,
    Moving(Mover),
    Done,
    Failed(Failure),
}

/// How the data of a finished download gets to its destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mover {
    /// The files of a URL task, and torrents of 0.9.x, whose data moves when
    /// seeding ends.
    Files(FileMove),
    /// The data of a torrent, which its engine goes on seeding.
    Torrent(HandOver),
}

/// A move from [`Options::move_src`] to [`Options::move_dst`].
///
/// [`Options::move_src`]: crate::Options::move_src
/// [`Options::move_dst`]: crate::Options::move_dst
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileMove {
    /// `None` until it has begun.
    pub ticket: Option<Ticket>,
    pub cause: Cause,
}

/// Why files are moved, which decides what it means when there are none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Finished,
    /// The daemon ended while they were moved: they may have arrived.
    Interrupted,
    /// The user tries again what failed: without the files it is downloaded
    /// again.
    Retry,
}

/// How far a hand-over is. Its destination is
/// [`Options::move_dst`](crate::Options::move_dst).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HandOver {
    /// It begins when the engine has said that all of the data is there.
    #[default]
    Open,
    /// It is under way.
    Giving(Ticket),
}

/// Why a task failed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

impl State {
    /// The state as it is stored and answered. This is the only place that
    /// decides what the outside sees.
    pub fn name(&self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::Metadata => "metadata",
            State::Downloading => "downloading",
            State::Checking => "checking",
            State::Paused => "paused",
            State::Seeding => "seeding",
            State::Moving(_) => "moving",
            State::Done => "done",
            State::Failed(_) => "error",
        }
    }

    /// Whether the engine has nothing to do for it.
    pub fn is_over(&self) -> bool {
        matches!(self, State::Done | State::Failed(_))
    }

    /// Whether data is looked for or comes in.
    pub(crate) fn is_loading(&self) -> bool {
        matches!(self, State::Downloading | State::Metadata)
    }
}

/// How a task stands with its engine.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Link {
    /// The engine does not have it. It is added as soon as nothing speaks
    /// against it: the engine is connected, no retry is waited for, and the
    /// task is not over.
    #[default]
    Out,
    /// The address behind a file-hosting link is being looked up.
    Resolving(Ticket),
    Adding(Adding),
    In(Seat),
    /// The connection to the engine is lost. Whether it still has the task
    /// shows when it is back.
    Lost(Lost),
    /// The engine was asked to drop it. That is owed: it is asked again until
    /// it did, over restarts of either side. Only then is the task added again
    /// or its data deleted.
    Leaving(Leaving),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Leaving {
    pub ticket: Ticket,
    /// The engine's name for the task.
    pub reference: String,
    /// The task is to be added again, so the engine keeps what it has saved of
    /// it. Once that is no longer so, it is asked again.
    pub comes_back: bool,
}

/// A task on its way into the engine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adding {
    pub ticket: Ticket,
    pub phase: Phase,
    /// Settings that changed after the request was made; the engine gets them
    /// as soon as it has the task.
    pub(crate) later: Vec<Command>,
    /// Something changed that only a new request can carry.
    pub(crate) outdated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// Its folder is being prepared.
    #[default]
    Preparing,
    /// The engine was asked.
    Asked,
    /// The data that is at the destination already is being checked, which can
    /// take hours. The engine is asked after that. `check`: whether it has to look
    /// at the data anyway.
    TakingOver { check: bool },
}

/// A task the engine has.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seat {
    /// The engine's name for the task.
    pub reference: String,
    /// It runs, as far as is known: what the engine said, or was told since.
    pub running: bool,
    /// Whether it refuses the addresses of the NAS. `None`: nobody knows.
    pub(crate) guard: Option<bool>,
    /// The limits it was given, in bytes per second.
    pub(crate) limits: Option<(i64, i64)>,
    /// The last request that changes what its status means: an older status
    /// changes no state.
    pub(crate) settled: Ticket,
    /// The last request its last status knew of.
    pub(crate) seen: Ticket,
    /// The last requests to run or pause, and for limits.
    pub(crate) switched: Ticket,
    pub(crate) limited: Ticket,
    /// Something was refused: not again before that time of the steady clock.
    pub(crate) not_before: Option<i64>,
    /// Settings the engine has not confirmed. They are sent again when the
    /// connection was lost meanwhile.
    pub(crate) unconfirmed: Vec<(Ticket, Command)>,
    /// The engine is through with it, as far as its last status says.
    pub(crate) ended: Option<Ended>,
}

/// Files that were chosen after the data was handed over, or that it lacked when
/// it was taken over. They follow once all of them are there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Late {
    #[default]
    None,
    Awaited,
    /// They are being handed over. `more`: others were chosen since, and follow
    /// after that.
    Giving {
        ticket: Ticket,
        more: bool,
    },
}

/// Why an engine does nothing for a task any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// It has seeded enough.
    Complete,
    Error {
        code: String,
        message: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lost {
    pub reference: String,
    /// Settings it has not confirmed; it gets them again when it is back.
    pub(crate) later: Vec<Command>,
}

impl Link {
    /// Whether there are settings the engine has not confirmed.
    pub(crate) fn has_untold(&self) -> bool {
        // The guard is always told again
        let counts = |command: &Command| !matches!(command, Command::SetGuard(_));
        match self {
            Link::In(seat) => seat.unconfirmed.iter().any(|(_, command)| counts(command)),
            Link::Lost(lost) => lost.later.iter().any(counts),
            // Adding it tells everything
            Link::Out | Link::Resolving(_) | Link::Adding(_) | Link::Leaving(_) => false,
        }
    }
}

impl Seat {
    /// Whether what is known about the task is still what the engine would say.
    pub(crate) fn is_current(&self) -> bool {
        self.seen >= self.settled
    }
}

/// What the scheduler decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Grant {
    /// It runs. Without a slot when it takes none: a torrent without peers, a
    /// seed without uploads.
    Run {
        slot: bool,
    },
    Hold(Hold),
}

/// Why a task does not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hold {
    /// The user paused it.
    User,
    /// The timetable says so.
    Schedule,
    /// All slots for downloads of its kind are taken.
    Slot,
    /// All slots for seeding are taken.
    SeedSlot,
}

/// Why a queued task does not download yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// For a slot, or the scheduler has not looked at it yet.
    Slot,
    Schedule,
    /// For the next try, at that Unix time.
    Retry(i64),
    /// For the address behind a file-hosting link.
    Link,
    /// For the check of the data that is at the destination already.
    Adoption,
    /// For the engine: to be connected, to take or to drop the task.
    Engine,
    /// For the engine to say that it runs.
    Start,
}

/// Both clocks, in seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    /// Unix time: what is stored, and what other people's clocks show.
    pub unix: i64,
    /// Since some point in the past, and never set. A NAS may start in 1970 and
    /// learn the time later; no torrent went without peers for 50 years then.
    pub steady: i64,
}

impl fmt::Display for Ticket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}
