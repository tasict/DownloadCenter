//! The two engines as the coordinator sees them: what they were asked for, what
//! they say, and what they owe.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::thread;

use dcd_engine::{self as engine, Added, Caps, Command, Engine, Global, Status, Statuses};
use dcd_logs::log;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::Message;
use super::entry::Key;
use super::line::{Dated, Line, Order, Said};
use super::records::{Record, Saver};
use super::run::Coordinator;
use super::snapshot::EngineView;
use super::time::Time;
use crate::state::{Kind, Link, Ticket};
use crate::step::{Action, Event, Joined, Outcome};
use crate::task::Task;
use crate::watches::Presence;

/// Which engine: the one for URLs or the one for torrents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Which {
    Urls,
    Torrents,
}

impl From<Kind> for Which {
    fn from(kind: Kind) -> Which {
        match kind {
            Kind::Bt => Which::Torrents,
            Kind::Http | Kind::Ftp => Which::Urls,
        }
    }
}

/// Both engines, and all requests that are open.
pub(super) struct Engines {
    urls: Option<Desk>,
    torrents: Option<Desk>,
    open: BTreeMap<Ticket, (Which, Open)>,
}

struct Desk {
    engine: Arc<dyn Engine>,
    orders: UnboundedSender<Dated>,
    /// The number of the connection, once it said what it has.
    connection: Option<u64>,
    last_connection: u64,
    caps: Caps,
    presence: Presence,
    settings: Option<Global>,
}

/// Says so when the line panics. Nothing would come from the engine any more.
struct Falls(UnboundedSender<Message>);

impl Drop for Falls {
    fn drop(&mut self) {
        if thread::panicking() {
            let _ = self.0.send(Message::Fallen);
        }
    }
}

/// A request without an answer.
pub(super) struct Open {
    /// `None` for what no task knows.
    pub key: Option<Key>,
    pub reference: String,
    /// For one that adds a task.
    pub joined: Option<Joined>,
    pub is_removal: bool,
}

impl Engines {
    pub fn new(
        engines: [Option<Arc<dyn Engine>>; 2],
        time: &Arc<dyn Time>,
        ticks: bool,
        inbox: &UnboundedSender<Message>,
    ) -> Engines {
        let desk = |which, engine: Arc<dyn Engine>| {
            let (orders, taken) = unbounded_channel();
            let falls = Falls(inbox.clone());
            let inbox = inbox.clone();
            let say = move |said| {
                let _ = inbox.send(Message::Said(which, said));
            };
            let line = Line::new(engine.clone(), time.clone(), ticks, say);
            tokio::spawn(async move {
                let _falls = falls;
                line.run(taken).await;
            });
            Desk {
                engine,
                orders,
                connection: None,
                last_connection: 0,
                caps: Caps::default(),
                presence: Presence::default(),
                settings: None,
            }
        };
        let [urls, torrents] = engines;
        Engines {
            urls: urls.map(|engine| desk(Which::Urls, engine)),
            torrents: torrents.map(|engine| desk(Which::Torrents, engine)),
            open: BTreeMap::new(),
        }
    }

    fn desk(&self, which: impl Into<Which>) -> Option<&Desk> {
        match which.into() {
            Which::Urls => self.urls.as_ref(),
            Which::Torrents => self.torrents.as_ref(),
        }
    }

    fn desk_mut(&mut self, which: Which) -> Option<&mut Desk> {
        match which {
            Which::Urls => self.urls.as_mut(),
            Which::Torrents => self.torrents.as_mut(),
        }
    }

    /// What the engine for these tasks can do; `None` while it is not connected.
    pub fn caps(&self, kind: Kind) -> Option<Caps> {
        let desk = self.desk(kind)?;
        desk.connection.map(|_| desk.caps)
    }

