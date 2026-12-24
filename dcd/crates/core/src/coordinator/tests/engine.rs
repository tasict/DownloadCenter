//! An engine that has nothing but figures.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use dcd_engine::{
    Add, Added, Answer, Caps, Command, Connection, Engine, Error, File, Global, Health, Peer,
    State, Status, Statuses, Terms, Tracker,
};
use dcd_net::Net;
use dcd_torrent::Torrent;
use tokio::sync::{oneshot, watch};

use super::disk::Disk;

const MIB: i64 = 1 << 20;
/// The size of everything there is to download.
pub const SIZE: i64 = 20 * MIB;
/// A torrent seeds for that many seconds.
const SEEDS_FOR: i64 = 40;

pub struct FakeEngine {
    name: &'static str,
    health: watch::Sender<Health>,
    pub state: Arc<Mutex<Inside>>,
}

pub struct Inside {
    is_bt: bool,
    disk: Arc<Mutex<Disk>>,
    net: Net,
    /// How many proxies there were when it was given a task, each time.
    pub proxies: Vec<usize>,
    pub logins: Vec<(String, String)>,
    pub has: BTreeMap<String, Has>,
    /// All it was asked for, in the order it did that.
    pub done: Vec<(String, String)>,
    pub applied: Vec<Global>,
    /// Requests are answered when somebody lets them.
    pub holds: bool,
    waiting: VecDeque<Request>,
    connection: u64,
    pub listings: usize,
    /// So many removals fail before one is done.
    pub refusals: usize,
    /// Every request fails with that.
    pub broken: Option<Error>,
    /// The torrents it kept something of, for the next time it gets them.
    pub kept: BTreeSet<String>,
    /// It takes every task, and does not have it then. `true`: it says nothing of
    /// that when it is asked for something.
    pub loses: Option<bool>,
    /// A torrent never stops to seed.
    pub seeds_on: bool,
    /// Downloads get nothing.
    pub stalls: bool,
    pub commands: Vec<(String, Command)>,
    /// What nobody expects of it.
    pub panics: bool,
    /// What the tasks are is found out at once, but the answer has to wait.
    pub holds_listings: bool,
    said: Statuses,
    /// So many seconds until it names the files of all.
    files_due: i64,
}

type Request = Box<dyn FnOnce(&mut Inside) + Send>;

/// A task it has.
#[derive(Clone, Debug, Default)]
pub struct Has {
    /// The id of the task, which is also the name of its folder.
    pub task: String,
    pub running: bool,
    pub done: i64,
    pub seeded: i64,
    pub uploaded: i64,
    pub terms: Terms,
    /// Seconds until the files behind a magnet link are known.
    pub metadata: i64,
}

impl FakeEngine {
    pub fn new(name: &'static str, disk: &Arc<Mutex<Disk>>, net: &Net) -> Arc<FakeEngine> {
        Arc::new(FakeEngine {
            name,
            health: watch::Sender::new(Health::Starting),
            state: Arc::new(Mutex::new(Inside {
                is_bt: name == "libtorrent",
                disk: disk.clone(),
                net: net.clone(),
                proxies: Vec::new(),
                logins: Vec::new(),
                has: BTreeMap::new(),
                done: Vec::new(),
                applied: Vec::new(),
                holds: false,
                waiting: VecDeque::new(),
                connection: 0,
                listings: 0,
                refusals: 0,
                broken: None,
                kept: BTreeSet::new(),
                loses: None,
                seeds_on: false,
                stalls: false,
                commands: Vec::new(),
                panics: false,
                holds_listings: false,
                files_due: 0,
                said: Statuses::new(),
            })),
        })
    }

