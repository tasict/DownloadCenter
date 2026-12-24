//! Steps of tasks, and what they ask for.

use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use dcd_engine as engine;
use dcd_logs::log;
use dcd_store::NewEvent;
use dcd_torrent::Torrent;
use tokio::task::JoinSet;

use super::Message;
use super::engines::Open;
use super::entry::{Chore, Entry, Key, What};
use super::line::Order;
use super::records::Record;
use super::run::Coordinator;
use super::torrents::{Facts, Held, Torrents};
use super::work::{Notes, Stop, Work};
use crate::error::Error;
use crate::event::{Details, EventTask, Notice};
use crate::request::Inputs;
use crate::state::{Kind, Link, State, Ticket};
use crate::step::{
    Action, Answer, Context, Effects, Event, INTERNAL, Job, Joined, Outcome, Save, Step, Tidy,
    broken, proxy_url, step,
};
use crate::task::Task;
use crate::writes::Written;

/// What the engine is asked for to add a task, ready to be sent.
pub(super) struct Request {
    /// What the engine will call the task.
    pub reference: String,
    pub add: Box<engine::Add>,
    pub terms: engine::Terms,
    pub joined: Joined,
    /// What the `.torrent` file says that was read for it.
    pub facts: Option<Facts>,
}

impl Coordinator {
    /// Has a task deal with something, and sees to what it asks for.
    pub(super) fn step(&mut self, key: Key, event: Event) -> Result<Answer, Error> {
        let answer = self.guard(key, |this| this.take_step(key, event));
        answer.unwrap_or_else(|| Err(Error::Other(INTERNAL.to_owned())))
    }

    /// Does something about one task. A panic is the failure of this task, and
    /// everything else goes on. `None` then.
    pub(super) fn guard<T>(&mut self, key: Key, work: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if let Ok(done) = catch_unwind(AssertUnwindSafe(|| work(self))) {
            return Some(done);
        }
        self.give_up(key);
        None
    }

    /// Something is wrong with this task that nobody thought of.
    pub(super) fn give_up(&mut self, key: Key) {
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        // Whatever it is waiting for, it does not ask again by itself
        entry.is_broken = true;
        entry.due = None;
        self.has_changed = true;
        let failed = matches!(entry.task.state, State::Failed(_));
        if failed {
            return;
        }
        log!("internal error: {} fails because of it", entry.task.hash);
        let fail = AssertUnwindSafe(|| {
            let Some(entry) = self.entries.get(&key) else {
                return;
            };
            let task = Task::clone(&entry.task);
            let step = self.with_context(entry, |context| broken(task, context));
            let _ = self.keep_step(key, step);
        });
        let _ = catch_unwind(fail);
    }

    fn take_step(&mut self, key: Key, event: Event) -> Result<Answer, Error> {
        let Some(entry) = self.entries.get_mut(&key) else {
            return Err(Error::NotFound);
        };
        entry.is_broken = false;
        let entry = &self.entries[&key];
        let task = Task::clone(&entry.task);
        let step = self.with_context(entry, |context| step(task, event, context));
        self.keep_step(key, step)
    }

