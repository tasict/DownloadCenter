//! What the coordinator finds in the database when it starts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dcd_net::Proxies;
use dcd_store::{Db, EngineOpRow, Error, SourceRow, TaskRow};
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::watch;

use super::engines::{Engines, Which};
use super::entry::{Entry, Key, UNDO_WITHIN, What};
use super::handle::{Handle, Shared};
use super::jobs::Jobs;
use super::journal::Journal;
use super::records::{Record, Saver, login_of};
use super::routines::Routines;
use super::run::{Config, Coordinator, Scheduler};
use super::torrents::{Facts, Torrents};
use super::{Message, Setup};
use crate::memory::MemoryProfile;
use crate::options::Options;
use crate::settings::Loaded;
use crate::state::{Kind, Leaving, Link, State, Ticket};
use crate::step::Tidy;
use crate::task::Task;

/// So many pieces of work on files at a time.
const JOBS: usize = 8;
const JOBS_WITH_LITTLE_MEMORY: usize = 4;

/// The folder the official package downloads into, in the share it was set to.
const OFFICIAL_TEMP: &str = "/@DownloadStationTempFiles/";

/// What the database says.
struct Stored {
    /// Those of the list, and removed ones that can be brought back or are not
    /// cleaned up yet.
    tasks: Vec<TaskRow>,
    sources: BTreeMap<String, Vec<SourceRow>>,
    facts: BTreeMap<String, Facts>,
    /// What was to be tidied up when the daemon ended.
    tidying: BTreeMap<String, Vec<Tidy>>,
    owed: Vec<EngineOpRow>,
    /// Tasks that are gone, but for the login that was typed in for them.
    leftovers: Vec<String>,
    /// The passwords of the proxies, and the one versions up to 0.9.1 had.
    passwords: BTreeMap<String, String>,
    old_password: String,
    last_event: i64,
}

fn read(db: &Db<'_>, proxies: &[String], now: i64) -> Result<Stored, Error> {
    let mut stored = Stored {
        tasks: db.tasks()?,
        sources: BTreeMap::new(),
        facts: BTreeMap::new(),
        tidying: BTreeMap::new(),
        owed: db.engine_ops()?,
        leftovers: Vec::new(),
        passwords: BTreeMap::new(),
        old_password: db.secret("proxy:password")?.unwrap_or_default(),
        last_event: db.last_event_id()?,
    };
    for row in db.removed_tasks(None, usize::MAX >> 1)? {
        let is_kept = now - row.removed_at <= UNDO_WITHIN;
        if is_kept || Options::parse(&row.options).cleanup {
            stored.tasks.push(row);
        } else if db.secret(&login_of(&row.hash))?.is_some() {
            stored.leftovers.push(row.hash);
        }
    }
    for source in db.all_sources()? {
        let sources = stored.sources.entry(source.task_hash.clone());
        sources.or_default().push(source);
    }
    for (hash, key, value) in db.all_extras()? {
        // What cannot be read is as if it was not there
        match key.as_str() {
            Facts::KEY => {
                if let Ok(facts) = serde_json::from_str(&value) {
                    stored.facts.insert(hash, facts);
                }
            }
            Entry::TIDYING => {
                if let Ok(tidying) = serde_json::from_str(&value) {
                    stored.tidying.insert(hash, tidying);
                }
            }
            _ => {}
        }
    }
    for id in proxies {
        if let Some(password) = db.secret(&format!("proxy:{id}"))? {
            stored.passwords.insert(id.clone(), password);
        }
    }
    Ok(stored)
}