    pub fn state(&self) -> MutexGuard<'_, Inside> {
        self.state.lock().unwrap()
    }

    pub fn is_up(&self) -> bool {
        matches!(*self.health.borrow(), Health::Up(_))
    }

    pub fn connect(&self) {
        let number = {
            let mut state = self.state();
            state.connection += 1;
            state.connection
        };
        self.health
            .send_replace(Health::Up(Arc::new(FakeConnection {
                number,
                state: self.state.clone(),
            })));
    }

    /// The connection is lost. The first `heard` requests that wait are done, but
    /// nobody hears of it.
    pub fn disconnect(&self, why: &str, heard: usize) {
        self.lose(heard);
        self.health.send_replace(Health::Down(why.to_owned()));
    }

    pub fn restart_for_settings(&self) {
        self.lose(0);
        self.health.send_replace(Health::Starting);
    }

    /// The daemon was killed. The engine goes on, but only the first `heard`
    /// requests that wait are done.
    pub fn lose_daemon(&self, heard: usize) {
        self.void(heard);
        if self.is_up() {
            self.connect();
        }
    }

    /// What was asked for on this connection is void, whether anybody says so or
    /// not.
    fn void(&self, heard: usize) {
        let mut state = self.state();
        state.connection += 1;
        let mut waiting = std::mem::take(&mut state.waiting);
        for request in waiting.drain(..).take(heard) {
            request(&mut state);
        }
        // Whoever is not connected cannot wait for it to leave a folder. What it
        // still writes there is lost with it
        for has in state.has.values() {
            state.disk.lock().unwrap().is_left(&has.task);
        }
    }

    /// It ended.
    pub fn lose(&self, heard: usize) {
        self.void(heard);
        for has in self.state().has.values_mut() {
            has.running = false;
        }
    }

    /// Answers the first `count` requests that wait.
    pub fn answer(&self, count: usize) {
        let mut state = self.state();
        for _ in 0..count {
            let Some(request) = state.waiting.pop_front() else {
                return;
            };
            request(&mut state);
        }
    }

    pub fn let_go(&self) {
        (self.state().holds, self.state().holds_listings) = (false, false);
        self.answer(usize::MAX);
    }

    /// Time passes.
    pub fn pass(&self, seconds: i64) {
        if !self.is_up() {
            return;
        }
        let mut state = self.state();
        state.files_due -= seconds;
        let Inside {
            is_bt,
            disk,
            has,
            seeds_on,
            stalls,
            ..
        } = &mut *state;
        let mut disk = disk.lock().unwrap();
        for has in has.values_mut() {
            let task = &has.task;
            if !has.running {
                continue;
            }
            if has.metadata > 0 {
                has.metadata = (has.metadata - seconds).max(0);
            } else if has.done < SIZE {
                if *stalls {
                    continue;
                }
                has.done = SIZE.min(has.done + seconds * MIB);
                has.running = disk.progress(task, has.done);
            } else if *is_bt {
                has.seeded += seconds;
                has.running = *seeds_on || has.seeded < SEEDS_FOR;
            }
        }
    }
}

impl Inside {
    fn status(&self, has: &Has) -> Status {
        let is_complete = has.done >= SIZE && has.metadata == 0;
        let is_over = is_complete && (!self.is_bt || !self.seeds_on && has.seeded >= SEEDS_FOR);
        Status {
            state: match has.running {
                _ if is_over => State::Complete,
                true => State::Active,
                false => State::Paused,
            },
            name: "movie".to_owned(),
            total: if has.metadata > 0 { 0 } else { SIZE },
            completed: has.done,
            uploaded: has.uploaded,
            down_rate: i64::from(has.running && !is_complete && !self.stalls) * MIB,
            connections: i64::from(has.running),
            availability: -1.0,
            last_seen_complete: 7,
            seeding: self.is_bt && is_complete,
            is_metadata: has.metadata > 0,
            written: is_complete,
            ..Status::default()
        }
    }

    fn add(&mut self, add: &Add, terms: Terms) -> Result<Added, Error> {
        // It goes by the torrent it gets, whatever the id of the task is
        let torrent = Torrent::parse(&*add.torrent);
        let reference = torrent.map_or(add.hash.clone(), |t| t.info_hash().to_owned());
        self.done.push((reference.clone(), "add".to_owned()));
        self.proxies.push(self.net.proxies().profiles.len());
        self.logins.push((add.user.clone(), add.password.clone()));
        let mut disk = self.disk.lock().unwrap();
        disk.tell(&format!("engine: add {reference}"));
        let dir = match &add.folder {
            Some(folder) => &folder.path,
            None => &add.dir,
        };
        assert!(dir.ends_with(&add.hash), "{dir}");
        assert_eq!(add.folder.is_some(), self.is_bt);
        disk.is_added(&add.hash, self.is_bt, dir);
        let new = Has {
            task: add.hash.clone(),
            done: disk.has_of(&add.hash),
            metadata: if add.magnet.is_empty() { 0 } else { 3 },
            ..Has::default()
        };
        let added = Added {
            reference: reference.clone(),
            uploaded: 0,
        };
        if self.loses.is_some() && !self.has.contains_key(&reference) {
            disk.is_left(&add.hash);
            return Ok(added);
        }
        if self.is_bt {
            self.kept.insert(reference.clone());
        }
        let has = self.has.entry(reference).or_insert(new);
        (has.running, has.terms) = (false, terms);
        Ok(added)
    }

