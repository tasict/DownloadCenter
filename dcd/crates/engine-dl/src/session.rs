//! One run of dc-dl: the link to it, the transfers that are open, and what may
//! be said about them.
//!
//! dc-dl writes into the files itself, so what counts here is when it does not
//! any more: with the `end` of a transfer, or with the end of the process. Until
//! then the task is told that its file is held, whatever became of whoever
//! wanted the transfer.
//!
//! What dc-dl says decides which pieces count as written. So everything it says
//! has to fit what it was asked. When something does not, nothing it says is
//! believed any more: the link is closed, and the supervisor starts another one.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dcd_engine::code;
use dcd_sidecar::{Busy, Life, Reader, Unfit, Writer, split};
use tokio::net::UnixStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::time::timeout;

use crate::failure::Failure;
use crate::request::is_ssh;
use crate::route::numbered;
use crate::wire::{
    About, Ask, Connect, End, Head, LARGEST, MOST_TRANSFERS, Outcome, PROTOCOL, Said, Say, read,
    read_hello,
};

/// What the transfers of a task have in common.
pub(crate) struct Share {
    /// The task, for dc-dl.
    number: u64,
    /// And for the log, should dc-dl end because of it.
    name: Arc<str>,
    /// Bytes per second for all of them together, 0 for no limit.
    rate: AtomicU64,
}

impl Share {
    pub fn new(name: &str, rate: i64) -> Share {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Share {
            number: LAST.fetch_add(1, Relaxed) + 1,
            name: name.into(),
            rate: AtomicU64::new(rate.try_into().unwrap_or(0)),
        }
    }

    pub fn name(&self) -> Arc<str> {
        self.name.clone()
    }

    /// Whoever has a session tells it afterwards: [`Session::tell_rate`].
    pub fn set_rate(&self, rate: i64) {
        self.rate.store(rate.try_into().unwrap_or(0), Relaxed);
    }
}

/// What dc-dl said about a transfer so far.
#[derive(Debug, Default)]
struct Track {
    head: Option<Head>,
    progress: Progress,
}

/// How far a transfer is.
#[derive(Clone, Debug, Default)]
pub(crate) struct Progress {
    /// Bytes that came for its range, and those that are written, from the
    /// beginning of the range without a gap. The rest waits for the disk or for
    /// the rate.
    pub received: u64,
    pub written: u64,
    /// Where the range ends, once dc-dl was asked to shorten it and has answered.
    pub shortened: Option<u64>,
    /// How it ended.
    pub result: Option<Outcome>,
}

/// The connection to one dc-dl. It is closed when this is dropped.
pub(crate) struct Session(Arc<Link>);

struct Link {
    table: Mutex<Table>,
    say: mpsc::UnboundedSender<(Vec<u8>, Option<OwnedFd>)>,
    /// Why the link is closed.
    over: watch::Sender<Option<String>>,
    /// The last question that was answered.
    answered: watch::Sender<u64>,
    /// How many more transfers dc-dl takes.
    free: Arc<Semaphore>,
}

#[derive(Default)]
struct Table {
    open: HashMap<u64, Open>,
    /// The number of the last transfer, and of the last question.
    last: u64,
    asked: u64,
}

/// A transfer that has not ended.
struct Open {
    track: watch::Sender<Track>,
    task: u64,
    /// For SFTP and SCP: the keys that were sent.
    keys: Option<Vec<String>>,
    /// Where it writes, since it was given the file.
    range: Option<(u64, u64)>,
    /// The end it was asked for and has not answered yet.
    asked: Option<u64>,
    is_cancelled: bool,
    /// Says that the file is held.
    held: Option<mpsc::Sender<()>>,
    life: Life,
    /// The program is needed as long as this is there.
    _busy: Option<Busy>,
    _free: OwnedSemaphorePermit,
}

/// dc-dl is gone, or will be in a moment.
fn away() -> Failure {
    Failure::away("dc-dl is not running".to_owned())
}

/// A field that cannot be meant, by the name it had in version 1.
fn refused(ask: &Ask, field: &str) -> Failure {
    let word = match (field, &ask.connect) {
        ("connect", Connect::Addresses(_)) => "resolve",
        ("connect", _) => "connect_to",
        ("login", _) => "user",
        _ => field,
    };
    Failure::new(code::UNKNOWN, format!("bad {word}"))
}

