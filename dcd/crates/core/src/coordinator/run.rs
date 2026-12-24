//! The loop.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dcd_engine::Error as EngineError;
use dcd_logs::log;
use dcd_net::{Net, Proxies};
use dcd_store::Store;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, watch};

use super::engines::{Engines, Which};
use super::entry::{Entry, Key};
use super::handle::{Beat, Reply};
use super::jobs::Jobs;
use super::records::{Record, Saver};
use super::routines::Routines;
use super::snapshot::{Listed, Snapshot};
use super::time::Time;
use super::torrents::Torrents;
use super::{FileWork, Host, Message, Sites};
use crate::error::Error;
use crate::event::local_time;
use crate::health::Limits;
use crate::memory::MemoryProfile;
use crate::plan::{Carry, Plan, plan};
use crate::rates::RateHistory;
use crate::settings::Settings;
use crate::state::{Clock, Ticket};
use crate::step::{Answer, Event};
use crate::task::Task;
use crate::timetable::Phase;
use crate::watch::NoSearch;
use crate::writes::Written;

/// So many messages at most are taken before readers see what came of them.
const ROUND: usize = 256;
/// A moment that was reckoned by the clock on the wall is looked at again after
/// that many seconds, because somebody may set the clock.
const CLOCK_MAY_CHANGE: i64 = 60;
/// Local time is reckoned anew after that many seconds.
const ZONE_MAY_CHANGE: i64 = 3600;
/// A decision can lead to the next one. If it goes on like that, others get
/// their turn first.
const PLANS: usize = 4;

pub(super) struct Coordinator {
    pub store: Store,
    pub time: Arc<dyn Time>,
    pub host: Arc<dyn Host>,
    pub sites: Arc<dyn Sites>,
    pub files: Arc<dyn FileWork>,
    pub torrents: Arc<Torrents>,
    pub memory: MemoryProfile,
    pub dev: bool,
    pub ticks: bool,

    pub config: Config,
    pub net: Net,
    pub entries: BTreeMap<Key, Entry>,
    /// The tasks of the list, by their id.
    pub listed: BTreeMap<String, Key>,
    pub engines: Engines,
    pub saver: Saver,
    pub jobs: Jobs,
    /// For checks of data that is at its destination already. They can take
    /// hours, and nothing else waits for them.
    pub taking_over: Jobs,
    /// So many pieces of work are under way.
    pub working: usize,
    pub routines: Routines,

    pub clock: Clock,
    pub next_ticket: Ticket,
    pub next_key: Key,
    /// Readers have to see something new.
    pub has_changed: bool,
    pub has_to_plan: bool,
    pub schedule: Scheduler,
    pub rates: Arc<RateHistory>,

    pub inbox: UnboundedSender<Message>,
    pub snapshot: watch::Sender<Arc<Snapshot>>,
    pub beat: Arc<Beat>,
    /// Given when readers can see what they tell.
    pub replies: Vec<Box<dyn FnOnce() + Send>>,
    /// Who waits for the answer of an engine.
    pub asking: BTreeMap<Ticket, Asking>,
    /// Who waits for a removed task to be gone.
    pub awaited: Vec<(Key, Reply<()>)>,
    /// For the work on files, when the daemon stops.
    pub stop: Arc<AtomicBool>,
    pub stopping: Option<oneshot::Sender<()>>,
}

/// The settings, and what follows from them.
pub(super) struct Config {
    pub settings: Arc<Settings>,
    /// The passwords of the proxies.
    pub passwords: BTreeMap<String, String>,
    pub proxies: Arc<Proxies>,
    pub health: Limits,
    pub seeding: (f64, i64),
}

impl Config {
    pub fn new(settings: Settings, passwords: BTreeMap<String, String>) -> Config {
        let password = |id: &str| passwords.get(id).cloned().unwrap_or_default();
        Config {
            proxies: Arc::new(settings.proxies(password)),
            health: settings.health_limits(),
            seeding: settings.seeding(),
            settings: Arc::new(settings),
            passwords,
        }
    }

