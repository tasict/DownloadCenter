//! One run of dc-bt: the link to it, and what is asked for on it.
//!
//! A request goes on by itself, whether or not anybody waits for its answer.
//! Those about different torrents do not wait for each other. When the link is
//! closed, whatever is open is [`Error::Unreachable`]: the next dc-bt begins
//! without torrents, and nothing is kept for it.

use std::fs::{self, Metadata};
use std::future::{Future, ready};
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use dcd_engine::{
    Add, Added, Answer, Caps, Command, Connection, Error, Peer, Status, Statuses, Terms, Tracker,
};
use dcd_logs::log;
use dcd_sidecar::{Busy, Reader, Writer};
use dcd_torrent::{InvalidTorrent, Magnet, Torrent as Paper, is_hash};
use tokio::sync::oneshot::{self, Receiver};
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::spawn_blocking;
use tokio::time::{Instant, sleep};

use crate::book::{Book, Phase, Probe, Torrent, Wish};
use crate::files::{Passing, open_official, read_info, torrent_file, write_down};
use crate::request::{Facts, goal, new_torrent, rate};
use crate::settings::Identity;
use crate::wire::{
    About, AddResult, Applied, Forgot, InfoResult, LARGEST, LARGEST_LIST, LONGEST_URL, NewTorrent,
    RawFile, RawPeer, RawTracker, ReadResult, Said, Say, Settings, Summary, read,
};

/// So many messages that bring a descriptor may be open, and so many questions:
/// what dc-bt has to keep for them is bounded then.
const PASSING: usize = 16;
const ASKING: usize = 16;
/// When nothing was heard for so long, whoever asks how things are has dc-bt
/// asked first whether it is still there.
const QUIET: Duration = Duration::from_secs(30);
/// Before the torrent of a link is written down once more, when that failed.
const AGAIN: Duration = Duration::from_secs(30);

/// What a tracker says whose certificate cannot be verified (OpenSSL's words
/// for it differ): on old firmware the list of the system is the usual cause.
pub const TRACKER_CERTIFICATE: &str = "its certificate cannot be verified; the list of trusted certificate authorities on the NAS may be out of date";

/// What has to be sent to dc-bt, and what goes with it.
type Message = (Vec<u8>, Vec<Arc<OwnedFd>>);

/// What a session needs of those around it.
pub(crate) struct Around {
    pub passing: Passing,
    /// The `.torrent` files of the tasks.
    pub torrents: PathBuf,
    pub begin: Begin,
}

/// Says that dc-bt has something to do, until what it returns is dropped.
pub(crate) type Begin = Box<dyn Fn(&str) -> Option<Busy> + Send + Sync>;

/// One connection to dc-bt.
#[derive(Clone)]
pub struct Session(Arc<Link>);

struct Link {
    about: Arc<About>,
    around: Arc<Around>,
    settings: Mutex<Settings>,
    book: Mutex<Book>,
    /// Filled while the book is locked, so its numbers are those of the messages.
    say: mpsc::UnboundedSender<Message>,
    /// Why the link is closed.
    over: watch::Sender<Option<String>>,
    /// How things are may be another now.
    turned: watch::Sender<()>,
    /// The last question whether it is there, and the last that was answered.
    pinged: watch::Sender<u64>,
    answered: watch::Sender<u64>,
    heard_at: Mutex<Instant>,
    passing: Arc<Semaphore>,
    asking: Arc<Semaphore>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

fn another_torrent() -> Error {
    other("dc-bt: the engine read another info hash")
}

fn words(number: i32) -> String {
    let error = io::Error::from_raw_os_error(number).to_string();
    error
        .split(" (os error")
        .next()
        .unwrap_or(&error)
        .to_owned()
}

/// Goes on with it, whatever becomes of the answer.
fn go_on<T: Send + 'static>(
    work: impl Future<Output = Result<T, Error>> + Send + 'static,
) -> Answer<T> {
    let work = tokio::spawn(work);
    Box::pin(async move { work.await.unwrap_or(Err(Error::Unreachable)) })
}

fn at_once<T: Send + 'static>(answer: Result<T, Error>) -> Answer<T> {
    Box::pin(ready(answer))
}

