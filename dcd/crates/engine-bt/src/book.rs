//! What is known of the torrents of one dc-bt, and who waits for which answer.
//! Nothing here waits, sends or opens anything.
//!
//! dc-bt says by itself how everything is, whenever that changes, and nothing
//! it says can be older than what it said before. So one thing has to be looked
//! after: whether it knew of a request already when it said something. For that
//! it says how many messages it had worked off, and each torrent has the number
//! of the last one about it.
//!
//! All it says has to fit what it was asked and what it said before. When
//! something does not, the error of [`Book::hear`] says what, and nothing it
//! says is believed any more.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::mem::take;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use dcd_engine::{File, State, Status};
use tokio::sync::oneshot::Sender;
use tokio::sync::{Mutex, watch};

use crate::request::{Choice, Facts};
use crate::wire::{
    AddResult, Applied, Bits, Changes, Entry, Files, Forgot, InfoResult, RawFile, RawPeer,
    RawTracker, ReadResult, Said, Stage, Summary, stays_below,
};

/// The code of an error that stopped a torrent.
const FAILED: &str = "libtorrent";

#[derive(Default)]
pub(crate) struct Book {
    /// How many messages were sent, `hello` included.
    pub sent: u64,
    /// How many of them dc-bt had worked off when it said last how things are.
    heard: u64,
    /// The number of the last message that said so.
    number: u64,
    last: u64,
    torrents: HashMap<u64, Torrent>,
    /// The torrents of tasks, by info hash and by the id of the task.
    names: HashMap<String, u64>,
    /// Whoever looks for the metadata of a link, by the info hash in it, whether
    /// dc-bt has heard of it yet or not.
    pub probes: HashMap<String, Probe>,
    /// Those that had the rest of a list still to come, by their numbers.
    part: BTreeMap<u64, Entry>,
    pub settings: VecDeque<Sender<Applied>>,
    pub forgetting: VecDeque<(String, Sender<Forgot>)>,
    /// Nothing comes any more.
    pub is_over: bool,
}

pub(crate) struct Probe {
    /// The name in the link.
    pub name: String,
    pub has_failed: bool,
    /// To be told that it is not wanted any more. Nobody hears it any more when
    /// it has ended.
    pub end: watch::Sender<bool>,
}

impl Probe {
    pub fn status(&self) -> Status {
        Status {
            state: match self.has_failed {
                true => State::Error,
                false => State::Active,
            },
            name: self.name.clone(),
            availability: -1.0,
            is_metadata: true,
            ..Status::default()
        }
    }
}

/// What a message of dc-bt has to be followed by.
#[derive(Debug, Default)]
pub(crate) struct News {
    /// For the log.
    pub lines: Vec<String>,
    /// How things are may be another now, for whoever waits for that.
    pub is_whole: bool,
    /// Something is missing in what it said.
    pub is_gap: bool,
    /// The files of this torrent are known now.
    pub found: Option<u64>,
}

/// Where a torrent is on its way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Being read, or read and not started.
    Read,
    /// It is a task of dc-bt.
    Added,
    /// It has to leave.
    Leaving,
}

/// Whoever waits for something about one torrent. When it is gone, they are
/// too, and so hear of it.
#[derive(Default)]
pub(crate) struct Waiting {
    pub read: Option<Sender<ReadResult>>,
    pub added: Option<Sender<AddResult>>,
    pub metadata: Option<Sender<Summary>>,
    pub info: Option<Sender<InfoResult>>,
    pub refreshed: VecDeque<Sender<bool>>,
    pub removed: Vec<Sender<()>>,
    pub files: VecDeque<(u64, Sender<Files>)>,
    pub peers: VecDeque<Sender<Vec<RawPeer>>>,
    pub trackers: VecDeque<(u64, Sender<TrackerPart>)>,
}

/// How many trackers there are, and some of them.
type TrackerPart = (u64, Vec<RawTracker>);

/// Which files the user wants.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Wish {
    /// `None`: all.
    pub select: Option<Vec<i64>>,
    pub levels: BTreeMap<i64, i64>,
}