    pub fn engine(&self, memory: MemoryProfile) -> dcd_engine::Global {
        let password = |id: &str| self.passwords.get(id).cloned().unwrap_or_default();
        self.settings.engine(memory, password)
    }
}

/// What the scheduler goes by, from one time to the next.
#[derive(Default)]
pub(super) struct Scheduler {
    pub carry: Carry,
    /// What the timetable says, and when that was reckoned (Unix time).
    phase: Option<(i64, Phase)>,
    /// What the snapshot says.
    shown: Phase,
    /// When it has to look again, by the steady clock.
    next: Option<i64>,
}

impl Scheduler {
    /// The timetable was changed, or the clock.
    pub fn forget_phase(&mut self) {
        self.phase = None;
    }

    pub fn phase(&mut self, settings: &Settings, clock: Clock) -> Phase {
        let now = clock.unix;
        let is_current = |(at, phase): &(i64, Phase)| {
            (*at..at.saturating_add(ZONE_MAY_CHANGE)).contains(&now)
                && phase.next.is_none_or(|(next, _)| now < next)
        };
        if let Some((_, phase)) = self.phase.filter(is_current) {
            return phase;
        }
        let offset = |unix| i64::from(local_time(unix).offset);
        let phase = settings.timetable().phase(now, offset);
        self.phase = Some((now, phase));
        phase
    }
}

/// Somebody waits for the answer of an engine.
pub(super) struct Asking {
    pub which: Which,
    pub is_search: bool,
    pub reply: Reply<Result<Answer, Error>>,
}

