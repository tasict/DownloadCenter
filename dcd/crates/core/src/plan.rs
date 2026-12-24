//! The scheduler: who runs, and how fast.

use crate::event::Notice;
use crate::state::{Clock, Grant, Hold, Kind, Link, State};
use crate::task::Task;
use crate::timetable::{Mode, Phase};

/// A seed that uploads nothing for that many seconds goes on without a slot.
const IDLE_AFTER: i64 = 30 * 60;

/// Limits for the tasks of one kind together. 0 is no limit for a speed, in
/// KiB per second; the number of downloads is taken as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KindRules {
    pub downloads: i64,
    pub down: i64,
    pub up: i64,
    /// Instead, in the limited hours of the timetable.
    pub limited_down: i64,
    pub limited_up: i64,
}

/// What the scheduler goes by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    pub http: KindRules,
    pub ftp: KindRules,
    pub bt: KindRules,
    /// How many torrents seed at a time, 0 for all.
    pub seeding: i64,
    /// The upload limit of each torrent in KiB per second, 0 for none.
    pub torrent_up: i64,
}

impl Rules {
    fn of(&self, kind: Kind) -> &KindRules {
        match kind {
            Kind::Http => &self.http,
            Kind::Ftp => &self.ftp,
            Kind::Bt => &self.bt,
        }
    }
}

/// What the scheduler decided about a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    pub grant: Grant,
    /// Its part of the speed for downloading and uploading, in bytes per
    /// second (0: no limit). Without meaning for a task that is held.
    pub limits: (i64, i64),
}

impl Decision {
    /// The state it puts a task in.
    pub(crate) fn state_of(&self, task: &Task) -> State {
        match (self.grant, &task.state) {
            (Grant::Hold(Hold::User), _) => State::Paused,
            (_, State::Paused) if task.is_complete_torrent() => State::Seeding,
            (_, State::Paused) => State::Queued,
            (Grant::Hold(_), state) if state.is_loading() => State::Queued,
            (_, state) => state.clone(),
        }
    }
}

impl Task {
    /// Whether a decision is nothing new.
    pub fn follows(&self, decision: &Decision) -> bool {
        let same_limits =
            matches!(decision.grant, Grant::Hold(_)) || self.limits == decision.limits;
        self.grant == Some(decision.grant) && same_limits && decision.state_of(self) == self.state
    }
}

/// What the scheduler remembers from one run to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Carry {
    mode: Option<Mode>,
    /// Something was downloading.
    busy: bool,
}

impl Carry {
    /// Tells of the timetable after it was changed in the settings, so that the
    /// next run does not tell the same again.
    pub fn timetable_set(&mut self, mode: Mode) -> Notice {
        self.mode = Some(mode);
        Notice::ScheduleChanged {
            mode: mode.name(),
            by: "settings",
        }
    }
}

/// What the scheduler decided. The tasks are named by their place in the list
/// it was given.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// Tasks whose pause is over. They get [`Event::Wake`](crate::Event::Wake),
    /// before their decision.
    pub wakes: Vec<usize>,
    /// The decisions that are new.
    pub decisions: Vec<(usize, Decision)>,
    pub notices: Vec<Notice>,
    /// Nothing changes by itself for that many seconds; `None` for ever.
    pub next: Option<i64>,
    pub carry: Carry,
}

/// The slot a task gets for downloading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Holds,
    /// It goes on looking for peers and takes none.
    Free,
    None,
}

/// Gives the slots for downloads to the first tasks of each kind, in the order
/// of the list. This is the only place that knows who gets one: what a move in
/// the queue announces is what the scheduler does.
pub(crate) fn slots(order: &[&Task], mode: Mode, rules: &Rules, clock: Clock) -> Vec<Slot> {
    let mut left = [
        rules.http.downloads,
        rules.ftp.downloads,
        rules.bt.downloads,
    ];
    let slot = |task: &&Task| {
        if mode == Mode::Off || is_held(task, clock) || !wants_slot(task, clock) {
            return Slot::None;
        }
        if task.kind == Kind::Bt && task.watch.yields_at().is_some_and(|at| at <= clock.steady) {
            return Slot::Free;
        }
        let left = &mut left[task.kind as usize];
        if *left <= 0 {
            return Slot::None;
        }
        *left -= 1;
        Slot::Holds
    };
    order.iter().map(slot).collect()
}

fn wants_slot(task: &Task, clock: Clock) -> bool {
    task.is_scheduled(clock.unix) && resting(task) != State::Seeding
}

/// Whether the user paused it, and it is not time yet to go on.
fn is_held(task: &Task, clock: Clock) -> bool {
    task.user_paused && !is_waking(task, clock)
}

/// When its pause ends by itself. A removed task sleeps on, and wakes when it
/// is taken back.
fn wakes_at(task: &Task) -> Option<i64> {
    (task.wake_time > 0 && !task.is_removed()).then_some(task.wake_time)
}

fn is_waking(task: &Task, clock: Clock) -> bool {
    wakes_at(task).is_some_and(|at| at <= clock.unix)
}

/// The state without the pause.
fn resting(task: &Task) -> State {
    match task.state {
        State::Paused if task.is_complete_torrent() => State::Seeding,
        State::Paused => State::Queued,
        ref state => state.clone(),
    }
}

/// The order of the queue.
pub fn in_order<'a>(tasks: impl IntoIterator<Item = &'a Task>) -> Vec<&'a Task> {
    let mut tasks: Vec<&Task> = tasks.into_iter().collect();
    tasks.sort_by_key(|task| place(task));
    tasks
}

fn place(task: &Task) -> (i64, i64) {
    (task.position, task.created_at)
}

