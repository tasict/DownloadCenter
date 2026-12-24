//! One download: its state, and the run that fetches the file.
//!
//! dc-dl writes the bytes; how far it is, it says. What becomes of the file is
//! decided here: it is made, emptied, cut, dated, and written out to the disk
//! before anything is recorded about it.
//!
//! There is never more than one run, and so never two that write a file: a run
//! that was told to stop is only over when nobody holds the file any more,
//! neither here nor in dc-dl. A disk that stands still can take its time with
//! that. Until then the task cannot be started, and whoever wants it removed is
//! told to ask again.

use std::collections::HashMap;
use std::fs::File;
use std::future::Future;
use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dcd_engine::{Add, State as Stage, Status, code};
use dcd_logs::log;
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet, spawn_blocking};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until, timeout};

use crate::answer::{Info, parse_http_date};
use crate::control::{Folder, Record, data_name};
use crate::engine::Tools;
use crate::failure::{Failure, Then};
use crate::plan::{MAX_SIZE, Next, Order, Plan};
use crate::request::is_http;
use crate::route::Terms;
use crate::session::{Share, Transfer};
use crate::wire::Outcome;

/// Failures of connections in a row, without any progress in between.
const MAX_FAILURES: u32 = 5;
/// How often one run begins again from the first byte.
const MAX_RESTARTS: u32 = 3;

/// Why a run ended without the file.
#[derive(Debug)]
pub(crate) enum Halt {
    /// It was told to, or dc-dl is not running. The task core starts it again
    /// when it is.
    Stopped,
    Failed(Failure),
}

impl From<Failure> for Halt {
    fn from(failure: Failure) -> Halt {
        match failure.then {
            Then::Wait => Halt::Stopped,
            _ => Halt::Failed(failure),
        }
    }
}

/// Tells a run, or its connections, to stop. Whoever does not come back to say
/// so wants it stopped too.
#[derive(Clone)]
pub(crate) struct Stop(watch::Receiver<bool>);

impl Stop {
    fn new() -> (watch::Sender<bool>, Stop) {
        let (tell, told) = watch::channel(false);
        (tell, Stop(told))
    }

    fn is_requested(&self) -> bool {
        *self.0.borrow() || self.0.has_changed().is_err()
    }

    async fn requested(&self) {
        let _ = self.0.clone().wait_for(|stop| *stop).await;
    }

    /// Waits for something, but not after a stop. Only for what can be dropped:
    /// never for a write.
    async fn or<T>(&self, future: impl Future<Output = T>) -> Result<T, Halt> {
        tokio::select! {
            biased;
            () = self.requested() => Err(Halt::Stopped),
            value = future => Ok(value),
        }
    }
}

pub(crate) struct Task {
    pub reference: String,
    pub(crate) add: Add,
    pub(crate) terms: Terms,
    pub(crate) tools: Arc<Tools>,
    /// Its rate, which dc-dl keeps to.
    pub(crate) share: Share,
    state: Mutex<State>,
    /// Whether there is a run.
    running: watch::Sender<bool>,
}

struct State {
    stage: Stage,
    error: Option<(&'static str, String)>,
    /// What stops the run there is.
    run: Option<watch::Sender<bool>>,
    stopping: bool,
    /// To be started once the run that is stopping is over.
    again: bool,
    removed: bool,

    /// The file, once a server or a control file said what it is.
    known: Option<Info>,
    plan: Plan,
    /// The data file has to be emptied first.
    fresh: bool,
    /// The server ignored a range: whatever it says, it sends none.
    without_ranges: bool,
    /// The size of a file the official package began.
    imported: Option<u64>,
    /// The control file of aria2 the progress came from.
    aria2: Option<String>,
    /// The bits of the last record that was written.
    recorded: Option<String>,

    /// Since the task was added.
    received: u64,
    speed: Speed,
    /// Hosts whose certificates had to be fetched: said once.
    chained: Vec<String>,
    /// The HTTP proxy opens no tunnels to the port of plain HTTP.
    no_tunnels: bool,
    /// The status as it was last told.
    told: Arc<Status>,
}

#[derive(Default)]
struct Speed {
    at: Option<Instant>,
    received: u64,
    rate: i64,
}

impl Speed {
    /// Bytes per second, smoothed. Asked about once a second.
    fn measure(&mut self, received: u64, now: Instant) {
        let latest = match self.at.map(|at| now - at) {
            Some(passed) if passed < Duration::from_millis(500) => return,
            Some(passed) => (received - self.received) as f64 / passed.as_secs_f64(),
            None => 0.0,
        };
        self.rate = i64::midpoint(self.rate, latest as i64);
        self.received = received;
        self.at = Some(now);
    }
}

/// The open data file. The run is not over while anybody holds it.
pub(crate) struct Data {
    file: File,
    folder: Arc<Folder>,
    name: String,
    path: PathBuf,
    #[cfg(test)]
    watch: Option<crate::engine::Watch>,
    held: mpsc::Sender<()>,
}

impl Data {
    #[cfg(test)]
    fn step(&self, step: crate::engine::Step) -> io::Result<()> {
        self.watch.as_ref().map_or(Ok(()), |watch| watch(step))
    }

