//! What the rest of the daemon has of the coordinator.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use dcd_engine::{Connection, Engine, Health, Peer, Status, Tracker};
use dcd_net::Proxies;
use dcd_store::{FileRow, NewEvent, SourceRow, Store};
use serde_json::{Map, Value};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot::error::RecvError;
use tokio::sync::{oneshot, watch};
use tokio::task::AbortHandle;

use super::Message;
use super::entry::{Entry, Key};
use super::journal::{Events, Journal};
use super::records::{Record, login_of};
use super::run::{Asking, Config, Coordinator};
use super::snapshot::Snapshot;
use super::time::Time;
use super::torrents::{Facts, Held, Torrents};
use crate::error::Error;
use crate::event::{Details, Notice};
use crate::health::{HealthReport, Seen};
use crate::plan::in_order;
use crate::queue::{Moved, Near, Place, Positions, move_near, rearrange};
use crate::settings::Settings;
use crate::state::{Clock, Grant, Kind, Leaving, Link, State};
use crate::step::{Answer, Command, Event};
use crate::task::Task;

/// The longest anybody waits for a task to be gone, in seconds.
const GONE_WITHIN: i64 = 10;

pub(super) type Reply<T> = oneshot::Sender<T>;

/// The coordinator, for everybody who asks it for something or looks at the
/// tasks. Looking never waits: there is always a [`Snapshot`].
///
/// Whether a user may do something is decided before it is asked for. An answer
/// comes when it can be seen in the snapshot; it is stored a moment later.
///
/// When the last copy is gone, everything ends at once, as in a crash. A normal
/// end is [`stop`](Handle::stop).
#[derive(Clone)]
pub struct Handle(Arc<Shared>);

pub(super) struct Shared {
    pub inbox: UnboundedSender<Message>,
    pub snapshot: watch::Receiver<Arc<Snapshot>>,
    pub beat: Arc<Beat>,
    pub time: Arc<dyn Time>,
    pub store: Store,
    pub journal: Journal,
    /// The last event before the start.
    pub first_event: i64,
    /// The engine for torrents.
    pub bt: Option<Arc<dyn Engine>>,
    pub torrents: Arc<Torrents>,
    pub runs: AbortHandle,
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.runs.abort();
    }
}

/// A task to be added.
pub struct NewTask {
    /// As [`Task::new`] makes it, with what is known of its size and files. Its
    /// place in the queue is given to it.
    pub task: Task,
    pub files: Vec<FileRow>,
    /// Its `.torrent` file ([`Torrents::save`]), and what that says.
    pub torrent: Option<(Held, Facts)>,
    /// The login that was typed in for it, as the secret is stored.
    pub login: Option<String>,
    /// Lines for its log.
    pub log: Vec<String>,
}

/// Another torrent with the same content for a task
/// ([`Facts::has_content_of`]), to go on with when its own gets nothing.
pub struct NewSource {
    /// The id of the task.
    pub task: String,
    /// The infohash, and the name.
    pub hash: String,
    pub name: String,
    pub torrent: Held,
}

/// What came of handing over a torrent or a link. Each belongs to one task.
#[derive(Clone, Debug)]
pub enum Handed {
    New(Arc<Task>),
    /// This task has it already.
    Taken(Arc<Task>),
}

/// How the coordinator is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pulse {
    /// How often it did something.
    pub rounds: u64,
    /// When that was last (Unix time).
    pub last: i64,
    /// So many seconds ago it should have done something, or have come to the
    /// end of what it does. More than a few mean that it hangs, or fell over a
    /// mistake that is not about one task. Then the daemon has to be started
    /// again.
    pub late: i64,
}

#[derive(Default)]
pub(super) struct Beat {
    rounds: AtomicU64,
    last: AtomicI64,
    /// When it has to be at it again, by the steady clock.
    due: AtomicI64,
    #[cfg(test)]
    pub is_idle: std::sync::atomic::AtomicBool,
}

impl Beat {
    pub fn begins(&self, clock: Clock) {
        self.rounds.fetch_add(1, Ordering::Relaxed);
        self.last.store(clock.unix, Ordering::Relaxed);
        self.due.store(clock.steady, Ordering::Relaxed);
    }

    pub fn sleeps_until(&self, due: Option<i64>) {
        self.due.store(due.unwrap_or(i64::MAX), Ordering::Relaxed);
    }
}