/// Sends what is to be said. A message can wait until dc-bt has read the ones
/// before it.
async fn speak(
    mut writer: Writer,
    mut queue: mpsc::UnboundedReceiver<Message>,
    mut over: watch::Receiver<Option<String>>,
) {
    let work = async {
        while let Some((message, files)) = queue.recv().await {
            let files: Vec<_> = files.iter().map(|file| file.as_fd()).collect();
            if writer.send(&message, &files).await.is_err() {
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

/// Takes in what dc-bt says, until the link is closed.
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
                break format!("it said what cannot be: {why}");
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

/// A torrent as it is given to dc-bt.
enum Source {
    File {
        content: Arc<OwnedFd>,
        facts: Arc<Facts>,
        /// The paths of its files, when they have to be those of dc-bt.
        paths: Option<Vec<(String, i64, bool)>>,
    },
    Link(Magnet),
}

/// Reads the torrent of a task and says which one it is.
fn read_source(add: &mut Add, passing: &Passing) -> Result<(Source, String), Error> {
    if add.torrent.is_empty() {
        let link = Magnet::parse(&add.magnet)
            .map_err(|_| other("dc-bt: only torrents and magnet links"))?;
        let hash = link.info_hash().to_owned();
        return Ok((Source::Link(link), hash));
    }
    let paper = Paper::parse(std::mem::take(&mut add.torrent))
        .map_err(|InvalidTorrent| other("dc-bt: invalid torrent"))?;
    let of_task = |hash: &&str| *hash == add.hash;
    let hash = names_of(&paper).find(of_task).unwrap_or(paper.info_hash());
    let hash = hash.to_owned();
    let folder = add.folder.as_ref();
    let theirs = folder.filter(|folder| folder.has_theirs);
    let source = Source::File {
        facts: Arc::new(Facts::of(&paper)),
        paths: theirs.map(|_| paths(&paper)),
        content: passing
            .give(paper.data(), 0o600)
            .map(Arc::new)
            .map_err(|e| other(format!("dc-bt: {e}")))?,
    };
    Ok((source, hash))
}

/// The info hashes that stand for a torrent. One with two can be known by
/// either.
fn names_of(paper: &Paper) -> impl Iterator<Item = &str> {
    let second = paper.info_hash_v2().and_then(|hash| hash.get(..40));
    [Some(paper.info_hash()), second].into_iter().flatten()
}

/// Path, size and whether it is padding, for each file. With another name for
/// the top it only takes the place of the first part of each path, here as in
/// dc-bt.
fn paths(paper: &Paper) -> Vec<(String, i64, bool)> {
    let files = paper.files();
    files
        .map(|file| (file.path(), file.size, file.is_padding))
        .collect()
}

/// Whether dc-bt has the same names. Those of padding do not matter: it is never
/// written anywhere.
fn are_same(ours: &[(String, i64, bool)], theirs: &[RawFile]) -> bool {
    let is_same = |((path, size, pad), file): (&(String, i64, bool), &RawFile)| {
        (*size, *pad) == (file.2.cast_signed(), file.4) && (*pad || *path == file.1)
    };
    ours.len() == theirs.len() && ours.iter().zip(theirs).all(is_same)
}

impl Session {
    /// The first messages were `sent` already.
    pub(crate) fn new(
        reader: Reader,
        writer: Writer,
        about: About,
        settings: Settings,
        around: Arc<Around>,
        sent: u64,
    ) -> Session {
        let (say, queue) = mpsc::unbounded_channel();
        let link = Arc::new(Link {
            about: Arc::new(about),
            around,
            settings: Mutex::new(settings),
            book: Mutex::new(Book::new(sent)),
            say,
            over: watch::Sender::new(None),
            turned: watch::Sender::new(()),
            pinged: watch::Sender::new(0),
            answered: watch::Sender::new(0),
            heard_at: Mutex::new(Instant::now()),
            passing: Arc::new(Semaphore::new(PASSING)),
            asking: Arc::new(Semaphore::new(ASKING)),
        });
        tokio::spawn(speak(writer, queue, link.over.subscribe()));
        tokio::spawn(listen(link.clone(), reader));
        Session(link)
    }

    /// Whether it is the same connection.
    pub(crate) fn is(&self, other: &Session) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn about(&self) -> &About {
        &self.0.about
    }

    /// How dc-bt introduces itself when no identity was chosen.
    pub fn own_identity(&self) -> Identity {
        Identity::of(&self.0.about.libtorrent)
    }

    /// The settings it has now.
    pub(crate) fn settings(&self) -> Settings {
        lock(&self.0.settings).clone()
    }

    /// Gives it others. `false` when it has to be started again for them.
    pub(crate) async fn apply(&self, settings: Settings) -> bool {
        let _busy = self.0.begin("the settings");
        let (tell, answer) = oneshot::channel();
        {
            let mut book = self.0.book();
            if self.0.say(&mut book, &Say::Settings(&settings)).is_err() {
                return true;
            }
            book.settings.push_back(tell);
        }
        // Whether or not it takes them, there is no use in saying them again
        *lock(&self.0.settings) = settings;
        match answer.await {
            Ok(Applied::Restart) => false,
            Ok(Applied::Field(name)) => {
                log!("torrent engine: dc-bt refused the setting {name}");
                true
            }
            Ok(Applied::Done) | Err(_) => true,
        }
    }

    /// Asks whether it is there and returns when it was. One question at a time:
    /// one that was asked before counts as well.
    pub(crate) async fn look(&self) {
        let number = self.0.ping();
        let mut answered = self.0.answered.subscribe();
        let _ = answered.wait_for(|last| *last >= number).await;
    }

    /// Returns when the link is closed, and says why.
    pub(crate) async fn broken(&self) -> String {
        let mut over = self.0.over.subscribe();
        let why = over.wait_for(Option::is_some).await;
        why.ok().and_then(|why| why.clone()).unwrap_or_default()
    }

    /// Has it save everything and end.
    pub(crate) fn quit(&self) {
        let _ = self.0.say(&mut self.0.book(), &Say::Quit {});
    }

    /// One torrent, or the probe of one.
    pub fn status(&self, reference: &str) -> Answer<Arc<Status>> {
        let (link, name) = (self.0.clone(), reference.to_owned());
        go_on(async move { link.status(&name).await })
    }

    /// Looks for the metadata of a magnet link and writes it to
    /// `<dir>/<info hash>.torrent`; when it is there, the probe is not any more.
    /// `false` when dc-bt has this torrent for a task: then there is nothing to
    /// wait for, and nothing to end.
    ///
    /// With `guard` it never connects to the NAS itself.
    pub fn probe(&self, magnet: &str, dir: &str, guard: bool) -> Answer<bool> {
        let Ok(magnet) = Magnet::parse(magnet) else {
            return at_once(Err(other("dc-bt: only torrents and magnet links")));
        };
        let mut book = self.0.book();
        if book.is_over {
            return at_once(Err(Error::Unreachable));
        }
        let hash = magnet.info_hash();
        if book.task(hash).is_some() {
            return at_once(Ok(false));
        }
        if book.probes.contains_key(hash) {
            return at_once(Ok(true));
        }
        let (end, ended) = watch::channel(false);
        let probe = Probe {
            name: magnet.name().to_owned(),
            has_failed: false,
            end,
        };
        book.probes.insert(hash.to_owned(), probe);
        drop(book);
        let (link, dir) = (self.0.clone(), PathBuf::from(dir));
        tokio::spawn(async move { link.probe(magnet, &dir, guard, ended).await });
        at_once(Ok(true))
    }

    /// Ends a probe. When the torrent was added for a task since, it stays.
    pub fn end_probe(&self, reference: &str) -> Answer<()> {
        let mut book = self.0.book();
        if book.is_over {
            return at_once(Err(Error::Unreachable));
        }
        let Some(Probe { end, .. }) = book.probes.remove(reference) else {
            return at_once(Ok(()));
        };
        // Before anybody can begin another one
        end.send_replace(true);
        drop(book);
        go_on(async move {
            // The other end is dropped when nothing is written any more
            end.closed().await;
            Ok(())
        })
    }
}

impl Connection for Session {
    fn caps(&self) -> Caps {
        usual_caps()
    }

    /// Whether it has to be kept away from the NAS is said twice. One word for
    /// it is enough to not add it without.
    fn add(&self, add: Add, terms: Terms) -> Answer<Added> {
        if !add.guard && (!terms.admin || terms.by_program) {
            let why = "dc-bt: the address guard of the torrent is not set";
            return at_once(Err(other(why)));
        }
        go_on(self.0.clone().add(add))
    }

    fn command(&self, reference: &str, command: Command) -> Answer<bool> {
        let (link, name) = (self.0.clone(), reference.to_owned());
        match command {
            Command::Remove { comes_back } => {
                go_on(async move { link.remove(&name, comes_back).await })
            }
            Command::RefreshPeers => go_on(async move { link.refresh_peers(&name).await }),
            command => at_once(link.tell(&name, command).map(|()| true)),
        }
    }

    /// Those that changed have a list of files, if `files`. It is not kept,
    /// because of its size: the next status says nothing of the files.
    fn statuses(&self, files: bool) -> Answer<Statuses> {
        let mut book = self.0.book();
        if book.is_over {
            return at_once(Err(Error::Unreachable));
        }
        let sent = book.sent;
        let is_enough = !files && !book.tasks().any(|(_, torrent)| torrent.has_last_files());
        if is_enough && !self.0.is_quiet(&mut book) && book.is_current(sent, None) {
            return at_once(Ok(statuses(&mut book)));
        }
        drop(book);
        go_on(self.0.clone().statuses(sent, files))
    }

    fn peers(&self, reference: &str) -> Answer<Vec<Peer>> {
        let (link, name) = (self.0.clone(), reference.to_owned());
        go_on(async move { link.peers(&name).await })
    }

    fn trackers(&self, reference: &str) -> Answer<Vec<Tracker>> {
        let (link, name) = (self.0.clone(), reference.to_owned());
        go_on(async move { link.trackers(&name).await })
    }
}

/// A folder as dc-bt gets it, leading nowhere else. `None` when this NAS does not
/// have what that takes.
pub(crate) fn for_dc_bt(folder: impl AsFd, path: &Path) -> io::Result<Option<OwnedFd>> {
    let folder = folder.as_fd();
    dcd_sidecar::alone(folder, path).or_else(|e| {
        // From the folder of an external drive everything could be reached
        let above = format!("/proc/self/fd/{}/..", folder.as_raw_fd());
        let is_closed = |above: Metadata| above.uid() == 0 && above.mode() & 0o077 == 0;
        if !fs::metadata(above).is_ok_and(is_closed) {
            return Err(e);
        }
        log!("torrent engine: a folder is not kept apart: {e}");
        Ok(None)
    })
}

/// What the engine can do, also before anybody could ask it.
pub fn usual_caps() -> Caps {
    Caps {
        socks5_peers: true,
        socks5_trackers: true,
        http_proxy: true,
        upnp: true,
        file_priority_levels: true,
        global_conn_limit: true,
        sequential: true,
        move_while_seeding: true,
        webseeds: true,
        resume_import_official: true,
        torrents: true,
        peer_refresh: true,
        adopt_data: true,
        ..Caps::default()
    }
}

fn statuses(book: &mut Book) -> Statuses {
    let all = book.tasks();
    all.filter_map(|(_, torrent)| Some((torrent.hash.clone(), torrent.status()?)))
        .collect()
}

/// Why the torrent of a link could not be written down.
enum Trouble {
    /// The torrent or the link is gone.
    Gone,
    /// It is another torrent than the one that was asked for.
    Other,
    Disk(String),
}

impl From<Error> for Trouble {
    fn from(_: Error) -> Trouble {
        Trouble::Gone
    }
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Trouble {
        let number = error.raw_os_error();
        Trouble::Disk(number.map_or_else(|| error.to_string(), words))
    }
}

impl Link {
    fn book(&self) -> MutexGuard<'_, Book> {
        lock(&self.book)
    }

    /// Whether everything is as it was, for all anybody has heard for a while,
    /// although something runs.
    fn is_quiet(&self, book: &mut Book) -> bool {
        lock(&self.heard_at).elapsed() > QUIET && book.tasks().any(|(_, t)| t.is_running())
    }

    fn begin(&self, name: &str) -> Option<Busy> {
        (self.around.begin)(name)
    }

    fn say(&self, book: &mut Book, say: &Say<'_>) -> Result<u64, Error> {
        self.say_with(book, say, Vec::new())
    }

    /// Says something, and which of the messages it is.
    fn say_with(
        &self,
        book: &mut Book,
        say: &Say<'_>,
        files: Vec<Arc<OwnedFd>>,
    ) -> Result<u64, Error> {
        if book.is_over {
            return Err(Error::Unreachable);
        }
        let text = serde_json::to_vec(say).map_err(|e| other(e.to_string()))?;
        if text.len() > LARGEST {
            return Err(other("dc-bt: more than fits into a message"));
        }
        let _ = self.say.send((text, files));
        book.sent += 1;
        Ok(book.sent)
    }

    fn ping(&self) -> u64 {
        let mut book = self.book();
        let mut number = *self.pinged.borrow();
        if *self.answered.borrow() == number
            && self
                .say(&mut book, &Say::Ping { number: number + 1 })
                .is_ok()
        {
            number += 1;
            self.pinged.send_replace(number);
        }
        number
    }

    fn hear(&self, said: Said) -> Result<(), String> {
        *lock(&self.heard_at) = Instant::now();
        if let Said::Pong { number } = said {
            // It can come before ping() has written down that it asked
            let _asking = self.book();
            if number != *self.pinged.borrow() || number == *self.answered.borrow() {
                return Err("an answer nobody asked for (pong)".to_owned());
            }
            self.answered.send_replace(number);
            self.turned.send_replace(());
            return Ok(());
        }
        let lines = {
            let mut book = self.book();
            let mut news = book.hear(said)?;
            if let Some(id) = news.found {
                self.choose(&mut book, id);
            }
            if news.is_gap {
                let _ = self.say(&mut book, &Say::TellAll {});
                news.lines.push("dc-bt left something out".to_owned());
            }
            news.lines
        };
        self.turned.send_replace(());
        for line in lines {
            log!("torrent engine: {line}");
        }
        Ok(())
    }

    fn close(&self, why: String) {
        // Nobody asks for anything any more, and whoever waits hears of it
        self.book().close();
        self.passing.close();
        self.asking.close();
        self.over.send_if_modified(|over| {
            let is_new = over.is_none();
            if is_new {
                *over = Some(why);
            }
            is_new
        });
        self.turned.send_replace(());
    }

    /// The answer. Without one the torrent is gone, if not dc-bt.
    async fn wait<T>(&self, answer: Receiver<T>) -> Result<T, Error> {
        answer.await.map_err(|_| match self.book().is_over {
            true => Error::Unreachable,
            false => Error::NotFound,
        })
    }

    /// Returns when something is true.
    async fn until(&self, mut is: impl FnMut(&mut Book) -> bool) -> Result<(), Error> {
        self.when(|book| is(book).then_some(())).await
    }

    /// Does something as soon as it can be done. Nobody else gets at the book
    /// between what it sees there and what it says because of that.
    async fn when<T>(&self, mut work: impl FnMut(&mut Book) -> Option<T>) -> Result<T, Error> {
        let mut turned = self.turned.subscribe();
        loop {
            {
                let mut book = self.book();
                if book.is_over {
                    return Err(Error::Unreachable);
                }
                if let Some(done) = work(&mut book) {
                    return Ok(done);
                }
            }
            let _ = turned.changed().await;
        }
    }

    async fn passing(&self, count: u32) -> Result<OwnedSemaphorePermit, Error> {
        let permits = self.passing.clone().acquire_many_owned(count).await;
        permits.map_err(|_| Error::Unreachable)
    }

    async fn asking(&self) -> Result<OwnedSemaphorePermit, Error> {
        let permit = self.asking.clone().acquire_owned().await;
        permit.map_err(|_| Error::Unreachable)
    }

    // --- adding ---

    async fn add(self: Arc<Link>, add: Add) -> Result<Added, Error> {
        let _busy = self.begin(&add.hash);
        let Some(folder) = add.folder.clone() else {
            return Err(other("dc-bt: the torrent has no folder"));
        };
        let has_state = !add.official_resume.is_empty();
        // At once all that this one needs, so that two cannot wait for each other
        let mut permits = self.passing(2 + u32::from(has_state)).await?;
        let around = self.around.clone();
        let reading = spawn_blocking(move || {
            let mut add = add;
            let (source, hash) = read_source(&mut add, &around.passing)?;
            let state = has_state.then(|| open_official(Path::new(&add.official_resume)));
            let folder = add.folder.as_ref();
            let folder = folder.map(|folder| for_dc_bt(&folder.opened, folder.path.as_ref()));
            let folder = folder
                .transpose()
                .map_err(|e| other(format!("dc-bt: {e}")))?;
            Ok::<_, Error>((add, source, hash, state, folder.flatten()))
        });
        let read = reading.await.map_err(|_| other("dc-bt: invalid torrent"))?;
        let (add, source, hash, state, given) = read?;
        let given = given.map_or_else(|| folder.opened.clone(), Arc::new);
        let state = state.and_then(|state| {
            let failed = |e| log!("torrent engine: {hash}: the state of the official package: {e}");
            state.map_err(failed).ok().map(Arc::new)
        });

        let mut torrent = Torrent::new(hash.clone(), false);
        torrent.folder = Some(folder.opened.clone());
        torrent.wish = Wish {
            select: add.select.clone(),
            levels: add.priorities.clone(),
        };
        let mut request = new_torrent(0, &add, &folder);
        request.trackers = usable(&hash, request.trackers);
        let mut paths = None;
        let (tell_read, read) = oneshot::channel();
        torrent.waiting.read = Some(tell_read);
        let (tell, metadata) = oneshot::channel();
        let (content, link) = match source {
            Source::File {
                content,
                facts,
                paths: theirs,
            } => {
                torrent.choice = facts.choice(add.select.as_deref(), &add.priorities)?;
                request.files = facts.in_short(&torrent.choice);
                torrent.facts = Some(facts);
                paths = theirs;
                (Some(content), None)
            }
            // Nobody knows its names, so nothing can be there under them
            Source::Link(_) if folder.has_theirs => return Err(Error::Names),
            Source::Link(link) => {
                torrent.is_link = true;
                torrent.label = link.name().to_owned();
                torrent.trackers = trackers_of(&link);
                torrent.trackers.extend(request.trackers.iter().cloned());
                torrent.waiting.metadata = Some(tell);
                // Only what is in the torrent can have another name
                request.top = None;
                (None, Some(link))
            }
        };
        let facts = torrent.facts.clone();

        let names = [&hash[..], &add.hash];
        let mut new = Some((torrent, content));
        let (id, added) = self
            .when(|book| {
                if !self.has_room(book, &hash) {
                    return None;
                }
                let (torrent, content) = new.take()?;
                let id = match self.begin_to_read(book, torrent, &names, link.as_ref(), content) {
                    Ok(id) => id,
                    Err(why) => return Some(Err(why)),
                };
                request.id = id;
                // All at once, unless the names have to be looked at in between
                if paths.is_some() {
                    return Some(Ok((id, None)));
                }
                let added = self.give(book, &request, &given, state.clone());
                Some(added.map(|added| (id, Some(added))))
            })
            .await??;
        let read = self.wait(read).await?;
        drop(permits.split(1));
        match read {
            ReadResult::Torrent(summary) => {
                if facts.is_some_and(|facts| !facts.fit(&summary)) {
                    self.send_away(id).await?;
                    return Err(another_torrent());
                }
            }
            ReadResult::Magnet => {}
            ReadResult::Other(_) => return Err(another_torrent()),
            ReadResult::Unreadable(why) => {
                let what = if link.is_some() { "magnet" } else { "torrent" };
                return Err(other(format!("dc-bt: invalid {what}: {why}")));
            }
            ReadResult::Field(name) => return Err(other(format!("dc-bt: bad {name}"))),
        }
        let added = match (added, paths) {
            (Some(added), _) => added,
            (None, paths) => {
                let theirs = self.files(id).await?;
                if !paths.is_some_and(|ours| are_same(&ours, &theirs)) {
                    self.send_away(id).await?;
                    return Err(Error::Names);
                }
                let given = self.give(&mut self.book(), &request, &given, state);
                given?
            }
        };
        let done = match self.wait(added).await? {
            AddResult::Done(done) => done,
            AddResult::Same(_) => return Err(other("dc-bt: the torrent is there already")),
            AddResult::Folder(number) => {
                return Err(other(format!("dc-bt: the folder: {}", words(number))));
            }
            AddResult::Field(name) => return Err(other(format!("dc-bt: bad {name}"))),
            AddResult::Engine(why) => return Err(other(format!("dc-bt: {why}"))),
        };
        if let Some(link) = link {
            tokio::spawn(self.clone().write_down(id, link, metadata));
        }
        Ok(Added {
            reference: hash,
            uploaded: done.uploaded.cast_signed(),
        })
    }

    /// Whether dc-bt does not have this torrent. One that is there goes, and
    /// comes back with what dc-bt has saved.
    fn has_room(&self, book: &mut Book, hash: &str) -> bool {
        match book.is_there(hash, false).map(|(id, t)| (id, t.phase)) {
            None => return true,
            Some((id, Phase::Added)) => self.dismiss(book, id, true),
            Some(_) => {}
        }
        false
    }

    /// Gives a torrent its number, and has dc-bt read it.
    fn begin_to_read(
        &self,
        book: &mut Book,
        torrent: Torrent,
        names: &[&str],
        link: Option<&Magnet>,
        content: Option<Arc<OwnedFd>>,
    ) -> Result<u64, Error> {
        let infohash = torrent.hash.clone();
        let id = book.begin(torrent, names);
        let magnet = link.map(Magnet::link);
        let say = match &magnet {
            Some(magnet) => Say::ReadLink {
                id,
                infohash: &infohash,
                magnet,
            },
            None => Say::ReadFile {
                id,
                infohash: &infohash,
            },
        };
        let said = self.say_with(book, &say, content.into_iter().collect());
        said.inspect_err(|_| book.leaves(id)).map(|_| id)
    }

    /// Has a torrent that was read added.
    fn give(
        &self,
        book: &mut Book,
        request: &NewTorrent,
        folder: &Arc<OwnedFd>,
        state: Option<Arc<OwnedFd>>,
    ) -> Result<Receiver<AddResult>, Error> {
        let id = request.id;
        let said = match state {
            Some(state) => self.say_with(book, &Say::ResumeData { id }, vec![state]),
            None => Ok(0),
        };
        let folder = vec![folder.clone()];
        let said = said.and_then(|_| self.say_with(book, &Say::Add(request), folder));
        let number = said.inspect_err(|_| self.dismiss(book, id, true))?;
        let (tell, added) = oneshot::channel();
        let torrent = book.torrent(id).ok_or(Error::NotFound)?;
        torrent.waiting.added = Some(tell);
        torrent.told = number;
        torrent.chosen = number;
        Ok(added)
    }

    /// Has a torrent leave, unless it does already.
    fn dismiss(&self, book: &mut Book, id: u64, keep_state: bool) {
        let torrent = book.torrent(id);
        if let Some(torrent) = torrent.filter(|torrent| torrent.phase != Phase::Leaving) {
            torrent.phase = Phase::Leaving;
            let _ = self.say(book, &Say::Remove { id, keep_state });
        }
    }

    /// Has a torrent leave that cannot be used, and returns when it has. What
    /// was saved of it stays.
    async fn send_away(&self, id: u64) -> Result<(), Error> {
        self.dismiss(&mut self.book(), id, true);
        self.until(|book| book.torrent(id).is_none()).await
    }

    // --- links ---

    /// Says which files are wanted, once dc-bt knows them. Until then, and only
    /// that long, it downloads them all.
    fn choose(&self, book: &mut Book, id: u64) {
        let Some(torrent) = book.torrent(id).filter(|torrent| !torrent.is_probe) else {
            return;
        };
        let Some(summary) = torrent.summary() else {
            return;
        };
        let facts = torrent.facts.clone();
        let facts = facts.unwrap_or_else(|| Arc::new(Facts::blank(&summary)));
        let wish = &torrent.wish;
        let choice = facts.choice(wish.select.as_deref(), &wish.levels);
        let choice = choice.unwrap_or_else(|_| facts.everything());
        let before = match torrent.choice.digits() {
            "" => facts.everything(),
            _ => torrent.choice.clone(),
        };
        torrent.choice = choice.clone();
        torrent.touch();
        if facts.is_same(&before, &choice) {
            return;
        }
        let files = facts.in_short(&choice);
        let said = self.say(book, &Say::SetFiles { id, files: &files });
        if let (Ok(number), Some(torrent)) = (said, book.torrent(id)) {
            torrent.told = number;
            torrent.chosen = number;
        }
    }

    /// Writes the torrent of a link down when its metadata is there. Until then
    /// it counts as one that is still looking for that: after the next start
    /// there would be only the link again.
    async fn write_down(self: Arc<Link>, id: u64, link: Magnet, metadata: Receiver<Summary>) {
        let Ok(summary) = metadata.await else {
            return;
        };
        let mut said = String::new();
        loop {
            let folder = &self.around.torrents;
            match self.fetch(id, &link, summary, folder).await {
                Err(Trouble::Gone) => return,
                Err(Trouble::Disk(why)) => {
                    if why != said {
                        log!("torrent engine: {}.torrent: {why}", link.info_hash());
                        said = why;
                    }
                    sleep(AGAIN).await;
                }
                Err(Trouble::Other) => {
                    let mut book = self.book();
                    let _ = self.say(&mut book, &Say::SetRunning { id, on: false });
                    if let Some(torrent) = book.torrent(id) {
                        torrent.fault = Some(another_torrent().to_string());
                        torrent.touch();
                    }
                    return;
                }
                Ok(facts) => {
                    let mut book = self.book();
                    if let Some(torrent) = book.torrent(id) {
                        torrent.facts = Some(Arc::new(facts));
                        torrent.is_link = false;
                    }
                    self.choose(&mut book, id);
                    return;
                }
            }
        }
    }

    /// Gets the info dictionary of a torrent from dc-bt and makes the file
    /// `<folder>/<info hash>.torrent` from it.
    async fn fetch(
        &self,
        id: u64,
        link: &Magnet,
        summary: Summary,
        folder: &Path,
    ) -> Result<Facts, Trouble> {
        let _busy = self.begin(link.info_hash());
        let _passing = self.passing(1).await?;
        let _asking = self.asking().await?;
        let around = self.around.clone();
        let asking = spawn_blocking(move || around.passing.ask()).await;
        let (file, written) = asking.map_err(io::Error::other)??;
        let (tell, answer) = oneshot::channel();
        let (trackers, writing) = {
            let mut book = self.book();
            let torrent = book.torrent(id).ok_or(Trouble::Gone)?;
            torrent.waiting.info = Some(tell);
            let of_it = (torrent.trackers.clone(), torrent.writing.clone());
            self.say_with(&mut book, &Say::Info { id }, vec![Arc::new(file)])?;
            of_it
        };
        let length = match self.wait(answer).await? {
            InfoResult::Length(length) => length,
            InfoResult::Write(number) => return Err(io::Error::from_raw_os_error(number).into()),
        };
        // Those of a private torrent are all there are
        let trackers = match summary.private {
            true => trackers_of(link),
            false => trackers,
        };
        let (link, folder) = (link.clone(), folder.to_owned());
        // Whoever has the torrent leave waits for this. It goes on when nobody
        // waits for it here any more
        let writing = writing.lock_owned().await;
        let is_here = |torrent: &mut Torrent| torrent.phase != Phase::Leaving;
        if !self.book().torrent(id).is_some_and(is_here) {
            return Err(Trouble::Gone);
        }
        let making = spawn_blocking(move || {
            let _writing = writing;
            let info = read_info(written, length)?;
            let content = torrent_file(&info, &trackers, &link);
            let paper = Paper::parse(content).map_err(|InvalidTorrent| Trouble::Other)?;
            let facts = Facts::of(&paper);
            let is_this = names_of(&paper).any(|hash| hash == link.info_hash());
            if !is_this || !facts.fit(&summary) {
                return Err(Trouble::Other);
            }
            let name = format!("{}.torrent", link.info_hash());
            write_down(&folder, &name, paper.data())?;
            Ok(facts)
        });
        making.await.map_err(|_| Trouble::Other)?
    }

    async fn probe(
        self: Arc<Link>,
        link: Magnet,
        dir: &Path,
        guard: bool,
        mut ended: watch::Receiver<bool>,
    ) {
        let hash = link.info_hash();
        let begun = OnceLock::new();
        let found = tokio::select! {
            biased;
            _ = ended.wait_for(|ended| *ended) => None,
            found = self.look_for(&link, dir, guard, &begun) => Some(found),
        };
        {
            let mut book = self.book();
            // After its end there can be another one with this name
            if let Some(found) = found.filter(|_| !*ended.borrow()) {
                match found {
                    // Whoever asks begins once more, or finds the file
                    Ok(_) | Err(Trouble::Gone) => {
                        book.probes.remove(hash);
                    }
                    Err(trouble) => {
                        if let Trouble::Disk(why) = trouble {
                            log!("torrent engine: {hash}.torrent: {why}");
                        }
                        if let Some(probe) = book.probes.get_mut(hash) {
                            probe.has_failed = true;
                        }
                    }
                }
            }
        }
        if let Some((id, writing)) = begun.get() {
            let _ = self.send_away(*id).await;
            drop(writing.lock().await);
        }
    }

    /// `begun` gets the number that dc-bt knows the probe by, and what is locked
    /// while its file is written.
    async fn look_for(
        &self,
        link: &Magnet,
        dir: &Path,
        guard: bool,
        begun: &OnceLock<(u64, Arc<AsyncMutex<()>>)>,
    ) -> Result<Facts, Trouble> {
        let hash = link.info_hash();
        let mut torrent = Torrent::new(hash.to_owned(), true);
        torrent.is_link = true;
        torrent.trackers = trackers_of(link);
        let writing = torrent.writing.clone();
        let (tell, metadata) = oneshot::channel();
        torrent.waiting.metadata = Some(tell);
        let (tell, read) = oneshot::channel();
        torrent.waiting.read = Some(tell);
        let (tell, added) = oneshot::channel();
        torrent.waiting.added = Some(tell);
        let mut new = Some(torrent);
        let id = self
            .when(|book| {
                if book.is_there(hash, true).is_some() {
                    return None;
                }
                let begin = self.begin_to_read(book, new.take()?, &[], Some(link), None);
                Some(begin.and_then(|id| {
                    let _ = begun.set((id, writing.clone()));
                    self.say(book, &Say::Probe { id, guard }).map(|_| id)
                }))
            })
            .await??;
        match self.wait(read).await? {
            ReadResult::Torrent(_) | ReadResult::Magnet => {}
            _ => return Err(Trouble::Other),
        }
        match self.wait(added).await? {
            AddResult::Done(_) => {}
            AddResult::Same(_) => return Err(Trouble::Gone),
            _ => return Err(Trouble::Other),
        }
        let summary = self.wait(metadata).await?;
        self.fetch(id, link, summary, dir).await
    }

    // --- everything else ---

    /// Everything that has no answer: it shows in the status.
    fn tell(&self, name: &str, command: Command) -> Result<(), Error> {
        let mut book = self.book();
        if book.is_over {
            return Err(Error::Unreachable);
        }
        let (id, torrent) = book.added(name).ok_or(Error::NotFound)?;
        let (mut trackers, mut guarded) = (Vec::new(), Vec::new());
        let path;
        let say = match command {
            Command::Resume => Say::SetRunning { id, on: true },
            Command::Pause => Say::SetRunning { id, on: false },
            Command::SetLimits { down, up } => Say::SetLimits {
                id,
                down: rate(down),
                up: rate(up),
            },
            Command::SetFiles { select, priorities } => {
                let wish = Wish {
                    select: Some(select),
                    levels: priorities,
                };
                if let Some(facts) = torrent.facts.clone() {
                    // Asked for the error only
                    facts.choice(wish.select.as_deref(), &wish.levels)?;
                }
                torrent.wish = wish;
                self.choose(&mut book, id);
                return Ok(());
            }
            Command::SetSequential(on) => Say::SetSequential { id, on },
            Command::SetSeeding { ratio, minutes } => Say::SetGoal {
                id,
                goal: goal(ratio, minutes),
            },
            Command::AddTrackers {
                trackers: more,
                guard,
            } => {
                let more = usable(name, more);
                if more.is_empty() {
                    return Ok(());
                }
                match guard {
                    // In the file it would be a tracker of the torrent itself,
                    // which may be asked wherever it is
                    true => guarded = more,
                    false => {
                        torrent.trackers.extend(more.iter().cloned());
                        trackers = more;
                    }
                }
                Say::SetTrackers {
                    id,
                    replace: false,
                    trackers: &trackers,
                    guarded_trackers: &guarded,
                }
            }
            Command::SetTrackers(all) => {
                trackers = usable(name, all);
                torrent.trackers.clone_from(&trackers);
                Say::SetTrackers {
                    id,
                    replace: true,
                    trackers: &trackers,
                    guarded_trackers: &[],
                }
            }
            Command::SetGuard(on) => Say::SetGuard { id, on },
            Command::SetPath(to) => {
                if to.len() > LONGEST_PATH || to.contains('\0') {
                    return Err(other("dc-bt: bad path"));
                }
                path = to;
                Say::SetPath { id, path: &path }
            }
            Command::RefreshPeers | Command::Remove { .. } => return Err(Error::Unsupported),
        };
        let number = self.say(&mut book, &say)?;
        if let Some(torrent) = book.torrent(id) {
            torrent.told = number;
        }
        Ok(())
    }

    async fn remove(&self, name: &str, comes_back: bool) -> Result<bool, Error> {
        let _busy = self.begin(name);
        let is_state = !comes_back && is_hash(name, 40);
        let there = {
            let mut book = self.book();
            if book.is_over {
                return Err(Error::Unreachable);
            }
            let there = book.task(name).map(|(id, torrent)| {
                let of_it = (torrent.hash.clone(), torrent.writing.clone());
                (id, torrent.phase, of_it)
            });
            match &there {
                Some((id, ..)) => self.dismiss(&mut book, *id, comes_back),
                None if !is_state => return Err(Error::NotFound),
                None => {}
            }
            // Only what dc-bt saved may be there
            there.ok_or_else(|| self.forget(&mut book, name))
        };
        let (id, phase, (hash, writing)) = match there {
            Ok(there) => there,
            Err(forgotten) => return self.was_forgotten(forgotten?).await,
        };
        let forgotten = self
            .when(|book| {
                if book.torrent(id).is_some() {
                    return None;
                }
                // With one that it had not begun with, dc-bt leaves the state as
                // it was, and one that was leaving may have kept it. If somebody
                // adds the torrent again already, that one goes on with it
                let is_left = !comes_back && phase != Phase::Added;
                let is_free = book.is_there(&hash, false).is_none();
                Some((is_left && is_free).then(|| self.forget(book, &hash)))
            })
            .await;
        drop(writing.lock().await);
        match forgotten? {
            None => Ok(true),
            Some(forgotten) => match self.was_forgotten(forgotten?).await {
                Err(Error::NotFound) if phase == Phase::Read => Ok(true),
                answer => answer,
            },
        }
    }

    /// Has dc-bt delete what it saved of a torrent that is not there. The book is
    /// the one where that was seen: to dc-bt this about one that is there means
    /// that nothing dcd says can be relied on.
    fn forget(&self, book: &mut Book, hash: &str) -> Result<Receiver<Forgot>, Error> {
        self.say(book, &Say::Forget { infohash: hash })?;
        let (tell, forgotten) = oneshot::channel();
        book.forgetting.push_back((hash.to_owned(), tell));
        Ok(forgotten)
    }

    async fn was_forgotten(&self, forgotten: Receiver<Forgot>) -> Result<bool, Error> {
        match self.wait(forgotten).await? {
            Forgot::Deleted => Ok(true),
            Forgot::None => Err(Error::NotFound),
            Forgot::Failed => Err(other("dc-bt: the state of the torrent cannot be deleted")),
        }
    }

    async fn refresh_peers(&self, name: &str) -> Result<bool, Error> {
        let _busy = self.begin(name);
        let (tell, done) = oneshot::channel();
        {
            let mut book = self.book();
            let id = self.id_of(&mut book, name)?;
            let number = self.say(&mut book, &Say::RefreshPeers { id })?;
            if let Some(torrent) = book.torrent(id) {
                torrent.waiting.refreshed.push_back(tell);
                torrent.told = number;
            }
        }
        self.wait(done).await
    }

    fn id_of(&self, book: &mut Book, name: &str) -> Result<u64, Error> {
        if book.is_over {
            return Err(Error::Unreachable);
        }
        book.added(name).map(|(id, _)| id).ok_or(Error::NotFound)
    }

    async fn peers(&self, name: &str) -> Result<Vec<Peer>, Error> {
        let _busy = self.begin(name);
        let _asking = self.asking().await?;
        let (tell, peers) = oneshot::channel();
        {
            let mut book = self.book();
            let id = self.id_of(&mut book, name)?;
            self.say(&mut book, &Say::ListPeers { id })?;
            if let Some(torrent) = book.torrent(id) {
                torrent.waiting.peers.push_back(tell);
            }
        }
        let peer = |raw: RawPeer| Peer {
            ip: raw.ip,
            port: i64::from(raw.port),
            client: raw.client,
            down_rate: raw.down.cast_signed(),
            up_rate: raw.up.cast_signed(),
            seeder: raw.seed,
            progress: raw.progress as f64 / 1e6,
        };
        let peers = self.wait(peers).await?;
        Ok(peers.into_iter().map(peer).collect())
    }

    async fn trackers(&self, name: &str) -> Result<Vec<Tracker>, Error> {
        let _busy = self.begin(name);
        let mut all = Vec::new();
        let id = self.id_of(&mut self.book(), name)?;
        loop {
            let _asking = self.asking().await?;
            let from = all.len() as u64;
            let (tell, part) = oneshot::channel();
            {
                let mut book = self.book();
                self.say(&mut book, &Say::ListTrackers { id, from })?;
                let torrent = book.torrent(id).ok_or(Error::NotFound)?;
                torrent.waiting.trackers.push_back((from, tell));
            }
            let (total, part) = self.wait(part).await?;
            all.extend(part.into_iter().map(tracker));
            if all.len() as u64 >= total {
                return Ok(all);
            }
        }
    }

    /// All files of a torrent, as dc-bt names them.
    async fn files(&self, id: u64) -> Result<Vec<RawFile>, Error> {
        let mut all = Vec::new();
        let mut size = 0;
        loop {
            let _asking = self.asking().await?;
            let from = all.len() as u64;
            let (tell, part) = oneshot::channel();
            {
                let mut book = self.book();
                if book.torrent(id).is_none() {
                    return Err(Error::NotFound);
                }
                self.say(&mut book, &Say::ListFiles { id, from })?;
                if let Some(torrent) = book.torrent(id) {
                    torrent.waiting.files.push_back((from, tell));
                }
            }
            let part = self.wait(part).await?;
            size += memory(&part.files);
            if size > LARGEST_LIST {
                return Err(Error::Other("the torrent has too many files".to_owned()));
            }
            all.extend(part.files);
            if all.len() as u64 >= part.total {
                return Ok(all);
            }
        }
    }

    async fn status(&self, name: &str) -> Result<Arc<Status>, Error> {
        let sent = {
            let mut book = self.book();
            if book.is_over {
                return Err(Error::Unreachable);
            }
            if book.added(name).is_none() {
                let probe = book.probes.get(name).ok_or(Error::NotFound)?;
                return Ok(Arc::new(probe.status()));
            }
            book.sent
        };
        let _busy = self.begin(name);
        self.until(|book| book.is_current(sent, Some(name))).await?;
        let mut book = self.book();
        let status = book.added(name).and_then(|(_, torrent)| torrent.status());
        status.ok_or(Error::NotFound)
    }

    /// How everything is, as of after the messages up to this one.
    async fn statuses(self: Arc<Link>, up_to: u64, files: bool) -> Result<Statuses, Error> {
        let _busy = self.begin("the status");
        if self.is_quiet(&mut self.book()) {
            let number = self.ping();
            let mut answered = self.answered.subscribe();
            self.until(|_| *answered.borrow_and_update() >= number)
                .await?;
        }
        self.until(|book| book.is_current(up_to, None)).await?;
        let asked: Vec<u64> = {
            let mut book = self.book();
            let is_asked = |torrent: &Torrent| files || torrent.has_last_files();
            let asked = book.tasks();
            let asked = asked.filter_map(|(id, torrent)| is_asked(torrent).then_some(id));
            asked.collect()
        };
        // One after the other, for each of them can be long
        let (mut lists, mut size) = (Vec::new(), 0);
        for id in asked {
            if size > LARGEST_LIST {
                // The others the next time
                break;
            }
            let is_new = |torrent: &mut Torrent| torrent.has_new_files();
            if !self.book().torrent(id).is_some_and(is_new) {
                continue;
            }
            match self.files(id).await {
                Ok(list) => {
                    size += memory(&list);
                    lists.push((id, list));
                }
                Err(Error::NotFound) => {}
                Err(error) => {
                    let mut book = self.book();
                    for (id, _) in lists {
                        if let Some(torrent) = book.torrent(id) {
                            torrent.keep_new_files();
                        }
                    }
                    return Err(error);
                }
            }
        }
        let mut book = self.book();
        if book.is_over {
            return Err(Error::Unreachable);
        }
        let mut all = statuses(&mut book);
        for (id, list) in lists {
            let Some(torrent) = book.torrent(id) else {
                continue;
            };
            let Some(status) = all.get_mut(&torrent.hash) else {
                torrent.keep_new_files();
                continue;
            };
            Arc::make_mut(status).files = Some(torrent.list(list));
        }
        Ok(all)
    }
}

fn memory(files: &[RawFile]) -> usize {
    let need = |file: &RawFile| size_of::<RawFile>() + file.1.len();
    files.iter().map(need).sum()
}

/// The longest path that can be written down.
const LONGEST_PATH: usize = 4096;

/// Those trackers that dc-bt would take.
fn usable(name: &str, mut trackers: Vec<String>) -> Vec<String> {
    let count = trackers.len();
    trackers.retain(|url| url.len() <= LONGEST_URL);
    if trackers.len() < count {
        log!("torrent engine: {name}: a tracker is left out: its address is too long");
    }
    trackers.retain(|url| !url.is_empty() && !url.contains('\0'));
    trackers
}

/// The trackers of a link that dc-bt takes. It says itself that it leaves one
/// out.
fn trackers_of(link: &Magnet) -> Vec<String> {
    let all = link.trackers().filter(|url| url.len() <= LONGEST_URL);
    all.map(|url| url.into_owned()).collect()
}

fn tracker(raw: RawTracker) -> Tracker {
    let count = |n: Option<u64>| n.map_or(-1, u64::cast_signed);
    Tracker {
        url: raw.url,
        tier: raw.tier.cast_signed(),
        contacted: raw.contacted,
        fails: raw.fails.cast_signed(),
        message: match raw.message.to_lowercase().contains("certificate") {
            true => TRACKER_CERTIFICATE.to_owned(),
            false => raw.message,
        },
        seeds: count(raw.seeds),
        leechers: count(raw.leechers),
        updating: raw.updating,
    }
}