    fn command(&mut self, hash: &str, command: &Command) -> Result<bool, Error> {
        let name = match command {
            Command::Remove { .. } => "remove",
            Command::Resume => "resume",
            Command::Pause => "pause",
            _ => "set",
        };
        self.done.push((hash.to_owned(), name.to_owned()));
        self.commands.push((hash.to_owned(), command.clone()));
        self.disk
            .lock()
            .unwrap()
            .tell(&format!("engine: {name} {hash}"));
        if command.is_removal() {
            if self.refusals > 0 && self.has.contains_key(hash) {
                self.refusals -= 1;
                return Err(Error::Other("it still writes".to_owned()));
            }
            self.kept.remove(hash);
            let has = self.has.remove(hash).ok_or(Error::NotFound)?;
            self.disk.lock().unwrap().is_left(&has.task);
            return Ok(true);
        }
        let Some(has) = self.has.get_mut(hash) else {
            return self.loses.filter(|quiet| *quiet).ok_or(Error::NotFound);
        };
        match command {
            Command::Resume => {
                has.running = true;
                self.disk.lock().unwrap().is_used(&has.task);
            }
            Command::Pause => has.running = false,
            _ => {}
        }
        Ok(true)
    }

    /// Those that changed name their files, and all do once a minute. That is
    /// not kept: the next status without them is another one.
    fn statuses(&mut self, files: bool) -> Statuses {
        self.listings += 1;
        let all = files && self.files_due <= 0;
        if all {
            self.files_due = 60;
        }
        let before = std::mem::take(&mut self.said);
        let mut statuses = Statuses::new();
        for (hash, has) in &self.has {
            let status = self.status(has);
            let said = before.get(hash).filter(|said| ***said == status);
            let status = said.cloned().unwrap_or_else(|| Arc::new(status));
            statuses.insert(hash.clone(), status);
        }
        self.said.clone_from(&statuses);
        for (hash, status) in &mut statuses {
            let is_new = before.get(hash) != Some(status);
            if (all || files && is_new) && self.is_bt && !status.is_metadata {
                Arc::make_mut(status).files = Some(vec![File {
                    path: "movie".to_owned(),
                    size: SIZE,
                    completed: status.completed,
                    selected: true,
                    priority: 1,
                    ..File::default()
                }]);
            }
        }
        statuses
    }
}

struct FakeConnection {
    number: u64,
    state: Arc<Mutex<Inside>>,
}

impl FakeConnection {
    fn ask<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Inside) -> Result<T, Error> + Send + 'static,
    ) -> Answer<T> {
        let (tell, heard) = oneshot::channel();
        let mut state = self.state.lock().unwrap();
        if state.connection == self.number {
            let request = move |state: &mut Inside| {
                let broken = state.broken.clone();
                let _ = tell.send(broken.map_or_else(|| work(state), Err));
            };
            if state.holds {
                state.waiting.push_back(Box::new(request));
            } else {
                request(&mut state);
            }
        }
        Box::pin(async { heard.await.unwrap_or(Err(Error::Unreachable)) })
    }
}

impl Connection for FakeConnection {
    fn caps(&self) -> Caps {
        let state = self.state.lock().unwrap();
        let panics = state.panics;
        // Or nobody could ask it anything after that
        drop(state);
        assert!(!panics, "nobody thought of this");
        Caps {
            move_while_seeding: true,
            peer_refresh: true,
            adopt_data: true,
            sequential: true,
            ..Caps::default()
        }
    }

    fn add(&self, add: Add, terms: Terms) -> Answer<Added> {
        self.ask(move |state| state.add(&add, terms))
    }

    fn command(&self, reference: &str, command: Command) -> Answer<bool> {
        let reference = reference.to_owned();
        self.ask(move |state| state.command(&reference, &command))
    }

    fn statuses(&self, files: bool) -> Answer<Statuses> {
        let mut state = self.state.lock().unwrap();
        if state.holds_listings && !state.holds && state.connection == self.number {
            let statuses = state.statuses(files);
            let (tell, heard) = oneshot::channel();
            let request = |_: &mut Inside| drop(tell.send(Ok(statuses)));
            state.waiting.push_back(Box::new(request));
            return Box::pin(async { heard.await.unwrap_or(Err(Error::Unreachable)) });
        }
        drop(state);
        self.ask(move |state| Ok(state.statuses(files)))
    }

    fn peers(&self, _: &str) -> Answer<Vec<Peer>> {
        self.ask(|_| Ok(vec![Peer::default()]))
    }

    fn trackers(&self, _: &str) -> Answer<Vec<Tracker>> {
        self.ask(|_| Ok(Vec::new()))
    }
}

impl Engine for FakeEngine {
    fn name(&self) -> &'static str {
        self.name
    }

    fn health(&self) -> watch::Receiver<Health> {
        self.health.subscribe()
    }

    fn apply(&self, settings: Global) {
        self.state().applied.push(settings);
    }
}