pub(super) enum Ask {
    Command(String, Command, Reply<Result<Answer, Error>>),
    Undo(String, Option<String>, Reply<Result<(), Error>>),
    Gone(String, Reply<()>),
    Arrange(String, Place, Option<String>, Reply<Result<(), Error>>),
    ArrangeNear(Block, Option<String>, Reply<Result<Moved, Error>>),
    Add(Box<NewTask>, Reply<Result<Handed, Error>>),
    AddSource(Box<NewSource>, Reply<Result<Handed, Error>>),
    Whose(String, Reply<Option<Arc<Task>>>),
    Settings(Box<Settings>, BTreeMap<String, String>, Reply<()>),
    Emit(NewEvent),
    Look { files: bool },
    Stop(Reply<()>),
}

/// The engine that has a task, and its name there.
struct Seated {
    connection: Arc<dyn Connection>,
    reference: String,
}

/// Tasks that go right before or after another one.
pub(super) struct Block {
    hashes: Vec<String>,
    anchor: String,
    after: bool,
}

impl Handle {
    pub(super) fn new(shared: Shared) -> Handle {
        Handle(Arc::new(shared))
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.0.snapshot.borrow().clone()
    }

    /// Hears of every new snapshot, or of the last one when it is slower.
    pub fn watch(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.0.snapshot.clone()
    }

    pub fn journal(&self) -> &Journal {
        &self.0.journal
    }

    /// Everything that happened since the coordinator was started, however late
    /// somebody comes to ask.
    pub fn events(&self) -> Events {
        self.0.journal.after(self.0.first_event)
    }

    pub fn torrents(&self) -> &Arc<Torrents> {
        &self.0.torrents
    }

    pub fn pulse(&self) -> Pulse {
        let beat = &self.0.beat;
        let due = beat.due.load(Ordering::Relaxed);
        Pulse {
            rounds: beat.rounds.load(Ordering::Relaxed),
            last: beat.last.load(Ordering::Relaxed),
            late: self.0.time.now().steady.saturating_sub(due).max(0),
        }
    }

    /// Asks at once, also when nobody waits for the answer. So for several tasks
    /// first ask for all of them, in the order in which it is to be done, and
    /// then wait: they are not in each other's way.
    pub fn command(
        &self,
        hash: &str,
        command: Command,
    ) -> impl Future<Output = Result<Answer, Error>> + Send + use<> {
        let answer = self.ask(|reply| Ask::Command(hash.to_owned(), command, reply));
        async { answer.await? }
    }

    /// Chooses the files of a torrent, see [`Command::SetFiles`].
    pub async fn set_files(
        &self,
        hash: &str,
        priorities: BTreeMap<i64, i64>,
    ) -> Result<Answer, Error> {
        let files = self.files(hash).await?;
        self.command(hash, Command::SetFiles { priorities, files })
            .await
    }

    /// Brings a removed task back, within a minute. `owner`: only one of theirs.
    pub async fn undo(&self, hash: &str, owner: Option<&str>) -> Result<(), Error> {
        let owner = owner.map(str::to_owned);
        self.ask(|reply| Ask::Undo(hash.to_owned(), owner, reply))
            .await?
    }

    /// Waits until nothing is left to clean up after a removed task, but no longer
    /// than ten seconds: its engine may not answer, or a disk hang. It is over as
    /// well when the task was brought back, or added again.
    pub async fn gone(&self, hash: &str) {
        let time = &self.0.time;
        let end = time.reach(time.now().steady + GONE_WITHIN);
        let gone = self.ask(|reply| Ask::Gone(hash.to_owned(), reply));
        tokio::select! {
            _ = gone => {}
            () = end => {}
        }
    }

    /// Moves a task in the queue. `owner`: past the next one of theirs, for that
    /// is what they see.
    pub async fn arrange(
        &self,
        hash: &str,
        place: Place,
        owner: Option<&str>,
    ) -> Result<(), Error> {
        let owner = owner.map(str::to_owned);
        self.ask(|reply| Ask::Arrange(hash.to_owned(), place, owner, reply))
            .await?
    }

    /// Puts tasks right before or after another one, see
    /// [`move_near`](crate::move_near). `owner`: only theirs.
    pub async fn arrange_near(
        &self,
        hashes: Vec<String>,
        near: Near<'_>,
        owner: Option<&str>,
    ) -> Result<Moved, Error> {
        let owner = owner.map(str::to_owned);
        let block = Block {
            hashes,
            anchor: near.anchor.to_owned(),
            after: near.after,
        };
        self.ask(|reply| Ask::ArrangeNear(block, owner, reply))
            .await?
    }