    fn with_context<T>(&self, entry: &Entry, step: impl FnOnce(&Context<'_>) -> T) -> T {
        let facts = entry.facts.as_deref();
        step(&Context {
            clock: self.clock,
            ticket: self.next_ticket,
            engine: self.engines.caps(entry.task.kind),
            admin: self.host.is_admin(&entry.task.owner),
            proxies: &self.config.proxies,
            health: self.config.health,
            seeding: self.config.seeding,
            trackers: facts.map_or(&[], |facts| &facts.trackers),
            // Until its file was read, a torrent counts as private: nobody else
            // may hear of one that is
            private: facts.map_or(entry.task.magnet_link().is_none(), |facts| facts.private),
        })
    }

    fn keep_step(&mut self, key: Key, step: Step) -> Result<Answer, Error> {
        let Step {
            task,
            effects,
            answer,
            ticket,
        } = step;
        self.next_ticket = ticket;
        let Some(entry) = self.entries.get_mut(&key) else {
            return answer;
        };
        let was_listed = entry.is_listed();
        let task = Arc::new(task);
        entry.task = task.clone();
        // Nobody waits for that address any more
        if !matches!(task.link, Link::Resolving(_))
            && let Some(looking) = entry.resolving.take()
        {
            looking.abort();
        }
        match (was_listed, entry.is_listed()) {
            (true, false) => {
                self.listed.remove(&task.hash);
                entry.held.iter_mut().for_each(Held::release);
            }
            (false, true) => drop(self.listed.insert(task.hash.clone(), key)),
            _ => {}
        }
        (self.has_changed, self.has_to_plan) = (true, true);
        self.see_to(key, task, effects);
        self.look_at_clock(key);
        answer
    }

    fn see_to(&mut self, key: Key, task: Arc<Task>, effects: Effects) {
        let Effects {
            log,
            notices,
            files,
            save,
            actions,
        } = effects;
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        // The database knows only its heir
        let is_stored = entry.heir.is_none();
        for line in log.into_iter().filter(|_| is_stored) {
            self.saver.next.others.push(Record::Log {
                hash: task.hash.clone(),
                time: self.clock.unix,
                line,
            });
        }
        if let Some(files) = files.filter(|_| is_stored) {
            self.saver.next.files.insert(task.hash.clone(), files);
        }
        if save != Save::Later && is_stored {
            self.saver.next.rows.insert(task.hash.clone(), task.row());
            entry.written = Written::new(&task, self.clock);
        }
        for notice in &notices {
            self.tell(notice, Some(&task));
        }
        for action in &actions {
            self.engines.note_owed(&task, action, &mut self.saver);
        }
        let tidies = actions.iter().filter_map(|action| match action {
            Action::Tidy(tidy) => Some(tidy.clone()),
            _ => None,
        });
        let tidies: Vec<Tidy> = tidies.collect();
        if !tidies.is_empty()
            && let Some(entry) = self.entries.get_mut(&key)
        {
            entry.tidying.extend(tidies);
            self.note_tidying(key);
        }
        if actions.is_empty() {
            return;
        }
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        let batch = if save == Save::First {
            self.saver.last()
        } else {
            0
        };
        if !self.saver.has_stored(batch) || !entry.waiting.is_empty() {
            entry.waiting.push_back((batch, task, actions));
        } else {
            self.act(key, &task, actions);
        }
    }

    /// Records an event. Nobody hears of it before it is stored, together with
    /// everything else that was recorded until then.
    pub(super) fn tell(&mut self, notice: &Notice, about: Option<&Task>) {
        let owner = about.map_or("", |task| &task.owner);
        let shown = |folder: &str| self.host.shown_folder(owner, folder);
        let details = Details {
            task: about.map(|task| EventTask::new(task, shown(task.final_dir()))),
            data: notice.data(shown),
        };
        self.saver.next.events.push(NewEvent {
            kind: notice.name().to_owned(),
            time: self.clock.unix,
            owner: owner.to_owned(),
            task: about.map_or_else(String::new, |task| task.hash.clone()),
            data: serde_json::to_string(&details).unwrap_or_default(),
        });
    }

    /// Does what waited for a batch that is stored now.
    pub(super) fn act_on_stored(&mut self) {
        let keys: Vec<Key> = self
            .entries
            .iter()
            .filter(|(_, entry)| !entry.waiting.is_empty())
            .map(|(key, _)| *key)
            .collect();
        for key in keys {
            while let Some(entry) = self.entries.get_mut(&key)
                && let Some((_, task, actions)) = entry
                    .waiting
                    .pop_front_if(|(batch, ..)| self.saver.has_stored(*batch))
            {
                self.act(key, &task, actions);
            }
            self.look_at_clock(key);
        }
    }

    pub(super) fn look_at_clock(&mut self, key: Key) {
        if let Some(entry) = self.entries.get_mut(&key) {
            let connected = self.engines.caps(entry.task.kind).is_some();
            entry.look_at_clock(self.clock, connected);
        }
    }

    /// Carries out what a step asked for. When the daemon stops, nothing new is
    /// begun: after the next start the task asks for it again.
    fn act(&mut self, key: Key, task: &Arc<Task>, actions: Vec<Action>) {
        if self.stopping.is_some() {
            return;
        }
        for action in actions {
            match action {
                Action::Engine {
                    ticket,
                    reference,
                    command,
                } => self
                    .engines
                    .tell(task.kind, Some(key), reference, ticket, command),
                Action::Start {
                    ticket,
                    job: Job::Resolve,
                } => self.begin(key, Some((ticket, Job::Resolve)), |this| {
                    this.resolve(key, task, ticket);
                }),
                Action::Start { ticket, job } => self.add_chore(key, task, What::Job(ticket, job)),
                Action::Cancel(ticket) => self.cancel(key, ticket),
                Action::Tidy(tidy) => self.add_chore(key, task, What::Tidy(tidy)),
            }
        }
    }

    fn resolve(&mut self, key: Key, task: &Arc<Task>, ticket: Ticket) {
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        let sites = self.sites.clone();
        let (inbox, task) = (self.inbox.clone(), task.clone());
        let looking = async move {
            // In a task of its own, so that a panic is an answer as well
            let mut looking = JoinSet::new();
            looking.spawn(async move { sites.resolve(task).await });
            let found = match looking.join_next().await {
                Some(Ok(found)) => found,
                _ => {
                    log!("internal error while a link was looked up");
                    Err(INTERNAL.to_owned())
                }
            };
            let _ = inbox.send(Message::Done(key, ticket, Outcome::Resolved(found)));
        };
        let looking = tokio::spawn(looking).abort_handle();
        if let Some(before) = entry.resolving.replace(looking) {
            before.abort();
        }
    }

    /// The proxy its download goes through, as a URL.
    fn proxy_of(&self, task: &Task) -> Result<Option<String>, Error> {
        let admin = self.host.is_admin(&task.owner);
        let link = task.proxy_link().as_bytes();
        let profile = self
            .config
            .proxies
            .choose(&task.options.proxy, link, admin)?;
        profile.map(proxy_url).transpose()
    }

    pub(super) fn add_chore(&mut self, key: Key, task: &Arc<Task>, what: What) {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.chores.push_back(Chore {
                task: task.clone(),
                what,
            });
            self.work_on(key);
        }
    }