impl Session {
    /// Says the first words, and waits for the answer. `authorities` are the
    /// certificates to trust, a file dc-dl can read.
    pub async fn greet(
        link: UnixStream,
        authorities: impl AsFd,
        buffers: u64,
    ) -> Result<(Session, About), Unfit> {
        let (mut reader, mut writer) = split(link, LARGEST);
        let hello = text(&Say::Hello {
            protocol: PROTOCOL,
            buffers,
            prefer_chacha: false,
        });
        writer.send(&hello, &[authorities.as_fd()]).await?;
        let answer = reader.next().await?;
        let answer = answer.ok_or(std::io::Error::from(ErrorKind::UnexpectedEof))?;
        let about = read_hello(&answer)?;
        Ok((Session::new(reader, writer), about))
    }

    fn new(reader: Reader, writer: Writer) -> Session {
        let (say, queue) = mpsc::unbounded_channel();
        let link = Arc::new(Link {
            table: Mutex::default(),
            say,
            over: watch::Sender::new(None),
            answered: watch::Sender::new(0),
            free: Arc::new(Semaphore::new(MOST_TRANSFERS)),
        });
        tokio::spawn(speak(writer, queue, link.over.subscribe()));
        tokio::spawn(listen(link.clone(), reader));
        Session(link)
    }

    /// Asks a server for something, and waits for its answer that long. What it
    /// sends besides the head stays with it until [`Transfer::write`].
    pub async fn transfer(
        &self,
        ask: &Ask,
        share: &Share,
        busy: Option<Busy>,
        life: Life,
        patience: Duration,
    ) -> Result<Transfer, Failure> {
        let free = self.0.free.clone().acquire_owned().await;
        let free = free.map_err(|_| away())?;
        let sent = numbered(&ask.url).map(|url| Ask { url, ..ask.clone() });
        let sent = sent.as_ref().unwrap_or(ask);
        let mut line = self.0.begin(sent, share, busy, life, free)?;
        match timeout(patience, line.answer(ask)).await {
            Err(_) => Err(Failure::passing(code::TIMEOUT, "no answer from the server")),
            Ok(head) => Ok(Transfer {
                head: head?,
                url: ask.url.clone(),
                line,
            }),
        }
    }

    /// Passes the rate of a task on. A transfer that begins knows it already.
    pub fn tell_rate(&self, share: &Share) {
        let table = self.0.table();
        if table.open.values().any(|open| open.task == share.number) {
            self.0.say(&Say::Rate {
                task: share.number,
                rate: share.rate.load(Relaxed),
            });
        }
    }

    /// Asks whether it is there and returns when it was. One question at a time:
    /// one that was asked before counts as well.
    pub async fn look(&self) {
        let number = {
            let mut table = self.0.table();
            if *self.0.answered.borrow() == table.asked {
                table.asked += 1;
                self.0.say(&Say::Ping {
                    number: table.asked,
                });
            }
            table.asked
        };
        let mut answered = self.0.answered.subscribe();
        let _ = answered.wait_for(|last| *last == number).await;
    }

    /// Returns when the link is closed, and says why.
    pub async fn broken(&self) -> String {
        let mut over = self.0.over.subscribe();
        let why = over.wait_for(Option::is_some).await;
        why.ok().and_then(|why| why.clone()).unwrap_or_default()
    }