    /// Hands a new task over. Whether another one has the same id, or the same
    /// torrent, is decided while nothing else happens. [`Error::Duplicate`] when
    /// somebody just stores the `.torrent` file for the same.
    pub async fn add(&self, task: NewTask) -> Result<Handed, Error> {
        self.ask(|reply| Ask::Add(Box::new(task), reply)).await?
    }

    pub async fn add_source(&self, source: NewSource) -> Result<Handed, Error> {
        self.ask(|reply| Ask::AddSource(Box::new(source), reply))
            .await?
    }

    /// The task of the list that has this torrent, be it as another source.
    pub async fn whose(&self, hash: &str) -> Result<Option<Arc<Task>>, Error> {
        Ok(self.ask(|reply| Ask::Whose(hash.to_owned(), reply)).await?)
    }

    /// Makes these the settings; they are
    /// [normalized](crate::Settings::normalize). `passwords` are those of proxies
    /// that change ([`Settings::passwords`](crate::Settings::passwords)).
    pub async fn save_settings(
        &self,
        settings: Settings,
        passwords: BTreeMap<String, String>,
    ) -> Result<(), Error> {
        Ok(self
            .ask(|reply| Ask::Settings(Box::new(settings), passwords, reply))
            .await?)
    }

    /// Tells everybody who listens for events.
    pub fn emit(&self, kind: &str, owner: &str, data: Map<String, Value>) {
        let details = Details {
            data: Some(data),
            ..Details::default()
        };
        self.send(Ask::Emit(NewEvent {
            kind: kind.to_owned(),
            time: self.0.time.now().unix,
            owner: owner.to_owned(),
            task: String::new(),
            data: serde_json::to_string(&details).unwrap_or_default(),
        }));
    }

    /// Somebody looks at the list, so the figures are to be new for a while.
    pub fn look(&self) {
        self.send(Ask::Look { files: false });
    }

    /// The files of a task in the list, as far as they are known. How much of
    /// each is there is new a second later, when somebody goes on asking.
    pub async fn files(&self, hash: &str) -> Result<Arc<[FileRow]>, Error> {
        let task = self.task(hash)?;
        self.send(Ask::Look { files: true });
        if let Some(files) = &task.live.files {
            return Ok(files.clone());
        }
        let hash = hash.to_owned();
        let files = self.0.store.read(move |db| db.files(&hash)).await;
        files
            .map(Into::into)
            .map_err(|error| Error::Other(error.to_string()))
    }

    /// The peers of a torrent. None when its engine does not have it.
    pub async fn peers(&self, hash: &str) -> Result<Vec<Peer>, Error> {
        match self.in_engine(hash)? {
            Some(at) => Ok(at.connection.peers(&at.reference).await?),
            None => Ok(Vec::new()),
        }
    }

    pub async fn trackers(&self, hash: &str) -> Result<Vec<Tracker>, Error> {
        match self.in_engine(hash)? {
            Some(at) => Ok(at.connection.trackers(&at.reference).await?),
            None => Ok(Vec::new()),
        }
    }

    /// How it is about the sources of a torrent that is not complete, with what
    /// its trackers say now.
    pub async fn health(&self, hash: &str) -> Result<HealthReport, Error> {
        let trackers = self.trackers(hash).await.unwrap_or_default();
        let snapshot = self.snapshot();
        let task = snapshot.task(hash).ok_or(Error::NotFound)?;
        if task.kind != Kind::Bt || matches!(task.state, State::Seeding | State::Done) {
            return Err(Error::Unsupported);
        }
        let live = &task.live;
        let is_in_engine = matches!(task.link, Link::In(_)) && live.seen_at.is_some();
        let status = is_in_engine.then(|| Status {
            availability: live.availability,
            last_seen_complete: live.last_seen_complete,
            dht_up: live.dht_up,
            private: live.private,
            ..Status::default()
        });
        let mut health = task.options.health.clone();
        if let Some(health) = health.as_mut().filter(|_| !trackers.is_empty()) {
            let now = self.0.time.now().unix;
            health.sum_up(&trackers, &task.options.public_trackers, now);
        }
        let seen = Seen {
            limits: snapshot.settings.health_limits(),
            status: status.as_ref(),
            trackers: &trackers,
            public: &task.options.public_trackers,
            connections: live.peers,
            running: matches!(task.grant, Some(Grant::Run { .. })),
            failed: matches!(task.state, State::Failed(_)),
        };
        Ok(HealthReport::new(health.as_ref(), &seen))
    }