impl Handle {
    /// Takes over the tasks of the database, and goes on with them. Fails when it
    /// cannot be read.
    pub async fn start(setup: Setup) -> Result<Handle, Error> {
        let clock = setup.time.now();
        let Loaded {
            settings,
            migrated,
            password_to,
        } = setup.settings;
        let proxies = settings.proxy.profiles.iter();
        let proxies: Vec<String> = proxies.map(|profile| profile.id.clone()).collect();
        let read = move |db: &Db<'_>| read(db, &proxies, clock.unix);
        let mut stored = setup.store.read(read).await?;

        let journal = Journal::new(setup.store.clone());
        let mut saver = Saver::new(setup.store.clone(), journal.clone());
        if migrated {
            saver.next.settings = Some(settings.to_json());
            let password = std::mem::take(&mut stored.old_password);
            let secrets = &mut saver.next.secrets;
            secrets.insert("proxy:password".to_owned(), String::new());
            if let Some(id) = password_to {
                secrets.insert(format!("proxy:{id}"), password.clone());
                stored.passwords.insert(id, password);
            }
        }
        let leftovers = stored.leftovers.drain(..).map(|hash| Record::Forgotten {
            hash,
            with_torrent: false,
        });
        saver.next.others.extend(leftovers);

        let (inbox, messages) = unbounded_channel::<Message>();
        let config = Config::new(settings, stored.passwords.clone());
        setup.net.set_proxies(Proxies::clone(&config.proxies));
        let engines = [setup.urls.clone(), setup.torrents.clone()];
        let mut coordinator = Coordinator {
            torrents: Torrents::new(&setup.torrent_dir),
            engines: Engines::new(engines, &setup.time, setup.ticks, &inbox),
            taking_over: Jobs::new("take-over", 2, dcd_sys::yield_to_others),
            jobs: Jobs::new(
                "files",
                match setup.memory {
                    MemoryProfile::Normal => JOBS,
                    MemoryProfile::Low => JOBS_WITH_LITTLE_MEMORY,
                },
                || {},
            ),
            store: setup.store.clone(),
            time: setup.time.clone(),
            host: setup.host,
            sites: setup.sites,
            files: setup.files,
            memory: setup.memory,
            dev: setup.dev,
            ticks: setup.ticks,
            config,
            net: setup.net,
            entries: BTreeMap::new(),
            listed: BTreeMap::new(),
            saver,
            working: 0,
            routines: Routines::new(clock.steady),
            clock,
            next_ticket: Ticket(1),
            next_key: Key(1),
            has_changed: true,
            has_to_plan: true,
            schedule: Scheduler::default(),
            rates: Arc::default(),
            inbox: inbox.clone(),
            snapshot: watch::Sender::default(),
            beat: Arc::default(),
            replies: Vec::new(),
            asking: BTreeMap::new(),
            awaited: Vec::new(),
            stop: Arc::default(),
            stopping: None,
        };
        coordinator.take_over(&mut stored);
        coordinator
            .engines
            .apply(&coordinator.config.engine(setup.memory));
        let view = Arc::new(coordinator.view());
        coordinator.snapshot.send_replace(view);

        Ok(Handle::new(Shared {
            inbox,
            snapshot: coordinator.snapshot.subscribe(),
            beat: coordinator.beat.clone(),
            time: setup.time,
            store: setup.store,
            journal,
            first_event: stored.last_event,
            bt: setup.torrents,
            torrents: coordinator.torrents.clone(),
            runs: tokio::spawn(coordinator.run(messages)).abort_handle(),
        }))
    }
}