impl Coordinator {
    pub async fn run(mut self, mut messages: UnboundedReceiver<Message>) {
        let mut round = Vec::new();
        loop {
            let due = self.due();
            self.beat.sleeps_until(due);
            #[cfg(test)]
            {
                let is_idle = messages.is_empty() && self.is_idle();
                self.beat.is_idle.store(is_idle, Ordering::Relaxed);
            }
            let time = self.time.clone();
            let is_due = async {
                match due {
                    Some(at) => time.reach(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = messages.recv_many(&mut round, ROUND) => {}
                () = is_due => {}
            }
            self.look_at_clocks();
            self.beat.begins(self.clock);
            for message in round.drain(..) {
                self.take(message);
            }
            self.do_what_is_due();
            self.decide();
            self.tell_who_waits();
            let has_stopped = self.has_stopped();
            self.store();
            self.publish();
            for reply in self.replies.drain(..) {
                reply();
            }
            if has_stopped {
                return;
            }
        }
    }

    #[cfg(test)]
    fn is_idle(&self) -> bool {
        let waits = |due| due > self.clock.steady;
        self.working == 0 && (self.saver.is_idle() || self.saver.due().is_some_and(waits))
    }

    fn look_at_clocks(&mut self) {
        let before = self.clock;
        self.clock = self.time.now();
        let apart = |clock: Clock| clock.unix - clock.steady;
        if (apart(self.clock) - apart(before)).abs() > 2 {
            log!("the clock was set");
            self.schedule.forget_phase();
            self.has_to_plan = true;
            for key in Vec::from_iter(self.entries.keys().copied()) {
                self.guard(key, |this| this.look_at_clock(key));
            }
        }
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Said(which, said) => self.heard(which, said),
            Message::Done(key, ticket, outcome) => {
                let _ = self.done(key, ticket, outcome);
            }
            Message::Worked(key, result) => {
                if let Some((ticket, outcome)) = result {
                    let _ = self.done(key, ticket, outcome);
                }
                self.has_worked(key);
            }
            Message::Built(key, ticket, request) => self.send_request(key, ticket, request),
            Message::Tidied(key, tidy) => self.tidied(key, &tidy),
            Message::Learned(key, facts) => self.learn(key, facts),
            Message::Misplaced(key) => {
                let _ = self.step(key, Event::Relocate);
            }
            Message::Written(result) => {
                self.saver.written(result, self.clock.steady);
                self.act_on_stored();
            }
            Message::Space(free) => self.space_measured(&free),
            // Without it nothing goes on, and what it was asked for is lost. The
            // next start knows everything
            Message::Fallen => panic!("the line to an engine is broken"),
            Message::Ended => self.working -= 1,
            Message::Ask(ask) => self.asked(ask),
        }
    }

    fn tell_who_waits(&mut self) {
        let entries = &self.entries;
        let is_over = |(key, _): &mut (Key, _)| {
            let entry = entries.get(key);
            !entry.is_some_and(Entry::is_being_cleaned_up)
        };
        let over = Vec::from_iter(self.awaited.extract_if(.., is_over));
        for (_, reply) in over {
            self.reply(reply, ());
        }
    }

    /// Sees to all tasks whose time has come, and to the routines.
    fn do_what_is_due(&mut self) {
        if self.stopping.is_some() {
            return;
        }
        let now = self.clock.steady;
        let is_due =
            |(_, entry): &(&Key, &Entry)| self.ticks || entry.due.is_some_and(|due| due <= now);
        let due: Vec<Key> = self
            .entries
            .iter()
            .filter(is_due)
            .map(|(key, _)| *key)
            .collect();
        for key in due {
            self.guard(key, |this| this.look_after(key));
        }
        if self.ticks || self.schedule.next.is_some_and(|next| next <= now) {
            self.has_to_plan = true;
        }
        self.do_routines();
    }

    fn look_after(&mut self, key: Key) {
        let clock = self.clock;
        let Some(entry) = self.entries.get(&key) else {
            return;
        };
        let connected = self.engines.caps(entry.task.kind).is_some();
        if entry.task.due_in(clock, connected) == Some(0) {
            let _ = self.step(key, Event::Due);
        }
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        if entry.heir.is_none() && entry.written.due(&entry.task, clock) == Some(0) {
            Self::keep_row(&mut self.saver, entry, clock);
        }
        if entry.is_gone() && !entry.is_kept(clock) {
            return self.forget(key);
        }
        self.look_at_clock(key);
    }

    /// Has the row of a task written as it is now.
    pub fn keep_row(saver: &mut Saver, entry: &mut Entry, clock: Clock) {
        let rows = &mut saver.next.rows;
        rows.insert(entry.task.hash.clone(), entry.task.row());
        entry.written = Written::new(&entry.task, clock);
    }

    /// Nobody can bring the task back any more, and nothing is left to do.
    fn forget(&mut self, key: Key) {
        let Some(entry) = self.entries.remove(&key) else {
            return;
        };
        if let Some((heir, ticket)) = entry.heir {
            // What it waited for has happened
            let gone = crate::step::Outcome::Engine(Ok(true));
            let _ = self.done(heir, ticket, gone);
            return self.has_worked(heir);
        }
        let task = entry.task.clone();
        let with_torrent = task.finished_at == 0 || task.options.data_deleted;
        self.saver.next.others.push(Record::Forgotten {
            hash: task.hash.clone(),
            with_torrent,
        });
        if with_torrent {
            let sources = entry.sources.iter().map(|source| &source.source_hash);
            let hashes: Vec<String> = sources.chain([&task.hash]).cloned().collect();
            let torrents = self.torrents.clone();
            // It holds on to the file no longer
            drop(entry);
            self.start_job(move || {
                torrents.delete(&hashes);
                None
            });
        }
    }

    /// Lets the scheduler decide who runs, until nothing changes by it.
    fn decide(&mut self) {
        if self.stopping.is_some() {
            return;
        }
        for _ in 0..PLANS {
            if !std::mem::take(&mut self.has_to_plan) {
                return;
            }
            self.plan();
        }
        if self.has_to_plan {
            self.schedule.next = Some(self.clock.steady + 1);
        }
    }

    fn plan(&mut self) {
        let clock = self.clock;
        let phase = self.schedule.phase(&self.config.settings, clock);
        self.has_changed |= phase != self.schedule.shown;
        let (keys, tasks): (Vec<Key>, Vec<&Task>) = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.is_listed())
            .map(|(key, entry)| (*key, &*entry.task))
            .unzip();
        let rules = self.config.settings.rules();
        let carry = self.schedule.carry;
        let decide = |tasks: &[&Task]| {
            let decide = || plan(tasks, phase, &rules, carry, clock);
            catch_unwind(AssertUnwindSafe(decide)).ok()
        };
        let Some(plan) = decide(&tasks) else {
            log!("internal error in the scheduler");
            // It is the fault of those it cannot even be done for alone
            let tasks = keys.iter().zip(&tasks);
            let guilty = tasks.filter(|(_, task)| decide(&[task]).is_none());
            let guilty: Vec<Key> = guilty.map(|(key, _)| *key).collect();
            self.schedule.next = Some(clock.steady + CLOCK_MAY_CHANGE);
            for key in guilty {
                self.give_up(key);
            }
            return;
        };
        let Plan {
            wakes,
            decisions,
            notices,
            next,
            carry,
        } = plan;
        self.schedule.carry = carry;
        self.schedule.next = next.map(|seconds| clock.steady + seconds);
        for notice in &notices {
            self.tell(notice, None);
        }
        for at in wakes {
            let _ = self.step(keys[at], Event::Wake);
        }
        for (at, decision) in decisions {
            let _ = self.step(keys[at], Event::Decided(decision));
        }
    }