    fn failure(&self, operation: &str, error: &io::Error) -> Failure {
        Failure::file(code::FILE_IO, Some((operation, &self.path)), error)
    }

    /// The same file once more, for dc-dl: only to write to, and with nothing
    /// that this one has, such as a right to read.
    fn for_writing(&self) -> Result<OwnedFd, Failure> {
        self.folder
            .open_to_write(&self.name, &self.file)
            .map(OwnedFd::from)
    }

    /// Returns when all that was written before is on the disk, whoever wrote
    /// it. An error of the disk since the file was opened comes out here.
    fn write_out(&self) -> Result<(), Failure> {
        #[cfg(test)]
        self.step(crate::engine::Step::Sync)
            .map_err(|e| self.failure("sync", &e))?;
        self.file.sync_data().map_err(|e| self.failure("sync", &e))
    }

    /// Cuts the complete file to its size and dates it like the server did.
    fn finish(&self, size: u64, modified: &str) -> Result<(), Failure> {
        self.file
            .set_len(size)
            .map_err(|e| self.failure("truncate", &e))?;
        if let Some(date) = parse_http_date(modified) {
            let _ = self.file.set_modified(date);
        }
        self.file.sync_all().map_err(|e| self.failure("sync", &e))
    }
}

/// Does something that waits for the disk. It is not interrupted: when the
/// future is dropped, it goes on.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err(Failure::internal()))
}