    /// Closes the link, which ends dc-dl.
    pub fn close(&self) {
        self.0.close("dcd closed the connection".to_owned());
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

fn text(say: &Say<'_>) -> Vec<u8> {
    serde_json::to_vec(say).unwrap_or_default()
}

/// Sends what is to be said. A message can wait until dc-dl has read the ones
/// before it.
async fn speak(
    mut writer: Writer,
    mut queue: mpsc::UnboundedReceiver<(Vec<u8>, Option<OwnedFd>)>,
    mut over: watch::Receiver<Option<String>>,
) {
    let work = async {
        while let Some((message, file)) = queue.recv().await {
            let file: Vec<_> = file.iter().map(AsFd::as_fd).collect();
            if writer.send(&message, &file).await.is_err() {
                // Whoever reads hears of it as well
                return;
            }
        }
    };
    tokio::select! {
        _ = over.wait_for(Option::is_some) => {}
        () = work => {}
    }
}

/// Takes in what dc-dl says, until the link is closed.
async fn listen(link: Arc<Link>, mut reader: Reader) {
    let mut over = link.over.subscribe();
    let work = async {
        loop {
            let message = match reader.next().await {
                Ok(Some(message)) => message,
                Ok(None) => break "it closed the connection".to_owned(),
                Err(e) if e.kind() == ErrorKind::ConnectionReset => {
                    break "it closed the connection".to_owned();
                }
                Err(e) => break e.to_string(),
            };
            if let Err(why) = read(&message).and_then(|said| link.hear(said)) {
                break why;
            }
        }
    };
    let why = tokio::select! {
        biased;
        _ = over.wait_for(Option::is_some) => return,
        why = work => why,
    };
    link.close(why);
}

impl Link {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn say(&self, say: &Say<'_>) {
        let _ = self.say.send((text(say), None));
    }

    fn close(&self, why: String) {
        self.over.send_if_modified(|over| {
            let is_new = over.is_none();
            if is_new {
                *over = Some(why);
            }
            is_new
        });
        // Nobody is added any more
        let open = std::mem::take(&mut self.table().open);
        for open in open.into_values() {
            // It may still be writing
            let (life, held) = (open.life, open.held);
            if held.is_some() {
                tokio::spawn(async move {
                    life.over().await;
                    drop(held);
                });
            }
        }
    }

    fn begin(
        self: &Arc<Self>,
        ask: &Ask,
        share: &Share,
        busy: Option<Busy>,
        life: Life,
        free: OwnedSemaphorePermit,
    ) -> Result<Line, Failure> {
        if let Some(field) = ask.wrong() {
            return Err(refused(ask, field));
        }
        let mut table = self.table();
        if self.over.borrow().is_some() {
            return Err(away());
        }
        let id = table.last + 1;
        // Read while nobody can come in between with another one
        let message = text(&Say::Start {
            id,
            task: share.number,
            rate: share.rate.load(Relaxed),
            ask,
        });
        if message.len() > LARGEST {
            return Err(refused(ask, "request"));
        }
        table.last = id;
        let (track, seen) = watch::channel(Track::default());
        table.open.insert(
            id,
            Open {
                track,
                task: share.number,
                keys: is_ssh(&ask.url).then(|| ask.host_keys.clone()),
                range: None,
                asked: None,
                is_cancelled: false,
                held: None,
                life,
                _busy: busy,
                _free: free,
            },
        );
        let _ = self.say.send((message, None));
        Ok(Line {
            link: self.clone(),
            id,
            track: seen,
        })
    }

    /// Takes a message in. The error is the rule it breaks.
    fn hear(&self, said: Said) -> Result<(), String> {
        let mut table = self.table();
        let result = match said {
            Said::Head(head) => table.about(head.id).and_then(|open| open.head(head)),
            Said::Shortened { id, to } => table.about(id).and_then(|open| open.shortened(to)),
            Said::Progress(list) => list.into_iter().try_for_each(|(id, received, written)| {
                table.about(id)?.progress(received, written)
            }),
            Said::End(end) => {
                let id = end.id;
                let result = table.about(id).and_then(|open| open.end(end));
                if result.is_ok() {
                    table.open.remove(&id);
                }
                result
            }
            Said::Pong { number } => {
                let is_asked = number == table.asked && number != *self.answered.borrow();
                if is_asked {
                    self.answered.send_replace(number);
                }
                is_asked.then_some(()).ok_or("an answer nobody asked for")
            }
        };
        result.map_err(|why| format!("it said what cannot be: {why}"))
    }
}

type Rule = Result<(), &'static str>;

impl Table {
    fn about(&mut self, id: u64) -> Result<&mut Open, &'static str> {
        self.open
            .get_mut(&id)
            .ok_or("something about a transfer there is not")
    }
}

impl Open {
    fn head(&self, head: Head) -> Rule {
        if self.track.borrow().head.is_some() {
            return Err("a second answer of a server");
        }
        self.track.send_modify(|track| track.head = Some(head));
        Ok(())
    }

    /// Whether these numbers can follow the last ones.
    fn check(&self, received: u64, written: u64) -> Rule {
        let most = self.range.map_or(0, |(from, to)| to - from);
        let last = &self.track.borrow().progress;
        if received < last.received || written < last.written {
            return Err("progress that is less than before");
        }
        if written > received || received > most {
            return Err("more progress than there can be");
        }
        Ok(())
    }

    fn progress(&self, received: u64, written: u64) -> Rule {
        if self.range.is_none() {
            return Err("progress without a file");
        }
        self.check(received, written)?;
        self.track.send_modify(|track| {
            track.progress.received = received;
            track.progress.written = written;
        });
        Ok(())
    }