    /// Hands over what is to be stored, if the batch before is.
    fn store(&mut self) {
        if let Some(batch) = self.saver.write(self.clock.steady) {
            let inbox = self.inbox.clone();
            tokio::spawn(async move {
                let result = batch.await.map(drop);
                let _ = inbox.send(Message::Written(result));
            });
        }
    }

    fn publish(&mut self) {
        if !std::mem::take(&mut self.has_changed) {
            return;
        }
        let mut rates = BTreeMap::new();
        for (_, entry) in self.entries.iter().filter(|(_, entry)| entry.is_listed()) {
            if entry.task.live.down_rate > 0 {
                *rates.entry(entry.task.owner.clone()).or_default() += entry.task.live.down_rate;
            }
        }
        if !rates.is_empty() {
            Arc::make_mut(&mut self.rates).record(self.clock.unix, rates);
        }
        let view = Arc::new(self.view());
        self.snapshot.send_replace(view);
    }

    pub fn view(&mut self) -> Snapshot {
        let phase = self.schedule.phase(&self.config.settings, self.clock);
        self.schedule.shown = phase;
        let entries = self.listed.values().filter_map(|key| self.entries.get(key));
        let tasks = entries.map(|entry| Listed {
            task: entry.task.clone(),
            facts: entry.facts.clone(),
        });
        Snapshot {
            tasks: tasks.collect(),
            settings: self.config.settings.clone(),
            proxies: self.config.proxies.clone(),
            engines: self.engines.views(),
            mode: phase.mode,
            next_mode: phase.next,
            rates: self.rates.clone(),
        }
    }

    /// The second in which it has something to do although nobody says anything.
    fn due(&self) -> Option<i64> {
        let store = self.saver.due();
        if self.stopping.is_some() {
            return store;
        }
        let now = self.clock.steady;
        let tick = self.ticks.then_some(now + 1);
        let tasks = self.entries.values().filter_map(|entry| entry.due);
        let reckoned = tasks.chain(self.schedule.next).min();
        let reckoned = reckoned.map(|at| at.min(now + CLOCK_MAY_CHANGE));
        [tick, store, reckoned, self.routines.due()]
            .into_iter()
            .flatten()
            .min()
    }