    pub fn name(&self, which: impl Into<Which>) -> &'static str {
        self.desk(which).map_or("", |desk| desk.engine.name())
    }

    pub fn views(&self) -> Vec<EngineView> {
        let view = |desk: &Desk, torrents| EngineView {
            name: desk.engine.name(),
            torrents,
            up: desk.connection.is_some(),
            caps: desk.caps,
        };
        let urls = self.urls.iter().map(|desk| view(desk, false));
        let torrents = self.torrents.iter().map(|desk| view(desk, true));
        urls.chain(torrents).collect()
    }

    /// Gives both their settings, if they are new.
    pub fn apply(&mut self, settings: &Global) {
        for desk in [&mut self.urls, &mut self.torrents].into_iter().flatten() {
            if desk.settings.as_ref() != Some(settings) {
                desk.engine.apply(settings.clone());
                desk.settings = Some(settings.clone());
            }
        }
    }

    /// Stores what a step wants to have removed, in the batch of that step.
    pub fn note_owed(&self, task: &Task, action: &Action, saver: &mut Saver) {
        if let Action::Engine {
            reference,
            command: Command::Remove { .. },
            ..
        } = action
            && let Some(desk) = self.desk(task.kind)
        {
            saver.next.others.push(Record::Owed {
                engine: desk.engine.name(),
                reference: reference.clone(),
            });
        }
    }

    /// Asks for something about a task the engine has.
    pub fn tell(
        &mut self,
        which: impl Into<Which>,
        key: Option<Key>,
        reference: String,
        ticket: Ticket,
        command: Command,
    ) {
        let open = Open {
            key,
            reference: reference.clone(),
            joined: None,
            is_removal: command.is_removal(),
        };
        let order = Order::Tell {
            reference,
            ticket,
            command,
        };
        self.send(which, ticket, open, order);
    }

    pub fn send(&mut self, which: impl Into<Which>, ticket: Ticket, open: Open, order: Order) {
        let which = which.into();
        let Some(desk) = self.desk(which) else {
            return;
        };
        // A removal is owed; anything else is void now, and the task was told
        // so, or will be
        if desk.connection.is_none() && !open.is_removal {
            return;
        }
        let connection = desk.connection.unwrap_or(0);
        if desk.orders.send((connection, order)).is_ok() {
            self.open.insert(ticket, (which, open));
        }
    }

    /// Asks what the trackers of these torrents say.
    pub fn ask_trackers(&self, references: impl Iterator<Item = String>) {
        if let Some(desk) = &self.torrents
            && let Some(connection) = desk.connection
        {
            for reference in references {
                let _ = desk.orders.send((connection, Order::Trackers(reference)));
            }
        }
    }

    /// Somebody looks at the tasks.
    pub fn look(&self, files: bool) {
        for desk in [&self.urls, &self.torrents].into_iter().flatten() {
            let connection = desk.connection.unwrap_or(0);
            let _ = desk.orders.send((connection, Order::Look { files }));
        }
    }

    fn owes(&self, which: Which, reference: &str) -> bool {
        self.open
            .values()
            .any(|(of, open)| *of == which && open.is_removal && open.reference == reference)
    }

    /// Whether an open request is about this torrent.
    fn is_asked_about(&self, which: Which, reference: &str) -> bool {
        self.open
            .values()
            .any(|(of, open)| *of == which && open.reference == reference)
    }
}

impl Coordinator {
    pub(super) fn heard(&mut self, which: Which, said: Said) {
        match said {
            Said::Up {
                connection,
                caps,
                statuses,
            } => self.engine_up(which, connection, caps, statuses),
            Said::Down { why, quiet } => self.engine_down(which, &why, quiet),
            Said::Added(ticket, result) => self.added(ticket, result),
            Said::Done(ticket, result) => self.answered(ticket, result),
            Said::Statuses {
                statuses,
                all,
                gone,
            } => self.reported(which, statuses, all, &gone),
            Said::Trackers(reference, trackers) => {
                if let Some(key) = self.holder(which, &reference) {
                    let _ = self.step(key, Event::Trackers(trackers));
                }
            }
        }
    }

    fn engine_up(&mut self, which: Which, connection: u64, caps: Caps, mut statuses: Statuses) {
        let Some(desk) = self.engines.desk_mut(which) else {
            return;
        };
        desk.connection = Some(connection);
        desk.last_connection = connection;
        desk.caps = caps;
        let name = desk.engine.name();
        let notice = desk.presence.back(name);
        log!("{name} is connected");
        self.has_changed = true;
        if let Some(notice) = notice {
            self.tell(&notice, None);
        }
        for key in self.keys_of(which) {
            let Some(entry) = self.entries.get(&key) else {
                continue;
            };
            // A task that is out goes by its id, or by the torrent it is
            // downloaded from
            let status = match &entry.task.link {
                Link::Lost(lost) => statuses.remove(&lost.reference),
                Link::Out => statuses
                    .remove(&entry.task.hash)
                    .or_else(|| statuses.remove(entry.active_source())),
                _ => None,
            };
            let status = status.map(|status| Box::new(Arc::unwrap_or_clone(status)));
            let _ = self.step(key, Event::Up(status));
        }
    }