    /// Nobody waits for this job any more: it ends soon, or is not even begun.
    fn cancel(&mut self, key: Key, ticket: Ticket) {
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        let is_this = |chore: &Chore| matches!(chore.what, What::Job(asked, _) if asked == ticket);
        entry.chores.retain(|chore| !is_this(chore));
        if let Some((_, cancel)) = entry.job.as_ref().filter(|(asked, _)| *asked == ticket) {
            cancel.cancel();
        }
    }

    /// Starts the next piece of work on the files of a task, if none is under
    /// way.
    fn work_on(&mut self, key: Key) {
        while let Some(entry) = self.entries.get_mut(&key)
            && !entry.is_working
            && let Some(Chore { task, what }) = entry.chores.pop_front()
        {
            let resumed = entry.removed_before;
            let job = match &what {
                What::Job(ticket, job) => Some((*ticket, job.clone())),
                What::Tidy(_) | What::Learn | What::Locate => None,
            };
            self.begin(key, job, |this| this.start_chore(key, task, what, resumed));
        }
    }

    /// Starts a job. If that goes wrong, this is the answer to it, for the task
    /// must not wait for one that never comes.
    fn begin(&mut self, key: Key, job: Option<(Ticket, Job)>, start: impl FnOnce(&mut Self)) {
        if catch_unwind(AssertUnwindSafe(|| start(self))).is_ok() {
            return;
        }
        if let Some(entry) = self.entries.get(&key) {
            log!("internal error: no work is begun for {}", entry.task.hash);
        }
        if let Some((ticket, job)) = job {
            let _ = self.done(key, ticket, Outcome::failed(&job, INTERNAL));
        }
    }

