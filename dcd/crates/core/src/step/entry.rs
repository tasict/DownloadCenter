//! Into the engine and out of it, and what is said to it in between.

use std::mem;

use dcd_engine::{self as engine, Command, State as EngineState, Status};

use super::{
    Action, Job, Joined, NotHandedOver, Outcome, Places, Resolved, Save, TakenOver, Tidy, Turn,
    Unprepared,
};
use crate::state::{
    Adding, Cause, Grant, HandOver, Late, Leaving, Link, Lost, Mover, Phase, Seat, State, Ticket,
};
use crate::task::{Removal, Task, join};

/// What was refused is asked for again after that many seconds.
const AGAIN_AFTER: i64 = 1;
/// The longest a task waits that its engine takes and does not have then, in
/// seconds.
const LONGEST_WAIT: i64 = 60;
/// Once it had it that long, it begins with a short wait again.
const GOES_WELL_AFTER: i64 = 60;
/// A file-hosting link has to be good for that many more seconds.
const LINK_MARGIN: i64 = 120;

/// After files were chosen the engine takes a moment to count them, in seconds
/// at most.
pub(super) const COUNTS_WITHIN: i64 = 60;

impl Turn<'_> {
    /// Adds the task to its engine, if it has to be there and may. `resolved`:
    /// the address behind its link was looked up just now.
    pub(super) fn enter(&mut self, resolved: bool) {
        let enters = self.task.enters_in(self.context.clock) == Some(0);
        if !enters || self.context.engine.is_none() {
            return;
        }
        self.task.link = if !resolved && self.needs_address() {
            Link::Resolving(self.start(Job::Resolve))
        } else {
            Link::Adding(Adding {
                ticket: self.start(Job::Prepare),
                ..Adding::default()
            })
        };
    }

    fn needs_address(&self) -> bool {
        let options = &self.task.options;
        let expires = options.expires_at > 0 && options.expires_at < self.now() + LINK_MARGIN;
        !self.is_torrent() && !options.hoster.is_empty() && (options.direct.is_empty() || expires)
    }

    pub(super) fn resolved(&mut self, ticket: Ticket, result: Result<Resolved, String>) {
        if self.task.link != Link::Resolving(ticket) {
            return;
        }
        self.task.link = Link::Out;
        let found = match result {
            Ok(found) => found,
            Err(why) => return self.fail("hoster", why),
        };
        let options = &mut self.task.options;
        options.direct = found.url;
        options.direct_headers = found.headers;
        options.expires_at = found.expires_at;
        options.no_pages = found.no_pages;
        if !found.account.is_empty() {
            options.hoster_account = found.account;
        }
        // Even if it expires in a moment: looking it up again would give the
        // same, for ever
        self.enter(true);
    }

    pub(super) fn prepared(&mut self, ticket: Ticket, result: Result<Places, Unprepared>) {
        let Link::Adding(adding) = &mut self.task.link else {
            return;
        };
        if adding.ticket != ticket {
            return;
        }
        let mut places = match result {
            Ok(places) => places,
            Err(why) => {
                self.task.link = Link::Out;
                match why {
                    _ if self.task.is_removed() => {}
                    // A new folder is asked for as soon as this step ends
                    Unprepared::NoOfficialFolder if self.task.options.official => {
                        self.forget_official();
                    }
                    Unprepared::Other(why) if matches!(self.task.state, State::Moving(_)) => {
                        self.hand_over_failed(&why);
                    }
                    Unprepared::NoOfficialFolder => {
                        self.fail("add", "Cannot create temporary folder: it does not exist");
                    }
                    Unprepared::Other(why) => self.fail("add", why),
                }
                return;
            }
        };
        let takes_over = mem::take(&mut places.take_over);
        if self.task.places() != places {
            let had_some = match self.task.work_dir.as_str() {
                // Downloaded where it belongs, as versions up to 1.3 did. One that
                // is complete stays there
                "" => self.is_torrent() && self.task.done > 0 && self.task.finished_at == 0,
                _ => true,
            };
            let is_brought =
                had_some && self.task.work_dir != places.work_dir && !self.task.is_removed();
            let from = self.task.work_dir.clone();
            self.task.set_places(places);
            if matches!(self.task.state, State::Moving(_)) {
                // Complete, and now on the volume of its destination
                self.tidy(Tidy::LeaveTemp(from));
            } else if is_brought {
                self.log("Moved the partly downloaded files to a private temporary folder");
            }
            // The engine writes there next
            self.save(Save::First);
        }
        if self.task.is_removed() || self.context.engine.is_none() || self.task.state.is_over() {
            self.task.link = Link::Out;
            return;
        }
        if self.task.work_dir.is_empty() {
            // Of 0.9.x, and complete: it was seeded from where it is
            self.task.link = Link::Out;
            return self.not_added(engine::Error::FolderNotPrivate);
        }
        let (job, phase) = if takes_over {
            self.log("Checking the files already in the destination folder");
            // Should this end in the middle of it, nobody knows what is new
            let check = mem::replace(&mut self.task.options.check, true);
            self.save(Save::First);
            (Job::TakeOver, Phase::TakingOver { check })
        } else {
            (Job::Add, Phase::Asked)
        };
        self.go_on_adding(job, phase);
    }

    fn go_on_adding(&mut self, job: Job, phase: Phase) {
        let ticket = self.start(job);
        let (_, trackers) = self.task.given_trackers();
        if let Link::Adding(adding) = &mut self.task.link {
            (adding.ticket, adding.phase) = (ticket, phase);
            if phase == Phase::Asked && !trackers.is_empty() {
                // Before it runs
                let guard = true;
                adding.later.push(Command::AddTrackers { trackers, guard });
            }
        }
    }

    /// The daemon has looked at the data that is at the destination.
    pub(super) fn taken_over(&mut self, ticket: Ticket, result: Result<TakenOver, String>) {
        let check = match &self.task.link {
            Link::Adding(Adding {
                ticket: asked,
                phase: Phase::TakingOver { check },
                ..
            }) if *asked == ticket => *check,
            _ => return,
        };
        // New data is only looked at because it is there; what was handed over
        // once has nothing else to seed from
        if result.is_err() && !self.task.in_temp() {
            self.task.link = Link::Out;
            return self.not_added(engine::Error::FolderNotPrivate);
        }
        self.task.options.check = check || matches!(result, Ok(TakenOver::New));
        self.adopted(result.is_ok());
        if self.task.finished_at == 0 {
            self.task.awaits_more();
        }
        // The engine goes on from there next
        self.save(Save::First);
        if self.context.engine.is_none() || self.task.state.is_over() {
            self.task.link = Link::Out;
            return;
        }
        self.go_on_adding(Job::Add, Phase::Asked);
    }

    /// Nothing is left of what the official package had downloaded.
    fn forget_official(&mut self) {
        let task = &mut self.task;
        task.options.official = false;
        task.options.resume_file = String::new();
        task.work_dir = String::new();
        task.done = 0;
        self.save(Save::Now);
    }

    pub(super) fn added(&mut self, ticket: Ticket, result: Result<Joined, engine::Error>) {
        let adding = match &mut self.task.link {
            Link::Adding(adding) if adding.ticket == ticket => mem::take(adding),
            _ => return,
        };
        let Joined {
            added,
            engine,
            proxy,
            guard,
        } = match result {
            Ok(joined) => joined,
            Err(why) => {
                self.task.link = Link::Out;
                if !self.task.is_removed() && !adding.outdated {
                    self.not_added(why);
                }
                return;
            }
        };
        self.task.link = Link::In(Seat {
            reference: added.reference,
            guard: Some(guard),
            settled: ticket,
            ..Seat::default()
        });
        self.task.engine = engine;
        self.task.live.proxy = proxy;
        self.task.live.seen_at = None;
        // It may go on counting from what it had saved
        self.task.up_base = self.task.up_total.saturating_sub(added.uploaded);
        self.task.options.check = false;
        self.save(Save::Now);
        if self.task.is_removed() || adding.outdated {
            return self.let_go(!self.task.is_removed());
        }
        // First whom it may connect to, then with whom
        self.sync_guard();
        for command in adding.later {
            self.tell(command);
        }
    }

    /// Whether the data at the destination was taken over decides where the data
    /// of the task is.
    fn adopted(&mut self, took: bool) {
        let from = mem::take(&mut self.task.options.adopt_from);
        if !took {
            return;
        }
        self.task.options.adopted = true;
        if self.task.in_temp() {
            self.task.data_path = join(&from, &self.task.name);
            self.task.options.root = String::new();
            self.log("The files already in the destination folder are used");
        }
    }

    fn not_added(&mut self, why: engine::Error) {
        match why {
            // It says nothing about the task, which is added once the engine is
            // back
            engine::Error::Unreachable => self.enter_later(),
            engine::Error::FolderNotPrivate | engine::Error::Names
                if self.is_torrent() && self.task.finished_at > 0 && !self.task.in_temp() =>
            {
                // Handed over, and the engine does not have it any more. It
                // never works in the folder of a user, nor with other names
                // than the user's files have
                self.log("Seeding ended: the data is in its destination folder");
                if self.task.seeded_at == 0 {
                    self.task.seeded_at = self.now();
                }
                if self.task.work_dir.is_empty() {
                    let folder = self.task.save_dir().to_owned();
                    self.tidy(Tidy::PartFiles(vec![folder]));
                }
                self.seeding_ended();
                self.forget();
            }
            why => self.fail("add", why.to_string()),
        }
    }

    /// Has the engine drop the task. It is out only when the engine says so.
    pub(super) fn leave(&mut self) {
        self.let_go(false);
    }

    /// The same for a task that is added again, and goes on from where it is.
    pub(super) fn leave_for_now(&mut self) {
        self.let_go(true);
    }

    fn let_go(&mut self, comes_back: bool) {
        let reference = match mem::take(&mut self.task.link) {
            Link::In(seat) => seat.reference,
            Link::Lost(lost) => lost.reference,
            Link::Adding(adding) if matches!(adding.phase, Phase::TakingOver { .. }) => {
                // The check could take hours
                return self.effects.actions.push(Action::Cancel(adding.ticket));
            }
            Link::Out | Link::Resolving(_) => return,
            // It was to come back
            Link::Leaving(leaving) if leaving.comes_back && !comes_back => leaving.reference,
            link @ (Link::Adding(_) | Link::Leaving(_)) => {
                self.task.link = link;
                return;
            }
        };
        self.drop_from_engine(reference, comes_back);
        self.no_rates();
        self.task.live.seen_at = None;
        self.task.watch.interrupted();
        self.save(Save::Now);
    }

    /// Has the engine drop what it keeps of a torrent it does not run. It would
    /// go on from that if somebody added the torrent again.
    pub(super) fn forget(&mut self) {
        self.drop_from_engine(self.task.hash.clone(), false);
        self.save(Save::Now);
    }

    fn drop_from_engine(&mut self, reference: String, comes_back: bool) {
        let ticket = self.ask(reference.clone(), Command::Remove { comes_back });
        self.task.link = Link::Leaving(Leaving {
            ticket,
            reference,
            comes_back,
        });
    }

    /// Brings the engine in line with what was decided about the task.
    pub(super) fn steer(&mut self) {
        let steady = self.steady();
        let Link::In(seat) = &mut self.task.link else {
            return;
        };
        if seat.not_before.is_some_and(|at| at > steady) {
            return;
        }
        seat.not_before = None;
        let (running, limits, is_current) = (seat.running, seat.limits, seat.is_current());
        let has_ended = seat.ended.is_some();
        self.sync_guard();
        let run = match (&self.task.state, self.task.grant) {
            (State::Moving(Mover::Torrent(HandOver::Open)), _) => {
                // Not before it has said where the data is: that may have been
                // handed over already, with nobody there to hear of it
                if is_current {
                    self.give();
                }
                return;
            }
            // The engine goes on as it is while the data is handed over
            (State::Moving(_) | State::Done, _) => return,
            (State::Failed(_), _) => false,
            // It has seeded enough, which is dealt with when all has arrived
            _ if matches!(self.task.late, Late::Giving { .. }) && has_ended => return,
            _ if self.task.user_paused => false,
            (_, Some(Grant::Run { .. })) => true,
            (_, Some(Grant::Hold(_))) => false,
            // The scheduler has not looked at it yet
            (_, None) => return,
        };
        let share = self.task.limits;
        if run && limits != Some(share) {
            let command = Command::SetLimits {
                down: share.0,
                up: share.1,
            };
            if let Some(ticket) = self.request(command)
                && let Link::In(seat) = &mut self.task.link
            {
                seat.limits = Some(share);
                seat.limited = ticket;
            }
        }
        if run != running {
            let command = if run { Command::Resume } else { Command::Pause };
            if let Some(ticket) = self.request(command)
                && let Link::In(seat) = &mut self.task.link
            {
                seat.running = run;
                seat.switched = ticket;
                seat.settled = ticket;
            }
            if !run {
                self.no_rates();
            }
        }
    }

    /// Keeps the engine away from the addresses of the NAS when the owner is no
    /// administrator, or when others had a say in where it connects.
    pub(super) fn sync_guard(&mut self) {
        let wanted = self.task.is_guarded(self.context.admin);
        let able = self.context.engine.is_some_and(|caps| caps.peer_refresh);
        let current = match &self.task.link {
            Link::In(seat) => seat.guard,
            _ => return,
        };
        if !self.is_torrent() || !able || current == Some(wanted) {
            return;
        }
        self.tell(Command::SetGuard(wanted));
        if let Link::In(seat) = &mut self.task.link {
            seat.guard = Some(wanted);
        }
    }

    /// Asks the engine for something about this task, if it has it.
    pub(super) fn request(&mut self, command: Command) -> Option<Ticket> {
        let Link::In(seat) = &self.task.link else {
            return None;
        };
        let reference = seat.reference.clone();
        Some(self.ask(reference, command))
    }

    /// Tells the engine a setting of the task. If it cannot hear it now, it
    /// does later; if it does not have the task, adding it tells everything.
    pub(super) fn tell(&mut self, command: Command) -> Option<Ticket> {
        match &mut self.task.link {
            Link::In(_) => {
                let ticket = self.request(command.clone())?;
                let chooses = matches!(command, Command::SetFiles { .. });
                if let Link::In(seat) = &mut self.task.link {
                    seat.unconfirmed.push((ticket, command));
                    if chooses {
                        seat.settled = ticket;
                    }
                }
                if chooses && let Some((_, until)) = &mut self.task.expected {
                    // From when the engine hears of it, which may be now only
                    *until = self.context.clock.steady + COUNTS_WITHIN;
                }
                Some(ticket)
            }
            Link::Adding(adding) if adding.phase == Phase::Asked => {
                keep_latest(&mut adding.later, command);
                None
            }
            Link::Lost(lost) => {
                keep_latest(&mut lost.later, command);
                None
            }
            Link::Out | Link::Resolving(_) | Link::Adding(_) | Link::Leaving(_) => None,
        }
    }

    pub(super) fn answered(&mut self, ticket: Ticket, result: Result<bool, engine::Error>) {
        if matches!(&self.task.link, Link::Leaving(leaving) if leaving.ticket == ticket) {
            // Whatever it said: it does not have it any more
            self.task.link = Link::Out;
            if self.task.removal == Removal::Engine {
                self.clean_up();
            } else if self.task.state == State::Done && !self.task.is_removed() {
                self.leave_private_folder();
            }
            return;
        }
        let steady = self.steady();
        let looked = matches!(result, Ok(true));
        if let Some(line) = self.task.watch.searched(ticket, looked, steady) {
            if let Some(line) = line {
                self.log(line);
            }
            return;
        }
        let Link::In(seat) = &mut self.task.link else {
            return;
        };
        match result {
            Ok(_) => {
                seat.unconfirmed.retain(|(asked, _)| *asked != ticket);
                return;
            }
            // That it is lost comes next
            Err(engine::Error::Unreachable) => return,
            Err(engine::Error::NotFound) => {
                self.engine_forgot();
                return self.enter_later();
            }
            Err(_) => {}
        }
        let refused = seat
            .unconfirmed
            .iter()
            .position(|(asked, _)| *asked == ticket);
        if let Some(at) = refused {
            // The setting stays with the task, for the next time it is added
            let (_, command) = seat.unconfirmed.swap_remove(at);
            if !matches!(command, Command::SetGuard(_)) {
                return;
            }
            seat.guard = None;
        }
        if seat.switched == ticket {
            seat.running = !seat.running;
        }
        if seat.limited == ticket {
            seat.limits = None;
        }
        seat.not_before = Some(steady + AGAIN_AFTER);
    }

    /// The engine does not have the task although it should.
    fn engine_forgot(&mut self) {
        self.task.link = Link::Out;
        self.task.live.seen_at = None;
        self.no_rates();
        self.task.watch.interrupted();
    }

    /// The task is added again, but not at once: an engine that never has what it
    /// took must not keep everybody busy.
    fn enter_later(&mut self) {
        let now = self.steady();
        let wait = match self.task.turned_away {
            Some((at, wait)) if now - at <= GOES_WELL_AFTER => (2 * wait).min(LONGEST_WAIT),
            _ => AGAIN_AFTER,
        };
        self.task.quiet_until = Some(now + wait);
        self.task.turned_away = Some((now + wait, wait));
    }

    pub(super) fn engine_lost(&mut self) {
        self.task.link = match mem::take(&mut self.task.link) {
            Link::In(seat) => {
                self.no_rates();
                Link::Lost(Lost {
                    reference: seat.reference,
                    later: seat.unconfirmed.into_iter().fold(
                        Vec::new(),
                        |mut later, (_, command)| {
                            keep_latest(&mut later, command);
                            later
                        },
                    ),
                })
            }
            Link::Adding(adding) if adding.phase == Phase::Asked => {
                if self.task.is_removed() || adding.outdated {
                    // It may have it, and is not to
                    let comes_back = !self.task.is_removed();
                    self.drop_from_engine(self.task.hash.clone(), comes_back);
                    mem::take(&mut self.task.link)
                } else {
                    // Whether it has it is known when it is back
                    Link::Out
                }
            }
            link => link,
        };
        self.task.live.seen_at = None;
        self.task.watch.interrupted();
    }

    pub(super) fn engine_back(&mut self, status: Option<&Status>) {
        (self.task.quiet_until, self.task.turned_away) = (None, None);
        let lost = match &mut self.task.link {
            Link::Lost(lost) => mem::take(lost),
            Link::Out if status.is_some() => {
                // It was given the task, and nobody heard that it took it. It
                // may not be wanted there any more, or in another way: the
                // engine drops it, and gets it again if it has to
                let comes_back = !self.task.is_removed() && !self.task.state.is_over();
                self.drop_from_engine(self.task.hash.clone(), comes_back);
                return self.save(Save::Now);
            }
            _ => return,
        };
        let Some(status) = status else {
            return self.engine_forgot();
        };
        self.task.link = Link::In(Seat {
            reference: lost.reference,
            running: runs(status),
            ..Seat::default()
        });
        let seen = Ticket(self.context.ticket.0.saturating_sub(1));
        if let Some((_, until)) = &mut self.task.expected {
            *until = self.context.clock.steady + COUNTS_WITHIN;
        }
        // After a restart of the daemon the engine counts the upload from here
        let counted = self.task.up_total.saturating_sub(status.uploaded);
        self.task.up_base = self.task.up_base.max(counted);
        // First whom it may connect to, then with whom
        self.sync_guard();
        for command in lost.later {
            self.tell(match command {
                Command::SetGuard(_) => continue,
                Command::SetSeeding { .. } => {
                    let (ratio, minutes) = self.context.seeding;
                    Command::SetSeeding { ratio, minutes }
                }
                command => command,
            });
        }
        self.report(seen, status);
    }

    /// The daemon moves the data now.
    pub(super) fn move_out(&mut self, from: String, to: String, cause: Cause) {
        self.leave();
        self.task.options.move_src = from;
        self.task.options.move_dst = to;
        self.task.state = State::Moving(Mover::Files(crate::state::FileMove {
            ticket: None,
            cause,
        }));
        self.no_rates();
        self.save(Save::Now);
    }
}

