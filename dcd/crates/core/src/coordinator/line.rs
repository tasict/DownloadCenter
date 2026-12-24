//! The line to one engine. It carries the requests of the coordinator there and
//! the answers back, and asks for the tasks as often as something happens to
//! them. The coordinator hears of nothing that is not new.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use dcd_engine::{
    Add, Added, Caps, Command, Connection, Engine, Error, Health, State, Status, Statuses, Terms,
    Tracker,
};
use dcd_logs::log;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;
use tokio::task::{JoinError, JoinSet};

use super::time::Time;
use crate::state::Ticket;

/// How often the tasks are asked for, in seconds: while something happens to
/// one, or somebody looks at them; while nothing does; and all of them, with
/// their files.
const BUSY: i64 = 1;
const IDLE: i64 = 5;
const ALL: i64 = 45;
const FILES: i64 = 10;
/// Somebody who asked for the tasks looks at them for that long.
const LOOKS: i64 = 15;
/// An engine that did not answer is asked again after that time.
const AGAIN: i64 = 2;
/// A removal that failed is repeated after a second, and after twice the time
/// each time, up to this one.
const LONGEST_WAIT: i64 = 30;

pub(super) enum Order {
    /// `reference` is what the engine will call it.
    Add {
        reference: String,
        ticket: Ticket,
        add: Box<Add>,
        terms: Terms,
    },
    Tell {
        reference: String,
        ticket: Ticket,
        command: Command,
    },
    Trackers(String),
    /// Somebody looks at the tasks, or at the files of one.
    Look {
        files: bool,
    },
}

/// An order for the connection with this number. On another one it is void,
/// except for a removal, which is owed.
pub(super) type Dated = (u64, Order);

pub(super) enum Said {
    /// What the engine has now. What it was to remove is gone from there.
    Up {
        connection: u64,
        caps: Caps,
        statuses: Statuses,
    },
    /// Every request is void, but for the removals. `quiet`: that is nothing to
    /// tell.
    Down {
        why: String,
        quiet: bool,
    },
    Added(Ticket, Result<Added, Error>),
    /// A removal is only answered when it is done.
    Done(Ticket, Result<bool, Error>),
    Statuses {
        /// Those that are new, or all. Each knows of every request that was
        /// answered before.
        statuses: Vec<(String, Arc<Status>)>,
        all: bool,
        /// What the engine does not have any more.
        gone: Vec<String>,
    },
    Trackers(String, Vec<Tracker>),
}

pub(super) struct Line {
    engine: Arc<dyn Engine>,
    time: Arc<dyn Time>,
    say: Box<dyn Fn(Said) + Send>,
    /// Ask every second and pass everything on, as 1.5.1 does.
    ticks: bool,
    health: watch::Receiver<Health>,
    link: Link,
    connection: u64,
    /// That the engine is gone was told, and nothing better since.
    told: bool,
    /// The orders by what the engine calls the task.
    queues: BTreeMap<String, Queue>,
    running: JoinSet<Finished>,
    /// The statuses as they were passed on, and those tasks whose next one is
    /// passed on whatever it says.
    known: Statuses,
    owing: BTreeSet<String>,
    /// The tasks have been asked for. Since then these had an answer to
    /// something else, so what is coming may be older than that.
    asked: Option<BTreeSet<String>>,
    asked_at: i64,
    all_at: i64,
    files_at: i64,
    looks_until: i64,
}

#[derive(Default)]
enum Link {
    #[default]
    None,
    /// It did not answer, though it is said to be there.
    Silent(Arc<dyn Connection>, i64),
    /// What it owes is asked for, and then what it has.
    Opening(Arc<dyn Connection>),
    Open(Arc<dyn Connection>),
}

#[derive(Default)]
struct Queue {
    orders: VecDeque<(Ticket, Request)>,
    /// The one under way, and whether it is a removal.
    current: Option<(Ticket, Option<bool>)>,
    not_before: i64,
    wait: i64,
}

enum Request {
    Add(Box<Add>, Terms),
    Tell(Command),
}

enum Finished {
    Added(String, Ticket, Result<Added, Error>),
    Told(String, Ticket, Result<bool, Error>),
    Listed(Result<Statuses, Error>),
    Trackers(String, Result<Vec<Tracker>, Error>),
}