pub(crate) struct Torrent {
    /// The info hash.
    pub hash: String,
    /// Only its metadata is looked for.
    pub is_probe: bool,
    pub phase: Phase,
    /// The name in a link, until that of the torrent is known.
    pub label: String,
    /// Only a link so far, or its torrent is not written down yet.
    pub is_link: bool,
    pub facts: Option<Arc<Facts>>,
    pub wish: Wish,
    pub choice: Choice,
    /// The trackers of a link and those given besides, for its torrent file.
    pub trackers: Vec<String>,
    /// Why it cannot be used, although dc-bt would.
    pub fault: Option<String>,
    /// The number of the last message that said which files are wanted, and of
    /// the last one of all after which dc-bt says how the torrent is.
    pub chosen: u64,
    pub told: u64,
    pub waiting: Waiting,
    /// The folder it is in, open as long as dc-bt works there: the descriptor
    /// that dc-bt has does not keep the volume from being unmounted.
    pub folder: Option<Arc<OwnedFd>>,
    /// Locked while its torrent file is written.
    pub writing: Arc<Mutex<()>>,
    summary: Option<Summary>,
    /// How it is, and how many messages dc-bt had worked off then.
    entry: Option<Entry>,
    at: u64,
    have: Bits,
    complete: Bits,
    next_have: Option<Bits>,
    next_complete: Option<Bits>,
    /// What was said last, unless something changed since.
    said: Option<Arc<Status>>,
    is_new: bool,
    /// Counts what changes its list of files, and where that was when the list
    /// was asked for last.
    files_now: u64,
    files_told: Option<u64>,
}

impl Torrent {
    pub fn new(hash: String, is_probe: bool) -> Torrent {
        Torrent {
            hash,
            is_probe,
            phase: Phase::Read,
            label: String::new(),
            is_link: false,
            facts: None,
            wish: Wish::default(),
            choice: Choice::default(),
            trackers: Vec::new(),
            fault: None,
            chosen: 0,
            told: 0,
            waiting: Waiting::default(),
            folder: None,
            writing: Arc::default(),
            summary: None,
            entry: None,
            at: 0,
            have: Bits::default(),
            complete: Bits::default(),
            next_have: None,
            next_complete: None,
            said: None,
            is_new: true,
            files_now: 0,
            files_told: None,
        }
    }

    pub fn summary(&self) -> Option<Summary> {
        self.summary
    }

    /// Something here is another now that shows in the status.
    pub fn touch(&mut self) {
        self.is_new = true;
        self.files_now += 1;
    }

    pub fn is_running(&self) -> bool {
        self.entry.as_ref().is_some_and(|entry| !entry.paused)
    }

    /// Whether dc-bt has said how it is since the last message about it, as far
    /// as those up to this one are concerned.
    fn is_current(&self, up_to: u64) -> bool {
        self.at >= self.told.min(up_to)
    }

    fn knows(&mut self, summary: Summary) {
        self.summary = Some(summary);
        self.have = Bits::none(summary.pieces);
        self.complete = Bits::none(summary.files);
        self.touch();
    }

    fn takes(&mut self, entry: Entry, at: u64) -> Result<Option<String>, String> {
        let next = self.next_have.take().filter(|next| *next != self.have);
        if entry.pieces != next.as_ref().unwrap_or(&self.have).count() {
            return Err("another number of pieces than it has named".to_owned());
        }
        let is_there = self.summary.is_some();
        if is_there == (entry.state == Stage::Metadata) {
            return Err("a torrent without its metadata".to_owned());
        }
        let line = self.has_trouble(&entry);
        self.is_new |= self.entry.as_ref() != Some(&entry);
        if next.is_some() || self.next_complete.is_some() {
            self.touch();
        }
        if let Some(have) = next {
            self.have = have;
        }
        if let Some(complete) = self.next_complete.take() {
            self.complete = complete;
        }
        self.entry = Some(entry);
        self.at = at;
        Ok(line)
    }

    /// What goes wrong without stopping it: the disk is full, or a file cannot
    /// be written to. It seeds what it has, so for the task this is no failure,
    /// but nothing else says why it does not get on.
    fn has_trouble(&self, entry: &Entry) -> Option<String> {
        let trouble = |entry: &Entry| {
            let error = entry.error.as_ref().filter(|error| !error.stopped)?;
            Some((error.text.clone(), error.file))
        };
        let now = trouble(entry)?;
        let is_new = self.entry.as_ref().and_then(trouble).as_ref() != Some(&now);
        is_new.then(|| format!("{} downloads nothing any more: {}", self.hash, now.0))
    }

    /// Whether all files that are wanted now are there and are never written to
    /// again.
    fn is_written(&self) -> bool {
        let mut wanted = self.choice.wanted().peekable();
        self.at >= self.chosen && wanted.peek().is_some() && wanted.all(|at| self.complete.has(at))
    }