    pub fn take_ticket(&mut self) -> Ticket {
        let ticket = self.next_ticket;
        self.next_ticket = Ticket(ticket.0 + 1);
        ticket
    }

    pub fn reply<T: Send + 'static>(&mut self, reply: Reply<T>, answer: T) {
        // Nobody may wait any more
        self.replies
            .push(Box::new(move || drop(reply.send(answer))));
    }

    /// The engine answered what somebody waits for.
    pub fn answer_asked(&mut self, ticket: Ticket, result: &Result<bool, EngineError>) {
        if let Some(asking) = self.asking.remove(&ticket) {
            let answer = match result {
                Ok(true) => Ok(Answer::Done),
                Ok(false) => Ok(Answer::NoSearch(NoSearch::Connected)),
                Err(error) => Err(error.clone().into()),
            };
            self.reply(asking.reply, answer);
        }
    }

    /// The engine will not answer. What was set is stored, and it gets it when
    /// it is back; only a search was in vain.
    pub fn answer_lost(&mut self, which: Which) {
        let lost = self
            .asking
            .extract_if(.., |_, asking| asking.which == which);
        for (_, asking) in lost.collect::<Vec<_>>() {
            let answer = if asking.is_search {
                Answer::NoSearch(NoSearch::NotRunning)
            } else {
                Answer::Done
            };
            self.reply(asking.reply, Ok(answer));
        }
    }

    /// The daemon stops: nothing new is begun, what is under way comes to its
    /// end, and everything is stored.
    pub fn begin_to_stop(&mut self, reply: oneshot::Sender<()>) {
        self.stopping = Some(reply);
        self.stop.store(true, Ordering::Relaxed);
        self.files.stop_sweeping();
        self.asking.clear();
        for entry in self.entries.values_mut() {
            entry.waiting.clear();
            entry.chores.clear();
            if let Some(looking) = entry.resolving.take() {
                looking.abort();
            }
        }
    }

    /// Has everything stored that is new, and tells when nothing is left to do.
    fn has_stopped(&mut self) -> bool {
        if self.stopping.is_none() || self.working > 0 {
            return false;
        }
        self.keep_rows();
        // The last word on a database that cannot be written: not today
        if !self.saver.is_idle() && self.saver.failures() < 3 {
            return false;
        }
        if let Some(reply) = self.stopping.take() {
            let _ = reply.send(());
        }
        true
    }

    /// Has every row written that does not say what the task is.
    fn keep_rows(&mut self) {
        for entry in self.entries.values_mut() {
            let is_new = entry.written.due(&entry.task, self.clock).is_some();
            if is_new && entry.heir.is_none() {
                Self::keep_row(&mut self.saver, entry, self.clock);
            }
        }
    }

    /// Has work done that may block. The daemon does not stop before it is over.
    pub fn start_job(&mut self, job: impl FnOnce() -> Option<Message> + Send + 'static) {
        let job = self.reports(job);
        self.jobs.start(job);
    }

    /// The same for the check of data that is at its destination already.
    pub fn start_check(
        &mut self,
        owner: &str,
        job: impl FnOnce() -> Option<Message> + Send + 'static,
    ) {
        let job = self.reports(job);
        self.taking_over.start_for(owner, job);
    }

    fn reports(
        &mut self,
        job: impl FnOnce() -> Option<Message> + Send + 'static,
    ) -> impl FnOnce() + Send + 'static {
        self.working += 1;
        let inbox = self.inbox.clone();
        move || {
            // Also when it panics
            let _ended = Ended(inbox.clone());
            if let Some(message) = job() {
                let _ = inbox.send(message);
            }
        }
    }
}

/// Says that a piece of work is over.
struct Ended(UnboundedSender<Message>);

impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.0.send(Message::Ended);
    }
}