/// Decides who runs and how fast. `tasks` are all that are in the list, in any
/// order.
pub fn plan(tasks: &[&Task], phase: Phase, rules: &Rules, carry: Carry, clock: Clock) -> Plan {
    let mode = phase.mode;
    let mut out = Plan {
        carry: Carry {
            mode: Some(mode),
            busy: false,
        },
        ..Plan::default()
    };
    if carry.mode.is_some_and(|before| before != mode) {
        out.notices.push(Notice::ScheduleChanged {
            mode: mode.name(),
            by: "schedule",
        });
    }
    let mut next = Next::default();
    next.at(phase.next.map(|(at, _)| at - clock.unix));

    let mut places: Vec<usize> = (0..tasks.len()).collect();
    places.sort_by_key(|at| place(tasks[*at]));
    let order: Vec<&Task> = places.iter().map(|at| tasks[*at]).collect();
    let slots = slots(&order, mode, rules, clock);

    let mut grants = vec![None; order.len()];
    let mut seeding = 0;
    // Tasks that share the speed limits of their kind
    let mut down = [0; Kind::ALL.len()];
    let mut up = [0; Kind::ALL.len()];
    for ((task, slot), grant) in order.iter().zip(&slots).zip(&mut grants) {
        next.at(wakes_at(task).map(|at| at - clock.unix));
        let kind = task.kind as usize;
        let state = resting(task);
        if !task.is_scheduled(clock.unix) {
            up[kind] += i64::from(matches!(state, State::Seeding | State::Downloading));
            continue;
        }
        let decided = if is_held(task, clock) {
            Grant::Hold(Hold::User)
        } else if mode == Mode::Off {
            Grant::Hold(Hold::Schedule)
        } else if state == State::Seeding {
            seed(task, rules, clock, &mut seeding, &mut next)
        } else {
            match slot {
                Slot::Holds => Grant::Run { slot: true },
                Slot::Free => Grant::Run { slot: false },
                Slot::None => Grant::Hold(Hold::Slot),
            }
        };
        *grant = Some(decided);
        let uploads = match state {
            State::Seeding => decided != Grant::Hold(Hold::SeedSlot) && !is_held(task, clock),
            State::Downloading => matches!(decided, Grant::Run { .. }),
            _ => false,
        };
        up[kind] += i64::from(uploads);
        if state != State::Seeding && matches!(decided, Grant::Run { .. }) {
            // One that the engine is only about to get keeps the queue from being
            // idle, but nothing is downloading yet: it may turn out that its data
            // is there and has to be checked first
            out.carry.busy |= carry.busy || !matches!(task.link, Link::Adding(_));
            down[kind] += i64::from(*slot == Slot::Holds);
            if *slot == Slot::Holds {
                next.at(task.watch.yields_at().map(|at| at - clock.steady));
            }
        }
    }
    for ((at, task), grant) in places.iter().zip(&order).zip(grants) {
        if is_waking(task, clock) {
            out.wakes.push(*at);
        }
        let Some(grant) = grant else { continue };
        let kind = task.kind as usize;
        let limits = match grant {
            Grant::Run { .. } => limits(task, mode, rules, down[kind], up[kind]),
            Grant::Hold(_) => task.limits,
        };
        let decision = Decision { grant, limits };
        if !task.follows(&decision) {
            out.decisions.push((*at, decision));
        }
    }
    if carry.busy && !out.carry.busy {
        out.notices.push(Notice::QueueIdle);
    }
    out.next = next.0;
    out
}

/// Whether a complete torrent seeds now.
fn seed(task: &Task, rules: &Rules, clock: Clock, taken: &mut i64, next: &mut Next) -> Grant {
    if rules.seeding <= 0 {
        return Grant::Run { slot: false };
    }
    let idle_at = task
        .idle_since
        .map(|since| since + IDLE_AFTER - clock.steady);
    if idle_at.is_some_and(|seconds| seconds <= 0) {
        return Grant::Run { slot: false };
    }
    if *taken >= rules.seeding {
        return Grant::Hold(Hold::SeedSlot);
    }
    *taken += 1;
    next.at(idle_at);
    Grant::Run { slot: true }
}

/// The part of a task in the speed of its kind. The engines limit each task by
/// itself, so the limit is divided among those that run; what one does not use
/// is not given to the others.
fn limits(task: &Task, mode: Mode, rules: &Rules, down: i64, up: i64) -> (i64, i64) {
    let kind = rules.of(task.kind);
    let of_kind = |full: i64, limited: i64, tasks: i64| {
        let speed = if mode == Mode::Limited && limited > 0 {
            limited
        } else {
            full
        };
        if speed > 0 {
            speed.saturating_mul(1024) / tasks.max(1)
        } else {
            0
        }
    };
    let own = &task.options;
    let down = lower(of_kind(kind.down, kind.limited_down, down), own.max_down);
    let up = lower(of_kind(kind.up, kind.limited_up, up), own.max_up);
    let each = if task.kind == Kind::Bt {
        rules.torrent_up.saturating_mul(1024)
    } else {
        0
    };
    (down, lower(up, each))
}

/// The lower of two limits, of which 0 is none.
pub(crate) fn lower(a: i64, b: i64) -> i64 {
    match (a > 0, b > 0) {
        (true, true) => a.min(b),
        (false, true) => b,
        _ => a.max(0),
    }
}

/// The time until the first of several things, in seconds.
#[derive(Default)]
struct Next(Option<i64>);

impl Next {
    fn at(&mut self, seconds: Option<i64>) {
        if let Some(seconds) = seconds.filter(|seconds| *seconds > 0) {
            self.0 = Some(self.0.map_or(seconds, |before| before.min(seconds)));
        }
    }
}