impl Task {
    /// A task that does not run yet, with the progress its folder has. Blocks.
    pub fn load(reference: String, add: Add, terms: Terms, tools: Arc<Tools>) -> Task {
        let mut state = State {
            stage: Stage::Paused,
            error: None,
            run: None,
            stopping: false,
            again: false,
            removed: false,
            known: None,
            plan: Plan::default(),
            fresh: false,
            without_ranges: false,
            imported: None,
            aria2: None,
            recorded: None,
            received: 0,
            speed: Speed::default(),
            chained: Vec::new(),
            no_tunnels: false,
            told: Arc::default(),
        };
        // When the folder cannot be used, the run says so
        if let Ok(folder) = Folder::open(&add.dir) {
            if let Some(saved) = folder.load(&reference) {
                if saved.aria2.is_some() {
                    tools.log(&reference, "Continuing from the progress aria2 had saved");
                }
                state.known = Some(Info {
                    name: saved.name,
                    size: Some(saved.pieces.size()),
                    ranges: true,
                    etag: saved.etag,
                    modified: saved.modified,
                });
                state.plan = Plan::resumed(saved.pieces);
                state.aria2 = saved.aria2;
            } else if terms.imported {
                state.imported = folder.imported(&add.out);
            }
        }
        Task {
            share: Share::new(&reference, add.max_down),
            reference,
            add,
            terms,
            tools,
            state: Mutex::new(state),
            running: watch::Sender::new(false),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn url(&self) -> &str {
        self.add.urls.first().map_or("", String::as_str)
    }

    pub fn limit(&self, rate: i64) {
        self.share.set_rate(rate);
        self.tools.sidecar.tell_rate(&self.share);
    }

    pub fn is_removed(&self) -> bool {
        self.state().removed
    }

    /// What is known of the file, its size, and whether it can be had in parts.
    pub(crate) fn expected(&self) -> (Info, Option<u64>, bool) {
        let state = self.state();
        (
            state.known.clone().unwrap_or_default(),
            state.plan.size(),
            state.plan.ranges(),
        )
    }

    pub(crate) fn refuses_tunnels(&self) -> bool {
        self.state().no_tunnels
    }

    pub(crate) fn note_no_tunnels(&self) {
        self.state().no_tunnels = true;
    }

    pub(crate) fn note_chain(&self, host: &str) {
        let mut state = self.state();
        if state.chained.iter().any(|h| h == host) {
            return;
        }
        state.chained.push(host.to_owned());
        drop(state);
        self.tools.log(
            &self.reference,
            &format!(
                "The server {host} does not send its complete certificate chain; the missing certificate was fetched from its certificate authority"
            ),
        );
    }

    /// Starts the download unless it runs or has ended. While a former run is
    /// still stopping, it starts when that one is over.
    pub fn resume(self: &Arc<Self>) {
        let mut state = self.state();
        if state.removed || matches!(state.stage, Stage::Complete | Stage::Error) {
            return;
        }
        if state.run.is_some() {
            state.again = state.stopping;
            return;
        }
        self.start(&mut state);
    }

    fn start(self: &Arc<Self>, state: &mut State) {
        let (tell, stop) = Stop::new();
        state.run = Some(tell);
        state.stopping = false;
        state.again = false;
        state.stage = Stage::Active;
        self.running.send_replace(true);
        tokio::spawn(self.clone().run(stop));
    }

    /// Stops the download and waits until it has, but not for ever. Says whether
    /// nobody writes to its file any more.
    pub async fn halt(&self) -> bool {
        self.request_stop();
        self.is_over().await
    }

    /// The same for good: it never runs again.
    pub async fn remove(&self) -> bool {
        self.state().removed = true;
        self.request_stop();
        self.is_over().await
    }

    pub fn request_stop(&self) {
        let mut state = self.state();
        state.again = false;
        if let Some(run) = &state.run {
            run.send_replace(true);
            state.stopping = true;
        }
    }

    pub async fn is_over(&self) -> bool {
        let mut running = self.running.subscribe();
        let over = running.wait_for(|running| !running);
        timeout(self.tools.patience.stop, over).await.is_ok()
    }

    async fn run(self: Arc<Self>, stop: Stop) {
        let (held, mut holders) = mpsc::channel(1);
        let result = tokio::spawn(self.clone().download(stop, held)).await;
        let result = result.unwrap_or_else(|e| {
            log!("url engine: task {}: {e}", self.reference);
            Err(Failure::internal().into())
        });
        // After a panic, or when the runtime ends, a write can still be going on
        while holders.recv().await.is_some() {}

        let mut state = self.state();
        state.plan.close_all();
        state.run = None;
        state.stopping = false;
        state.stage = match result {
            Ok(()) => Stage::Complete,
            Err(Halt::Stopped) => Stage::Paused,
            Err(Halt::Failed(failure)) => {
                state.error = Some((failure.code, failure.message));
                Stage::Error
            }
        };
        if state.again && !state.removed && state.stage == Stage::Paused {
            self.start(&mut state);
        } else {
            self.running.send_replace(false);
        }
    }

    /// Tries until the file is complete, the run is stopped or an error is
    /// final. The folder is the core's: it has to be there.
    async fn download(self: Arc<Self>, stop: Stop, held: mpsc::Sender<()>) -> Result<(), Halt> {
        let dir = self.add.dir.clone();
        let folder = blocking(move || {
            Folder::open(&dir).map_err(|e| {
                let why = Failure::safefs(code::CREATE_FOLDER, &e).message;
                Failure::new(
                    code::CREATE_FOLDER,
                    format!("the download folder cannot be used: {why}"),
                )
            })
        })
        .await?;
        let folder = Arc::new(folder);
        let mut restarts = 0;
        loop {
            let result = self.attempt(&folder, &stop, &held).await;
            match &result {
                Err(Halt::Failed(Failure {
                    then: Then::StartOver { without_ranges },
                    ..
                })) if restarts < MAX_RESTARTS && !stop.is_requested() => {
                    let mut state = self.state();
                    state.known = None;
                    state.without_ranges |= without_ranges;
                }
                _ => return result,
            }
            restarts += 1;
            self.tools.log(
                &self.reference,
                "The file on the server changed or cannot be resumed; downloading again from the start",
            );
        }
    }

    async fn attempt(
        self: &Arc<Self>,
        folder: &Arc<Folder>,
        stop: &Stop,
        held: &mpsc::Sender<()>,
    ) -> Result<(), Halt> {
        let known = self.state().known.is_some();
        let first = if known {
            None
        } else {
            let (transfer, info) = stop.or(self.probe()).await??;
            self.learn(info)?.then_some(transfer).flatten()
        };
        let data = self.open(folder, held).await?;
        self.record(folder, &data).await?;
        let aria2 = self.state().aria2.take();
        if let Some(name) = aria2 {
            let folder = folder.clone();
            let _ = spawn_blocking(move || folder.remove(&name)).await;
        }
        let fetched = self.fetch(folder, &data, first, stop).await;
        let Err(halt) = fetched else {
            return Ok(self.finish(folder, data).await?);
        };
        if let Halt::Failed(Failure {
            then: Then::StartOver { .. },
            ..
        }) = halt
        {
            return Err(halt);
        }
        match (self.record(folder, &data).await, halt) {
            // The user would come back to less than there was
            (Err(failure), Halt::Stopped) => Err(failure.into()),
            (Err(failure), halt) => {
                let message = format!("Cannot save the progress: {}", failure.message);
                log!("url engine: task {}: {message}", self.reference);
                Err(halt)
            }
            (Ok(()), halt) => Err(halt),
        }
    }

    /// Takes over what the first answer said. Whether the file is fetched from
    /// its beginning.
    fn learn(&self, mut info: Info) -> Result<bool, Failure> {
        if info.size.is_some_and(|size| size > MAX_SIZE) {
            return Err(Failure::new(
                code::BAD_RESPONSE,
                "The server reports an impossible file size",
            ));
        }
        if !self.add.out.is_empty() {
            info.name.clone_from(&self.add.out);
        }
        let mut state = self.state();
        let ranges = info.ranges && !state.without_ranges;
        state.plan = Plan::new(info.size, ranges);
        // The start of the file is there already: the connections begin after it
        let there = state
            .imported
            .take()
            .filter(|n| state.plan.ranges() && info.size.is_some_and(|size| *n <= size));
        if let (Some(there), Some(pieces)) = (there, state.plan.pieces_mut()) {
            pieces.set_before(there);
        }
        state.known = Some(info);
        state.fresh = there.is_none();
        state.recorded = None;
        Ok(there.is_none())
    }

    async fn open(
        &self,
        folder: &Arc<Folder>,
        held: &mpsc::Sender<()>,
    ) -> Result<Arc<Data>, Failure> {
        let (name, fresh) = {
            let state = self.state();
            let name = state.known.as_ref().map(|k| k.name.clone());
            (name.unwrap_or_default(), state.fresh)
        };
        let (folder, held) = (folder.clone(), held.clone());
        #[cfg(test)]
        let watch = self.tools.watch.clone();
        let data = blocking(move || {
            let file = folder.open_data(&name)?;
            // Emptied only now that it is known to be the task's own
            if fresh {
                folder.start_over(&name, &file)?;
            }
            Ok(Data {
                path: folder.path().join(data_name(&name)),
                file,
                folder,
                name,
                #[cfg(test)]
                watch,
                held,
            })
        })
        .await?;
        self.state().fresh = false;
        Ok(Arc::new(data))
    }

    /// What a control file would say now, `None` when the last one says it
    /// already, or when nothing could be continued with one.
    fn progress(&self) -> Option<Record> {
        let mut state = self.state();
        let state = &mut *state;
        let known = state.known.as_ref()?;
        if !state.plan.ranges() {
            return None;
        }
        let pieces = state.plan.pieces_mut()?;
        let (size, piece) = (pieces.size(), pieces.length());
        let bits = pieces.text();
        if state.recorded.as_deref() == Some(bits) {
            return None;
        }
        Some(Record {
            v: 1,
            reference: self.reference.clone(),
            url: self.url().to_owned(),
            name: known.name.clone(),
            size: size.try_into().ok()?,
            piece: piece.try_into().ok()?,
            bits: bits.to_owned(),
            etag: known.etag.clone(),
            modified: known.modified.clone(),
        })
    }

    /// Records the progress. Only what was complete before the data is written
    /// out gets into the record: it must not know of more than the disk.
    async fn record(&self, folder: &Arc<Folder>, data: &Arc<Data>) -> Result<(), Failure> {
        let Some(record) = self.progress() else {
            return Ok(());
        };
        let (folder, data) = (folder.clone(), data.clone());
        let bits = blocking(move || {
            data.write_out()?;
            #[cfg(test)]
            data.step(crate::engine::Step::Record)
                .map_err(|e| Failure::file(code::FILE_IO, None, &e))?;
            folder.save(&record)?;
            Ok(record.bits)
        })
        .await?;
        self.state().recorded = Some(bits);
        Ok(())
    }

    async fn finish(&self, folder: &Arc<Folder>, data: Arc<Data>) -> Result<(), Failure> {
        let (known, size, _) = self.expected();
        let folder = folder.clone();
        blocking(move || {
            data.finish(size.unwrap_or(0), &known.modified)?;
            drop(data);
            // One that stays is only recognised as a control file by the core
            let _ = folder.remove_control(&known.name);
            Ok(())
        })
        .await
    }

    /// Runs the connections until every piece is there.
    async fn fetch(
        self: &Arc<Self>,
        folder: &Arc<Folder>,
        data: &Arc<Data>,
        first: Option<Transfer>,
        stop: &Stop,
    ) -> Result<(), Halt> {
        let (quit, quitting) = Stop::new();
        let mut crew = Crew {
            task: self.clone(),
            data: data.clone(),
            quitting,
            workers: JoinSet::new(),
            asks: HashMap::new(),
            news: Arc::default(),
        };
        let mut saving = None;
        let result = self
            .supervise(folder, data, first, stop, &mut crew, &mut saving)
            .await;
        // Nobody writes any more when this returns
        quit.send_replace(true);
        while crew.workers.join_next().await.is_some() {}
        if let Some(saving) = saving.take() {
            let saved = saving.await.unwrap_or_else(|_| Err(Failure::internal()));
            if result.is_ok() {
                // The data is complete; the record of it is removed next
                return result;
            }
            if let (Err(Halt::Stopped), Err(failure)) = (&result, saved) {
                return Err(failure.into());
            }
        }
        self.state().plan.close_all();
        result
    }

    async fn supervise(
        self: &Arc<Self>,
        folder: &Arc<Folder>,
        data: &Arc<Data>,
        first: Option<Transfer>,
        stop: &Stop,
        crew: &mut Crew,
        saving: &mut Option<JoinHandle<Result<(), Failure>>>,
    ) -> Result<(), Halt> {
        let patience = &self.tools.patience;
        // FTP and SFTP servers often allow an account only a few connections
        let mut most = if is_http(self.url()) && self.state().plan.ranges() {
            self.tools.connections.max(1)
        } else {
            1
        };
        if let Some(transfer) = first {
            let order = self.state().plan.first();
            crew.send(order, Some(transfer));
        }
        let mut failures = 0;
        let mut last_failure = None;
        let mut next_try = Instant::now();
        let mut headway = self.headway();
        let mut saved = Instant::now();
        let mut tick = interval(patience.tick);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            if Instant::now() >= next_try && failures <= MAX_FAILURES {
                while self.state().plan.connections() < most {
                    let next = self.state().plan.assign();
                    match next {
                        Some(Next::Fetch(order)) => crew.send(order, None),
                        Some(Next::Shorten { id, to }) => crew.shorten(id, to),
                        None => break,
                    }
                }
            }
            if self.state().plan.connections() == 0 {
                if self.state().plan.finished() {
                    return Ok(());
                }
                if failures > MAX_FAILURES
                    && let Some(failure) = last_failure
                {
                    return Err(Halt::Failed(failure));
                }
            }
            tokio::select! {
                biased;
                () = stop.requested() => return Err(Halt::Stopped),
                Some(done) = crew.workers.join_next() => {
                    let (id, result) = done.map_err(|e| {
                        log!("url engine: task {}: {e}", self.reference);
                        Failure::internal()
                    })?;
                    crew.asks.remove(&id);
                    let others = {
                        let mut state = self.state();
                        state.plan.close(id);
                        state.plan.connections()
                    };
                    let failure = match result {
                        Err(Halt::Failed(failure)) => failure,
                        Ok(()) => continue,
                        // Nobody told it to: dc-dl is gone
                        Err(Halt::Stopped) => return Err(Halt::Stopped),
                    };
                    match failure.then {
                        Then::StartOver { .. } => return Err(failure.into()),
                        // The server allows no more: fewer have to do
                        _ if failure.crowded && others > 0 => most = others,
                        Then::Stop | Then::Wait => return Err(failure.into()),
                        Then::Reconnect => {
                            failures += 1;
                            next_try = Instant::now() + patience.reconnect * failures;
                            last_failure = Some(failure);
                        }
                    }
                }
                () = crew.news.notified() => {}
                _ = tick.tick() => {
                    let now = self.headway();
                    if now > headway {
                        headway = now;
                        failures = 0;
                    }
                    if saving.is_none() && saved.elapsed() >= patience.record {
                        saved = Instant::now();
                        let (task, folder, data) = (self.clone(), folder.clone(), data.clone());
                        *saving = Some(tokio::spawn(async move {
                            task.record(&folder, &data).await
                        }));
                    }
                }
                result = finished(saving) => {
                    result.unwrap_or_else(|_| Err(Failure::internal()))?;
                }
            }
        }
    }

    /// Grows whenever a connection was worth it. Without ranges a new connection
    /// begins with bytes that were there before, so only what is beyond them
    /// counts.
    fn headway(&self) -> u64 {
        let state = self.state();
        if state.plan.ranges() {
            state.received
        } else {
            state.plan.furthest()
        }
    }

    /// Fetches one range. Returns when dc-dl does not write it any more.
    async fn work(
        &self,
        data: Arc<Data>,
        order: Order,
        transfer: Option<Transfer>,
        mut orders: Orders,
    ) -> Result<(), Halt> {
        let quit = orders.quit.clone();
        let mut transfer = match transfer {
            Some(transfer) => transfer,
            None => quit.or(self.part(order.from, order.to)).await??,
        };
        let range = self.state().plan.write(order.id);
        let Some((from, to)) = range else {
            return Ok(());
        };
        let file = data.clone();
        let file = blocking(move || file.for_writing()).await?;
        transfer.write(file, from, to, data.held.clone());

        let idle = self.tools.patience.idle;
        let mut quiet = Instant::now() + idle;
        // Why it was cancelled. What it writes before it ends counts all the same
        let mut halt = None;
        let (mut written, mut end) = (0, to);
        loop {
            let progress = transfer.progress();
            if progress.written > written {
                let more = progress.written - written;
                written = progress.written;
                #[cfg(test)]
                data.step(crate::engine::Step::Written(more))
                    .map_err(|e| data.failure("write", &e))?;
                let mut state = self.state();
                state.received += more;
                state.plan.advance(order.id, more);
            }
            if let Some(to) = progress.shortened.filter(|_| orders.is_asked) {
                orders.is_asked = false;
                self.state().plan.shortened(order.id, to);
                if to < end {
                    end = to;
                    orders.news.notify_one();
                }
            }
            if let Some(result) = progress.result {
                return self.judge(&data, order, &transfer, &result, halt);
            }
            // What is not written yet waits for the disk or for the rate
            let is_quiet = progress.received == progress.written;
            tokio::select! {
                biased;
                () = quit.requested(), if halt.is_none() => {
                    halt = Some(Halt::Stopped);
                    transfer.cancel();
                }
                Some(to) = orders.shorten.recv() => {
                    orders.is_asked = true;
                    transfer.shorten(to);
                }
                () = sleep_until(quiet), if halt.is_none() && is_quiet => {
                    let silent = "no data received for 60 seconds";
                    halt = Some(Failure::passing(code::TIMEOUT, silent).into());
                    transfer.cancel();
                }
                news = transfer.changed() => {
                    if let Err(gone) = news {
                        return Err(halt.unwrap_or_else(|| gone.into()));
                    }
                    quiet = Instant::now() + idle;
                }
            }
        }
    }

    /// What the end of a transfer means for the task.
    fn judge(
        &self,
        data: &Data,
        order: Order,
        transfer: &Transfer,
        result: &Outcome,
        halt: Option<Halt>,
    ) -> Result<(), Halt> {
        if *result == Outcome::Done && self.state().plan.end_of_stream(order.id) {
            return Ok(());
        }
        if let Some(halt) = halt {
            return Err(halt);
        }
        let failure = match result {
            Outcome::Done => Failure::passing(code::NETWORK, "connection closed early"),
            Outcome::Write(number) => data.failure("write", &io::Error::from_raw_os_error(*number)),
            result => Failure::transfer(result, &transfer.url),
        };
        Err(failure.into())
    }

    /// The same value as last time when nothing has changed.
    pub fn status(&self) -> Arc<Status> {
        let mut state = self.state();
        let state = &mut *state;
        state.speed.measure(state.received, Instant::now());
        // A run that is stopping has not stopped
        let stage = match state.stage {
            Stage::Active if state.again => Stage::Waiting,
            stage => stage,
        };
        if stage != Stage::Active {
            state.speed.rate = 0;
        }
        let size = state.plan.size().unwrap_or(0);
        let completed = if stage == Stage::Complete {
            size
        } else {
            state.plan.completed()
        };
        let number = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        let name = state.known.as_ref().map(|k| k.name.clone());
        let (error_code, error_message) = state
            .error
            .as_ref()
            .map(|(code, message)| ((*code).to_owned(), message.clone()))
            .unwrap_or_default();
        let mut status = Status {
            state: stage,
            total: number(size),
            completed: number(completed),
            down_rate: state.speed.rate,
            connections: number(state.plan.connections() as u64),
            error_code,
            error_message,
            ..Status::default()
        };
        if let Some(pieces) = state.plan.pieces_mut() {
            status.pieces = number(pieces.count() as u64);
            status.piece_length = number(pieces.length());
            pieces.text().clone_into(&mut status.bitfield);
        }
        if let Some(name) = name {
            status.files = Some(vec![dcd_engine::File {
                index: 0,
                path: data_name(&name).to_owned(),
                size: status.total,
                completed: status.completed,
                selected: true,
                priority: 1,
                pad: false,
            }]);
            status.name = name;
        }
        if *state.told != status {
            state.told = Arc::new(status);
        }
        state.told.clone()
    }
}

/// The connections of a run.
struct Crew {
    task: Arc<Task>,
    data: Arc<Data>,
    quitting: Stop,
    workers: JoinSet<(u32, Result<(), Halt>)>,
    /// How each is told to end earlier.
    asks: HashMap<u32, mpsc::UnboundedSender<u64>>,
    /// One did, and what it left can be fetched.
    news: Arc<Notify>,
}

/// What a connection is told.
struct Orders {
    quit: Stop,
    shorten: mpsc::UnboundedReceiver<u64>,
    /// It was told so, and dc-dl has not answered yet.
    is_asked: bool,
    news: Arc<Notify>,
}

impl Crew {
    fn send(&mut self, order: Order, transfer: Option<Transfer>) {
        let (ask, shorten) = mpsc::unbounded_channel();
        self.asks.insert(order.id, ask);
        let orders = Orders {
            quit: self.quitting.clone(),
            shorten,
            is_asked: false,
            news: self.news.clone(),
        };
        let (task, data) = (self.task.clone(), self.data.clone());
        self.workers.spawn(async move {
            let result = task.work(data, order, transfer, orders).await;
            (order.id, result)
        });
    }

    /// One that has just ended does not hear of it any more. What it had is free
    /// then anyway.
    fn shorten(&self, id: u32, to: u64) {
        if let Some(ask) = self.asks.get(&id) {
            let _ = ask.send(to);
        }
    }
}

/// Waits for the record that is being written, or for ever when there is none.
async fn finished(
    saving: &mut Option<JoinHandle<Result<(), Failure>>>,
) -> Result<Result<(), Failure>, tokio::task::JoinError> {
    match saving {
        None => std::future::pending().await,
        Some(handle) => {
            let result = handle.await;
            *saving = None;
            result
        }
    }
}