impl Coordinator {
    fn take_over(&mut self, stored: &mut Stored) {
        let mut owed = self.owed(stored);
        for row in stored.tasks.drain(..) {
            let key = self.take_key();
            let removal = owed.remove(&row.hash);
            let task = Task::from_row(row, removal.clone());
            let hash = task.hash.clone();
            let kind = task.kind;
            let is_listed = !task.is_removed();
            let hold = |hash: &String| {
                let own = is_listed.then(|| self.torrents.take(hash)).flatten();
                own.unwrap_or_else(|| self.torrents.hold(hash))
            };
            let mut entry = Entry::new(task, hold(&hash), self.clock);
            // After that was noted as stored, so that it is stored as well
            Arc::make_mut(&mut entry.task).go_on_in_official_folder();
            entry.sources = stored.sources.remove(&hash).unwrap_or_default();
            let others = entry.sources.iter().map(|source| &source.source_hash);
            let others = others.filter(|other| **other != hash).map(hold);
            entry.held.extend(others);
            entry.facts = stored.facts.remove(&hash).map(Arc::new);
            entry.tidying = stored.tidying.remove(&hash).unwrap_or_default();
            entry.removed_before = entry.task.is_removed();
            let tidying = entry.tidying.clone();
            let task = entry.task.clone();
            let has_facts = entry.facts.is_some();
            if entry.is_listed() {
                self.listed.insert(hash, key);
            }
            self.entries.insert(key, entry);
            if let Some(leaving) = removal {
                let Leaving {
                    ticket,
                    reference,
                    comes_back,
                } = leaving;
                let remove = dcd_engine::Command::Remove { comes_back };
                self.engines
                    .tell(kind, Some(key), reference, ticket, remove);
            }

            for tidy in tidying {
                self.add_chore(key, &task, What::Tidy(tidy));
            }
            if task.is_removed() {
                continue;
            }
            if kind == Kind::Bt && task.magnet_link().is_none() && !has_facts {
                self.add_chore(key, &task, What::Learn);
            }
            if matches!(task.link, Link::Lost(_)) && task.in_temp() {
                self.add_chore(key, &task, What::Locate);
            }
            if kind == Kind::Bt && task.state == State::Done && !self.dev {
                // Versions up to 1.0.2 left them behind
                let folders = vec![task.save_dir().to_owned()];
                self.add_chore(key, &task, What::Tidy(Tidy::PartFiles(folders)));
            }
        }
    }

    /// Asks the engines for the removals they still owe. Returns those that
    /// tasks wait for, by the id.
    fn owed(&mut self, stored: &Stored) -> BTreeMap<String, Leaving> {
        let mut owed = BTreeMap::new();
        let mut asked = BTreeSet::new();
        for EngineOpRow { op, .. } in &stored.owed {
            let which = [Which::Urls, Which::Torrents]
                .into_iter()
                .find(|which| self.engines.name(*which) == op.engine);
            let Some(which) = which.filter(|_| op.op == "remove") else {
                continue;
            };
            let reference = &op.engine_ref;
            if !asked.insert((which, reference.clone())) {
                continue;
            }
            let is_source = |hash: &String| {
                let sources = stored.sources.get(hash).into_iter().flatten();
                sources.into_iter().any(|s| s.source_hash == *reference)
            };
            let waits = stored.tasks.iter().find(|row| {
                Which::from(Kind::from_name(&row.kind)) == which
                    && row.engine_ref.is_empty()
                    && (row.hash == *reference || is_source(&row.hash))
                    && !owed.contains_key(&row.hash)
            });
            let ticket = self.take_ticket();
            match waits {
                Some(row) => {
                    let mut sources = stored.sources.get(&row.hash).into_iter().flatten();
                    let active = sources.find(|source| source.active);
                    let active = active.map_or(&row.hash, |source| &source.source_hash);
                    let is_over = row.removed_at != 0 || row.state == State::Done.name();
                    let leaving = Leaving {
                        ticket,
                        reference: reference.clone(),
                        comes_back: active == reference && !is_over,
                    };
                    owed.insert(row.hash.clone(), leaving);
                }
                None => {
                    let remove = dcd_engine::Command::Remove { comes_back: false };
                    self.engines
                        .tell(which, None, reference.clone(), ticket, remove);
                }
            }
        }
        owed
    }
}

impl Task {
    /// Versions of 0.9 downloaded imported torrents where the official package
    /// had begun with them, without saying so.
    fn go_on_in_official_folder(&mut self) {
        let is_unfinished = !matches!(self.state, State::Moving(_) | State::Done);
        if self.kind != Kind::Bt
            || !self.options.official
            || !self.work_dir.is_empty()
            || !self.data_path.is_empty()
            || !is_unfinished
        {
            return;
        }
        if let Some(at) = self.temp_dir.find(OFFICIAL_TEMP).filter(|at| *at > 0) {
            let share = self.temp_dir[..at].to_owned();
            self.work_dir = std::mem::replace(&mut self.temp_dir, share);
        }
    }
}