    /// `None` as long as nothing was said about it.
    pub fn status(&mut self) -> Option<Arc<Status>> {
        if !self.is_new
            && let Some(said) = &self.said
        {
            return Some(said.clone());
        }
        let status = self.make_status(self.entry.as_ref()?);
        self.is_new = false;
        let same = self.said.as_ref().filter(|said| ***said == status);
        let status = same.cloned().unwrap_or_else(|| Arc::new(status));
        self.said = Some(status.clone());
        Some(status)
    }

    fn make_status(&self, entry: &Entry) -> Status {
        let stopped = entry.error.as_ref().filter(|error| error.stopped);
        let error = self.fault.as_ref().or(stopped.map(|error| &error.text));
        let state = if error.is_some() {
            State::Error
        } else if entry.goal_reached {
            State::Complete
        } else if entry.paused {
            State::Paused
        } else {
            State::Active
        };
        let is_metadata = self.is_link || self.summary.is_none();
        let has_all = matches!(entry.state, Stage::Finished | Stage::Seeding);
        let facts = self.facts.as_deref();
        let words = facts.map(|facts| (facts.name.clone(), facts.comment.clone()));
        let (name, comment) = words.unwrap_or_else(|| (self.label.clone(), String::new()));
        let summary = self.summary.unwrap_or(NOTHING);
        Status {
            state,
            name,
            total: n(entry.wanted),
            completed: n(entry.done),
            uploaded: n(entry.uploaded),
            down_rate: n(entry.down),
            up_rate: n(entry.up),
            connections: n(entry.peers),
            known_peers: n(entry.found),
            seeders: n(entry.seeds),
            private: summary.private,
            availability: entry.copies.map_or(-1.0, |copies| copies as f64 / 1000.0),
            last_seen_complete: n(entry.complete_seen.unwrap_or(0)),
            dht_up: entry.dht,
            dht_peers: n(entry.dht_peers),
            dht_reply_at: n(entry.dht_reply.unwrap_or(0)),
            is_metadata,
            seeding: match state {
                State::Complete => true,
                State::Active => has_all && !is_metadata,
                _ => false,
            },
            written: self.is_written() && !is_metadata,
            verifying: entry.state == Stage::Checking,
            error_code: error.map_or("", |_| FAILED).to_owned(),
            error_message: error.cloned().unwrap_or_default(),
            pieces: n(summary.pieces),
            piece_length: n(summary.piece_length),
            bitfield: self.have.text().to_owned(),
            files: None,
            comment,
        }
    }

    /// Whether its list of files says something else than the last time. If so,
    /// it counts as told from now on.
    pub fn has_new_files(&mut self) -> bool {
        let now = self.summary.and(Some(self.files_now));
        now.is_some() && std::mem::replace(&mut self.files_told, now) != now
    }

    /// Whether everything that is wanted is there since its list was told. That is
    /// the last time for long that the list changes.
    pub fn has_last_files(&self) -> bool {
        self.summary.is_some() && self.files_told != Some(self.files_now) && self.is_written()
    }

    /// They were not told after all.
    pub fn keep_new_files(&mut self) {
        self.files_told = None;
    }

    pub fn list(&self, files: Vec<RawFile>) -> Vec<File> {
        let file = |RawFile(index, path, size, done, pad): RawFile| {
            let priority = usize::try_from(index).map_or(0, |at| self.choice.priority(at));
            File {
                index: n(index),
                path,
                size: n(size),
                completed: n(done),
                selected: priority > 0,
                priority,
                pad,
            }
        };
        files.into_iter().map(file).collect()
    }
}

const NOTHING: Summary = Summary {
    files: 0,
    size: 0,
    pieces: 0,
    piece_length: 0,
    private: false,
};

/// Nothing on the link is larger.
fn n(number: u64) -> i64 {
    number.cast_signed()
}

fn unasked(what: &str) -> String {
    format!("an answer nobody asked for ({what})")
}

impl Book {
    /// So many messages were sent already.
    pub fn new(sent: u64) -> Book {
        Book {
            sent,
            ..Book::default()
        }
    }

    /// The number of a new torrent, which has to be read in the next message.
    pub fn begin(&mut self, torrent: Torrent, names: &[&str]) -> u64 {
        self.last += 1;
        for name in names {
            self.names.insert((*name).to_owned(), self.last);
        }
        self.torrents.insert(self.last, torrent);
        self.last
    }

    pub fn torrent(&mut self, id: u64) -> Option<&mut Torrent> {
        self.torrents.get_mut(&id)
    }