    /// The tasks that were removed, those of `owner` or all, newest first.
    /// `limit` as it was asked for; out of its bounds it is 100.
    pub async fn history(&self, owner: Option<&str>, limit: i64) -> Result<Vec<Task>, Error> {
        let limit = usize::try_from(limit)
            .ok()
            .filter(|n| (1..=500).contains(n));
        let owner = owner.map(str::to_owned);
        let read =
            move |db: &dcd_store::Db<'_>| db.removed_tasks(owner.as_deref(), limit.unwrap_or(100));
        let rows = self.0.store.read(read).await;
        let rows = rows.map_err(|error| Error::Other(error.to_string()))?;
        let tasks = rows.into_iter().map(|row| Task::from_row(row, None));
        Ok(tasks.collect())
    }

    /// Ends the work: what is under way with files comes to its end, copying
    /// after the next few megabytes, and everything is stored.
    pub async fn stop(&self) {
        let _ = self.ask(Ask::Stop).await;
    }

    /// Whether nothing is under way that ends without time passing. It does not
    /// ask the coordinator, for that would wake it.
    #[cfg(test)]
    pub(super) fn is_idle(&self) -> bool {
        self.0.beat.is_idle.load(Ordering::Relaxed) || self.0.runs.is_finished()
    }

    fn task(&self, hash: &str) -> Result<Arc<Task>, Error> {
        self.snapshot().task(hash).cloned().ok_or(Error::NotFound)
    }

    /// Where this torrent is.
    fn in_engine(&self, hash: &str) -> Result<Option<Seated>, Error> {
        let task = self.task(hash)?;
        let engine = match task.kind {
            Kind::Bt => &self.0.bt,
            Kind::Http | Kind::Ftp => &None,
        };
        let health = engine
            .as_ref()
            .map(|engine| engine.health().borrow().clone());
        Ok(match (&task.link, health) {
            (Link::In(seat), Some(Health::Up(connection))) => Some(Seated {
                connection,
                reference: seat.reference.clone(),
            }),
            _ => None,
        })
    }

    fn ask<T>(&self, ask: impl FnOnce(Reply<T>) -> Ask) -> oneshot::Receiver<T> {
        let (reply, answer) = oneshot::channel();
        self.send(ask(reply));
        answer
    }

    fn send(&self, ask: Ask) {
        // Nobody is there any more when the daemon stops
        let _ = self.0.inbox.send(Message::Ask(ask));
    }
}

/// Whoever was to answer is gone.
impl From<RecvError> for Error {
    fn from(_: RecvError) -> Error {
        Error::Other("Download Center is stopping. Try again in a moment.".to_owned())
    }
}

impl Coordinator {
    pub(super) fn asked(&mut self, ask: Ask) {
        if self.stopping.is_some() {
            // Whoever asked hears that by itself
            return;
        }
        match ask {
            Ask::Command(hash, command, reply) => self.command(&hash, command, reply),
            Ask::Undo(hash, owner, reply) => {
                let answer = self.undo(&hash, owner.as_deref());
                self.reply(reply, answer);
            }
            Ask::Gone(hash, reply) => {
                let mut entries = self.entries.iter();
                let found = entries
                    .find(|(_, entry)| entry.task.hash == hash && entry.is_being_cleaned_up());
                match found {
                    Some((key, _)) => self.awaited.push((*key, reply)),
                    None => self.reply(reply, ()),
                }
            }
            Ask::Arrange(hash, place, owner, reply) => {
                let positions = rearrange(&self.queue(), &hash, place, sees(owner.as_deref()));
                let answer = positions.map(|positions| self.set_positions(positions));
                self.reply(reply, answer);
            }
            Ask::ArrangeNear(block, owner, reply) => {
                let answer = self.arrange_near(&block, owner.as_deref());
                self.reply(reply, answer);
            }
            Ask::Add(task, reply) => {
                let answer = self.add(*task);
                self.reply(reply, answer);
            }
            Ask::AddSource(source, reply) => {
                let answer = self.add_source(*source);
                self.reply(reply, answer);
            }
            Ask::Whose(hash, reply) => {
                let key = self.whose(&hash, None);
                let _ = reply.send(key.map(|key| self.entries[&key].task.clone()));
            }
            Ask::Settings(settings, passwords, reply) => {
                self.set_settings(*settings, passwords);
                self.reply(reply, ());
            }
            Ask::Emit(event) => self.saver.next.events.push(event),
            Ask::Look { files } => self.engines.look(files),
            Ask::Stop(reply) => self.begin_to_stop(reply),
        }
    }