    fn shortened(&mut self, to: u64) -> Rule {
        let (Some(asked), Some((from, end))) = (self.asked, self.range) else {
            return Err("an answer nobody asked for");
        };
        if to != asked && to != end || to - from < self.track.borrow().progress.received {
            return Err("an end that is not the one asked for");
        }
        self.asked = None;
        self.range = Some((from, to));
        self.track
            .send_modify(|track| track.progress.shortened = Some(to));
        Ok(())
    }

    fn end(&self, end: End) -> Rule {
        self.check(end.received, end.written)?;
        match &end.result {
            Outcome::Done if self.track.borrow().head.is_none() => {
                return Err("an end without a beginning");
            }
            Outcome::Cancelled if !self.is_cancelled => {
                return Err("an end nobody asked for");
            }
            Outcome::Write(_) if self.range.is_none() => {
                return Err("a file it does not have");
            }
            Outcome::HostKey(shown) => {
                let Some(keys) = &self.keys else {
                    return Err("a host key of a server without one");
                };
                if !shown.known && keys.contains(&shown.line()) {
                    return Err("a host key it knew that it does not know");
                }
            }
            _ => {}
        }
        self.track.send_modify(|track| {
            track.progress.received = end.received;
            track.progress.written = end.written;
            track.progress.result = Some(end.result);
        });
        Ok(())
    }
}

/// The other end of an [`Open`]. Dropping it ends the transfer.
struct Line {
    link: Arc<Link>,
    id: u64,
    track: watch::Receiver<Track>,
}

impl Drop for Line {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Line {
    /// Says something about the transfer, as long as there is anything to say.
    fn say(&self, what: impl FnOnce(&mut Open) -> Option<(Say<'static>, Option<OwnedFd>)>) {
        let mut table = self.link.table();
        if let Some(open) = table.open.get_mut(&self.id)
            && !open.is_cancelled
            && let Some((say, file)) = what(open)
        {
            let _ = self.link.say.send((text(&say), file));
        }
    }

    fn cancel(&self) {
        self.say(|open| {
            open.is_cancelled = true;
            Some((Say::Cancel { id: self.id }, None))
        });
    }

    /// Waits for the head. When nothing else will come, or nothing has to be
    /// decided about it, the end is waited for as well: an error counts more
    /// than the head.
    async fn answer(&mut self, ask: &Ask) -> Result<Head, Failure> {
        loop {
            {
                let track = self.track.borrow_and_update();
                let result = &track.progress.result;
                match result {
                    None | Some(Outcome::Done) => {}
                    Some(Outcome::Field(name)) => return Err(refused(ask, name)),
                    Some(outcome) => return Err(Failure::transfer(outcome, &ask.url)),
                }
                if let Some(head) = &track.head
                    && (!ask.head || result.is_some())
                {
                    return Ok(head.clone());
                }
            }
            self.track.changed().await.map_err(|_| away())?;
        }
    }
}

/// A transfer whose server has answered. It is cancelled when this is dropped.
pub(crate) struct Transfer {
    pub head: Head,
    /// The address that was asked.
    pub url: String,
    line: Line,
}

impl Transfer {
    /// Has the body written into a file, from this position on and before that
    /// one. The descriptor is only for writing and for nobody else. `held` is
    /// kept until dc-dl does not write any more, whatever becomes of this.
    pub fn write(&self, file: OwnedFd, from: u64, to: u64, held: mpsc::Sender<()>) {
        self.line.say(|open| {
            let is_new = open.range.is_none() && from < to;
            is_new.then(|| {
                open.range = Some((from, to));
                open.held = Some(held);
                let id = self.line.id;
                (Say::Write { id, from, to }, Some(file))
            })
        });
    }

    /// Asks it to end earlier. The answer is [`Progress::shortened`]; it stays as it
    /// is when that much was received already.
    pub fn shorten(&self, to: u64) {
        self.line.say(|open| {
            let (from, end) = open.range?;
            let can = open.asked.is_none() && from < to && to < end;
            can.then(|| {
                open.asked = Some(to);
                (
                    Say::Shorten {
                        id: self.line.id,
                        to,
                    },
                    None,
                )
            })
        });
    }

    /// Ends it. It is over when [`Progress::result`] says so.
    pub fn cancel(&self) {
        self.line.cancel();
    }

    /// Returns when something is new, until it has ended. The error is that
    /// dc-dl is gone; what it said last still counts.
    pub async fn changed(&mut self) -> Result<(), Failure> {
        self.line.track.changed().await.map_err(|_| away())
    }

    pub fn progress(&mut self) -> Progress {
        self.line.track.borrow_and_update().progress.clone()
    }
}