    /// The torrent of a task, by one of its names.
    pub fn task(&mut self, name: &str) -> Option<(u64, &mut Torrent)> {
        let id = *self.names.get(name)?;
        Some((id, self.torrents.get_mut(&id)?))
    }

    /// The same when it can be told something.
    pub fn added(&mut self, name: &str) -> Option<(u64, &mut Torrent)> {
        let found = self.task(name);
        found.filter(|(_, torrent)| torrent.phase == Phase::Added)
    }

    /// One that is still on its way out, or in, under this info hash.
    pub fn is_there(&mut self, hash: &str, is_probe: bool) -> Option<(u64, &mut Torrent)> {
        let found = |torrent: &Torrent| torrent.hash == hash && torrent.is_probe == is_probe;
        let all = self.torrents.iter_mut();
        all.filter(|(_, torrent)| found(torrent))
            .map(|(id, torrent)| (*id, torrent))
            .next()
    }

    /// The torrents of tasks that dc-bt has.
    pub fn tasks(&mut self) -> impl Iterator<Item = (u64, &mut Torrent)> {
        let all = self.torrents.iter_mut().map(|(id, torrent)| (*id, torrent));
        all.filter(|(_, torrent)| torrent.phase == Phase::Added && !torrent.is_probe)
    }

    /// Whether how things are is known for all torrents, or for the one of this
    /// name, from after the messages up to this one.
    pub fn is_current(&mut self, up_to: u64, only: Option<&str>) -> bool {
        match only {
            Some(name) => self
                .added(name)
                .is_none_or(|(_, torrent)| torrent.is_current(up_to)),
            None => self.tasks().all(|(_, torrent)| torrent.is_current(up_to)),
        }
    }

    /// A torrent is not there any more.
    pub fn leaves(&mut self, id: u64) {
        self.names.retain(|_, of| *of != id);
        self.part.remove(&id);
        self.torrents.remove(&id);
    }

    /// Gives up everything. Whoever waits hears of it.
    pub fn close(&mut self) {
        *self = Book::new(self.sent);
        self.is_over = true;
    }

    fn known(&mut self, id: u64) -> Result<&mut Torrent, String> {
        let torrent = self.torrents.get_mut(&id);
        torrent.ok_or_else(|| "something about a torrent it does not have".to_owned())
    }

    /// Takes in what dc-bt says.
    pub fn hear(&mut self, said: Said) -> Result<News, String> {
        let mut news = News::default();
        match said {
            Said::Settings { result } => {
                let waits = self.settings.pop_front();
                let _ = waits.ok_or_else(|| unasked("settings"))?.send(result);
            }
            Said::Read { id, result } => self.was_read(id, result)?,
            Said::Added { id, result } => self.was_added(id, result)?,
            Said::Metadata { id, torrent } => {
                let known = self.known(id)?;
                if !known.is_link || known.summary.is_some_and(|summary| summary != torrent) {
                    return Err("metadata nobody waits for".to_owned());
                }
                known.knows(torrent);
                let waits = known.waiting.metadata.take();
                let _ = waits.ok_or_else(|| unasked("metadata"))?.send(torrent);
                news.found = Some(id);
            }
            Said::Info { id, result } => {
                let waits = self.known(id)?.waiting.info.take();
                let _ = waits.ok_or_else(|| unasked("info"))?.send(result);
            }
            Said::Refreshed { id, done } => {
                let waits = self.known(id)?.waiting.refreshed.pop_front();
                let _ = waits.ok_or_else(|| unasked("refreshed"))?.send(done);
            }
            Said::Removed { id } => {
                let torrent = self.known(id)?;
                // A probe can end by itself
                if torrent.phase != Phase::Leaving && !torrent.is_probe {
                    return Err(unasked("removed"));
                }
                for waits in take(&mut torrent.waiting.removed) {
                    let _ = waits.send(());
                }
                self.leaves(id);
                news.is_whole = true;
            }
            Said::Forgotten { infohash, result } => {
                let waits = self.forgetting.pop_front();
                let waits = waits.filter(|(hash, _)| *hash == infohash);
                let (_, waits) = waits.ok_or_else(|| unasked("forgotten"))?;
                let _ = waits.send(result);
            }
            Said::Changes(changes) => self.changed(changes, &mut news)?,
            Said::Pieces { id, have } => {
                let known = self.known(id)?;
                let count = known.summary.map(|summary| summary.pieces);
                let have = count.and_then(|count| Bits::parse(have, count));
                known.next_have = Some(have.ok_or("another number of pieces")?);
            }
            Said::Complete { id, files } => {
                let known = self.known(id)?;
                let count = known.summary.map(|summary| summary.files);
                let files = count.and_then(|count| Bits::parse(files, count));
                known.next_complete = Some(files.ok_or("another number of files")?);
            }
            Said::Files(list) => {
                let known = self.known(list.id)?;
                let (from, waits) = known
                    .waiting
                    .files
                    .pop_front()
                    .ok_or_else(|| unasked("files"))?;
                let files = known.summary.map_or(0, |summary| summary.files);
                if list.total != files {
                    return Err("another number of files".to_owned());
                }
                let numbers = list.files.iter().map(|file| file.0);
                goes_on(from, list.from, list.total, numbers)?;
                if !list.files.iter().all(|file| stays_below(&file.1)) {
                    return Err("a path that leads out of the folder".to_owned());
                }
                let _ = waits.send(list);
            }
            Said::Peers { id, peers } => {
                let waits = self.known(id)?.waiting.peers.pop_front();
                let _ = waits.ok_or_else(|| unasked("peers"))?.send(peers);
            }
            Said::Trackers(list) => {
                let waits = self.known(list.id)?.waiting.trackers.pop_front();
                let (from, waits) = waits.ok_or_else(|| unasked("trackers"))?;
                let numbers = list.trackers.iter().zip(list.from..);
                goes_on(from, list.from, list.total, numbers.map(|(_, at)| at))?;
                let _ = waits.send((list.total, list.trackers));
            }
            // Whoever asked knows the number
            Said::Pong { .. } => {}
        }
        Ok(news)
    }