    fn command(&mut self, hash: &str, command: Command, reply: Reply<Result<Answer, Error>>) {
        let Some(key) = self.listed.get(hash).copied() else {
            return self.reply(reply, Err(Error::NotFound));
        };
        let is_search = command == Command::FindPeers;
        match self.step(key, Event::Command(command)) {
            Ok(Answer::Asked(ticket)) => {
                let which = self.entries[&key].task.kind.into();
                let asking = Asking {
                    which,
                    is_search,
                    reply,
                };
                self.asking.insert(ticket, asking);
            }
            answer => self.reply(reply, answer),
        }
    }

    fn undo(&mut self, hash: &str, owner: Option<&str>) -> Result<(), Error> {
        if self.listed.contains_key(hash) {
            return Err(Error::NotFound);
        }
        let (key, entry) = self
            .entries
            .iter_mut()
            .find(|(_, entry)| entry.task.hash == hash && entry.heir.is_none())
            .filter(|(_, entry)| sees(owner)(&entry.task))
            .ok_or(Error::NotFound)?;
        let key = *key;
        // Not when somebody else has one of its torrents now, or had
        let undone = match entry.held.iter_mut().all(Held::take_back) {
            true => self.step(key, Event::Command(Command::Undo)).map(drop),
            false => Err(Error::NotFound),
        };
        if undone.is_err()
            && let Some(entry) = self.entries.get_mut(&key)
        {
            entry.held.iter_mut().for_each(Held::release);
        }
        undone
    }

    fn queue(&self) -> Vec<&Task> {
        let entries = self.listed.values().filter_map(|key| self.entries.get(key));
        in_order(entries.map(|entry| &*entry.task))
    }

    fn arrange_near(&mut self, block: &Block, owner: Option<&str>) -> Result<Moved, Error> {
        let mode = self.schedule.phase(&self.config.settings, self.clock).mode;
        let rules = self.config.settings.rules();
        let near = Near {
            anchor: &block.anchor,
            after: block.after,
        };
        let by = (mode, &rules, self.clock);
        let moved = move_near(&self.queue(), &block.hashes, near, sees(owner), by)?;
        self.set_positions(moved.positions.clone());
        Ok(moved)
    }

    fn set_positions(&mut self, positions: Positions) {
        for (hash, position) in positions {
            if let Some(key) = self.listed.get(&hash).copied() {
                let _ = self.step(key, Event::Command(Command::SetPosition(position)));
            }
        }
    }

    /// The place at the end of the queue.
    fn last_position(&self) -> i64 {
        let entries = self.listed.values().filter_map(|key| self.entries.get(key));
        1 + entries.map(|entry| entry.task.position).max().unwrap_or(0)
    }

    fn add(&mut self, new: NewTask) -> Result<Handed, Error> {
        let NewTask {
            mut task,
            files,
            torrent,
            login,
            log,
        } = new;
        let hash = task.hash.clone();
        if let Some(key) = self.whose(&hash, None) {
            return Ok(Handed::Taken(self.entries[&key].task.clone()));
        }
        let (held, facts) = match torrent {
            Some((held, facts)) => (held, Some(facts)),
            None => {
                let held = self.torrents.take(&hash).ok_or(Error::Duplicate)?;
                (held, (task.kind == Kind::Bt).then(Facts::default))
            }
        };
        let key = self.take_key();
        // The task that had the id before is still being cleaned up, or was
        // removed just now and could have been brought back
        let before = self
            .entries
            .iter()
            .find(|(_, entry)| entry.task.hash == hash && entry.heir.is_none())
            .map(|(key, entry)| (*key, entry.is_gone()));
        let mut waits = false;
        if let Some((before, is_gone)) = before {
            if is_gone {
                self.entries.remove(&before);
            } else {
                let ticket = self.take_ticket();
                task.link = Link::Leaving(Leaving {
                    ticket,
                    ..Leaving::default()
                });
                waits = true;
                if let Some(entry) = self.entries.get_mut(&before) {
                    entry.heir = Some((key, ticket));
                }
                self.look_at_clock(before);
            }
        }
        task.position = self.last_position();
        if !files.is_empty() {
            task.live.files = Some(files.into());
        }
        self.saver.next.replace(&hash);
        if let Some(login) = login {
            self.saver.next.secrets.insert(login_of(&hash), login);
        }
        for line in log {
            self.saver.next.others.push(Record::Log {
                hash: hash.clone(),
                time: self.clock.unix,
                line,
            });
        }
        if let Some(files) = &task.live.files {
            self.saver.next.files.insert(hash.clone(), files.clone());
        }
        let mut entry = Entry::new(task, held, self.clock);
        entry.is_working = waits;
        Self::keep_row(&mut self.saver, &mut entry, self.clock);
        let task = entry.task.clone();
        self.entries.insert(key, entry);
        self.listed.insert(hash, key);
        if let Some(facts) = facts {
            self.learn(key, facts);
        }
        let source = if task.imported {
            "import"
        } else {
            task.public_kind()
        };
        self.tell(&Task::added_notice(source), Some(&task));
        // Nothing is done for it before it is stored. Its login, for one, is read
        // from the database
        if let Some(entry) = self.entries.get_mut(&key) {
            let batch = (self.saver.last(), task.clone(), Vec::new());
            entry.waiting.push_back(batch);
        }
        (self.has_changed, self.has_to_plan) = (true, true);
        Ok(Handed::New(task))
    }