    fn start_chore(&mut self, key: Key, task: Arc<Task>, what: What, resumed: bool) {
        let mut work = self.work(key, task);
        if let What::Job(ticket, Job::Add) = what {
            return self.build_request(key, work, ticket);
        }
        if let What::Job(ticket, _) = what
            && let Some(entry) = self.entries.get_mut(&key)
        {
            entry.job = Some((ticket, work.stop.cancelled.clone()));
        }
        let (files, torrents) = (self.files.clone(), self.torrents.clone());
        let inbox = self.inbox.clone();
        let owner = work.task.owner.clone();
        let takes_long = matches!(what, What::Job(_, Job::TakeOver));
        let does = move || {
            // It waited for a thread until now
            if work.is_stopping() {
                return Some(Message::Worked(key, None));
            }
            let outcome = caught(&work.task.hash.clone(), || {
                work.fill();
                match &what {
                    What::Tidy(tidy) => {
                        files.tidy(&work, tidy);
                        if !work.stop.was_heard() {
                            let _ = inbox.send(Message::Tidied(key, tidy.clone()));
                        }
                        None
                    }
                    What::Learn => {
                        let content = torrents.read(&work.task.hash).ok().flatten();
                        let torrent = content.and_then(|content| Torrent::parse(content).ok());
                        if let Some(torrent) = torrent {
                            let _ = inbox.send(Message::Learned(key, Facts::new(&torrent)));
                        }
                        None
                    }
                    What::Locate => {
                        if files.is_misplaced(&work) {
                            let _ = inbox.send(Message::Misplaced(key));
                        }
                        None
                    }
                    What::Job(ticket, job) => {
                        let outcome = match job {
                            Job::Prepare => Outcome::Prepared(files.prepare(&work)),
                            Job::TakeOver => {
                                let torrent = work.torrent(&torrents);
                                let torrent = torrent.ok_or_else(|| NO_TORRENT.to_owned());
                                let taken = torrent.and_then(|t| files.take_over(&work, &t));
                                if let Err(why) = &taken {
                                    let hash = &work.task.hash;
                                    log!("{hash}: nothing is taken over: {why}");
                                }
                                Outcome::TakenOver(taken)
                            }
                            Job::HandOver { was_begun } => {
                                let torrent = work.torrent(&torrents);
                                let handed = files.hand_over(&work, torrent.as_ref(), *was_begun);
                                Outcome::HandedOver(handed)
                            }
                            Job::MoveFiles => Outcome::FilesMoved(files.move_files(&work)),
                            Job::CleanUp => {
                                files.clean_up(&work, resumed);
                                Outcome::CleanedUp
                            }
                            Job::Resolve | Job::Add => return None,
                        };
                        Some((*ticket, outcome))
                    }
                }
            });
            let outcome = outcome.unwrap_or_else(|| match &what {
                What::Job(ticket, job) => Some((*ticket, Outcome::failed(job, INTERNAL))),
                What::Tidy(_) | What::Learn | What::Locate => None,
            });
            // It gave up, and is done again after the next start
            let outcome = outcome.filter(|_| !work.stop.was_heard());
            Some(Message::Worked(key, outcome))
        };
        if takes_long {
            self.is_working_on(key);
            self.start_check(&owner, does);
        } else {
            self.start_work(key, does);
        }
    }

    /// Has work done on the files of a task. Until [`has_worked`] nothing else is
    /// done on them.
    ///
    /// [`has_worked`]: Coordinator::has_worked
    fn start_work(&mut self, key: Key, work: impl FnOnce() -> Option<Message> + Send + 'static) {
        self.is_working_on(key);
        self.start_job(work);
    }