impl Line {
    pub fn new(
        engine: Arc<dyn Engine>,
        time: Arc<dyn Time>,
        ticks: bool,
        say: impl Fn(Said) + Send + 'static,
    ) -> Line {
        Line {
            health: engine.health(),
            told: false,
            engine,
            time,
            say: Box::new(say),
            ticks,
            link: Link::None,
            connection: 0,
            queues: BTreeMap::new(),
            running: JoinSet::new(),
            known: Statuses::new(),
            owing: BTreeSet::new(),
            asked: None,
            asked_at: 0,
            all_at: 0,
            files_at: 0,
            looks_until: 0,
        }
    }

    /// Until nobody gives orders any more.
    pub async fn run(mut self, mut orders: UnboundedReceiver<Dated>) {
        self.heard();
        loop {
            self.list_when_open();
            let next = self.next();
            let time = self.time.clone();
            let due = async move {
                match next {
                    Some(at) => time.reach(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                order = orders.recv() => match order {
                    Some((connection, order)) => self.take(connection, order),
                    None => return,
                },
                Some(done) = self.running.join_next() => self.finished(done),
                Ok(()) = self.health.changed() => self.heard(),
                () = due => self.time_has_come(),
            }
        }
    }

    fn now(&self) -> i64 {
        self.time.now().steady
    }

    fn heard(&mut self) {
        let health = self.health.borrow_and_update().clone();
        match health {
            Health::Starting => self.lose(String::new(), true),
            Health::Down(why) => self.lose(why, false),
            Health::Up(connection) => {
                self.lose(String::new(), true);
                self.open(connection);
            }
        }
    }

    /// Nothing it was asked for will be answered.
    fn lose(&mut self, why: String, quiet: bool) {
        let was_open = matches!(self.link, Link::Open(_));
        self.link = Link::None;
        self.running = JoinSet::new();
        self.asked = None;
        self.known.clear();
        self.owing.clear();
        self.queues.retain(|_, queue| {
            if let Some((ticket, Some(comes_back))) = queue.current.take() {
                let remove = Command::Remove { comes_back };
                queue.orders.push_front((ticket, Request::Tell(remove)));
            }
            queue
                .orders
                .retain(|(_, request)| removal(request).is_some());
            (queue.not_before, queue.wait) = (0, 0);
            !queue.orders.is_empty()
        });
        if was_open || !(quiet || self.told) {
            (self.say)(Said::Down { why, quiet });
        }
        self.told |= !quiet;
    }

    /// The connection is gone, or behaves like that.
    fn fell_silent(&mut self, why: String) {
        if self.health.has_changed().unwrap_or(false) {
            // That says more
            return self.heard();
        }
        let (Link::Opening(connection) | Link::Open(connection)) = &self.link else {
            return;
        };
        let connection = connection.clone();
        self.lose(why, false);
        self.link = Link::Silent(connection, self.now() + AGAIN);
    }

    fn open(&mut self, connection: Arc<dyn Connection>) {
        self.link = Link::Opening(connection);
        for reference in self.queues.keys().cloned().collect::<Vec<_>>() {
            self.go_on(&reference);
        }
    }

    /// What it has is asked for when it has done what it owes, or could not.
    fn list_when_open(&mut self) {
        if matches!(self.link, Link::Opening(_)) && self.running.is_empty() {
            self.list(true);
        }
    }

    fn take(&mut self, connection: u64, order: Order) {
        let is_open = matches!(self.link, Link::Open(_)) && connection == self.connection;
        let (reference, ticket, request) = match order {
            Order::Tell {
                reference,
                ticket,
                command,
            } if is_open || command.is_removal() => (reference, ticket, Request::Tell(command)),
            Order::Add {
                reference,
                ticket,
                add,
                terms,
            } if is_open => (reference, ticket, Request::Add(add, terms)),
            Order::Trackers(reference) if is_open => return self.ask_trackers(reference),
            Order::Look { files } => {
                self.looks_until = self.now() + LOOKS;
                if files {
                    self.files_at = i64::MIN;
                }
                return;
            }
            // The connection it was meant for is gone, which was told already
            Order::Tell { .. } | Order::Add { .. } | Order::Trackers(_) => return,
        };
        let queue = self.queues.entry(reference.clone()).or_default();
        queue.orders.push_back((ticket, request));
        self.go_on(&reference);
    }

    /// Asks for the next thing about a task, if it can be now.
    fn go_on(&mut self, reference: &str) {
        let now = self.now();
        let (connection, is_open) = match &self.link {
            Link::Open(connection) => (connection, true),
            Link::Opening(connection) => (connection, false),
            Link::None | Link::Silent(..) => return,
        };
        let Some(queue) = self.queues.get_mut(reference) else {
            return;
        };
        if queue.current.is_some() || queue.not_before > now {
            return;
        }
        let Some((ticket, request)) = queue.orders.pop_front() else {
            self.queues.remove(reference);
            return;
        };
        debug_assert!(is_open || removal(&request).is_some());
        queue.current = Some((ticket, removal(&request)));
        let reference = reference.to_owned();
        match request {
            Request::Add(add, terms) => {
                let answer = connection.add(*add, terms);
                self.running
                    .spawn(async move { Finished::Added(reference, ticket, answer.await) });
            }
            Request::Tell(command) => {
                let answer = connection.command(&reference, command);
                self.running
                    .spawn(async move { Finished::Told(reference, ticket, answer.await) });
            }
        }
    }

    fn ask_trackers(&mut self, reference: String) {
        if let Link::Open(connection) = &self.link {
            let answer = connection.trackers(&reference);
            self.running
                .spawn(async move { Finished::Trackers(reference, answer.await) });
        }
    }

    fn finished(&mut self, done: Result<Finished, JoinError>) {
        let done = match done {
            Ok(done) => done,
            // Nobody knows which request that was
            Err(error) => return self.fell_silent(format!("internal error: {error}")),
        };
        match done {
            Finished::Added(_, _, Err(Error::Unreachable))
            | Finished::Told(_, _, Err(Error::Unreachable))
            | Finished::Listed(Err(Error::Unreachable)) => {
                self.fell_silent(Error::Unreachable.to_string());
            }
            Finished::Added(reference, ticket, result) => {
                self.added(ticket, result);
                self.answered(&reference);
            }
            Finished::Told(reference, ticket, result) => self.told(&reference, ticket, result),
            Finished::Listed(Ok(statuses)) => self.listed(statuses),
            Finished::Listed(Err(error)) => {
                log!("{}: {error}", self.engine.name());
                match self.link {
                    Link::Opening(_) => self.fell_silent(error.to_string()),
                    // The next time it says everything
                    _ => (self.asked, self.all_at) = (None, i64::MIN),
                }
            }
            Finished::Trackers(reference, Ok(trackers)) => {
                (self.say)(Said::Trackers(reference, trackers));
            }
            Finished::Trackers(_, Err(_)) => {}
        }
    }

    fn added(&mut self, ticket: Ticket, result: Result<Added, Error>) {
        if let Ok(added) = &result {
            self.has_news(&added.reference);
        }
        (self.say)(Said::Added(ticket, result));
    }

    fn told(&mut self, reference: &str, ticket: Ticket, result: Result<bool, Error>) {
        let queue = self.queues.entry(reference.to_owned()).or_default();
        let removal = queue.current.and_then(|(_, removal)| removal);
        let Some(comes_back) = removal else {
            self.has_news(reference);
            (self.say)(Said::Done(ticket, result));
            return self.answered(reference);
        };
        match result {
            Ok(_) | Err(Error::NotFound) => {
                queue.wait = 0;
                self.has_news(reference);
                self.known.remove(reference);
                self.owing.remove(reference);
                (self.say)(Said::Done(ticket, Ok(true)));
            }
            Err(error) => {
                if queue.wait == 0 {
                    log!(
                        "{}: {reference} is not removed yet: {error}",
                        self.engine.name()
                    );
                }
                queue.wait = (queue.wait * 2).clamp(1, LONGEST_WAIT);
                queue.not_before = self.time.now().steady + queue.wait;
                let remove = Command::Remove { comes_back };
                queue.orders.push_front((ticket, Request::Tell(remove)));
            }
        }
        self.answered(reference);
    }

    /// The next status of this task may tell something new, and one that is on
    /// its way may be too old.
    fn has_news(&mut self, reference: &str) {
        self.owing.insert(reference.to_owned());
        if let Some(outdated) = &mut self.asked {
            outdated.insert(reference.to_owned());
        }
    }

    fn answered(&mut self, reference: &str) {
        if let Some(queue) = self.queues.get_mut(reference) {
            queue.current = None;
        }
        self.go_on(reference);
    }

    /// The second in which there is something to do without anybody saying so.
    fn next(&self) -> Option<i64> {
        let retry = self
            .queues
            .values()
            .filter(|queue| queue.current.is_none() && queue.not_before > 0)
            .map(|queue| queue.not_before)
            .min();
        match &self.link {
            Link::None => None,
            Link::Silent(_, at) => Some(*at),
            Link::Opening(_) => retry,
            Link::Open(_) if self.asked.is_some() => retry,
            Link::Open(_) => Some(self.next_listing()).into_iter().chain(retry).min(),
        }
    }

    fn next_listing(&self) -> i64 {
        let is_watched = self.looks_until > self.asked_at;
        let is_busy = || self.known.values().any(|status| is_busy(status));
        let pace = if self.ticks || is_watched || !self.owing.is_empty() || is_busy() {
            BUSY
        } else if self.known.is_empty() {
            ALL
        } else {
            IDLE
        };
        let all = self.all_at.saturating_add(ALL);
        // At most once a second, whatever comes of it
        all.min(self.asked_at + pace).max(self.asked_at + BUSY)
    }

    fn time_has_come(&mut self) {
        let now = self.now();
        if let Link::Silent(connection, at) = &self.link {
            if *at <= now {
                self.open(connection.clone());
            }
            return;
        }
        let waiting: Vec<String> = self
            .queues
            .iter()
            .filter(|(_, queue)| (1..=now).contains(&queue.not_before))
            .map(|(reference, _)| reference.clone())
            .collect();
        for reference in waiting {
            if let Some(queue) = self.queues.get_mut(&reference) {
                queue.not_before = 0;
            }
            self.go_on(&reference);
        }
        let is_open = matches!(self.link, Link::Open(_));
        if is_open && self.asked.is_none() && self.next_listing() <= now {
            let files = self.all_at.saturating_add(ALL) <= now
                || self.files_at.saturating_add(FILES) <= now
                || !self.owing.is_empty();
            self.list(files);
        }
    }

    fn list(&mut self, files: bool) {
        let (Link::Open(connection) | Link::Opening(connection)) = &self.link else {
            return;
        };
        let answer = connection.statuses(files);
        self.running
            .spawn(async move { Finished::Listed(answer.await) });
        self.asked = Some(BTreeSet::new());
        self.asked_at = self.now();
        if files {
            self.files_at = self.asked_at;
        }
    }

    fn listed(&mut self, mut statuses: Statuses) {
        let outdated = self.asked.take().unwrap_or_default();
        if let Link::Opening(connection) = &self.link {
            // Only removals were answered meanwhile
            statuses.retain(|reference, _| !outdated.contains(reference));
            let caps = connection.caps();
            self.link = Link::Open(connection.clone());
            self.connection += 1;
            self.told = false;
            self.all_at = self.asked_at;
            self.known = statuses.clone();
            return (self.say)(Said::Up {
                connection: self.connection,
                caps,
                statuses,
            });
        }
        let all = self.all_at.saturating_add(ALL) <= self.asked_at;
        if all {
            self.all_at = self.asked_at;
        }
        // Also what it took or was asked about since, and never had
        let expected: BTreeSet<&String> = self.known.keys().chain(&self.owing).collect();
        let gone: Vec<String> = expected
            .into_iter()
            .filter(|reference| {
                !statuses.contains_key(*reference) && !outdated.contains(*reference)
            })
            .cloned()
            .collect();
        for reference in &gone {
            self.known.remove(reference);
            self.owing.remove(reference);
        }
        let mut news = Vec::new();
        for (reference, status) in statuses {
            if outdated.contains(&reference) {
                continue;
            }
            let is_owed = self.owing.remove(&reference);
            let is_new = match self.known.get_mut(&reference) {
                Some(known) => {
                    // Files are only named now and then: that they are not is
                    // nothing new
                    if status.files.is_none() && known.files.is_some() {
                        Arc::make_mut(known).files = None;
                    }
                    !Arc::ptr_eq(known, &status) && *known != status
                }
                None => true,
            };
            if is_new || is_owed || all || self.ticks {
                self.known.insert(reference.clone(), status.clone());
                news.push((reference, status));
            }
        }
        if !news.is_empty() || !gone.is_empty() {
            (self.say)(Said::Statuses {
                statuses: news,
                all,
                gone,
            });
        }
    }
}

/// For a removal, whether the task comes back.
fn removal(request: &Request) -> Option<bool> {
    match request {
        Request::Tell(Command::Remove { comes_back }) => Some(*comes_back),
        _ => None,
    }
}

/// Whether its figures change, or it may soon be in another state.
fn is_busy(status: &Status) -> bool {
    let runs = matches!(status.state, State::Active | State::Waiting);
    let moves_data = !status.seeding || status.up_rate > 0 || status.down_rate > 0;
    status.verifying || runs && moves_data
}