    fn engine_down(&mut self, which: Which, why: &str, quiet: bool) {
        let Some(desk) = self.engines.desk_mut(which) else {
            return;
        };
        let was_connected = desk.connection.take().is_some();
        let name = desk.engine.name();
        let notice = desk.presence.lost(name, why, quiet);
        self.has_changed = true;
        if let Some(notice) = notice {
            log!("{name} is gone: {why}");
            self.tell(&notice, None);
        }
        if !was_connected {
            return;
        }
        self.engines
            .open
            .retain(|_, (of, open)| *of != which || open.is_removal);
        self.answer_lost(which);
        for key in self.keys_of(which) {
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.drop_requests();
            }
            let _ = self.step(key, Event::Down);
        }
    }

    fn added(&mut self, ticket: Ticket, result: Result<Added, engine::Error>) {
        let Some((_, open)) = self.engines.open.remove(&ticket) else {
            return;
        };
        let (Some(key), Some(joined)) = (open.key, open.joined) else {
            return;
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.answered = entry.answered.max(ticket);
        }
        let joined = result.map(|added| Joined { added, ..joined });
        let _ = self.done(key, ticket, Outcome::Added(joined));
    }

    fn answered(&mut self, ticket: Ticket, result: Result<bool, engine::Error>) {
        let Some((which, open)) = self.engines.open.remove(&ticket) else {
            return;
        };
        // It counts for every one of them that was stored
        let is_owed_again = self.engines.owes(which, &open.reference);
        if open.is_removal && !is_owed_again {
            self.saver.next.others.push(Record::Settled {
                engine: self.engines.name(which),
                reference: open.reference,
            });
        }
        self.answer_asked(ticket, &result);
        let Some(key) = open.key else {
            return;
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.answered = entry.answered.max(ticket);
        }
        let _ = self.done(key, ticket, Outcome::Engine(result));
    }

    fn reported(
        &mut self,
        which: Which,
        statuses: Vec<(String, Arc<Status>)>,
        all: bool,
        gone: &[String],
    ) {
        for (reference, status) in &statuses {
            let Some(key) = self.holder(which, reference) else {
                continue;
            };
            let Some(entry) = self.entries.get(&key) else {
                continue;
            };
            let event = Event::Report {
                seen: entry.answered,
                status: Box::new(Status::clone(status)),
            };
            let _ = self.step(key, event);
        }
        for reference in gone {
            if let Some(key) = self.holder(which, reference) {
                log!("{}: {reference} is gone", self.engines.name(which));
                // It is the answer to no request
                let gone = Outcome::Engine(Err(engine::Error::NotFound));
                let _ = self.done(key, Ticket::default(), gone);
            }
        }
        if all {
            self.remove_strays(which, statuses.iter().map(|(reference, _)| reference));
        }
    }

    /// Removes what the engine has and no task knows: the daemon ended between a
    /// request and its answer, or another database was put in place.
    fn remove_strays<'a>(&mut self, which: Which, has: impl Iterator<Item = &'a String>) {
        // The database may still list a task that was removed since. All tasks
        // are compared again before long
        if !self.saver.is_idle() {
            return;
        }
        let known: BTreeSet<&str> = self
            .entries
            .values()
            .filter(|entry| Which::from(entry.task.kind) == which)
            .filter_map(|entry| match &entry.task.link {
                Link::In(seat) => Some(seat.reference.as_str()),
                Link::Lost(lost) => Some(lost.reference.as_str()),
                _ => None,
            })
            .collect();
        let is_stray = |reference: &&String| {
            !known.contains(reference.as_str())
                && !self.engines.is_asked_about(which, reference)
                // Its request is still being made
                && !self.entries.values().any(|entry| entry.is_adding(reference))
        };
        let strays: Vec<String> = has.filter(is_stray).cloned().collect();
        for reference in strays {
            log!(
                "{}: removing {reference}, which belongs to no task",
                self.engines.name(which)
            );
            let ticket = self.take_ticket();
            let remove = Command::Remove { comes_back: false };
            self.engines.tell(which, None, reference, ticket, remove);
        }
    }

    /// The task the engine calls by this name.
    fn holder(&self, which: Which, reference: &str) -> Option<Key> {
        let holds = |key: &Key| {
            self.entries.get(key).is_some_and(|entry| {
                matches!(&entry.task.link, Link::In(seat) if seat.reference == reference)
                    && Which::from(entry.task.kind) == which
            })
        };
        // Nearly always it is the id
        let listed = self.listed.get(reference).copied().filter(holds);
        listed.or_else(|| self.entries.keys().copied().find(holds))
    }

    fn keys_of(&self, which: Which) -> Vec<Key> {
        self.entries
            .iter()
            .filter(|(_, entry)| Which::from(entry.task.kind) == which)
            .map(|(key, _)| *key)
            .collect()
    }
}