    fn is_working_on(&mut self, key: Key) {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.is_working = true;
        }
    }

    fn work(&self, key: Key, task: Arc<Task>) -> Work {
        let files = task.live.files.clone();
        let sources = self.entries.get(&key).map(|entry| &entry.sources);
        Work {
            is_counted: files.is_some(),
            admin: self.host.is_admin(&task.owner),
            notes: Notes::new(self.store.clone(), &task),
            files: files.unwrap_or_default(),
            stop: Stop::new(self.stop.clone()),
            source: sources
                .filter(|sources| sources.len() > 1)
                .and_then(|sources| sources.iter().find(|source| source.active))
                .map(|source| source.source_hash.clone()),
            task,
        }
    }

    /// Reads what the request that adds a task to its engine needs.
    fn build_request(&mut self, key: Key, mut work: Work, ticket: Ticket) {
        let task = &work.task;
        let mut inputs = Inputs {
            admin: work.admin,
            seeding: self.config.seeding,
            max_peers: self.config.settings.torrent.torrent_max_conn,
            torrent_up: self.config.settings.torrent.torrent_max_up,
            ..Inputs::default()
        };
        let proxy = match task.kind {
            Kind::Bt => Ok(None),
            Kind::Http | Kind::Ftp => self.proxy_of(task),
        };
        let (files, sites) = (self.files.clone(), self.sites.clone());
        let torrents = self.torrents.clone();
        let engine = self.engines.name(task.kind);
        let facts = self.entries.get(&key).and_then(|entry| entry.facts.clone());
        self.start_work(key, move || {
            if work.is_stopping() {
                return Some(Message::Worked(key, None));
            }
            let build = |work: &mut Work| -> Result<Request, String> {
                work.fill();
                let task = &work.task;
                inputs.proxy = proxy
                    .map_err(|error| error.to_string())?
                    .unwrap_or_default();
                let mut torrent = None;
                if task.kind == Kind::Bt {
                    let has_file = facts.as_ref().is_none_or(|facts| facts.has_file());
                    let content = match has_file {
                        true => work.torrent_file(&torrents),
                        false => Ok(None),
                    };
                    inputs.torrent = content
                        .map_err(|error| error.to_string())?
                        .unwrap_or_default();
                    torrent = Torrent::parse(&*inputs.torrent).ok();
                    // The daemon ended after another task got its file, and
                    // before it was stored that this one is gone
                    if let (Some(facts), Some(torrent)) = (&facts, &torrent)
                        && facts.is_replaced_by(torrent)
                    {
                        return Err(REPLACED.to_owned());
                    }
                    inputs.folder = Some(files.folder(work)?);
                } else if task.options.hoster.is_empty() {
                    inputs.login = sites.login(task);
                }
                let (proxy, admin) = (inputs.proxy.clone(), inputs.admin);
                let add = task.request(inputs)?;
                Ok(Request {
                    reference: torrent
                        .as_ref()
                        .map_or(&*task.hash, |torrent| torrent.info_hash())
                        .to_owned(),
                    terms: engine::Terms {
                        admin,
                        by_program: task.options.guarded,
                        proxy: task.options.proxy.clone(),
                        official: task.options.official,
                    },
                    joined: Joined {
                        engine: engine.to_owned(),
                        proxy,
                        guard: add.guard,
                        ..Joined::default()
                    },
                    facts: torrent.as_ref().map(Facts::new),
                    add: Box::new(add),
                })
            };
            let request = caught(&work.task.hash.clone(), || build(&mut work));
            let request = request.unwrap_or_else(|| Err(INTERNAL.to_owned()));
            Some(Message::Built(key, ticket, request.map(Box::new)))
        });
    }

    /// The request for the engine is ready. Meanwhile the connection may be lost,
    /// and the task waits for another one.
    pub(super) fn send_request(
        &mut self,
        key: Key,
        ticket: Ticket,
        request: Result<Box<Request>, String>,
    ) {
        self.has_worked(key);
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        let is_wanted = matches!(&entry.task.link, Link::Adding(adding) if adding.ticket == ticket);
        if !is_wanted || self.stopping.is_some() {
            return;
        }
        let request = match request {
            Ok(request) => *request,
            Err(why) => {
                let error = engine::Error::Other(why);
                let _ = self.done(key, ticket, Outcome::Added(Err(error)));
                return;
            }
        };
        let kind = entry.task.kind;
        if let Some(facts) = request.facts {
            self.learn(key, facts);
        }
        let open = Open {
            key: Some(key),
            reference: request.reference.clone(),
            joined: Some(request.joined),
            is_removal: false,
        };
        let order = Order::Add {
            reference: request.reference,
            ticket,
            add: request.add,
            terms: request.terms,
        };
        self.engines.send(kind, ticket, open, order);
    }

    /// Notes what is still to be tidied up for a task.
    fn note_tidying(&mut self, key: Key) {
        if let Some(entry) = self.entries.get(&key).filter(|entry| entry.heir.is_none()) {
            let json = serde_json::to_string(&entry.tidying).ok();
            let json = json.filter(|_| !entry.tidying.is_empty());
            let note = (entry.task.hash.clone(), Entry::TIDYING);
            self.saver.next.notes.insert(note, json);
        }
    }

    pub(super) fn tidied(&mut self, key: Key, done: &Tidy) {
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        if let Some(at) = entry.tidying.iter().position(|tidy| tidy == done) {
            entry.tidying.remove(at);
            self.note_tidying(key);
        }
    }

    /// Notes what the `.torrent` file of a task says, if that is new.
    pub(super) fn learn(&mut self, key: Key, facts: Facts) {
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        if entry.facts.as_deref() == Some(&facts) {
            return;
        }
        if entry.heir.is_none()
            && let Ok(json) = serde_json::to_string(&facts)
        {
            let note = (entry.task.hash.clone(), Facts::KEY);
            self.saver.next.notes.insert(note, Some(json));
        }
        entry.facts = Some(Arc::new(facts));
        self.has_changed = true;
    }

    /// The result of a request or a job.
    pub(super) fn done(
        &mut self,
        key: Key,
        ticket: Ticket,
        outcome: Outcome,
    ) -> Result<Answer, Error> {
        let event = Event::Done { ticket, outcome };
        let again = event.clone();
        self.guard(key, |this| this.take_step(key, event))
            // It has failed now, but as long as it does not hear of this, it
            // waits for it
            .or_else(|| self.guard(key, |this| this.take_step(key, again)))
            .unwrap_or_else(|| Err(Error::Other(INTERNAL.to_owned())))
    }

    /// The work on the files of a task has ended, and the next can begin.
    pub(super) fn has_worked(&mut self, key: Key) {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.is_working = false;
            entry.job = None;
        }
        self.work_on(key);
        self.look_at_clock(key);
    }
}

/// Only the log of the daemon says so.
const NO_TORRENT: &str = "its .torrent file cannot be read";
/// The file there is another task's by now.
const REPLACED: &str = "The .torrent file of this task cannot be found";

impl Work {
    /// The content of the `.torrent` file it is downloaded from.
    fn torrent_file(&self, torrents: &Torrents) -> io::Result<Option<Vec<u8>>> {
        match &self.source {
            Some(active) => torrents.read_source(&self.task.hash, active),
            None => torrents.read(&self.task.hash),
        }
    }

    fn torrent(&self, torrents: &Torrents) -> Option<Torrent> {
        let content = self.torrent_file(torrents).ok().flatten()?;
        Torrent::parse(content).ok()
    }
}

/// The work of one job. `None` when it panicked.
fn caught<T>(hash: &str, work: impl FnOnce() -> T) -> Option<T> {
    let result = catch_unwind(AssertUnwindSafe(work));
    result
        .inspect_err(|_| log!("internal error in the work on the files of {hash}"))
        .ok()
}

impl Entry {
    pub fn is_adding(&self, reference: &str) -> bool {
        matches!(self.task.link, Link::Adding(_)) && self.has_source(reference)
    }
}