    fn was_read(&mut self, id: u64, result: ReadResult) -> Result<(), String> {
        let known = self.known(id)?;
        let waits = known.waiting.read.take();
        let waits = waits.ok_or_else(|| unasked("read"))?;
        match &result {
            ReadResult::Torrent(summary) => known.knows(*summary),
            ReadResult::Magnet if known.is_link => {}
            ReadResult::Magnet => return Err("a file for a link".to_owned()),
            _ => self.leaves(id),
        }
        let _ = waits.send(result);
        Ok(())
    }

    fn was_added(&mut self, id: u64, result: AddResult) -> Result<(), String> {
        if let AddResult::Same(other) = result
            && (other == id || !self.torrents.contains_key(&other))
        {
            return Err("a torrent it does not have is there already".to_owned());
        }
        let known = self.known(id)?;
        let waits = known.waiting.added.take();
        let waits = waits.ok_or_else(|| unasked("added"))?;
        match result {
            // It may have to leave already
            AddResult::Done(_) if known.phase == Phase::Read => known.phase = Phase::Added,
            AddResult::Done(_) => {}
            _ => self.leaves(id),
        }
        let _ = waits.send(result);
        Ok(())
    }

    fn changed(&mut self, changes: Changes, news: &mut News) -> Result<(), String> {
        if changes.heard > self.sent || changes.heard < self.heard {
            return Err("another number of messages than there were".to_owned());
        }
        self.heard = changes.heard;
        news.is_gap = changes.number != self.number + 1;
        self.number = changes.number;
        for entry in changes.torrents {
            if self.known(entry.id)?.is_probe {
                return Err("how a probe is".to_owned());
            }
            // So there are never more of them than torrents
            if self.part.insert(entry.id, entry).is_some() {
                return Err("a torrent twice at once".to_owned());
            }
        }
        if changes.more {
            return Ok(());
        }
        let heard = self.heard;
        for (id, entry) in take(&mut self.part) {
            news.lines.extend(self.known(id)?.takes(entry, heard)?);
        }
        let left_out = |torrent: &Torrent| torrent.told <= heard && torrent.at < torrent.told;
        if self.tasks().any(|(_, torrent)| left_out(torrent)) {
            return Err("nothing about a torrent it was told about".to_owned());
        }
        news.is_whole = true;
        Ok(())
    }
}

/// Whether a part of a list begins where it was asked for, goes on without a gap
/// and has something in it unless that is the end.
fn goes_on(
    asked: u64,
    from: u64,
    total: u64,
    numbers: impl Iterator<Item = u64> + Clone,
) -> Result<(), String> {
    let count = numbers.clone().count() as u64;
    let good = asked == from
        && from
            .checked_add(count)
            .is_some_and(|end| end <= total.max(from))
        && (count > 0 || from >= total)
        && numbers.zip(from..).all(|(number, place)| number == place);
    good.then_some(())
        .ok_or_else(|| "a list that does not go on".to_owned())
}