    fn add_source(&mut self, new: NewSource) -> Result<Handed, Error> {
        let key = *self.listed.get(&new.task).ok_or(Error::NotFound)?;
        if let Some(other) = self.whose(&new.hash, Some(key)) {
            return Ok(Handed::Taken(self.entries[&other].task.clone()));
        }
        let entry = self.entries.get_mut(&key).ok_or(Error::NotFound)?;
        let task = entry.task.clone();
        if entry.has_source(&new.hash) {
            return Ok(Handed::Taken(task));
        }
        let source = |hash: String, source: String, name: String, added_at| SourceRow {
            task_hash: task.hash.clone(),
            source_hash: hash,
            kind: "torrent".to_owned(),
            source,
            name,
            active: false,
            added_at,
        };
        let mut rows = Vec::new();
        if entry.sources.is_empty() {
            let (hash, name) = (task.hash.clone(), task.name.clone());
            rows.push(SourceRow {
                active: true,
                ..source(hash, task.source.clone(), name, task.created_at)
            });
        }
        let (now, file) = (self.clock.unix, format!("{}.torrent", new.name));
        rows.push(source(new.hash.clone(), file, new.name, now));
        entry.sources.extend(rows.iter().cloned());
        entry.held.push(new.torrent);
        let records = &mut self.saver.next.others;
        records.extend(rows.into_iter().map(Record::Source));
        records.push(Record::Log {
            hash: task.hash.clone(),
            time: now,
            line: "Added another torrent with the same content as a backup source".to_owned(),
        });
        self.tell(&Notice::SourceAdded { source: new.hash }, Some(&task));
        Ok(Handed::New(task))
    }

    fn set_settings(&mut self, settings: Settings, passwords: BTreeMap<String, String>) {
        let before = self.config.settings.clone();
        self.saver.next.settings = Some(settings.to_json());
        let mut all = self.config.passwords.clone();
        for (id, password) in passwords {
            let secret = format!("proxy:{id}");
            self.saver.next.secrets.insert(secret, password.clone());
            all.insert(id, password);
        }
        self.config = Config::new(settings, all);
        self.net.set_proxies(Proxies::clone(&self.config.proxies));
        self.has_changed = true;
        self.has_to_plan = true;
        let schedule = &self.config.settings.schedule;
        if (schedule.enabled, &schedule.days) != (before.schedule.enabled, &before.schedule.days) {
            self.schedule.forget_phase();
            let mode = self.schedule.phase(&self.config.settings, self.clock).mode;
            let notice = self.schedule.carry.timetable_set(mode);
            self.tell(&notice, None);
        }
        self.engines.apply(&self.config.engine(self.memory));
        let seeding = self.config.seeding != before.seeding();
        for key in Vec::from_iter(self.entries.keys().copied()) {
            let _ = self.step(key, Event::Settings { seeding });
        }
    }

    pub(super) fn take_key(&mut self) -> Key {
        let key = self.next_key;
        self.next_key = Key(key.0 + 1);
        key
    }
}

fn sees(owner: Option<&str>) -> impl Fn(&Task) -> bool {
    move |task| owner.is_none_or(|owner| task.owner == owner)
}