/// Whether the engine works on it, or will by itself.
pub(super) fn runs(status: &Status) -> bool {
    matches!(status.state, EngineState::Active | EngineState::Waiting)
}

/// A later setting takes the place of an earlier one, except that trackers add
/// up.
fn keep_latest(later: &mut Vec<Command>, command: Command) {
    if !matches!(command, Command::AddTrackers { .. }) {
        later.retain(|other| mem::discriminant(other) != mem::discriminant(&command));
    }
    later.push(command);
}

impl Task {
    /// Where its data is and goes now: what [`Job::Prepare`] starts from.
    pub fn places(&self) -> Places {
        Places {
            temp_dir: self.temp_dir.clone(),
            move_dir: self.move_dir.clone(),
            work_dir: self.work_dir.clone(),
            data_path: self.data_path.clone(),
            root: self.options.root.clone(),
            adopt_from: self.options.adopt_from.clone(),
            check: self.options.check,
            take_over: false,
        }
    }

    fn set_places(&mut self, places: Places) {
        self.temp_dir = places.temp_dir;
        self.move_dir = places.move_dir;
        self.work_dir = places.work_dir;
        self.data_path = places.data_path;
        self.options.root = places.root;
        self.options.adopt_from = places.adopt_from;
        self.options.check = places.check;
    }
}

impl Outcome {
    /// The outcome of a job that ended without one, because it panicked or was
    /// cancelled.
    pub fn failed(job: &Job, why: &str) -> Outcome {
        let why = why.to_owned();
        match job {
            Job::Resolve => Outcome::Resolved(Err(why)),
            Job::Prepare => Outcome::Prepared(Err(Unprepared::Other(why))),
            Job::Add => Outcome::Added(Err(engine::Error::Other(why))),
            Job::TakeOver => Outcome::TakenOver(Err(why)),
            Job::HandOver { .. } => Outcome::HandedOver(Err(NotHandedOver::Failed(why))),
            Job::MoveFiles => Outcome::FilesMoved(Err(super::MoveError {
                missing: false,
                text: why,
            })),
            Job::CleanUp => Outcome::CleanedUp,
        }
    }
}
