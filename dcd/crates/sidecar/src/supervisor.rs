//! Keeps the program of an engine running, or starts it when there is
//! something to do; judges whether it lives; ends it.
//!
//! A program that does not say what it is counts as one that is not running, so
//! nobody asks it for anything on a guess. And one counts as gone when it is
//! gone, not when it was told to end or when its connection broke: until then
//! it may be writing to a file. A disk that does not answer can keep it that
//! way for as long as it likes, killed or not. No other is started meanwhile,
//! but nobody has to wait for that who only wants to stop.
//!
//! While there is nothing to do, nothing here wakes up.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::convert::Infallible;
use std::fs::{self, OpenOptions};
use std::future::{self, Future};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration;

use dcd_logs::log;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::etc::Etc;
use crate::start::{Program, Running};

/// How long a killed program may take before it is said that it does not end.
const GRACE: Duration = Duration::from_secs(2);
/// How long to wait for the status of a program that closed its connection.
const MOMENT: Duration = Duration::from_millis(500);
/// Between two looks at a process that cannot be waited for: at first, and the
/// longest.
const LOOKS: (Duration, Duration) = (Duration::from_millis(20), Duration::from_secs(1));
/// Between two looks whether QTS has written its files anew that a program has
/// copies of.
const COPIES: Duration = Duration::from_secs(10);
/// How many names of work go into a line of the log.
const NAMES: usize = 32;
/// Work that was given up so shortly before the program ended was given up
/// because of that: whoever waits for an answer sees the closed connection too.
const JUST_NOW: Duration = Duration::from_secs(1);

/// An engine: what is started for it, and how one talks to that.
pub trait Service: Send + Sync + 'static {
    /// What the program is called, in the list of processes and in messages.
    const NAME: &'static str;

    /// The link once the program said what it is. When it breaks, what is asked
    /// on it fails; nothing that was asked of one is open in the next.
    type Session: Send + Sync + 'static;
    /// What the program said: versions and abilities.
    type About: Send + Sync + 'static;

    /// What to start. Asked before every start, since settings and certificates
    /// may be others by then. The error is what administrators are told.
    fn program(&self) -> impl Future<Output = Result<Program, String>> + Send;

    /// The first words on the link.
    fn greet(
        &self,
        link: UnixStream,
    ) -> impl Future<Output = Result<(Self::Session, Self::About), Unfit>> + Send;

    /// The program in words, for the log: `dc-dl 2.0, curl 8.24.0`.
    fn describe(&self, about: &Self::About) -> String;

    /// Returns when the session cannot go on, because the link was closed or the
    /// program did what it must not, and says why, for the log. May be asked
    /// again when it was dropped.
    fn broken(&self, session: &Self::Session) -> impl Future<Output = String> + Send;

    /// Asks for a sign of life and returns when there was one. May be dropped
    /// before that, and asked again.
    fn look(&self, session: &Self::Session) -> impl Future<Output = ()> + Send;

    /// Tells the program to end, at most once. Nobody waits for more than this:
    /// whether it did is seen from the process.
    fn quit(&self, session: &Self::Session) -> impl Future<Output = ()> + Send;
}

/// Why a program that runs is not used.
#[derive(Debug)]
pub enum Unfit {
    /// It speaks another protocol. This is its version.
    Version(String),
    /// It said something that is no answer: what is wrong with that.
    Answer(String),
    Link(io::Error),
}

impl From<io::Error> for Unfit {
    fn from(error: io::Error) -> Unfit {
        Unfit::Link(error)
    }
}

/// When the program runs.
#[derive(Clone, Copy, Debug)]
pub enum Runs {
    /// Always.
    Always,
    /// Once at first, to learn what it can do. After that when there is work,
    /// until there was none for this long.
    WhenNeeded(Duration),
}

/// What shows that a program lives that does not answer.
#[derive(Clone, Copy, Debug)]
pub enum Sign {
    /// Nothing does.
    Answer,
    /// It uses the processor, or reads or writes something. For so long at most.
    Activity(Duration),
}

/// How long to wait for what.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    /// From the start to the first answer. Doubled with each failure, up to
    /// `longest`, for a machine that has too much to do.
    pub answer: Duration,
    /// Between two looks whether it answers, while there is work.
    pub look: Duration,
    /// For the answer to that, or for another sign of life.
    pub silence: Duration,
    pub sign: Sign,
    /// Before the third start in a row, doubled each time up to `longest`. The
    /// second one follows at once.
    pub restart: Duration,
    pub longest: Duration,
    /// From being told to end until it is killed.
    pub end: Duration,
}

#[derive(Clone, Debug)]
pub struct Rules {
    /// What messages in the log begin with.
    pub subject: &'static str,
    pub runs: Runs,
    pub patience: Patience,
    /// Has the number of the process. One that is there from before is ended
    /// first: that of a dcd that crashed, or of an older version.
    pub pid_file: PathBuf,
}

/// How the program is.
pub enum Health<S: Service> {
    /// It is being started, or will be at once. Whoever needs it waits.
    Starting,
    Up(Up<S>),
    /// There is nothing to do, so it does not run. Not a failure.
    Resting,
    /// It cannot be used, and why. It is tried again.
    Down(String),
}

impl<S: Service> Clone for Health<S> {
    fn clone(&self) -> Health<S> {
        match self {
            Health::Starting => Health::Starting,
            Health::Up(up) => Health::Up(up.clone()),
            Health::Resting => Health::Resting,
            Health::Down(why) => Health::Down(why.clone()),
        }
    }
}

/// One life of the program.
pub struct Up<S: Service> {
    pub session: Arc<S::Session>,
    pub about: Arc<S::About>,
    pub process: Life,
}

impl<S: Service> Clone for Up<S> {
    fn clone(&self) -> Up<S> {
        Up {
            session: self.session.clone(),
            about: self.about.clone(),
            process: self.process.clone(),
        }
    }
}

/// Knows when a process is gone, and all it may have started with it.
#[derive(Clone, Debug)]
pub struct Life(watch::Receiver<bool>);

impl Life {
    /// That of a program that is started in another way. It is over when the
    /// other value becomes true.
    pub fn new() -> (watch::Sender<bool>, Life) {
        let (over, life) = watch::channel(false);
        (over, Life(life))
    }

    /// Returns when it is gone, and so writes to nothing any more. That a
    /// session broke does not say so. This can take for ever, when the process
    /// waits for a disk that is not there any more.
    pub async fn over(&self) {
        if self.0.clone().wait_for(|over| *over).await.is_err() {
            // Nobody knows any more
            future::pending().await
        }
    }

    pub fn is_over(&self) -> bool {
        *self.0.borrow()
    }
}

/// What the program has to do, by name.
#[derive(Debug, Default)]
pub(crate) struct Work {
    open: BTreeMap<u64, Arc<str>>,
    /// What it had to do last, and until when.
    over: VecDeque<(Instant, Arc<str>)>,
}

impl Work {
    pub(crate) fn begin(&mut self, number: u64, name: Arc<str>) {
        self.open.insert(number, name);
    }

    pub(crate) fn end(&mut self, number: u64) {
        if let Some(name) = self.open.remove(&number) {
            self.over.truncate(NAMES - 1);
            self.over.push_front((Instant::now(), name));
        }
    }

    fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    fn is_there(&self) -> bool {
        !self.is_empty()
    }

    /// What a program had to do that ends now, for the log. Whatever makes it
    /// crash is among it.
    pub(crate) fn names(&self) -> String {
        let just = self.over.iter().filter(|(at, _)| at.elapsed() < JUST_NOW);
        let just = just.map(|(_, name)| &**name);
        let names: BTreeSet<&str> = self.open.values().map(|name| &**name).chain(just).collect();
        if names.is_empty() {
            return String::new();
        }
        let some: Vec<_> = names.iter().copied().take(NAMES).collect();
        let more = match names.len() - some.len() {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        format!(", at last it had to do with {}{more}", some.join(", "))
    }
}

/// Something the program has to do, as long as this is kept.
#[derive(Debug)]
pub struct Busy {
    work: watch::Sender<Work>,
    number: u64,
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.work.send_modify(|work| work.end(self.number));
    }
}

/// Dropping it ends the program like [`Supervisor::stop`], without anybody
/// waiting for that.
pub struct Supervisor<S: Service> {
    health: watch::Receiver<Health<S>>,
    about: Arc<Mutex<Option<Arc<S::About>>>>,
    work: watch::Sender<Work>,
    next: AtomicU64,
    again: watch::Sender<()>,
    stop: watch::Sender<bool>,
}

impl<S: Service> Supervisor<S> {
    /// Starts the program, and from then on whenever [`Rules::runs`] says so.
    pub fn start(service: S, rules: Rules) -> Supervisor<S> {
        Supervisor::with(service, rules, |number, is_there| {
            // It may have gone to another group
            if is_there {
                let _ = kill_process(number, Signal::KILL);
            }
            kill_process_group(number, Signal::KILL).is_ok()
        })
    }

    /// `kill` kills the group with that number, and says whether anybody was in
    /// it. When the process with that number is still there, it kills that too.
    pub(crate) fn with(service: S, rules: Rules, kill: fn(Pid, bool) -> bool) -> Supervisor<S> {
        let (tell, health) = watch::channel(Health::Starting);
        let (work, open) = watch::channel(Work::default());
        let (again, asked) = watch::channel(());
        let (stop, stopped) = watch::channel(false);
        let about = Arc::new(Mutex::new(None));
        let keeper = Keeper {
            service,
            rules,
            work: open,
            tell,
            about: about.clone(),
            kill,
        };
        tokio::spawn(keeper.run(asked, stopped));
        Supervisor {
            health,
            about,
            work,
            next: AtomicU64::new(0),
            again,
            stop,
        }
    }

    /// There is something to do, until what this returns is dropped. A program
    /// that rests is started for it, and one that runs is asked now and then
    /// whether it lives. The name is for the log, should it end meanwhile.
    pub fn begin(&self, name: impl Into<Arc<str>>) -> Busy {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let name = name.into();
        self.work.send_modify(|work| work.begin(number, name));
        Busy {
            work: self.work.clone(),
            number,
        }
    }

    /// The program, for that work; waits while it is being started. What it
    /// returns is not to be used any longer than the work lasts: a program
    /// without work may end. The error is why it is down.
    pub async fn ready(&self, _work: &Busy) -> Result<Up<S>, String> {
        let mut health = self.health.clone();
        let settled = health
            .wait_for(|h| matches!(h, Health::Up(_) | Health::Down(_)))
            .await;
        match settled.as_deref() {
            Ok(Health::Up(up)) => Ok(up.clone()),
            Ok(Health::Down(why)) => Err(why.clone()),
            _ => Err(not_running::<S>()),
        }
    }

    /// What the program said about itself last, also while it does not run.
    pub fn about(&self) -> Option<Arc<S::About>> {
        lock(&self.about).clone()
    }

    pub fn watch(&self) -> watch::Receiver<Health<S>> {
        self.health.clone()
    }

    /// Has the program start again with what [`Service::program`] says now. It
    /// is told to end before, and this is no failure. One that rests stays so.
    pub fn restart(&self) {
        let _ = self.again.send(());
    }

    /// Ends the program and returns when it is gone, or when that is hopeless:
    /// a few seconds after the time it has to end by itself.
    pub async fn stop(&self) {
        let _ = self.stop.send(true);
        let mut health = self.health.clone();
        // The keeper drops the other end when it is done
        while health.changed().await.is_ok() {}
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn not_running<S: Service>() -> String {
    format!("{} is not running", S::NAME)
}

/// A process, and what is said to it.
struct Process<S: Service> {
    child: Child,
    /// Its number, which is that of its group as well.
    pid: Pid,
    session: Option<Arc<S::Session>>,
    /// Since when it knows that it has to end.
    told: Option<Instant>,
    over: watch::Sender<bool>,
    etc: Option<Etc>,
}

/// Why a program that was up is not any more.
enum Turn {
    Rest,
    Again,
    /// How, and what it had to do.
    Failed(String, String),
}

struct Keeper<S: Service> {
    service: S,
    rules: Rules,
    work: watch::Receiver<Work>,
    tell: watch::Sender<Health<S>>,
    about: Arc<Mutex<Option<Arc<S::About>>>>,
    kill: fn(Pid, bool) -> bool,
}

/// However it ends: nobody may go on taking the program for one that runs.
impl<S: Service> Drop for Keeper<S> {
    fn drop(&mut self) {
        self.tell.send_replace(Health::Down(not_running::<S>()));
    }
}

impl<S: Service> Keeper<S> {
    async fn run(self, mut again: watch::Receiver<()>, mut stopped: watch::Receiver<bool>) {
        let (mut process, mut failures) = (None, 0);
        // Wherever it is at that moment: only the process is left to care for
        tokio::select! {
            biased;
            // An error means that the handle is gone
            _ = stopped.wait_for(|stopped| *stopped) => {}
            () = async {
                loop {
                    until_panic(self.keep(&mut process, &mut failures, &mut again)).await;
                    self.log(&format!("{} is ended because of an error in dcd", S::NAME));
                    self.tell.send_replace(Health::Down(not_running::<S>()));
                    self.kill(&mut process).await;
                    failures += 1;
                    sleep(self.rules.patience.pause(failures)).await;
                }
            } => {}
        }
        let patience = self.rules.patience.end + 2 * GRACE;
        if timeout(patience, self.end(&mut process)).await.is_err() {
            // The number stays written down for the next dcd
            self.log(&format!("{} is left behind", S::NAME));
        }
    }

    async fn keep(
        &self,
        process: &mut Option<Process<S>>,
        failures: &mut u32,
        again: &mut watch::Receiver<()>,
    ) -> Infallible {
        let mut warned = Vec::new();
        loop {
            self.tell.send_replace(Health::Starting);
            again.mark_unchanged();
            let why = match self.launch(process, *failures, &mut warned).await {
                Ok(up) => {
                    let begun = Instant::now();
                    match self.serve(process, up, again).await {
                        Turn::Rest => {
                            *failures = 0;
                            self.tell.send_replace(Health::Resting);
                            self.wait_for_work().await;
                            continue;
                        }
                        Turn::Again => {
                            *failures = 0;
                            continue;
                        }
                        Turn::Failed(how, names) => {
                            self.log(&format!("{} ended ({how}){names}", S::NAME));
                        }
                    }
                    if begun.elapsed() >= self.rules.patience.longest {
                        *failures = 0;
                    }
                    not_running::<S>()
                }
                Err(why) => {
                    self.log(&why);
                    self.end(process).await;
                    why
                }
            };
            *failures += 1;
            let pause = self.rules.patience.pause(*failures);
            if pause.is_zero() {
                // Whoever waits for it can go on waiting
                continue;
            }
            self.tell.send_replace(Health::Down(why));
            // With other settings it may work
            let _ = timeout(pause, again.changed()).await;
        }
    }

    /// Starts it and waits until it says what it is.
    async fn launch(
        &self,
        slot: &mut Option<Process<S>>,
        failures: u32,
        warned: &mut Vec<String>,
    ) -> Result<Up<S>, String> {
        let name = S::NAME;
        let program = self.service.program().await?;
        self.end_former().await;
        let executable = fs::metadata(&program.path)
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        if !executable {
            return Err(format!("{name} is not installed"));
        }
        let failed = |e: &io::Error| format!("{name}: start: {}", words(e));
        for file in [&program.log, &self.rules.pid_file] {
            file.parent()
                .map_or(Ok(()), private_folder)
                .map_err(|e| failed(&e))?;
        }
        dcd_logs::rotate(&program.log, dcd_logs::MAX);

        let patience = self.rules.patience.answer(failures);
        let until = Instant::now() + patience;
        let silent = || format!("{name} did not answer");
        let ended = |e: &io::Error| {
            let logs = program.log.file_name().unwrap_or_default().display();
            if is_end(e) {
                format!("{name} exited at start, see logs/{logs}")
            } else {
                failed(e)
            }
        };
        let running = timeout_at(until, program.start())
            .await
            .map_err(|_| silent())?
            .map_err(|e| ended(&e))?;
        let Running {
            child,
            link,
            warnings,
            etc,
        } = running;
        let Some(pid) = child.id().and_then(number) else {
            return Err(ended(&io::ErrorKind::UnexpectedEof.into()));
        };
        let (over, life) = Life::new();
        *slot = Some(Process {
            child,
            pid,
            session: None,
            told: None,
            over,
            etc,
        });
        if let Err(e) = write_private(&self.rules.pid_file, pid.to_string().as_bytes()) {
            let file = self.rules.pid_file.display();
            self.log(&format!("{file}: {}", words(&e)));
        }
        if warnings != *warned {
            for warning in &warnings {
                self.log(&format!("{name}: {warning}"));
            }
            *warned = warnings;
        }

        let left = until.saturating_duration_since(Instant::now());
        let greeted = self.patiently(self.service.greet(link), pid, left).await;
        let (session, about) = match greeted {
            Some(Ok(both)) => both,
            None => return Err(silent()),
            Some(Err(Unfit::Version(version))) => {
                return Err(format!("{name} {version} is too old"));
            }
            Some(Err(Unfit::Answer(what))) => {
                self.log(&format!("{name}: {what}"));
                return Err(silent());
            }
            Some(Err(Unfit::Link(e))) => return Err(ended(&e)),
        };
        let what = self.service.describe(&about);
        self.log(&format!("started {what} (process {pid})"));
        let up: Up<S> = Up {
            session: Arc::new(session),
            about: Arc::new(about),
            process: life,
        };
        if let Some(process) = slot {
            process.session = Some(up.session.clone());
        }
        *lock(&self.about) = Some(up.about.clone());
        Ok(up)
    }

    /// Until it ends, or has to. When this returns, it is gone.
    async fn serve(
        &self,
        slot: &mut Option<Process<S>>,
        up: Up<S>,
        again: &mut watch::Receiver<()>,
    ) -> Turn {
        let failure = loop {
            let Some(process) = slot else {
                return Turn::Failed("it is gone".to_owned(), String::new());
            };
            self.tell.send_replace(Health::Up(up.clone()));
            tokio::select! {
                biased;
                status = process.child.wait() => break status_words(status),
                why = self.service.broken(&up.session) => break why,
                never = keep_current(process.etc.as_mut()) => match never {},
                () = self.silence(&up.session, process.pid) => {
                    break "it did not answer any more".to_owned();
                }
                Ok(()) = again.changed() => {
                    self.tell.send_replace(Health::Starting);
                    self.end(slot).await;
                    return Turn::Again;
                }
                () = self.idle() => {
                    // In this order: whoever begins something now either sees
                    // that it rests, or is seen here
                    self.tell.send_replace(Health::Resting);
                    if self.work.borrow().is_empty() {
                        self.log(&format!("{} has nothing to do and is ended", S::NAME));
                        self.end(slot).await;
                        return Turn::Rest;
                    }
                }
            }
        };
        // Before anybody hears of it and gives up what it wanted
        let names = self.work.borrow().names();
        // Whoever wants something waits for the next one
        self.tell.send_replace(Health::Starting);
        let mut how = failure;
        if let Some(process) = slot
            // One that ended by itself is seen by its connection first
            && let Ok(status) = timeout(MOMENT, process.child.wait()).await
        {
            how = how_it_ended(how, status);
        }
        self.kill(slot).await;
        Turn::Failed(how, names)
    }

    async fn wait_for_work(&self) {
        let mut work = self.work.clone();
        if work.wait_for(Work::is_there).await.is_err() {
            // There will be none any more
            future::pending().await
        }
    }

    /// Returns when there was no work for as long as it runs without.
    async fn idle(&self) {
        let Runs::WhenNeeded(rest) = self.rules.runs else {
            return future::pending().await;
        };
        let mut work = self.work.clone();
        loop {
            if work.wait_for(Work::is_empty).await.is_err() {
                return future::pending().await;
            }
            // Also work that was over before anybody looked
            if timeout(rest, work.changed()).await.is_err() {
                return;
            }
        }
    }

    /// Returns when a program that has work gives no sign of life. Without work
    /// it is not asked.
    async fn silence(&self, session: &S::Session, pid: Pid) {
        let Patience { look, silence, .. } = self.rules.patience;
        loop {
            self.wait_for_work().await;
            sleep(look).await;
            if self.work.borrow().is_empty() {
                continue;
            }
            let answer = self.service.look(session);
            if self.patiently(answer, pid, silence).await.is_none() {
                return;
            }
        }
    }

    /// Waits for an answer of a program, for longer when it shows that it lives.
    async fn patiently<T>(
        &self,
        answer: impl Future<Output = T>,
        pid: Pid,
        patience: Duration,
    ) -> Option<T> {
        let given_up = async {
            let Sign::Activity(most) = self.rules.patience.sign else {
                return sleep(patience).await;
            };
            let begun = Instant::now();
            let (mut before, mut since) = (None, begun);
            while begun.elapsed() < most {
                sleep(patience / 4).await;
                let now = activity(pid);
                if now != before {
                    (before, since) = (now, Instant::now());
                } else if since.elapsed() >= patience {
                    return;
                }
            }
        };
        tokio::select! {
            biased;
            answer = answer => Some(answer),
            () = given_up => None,
        }
    }

    /// Tells it to end, once, and kills it when it does not in time. Returns when
    /// it is gone. Can be dropped and called again.
    async fn end(&self, slot: &mut Option<Process<S>>) {
        if let Some(process) = slot
            && let Some(session) = process.session.clone()
        {
            let is_new = process.told.is_none();
            let told = *process.told.get_or_insert_with(Instant::now);
            let asked = async {
                if is_new {
                    self.service.quit(&session).await;
                }
                future::pending::<()>().await;
            };
            let until = told + self.rules.patience.end;
            let ended = timeout_at(until, async {
                tokio::select! {
                    _ = process.child.wait() => {}
                    () = asked => {}
                }
            });
            if ended.await.is_err() {
                self.log(&format!("{} did not end by itself", S::NAME));
            }
        }
        self.kill(slot).await;
    }

    /// Returns when it is gone, and what it started. Can be dropped and called
    /// again.
    async fn kill(&self, slot: &mut Option<Process<S>>) {
        let Some(process) = slot else {
            return;
        };
        // Nothing is said to it any more, whoever calls this or `end` next
        process.session = None;
        let gone = async move {
            // There until somebody waited for it
            (self.kill)(process.pid, process.child.id().is_some());
            let _ = process.child.wait().await;
            // Nobody else has its number yet, in this moment, and nobody gets it
            // as long as there is something it started
            let mut looks = looks();
            while (self.kill)(process.pid, false) {
                looks.next().await;
            }
            process.over.send_replace(true);
        };
        {
            tokio::pin!(gone);
            if timeout(GRACE, &mut gone).await.is_err() {
                self.does_not_end();
                gone.await;
            }
        }
        *slot = None;
        let _ = fs::remove_file(&self.rules.pid_file);
    }

    /// Ends what is left of an earlier dcd. It is no child of this one, so all
    /// one can do is look.
    async fn end_former(&self) {
        let file = &self.rules.pid_file;
        let former = fs::read_to_string(file).ok();
        let former = former.and_then(|text| number(text.trim().parse().ok()?));
        let Some(pid) = former.filter(|pid| is_former::<S>(*pid)) else {
            return;
        };
        self.log(&format!("ending {} from before (process {pid})", S::NAME));
        let _ = kill_process(pid, Signal::TERM);
        let gone = async {
            let mut looks = looks();
            while is_former::<S>(pid) {
                looks.next().await;
            }
        };
        tokio::pin!(gone);
        if timeout(self.rules.patience.end, &mut gone).await.is_ok() {
            return;
        }
        let _ = kill_process(pid, Signal::KILL);
        if timeout(GRACE, &mut gone).await.is_err() {
            self.does_not_end();
            gone.await;
        }
    }

    fn does_not_end(&self) {
        let why = format!("{} does not end, maybe because of a disk", S::NAME);
        self.log(&why);
        self.tell.send_replace(Health::Down(why));
    }

    fn log(&self, message: &str) {
        log!("{}: {message}", self.rules.subject);
    }
}

/// Has a program that sees nothing of the NAS look up names as QTS does.
async fn keep_current(etc: Option<&mut Etc>) -> Infallible {
    match etc {
        None => future::pending().await,
        Some(etc) => loop {
            sleep(COPIES).await;
            etc.refresh();
        },
    }
}

/// Returns when there was a panic in what it waits for. That is one of the
/// engine's functions then, and neither the end of dcd nor of the program.
async fn until_panic(work: impl Future<Output = Infallible>) {
    let mut work = pin!(work);
    future::poll_fn(|context| {
        match catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(context))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(never)) => match never {},
            Err(_) => Poll::Ready(()),
        }
    })
    .await;
}

impl Patience {
    /// Before the next start, after so many failures in a row.
    pub(crate) fn pause(&self, failures: u32) -> Duration {
        match failures {
            0 | 1 => Duration::ZERO,
            _ => doubled(self.restart, failures - 2, self.longest),
        }
    }

    pub(crate) fn answer(&self, failures: u32) -> Duration {
        doubled(self.answer, failures, self.longest).max(self.answer)
    }
}

/// `time`, doubled so many times, but no more than `most`.
fn doubled(time: Duration, times: u32, most: Duration) -> Duration {
    time.saturating_mul(1 << times.min(16)).min(most)
}

/// Looks that become rarer.
struct Looks(Duration);

fn looks() -> Looks {
    Looks(LOOKS.0)
}

impl Looks {
    async fn next(&mut self) {
        sleep(self.0).await;
        self.0 = (self.0 * 2).min(LOOKS.1);
    }
}

fn number(pid: u32) -> Option<Pid> {
    i32::try_from(pid)
        .ok()
        .filter(|p| *p > 1)
        .and_then(Pid::from_raw)
}

/// Whether this is still that program. The number may belong to another one by
/// now, or to this process after the NAS was started again.
fn is_former<S: Service>(pid: Pid) -> bool {
    let line = dcd_sys::command_line(pid.as_raw_nonzero().get().unsigned_abs());
    pid != rustix::process::getpid()
        && line
            .first()
            .and_then(|program| Path::new(program).file_name())
            .is_some_and(|name| name == S::NAME)
}

/// Changes as long as a process does something: the time it had a processor, and
/// what it read and wrote.
fn activity(pid: Pid) -> Option<(String, String)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name in front may have any character in it. Behind it come the state,
    // ten numbers, then the time in the program and in the kernel
    let (_, numbers) = stat.rsplit_once(')')?;
    let time: Vec<_> = numbers.split_whitespace().skip(11).take(2).collect();
    let moved = fs::read_to_string(format!("/proc/{pid}/io")).unwrap_or_default();
    Some((time.join(" "), moved))
}

/// Whether this is what one reads or writes when the other side is gone.
fn is_end(error: &io::Error) -> bool {
    use io::ErrorKind::{BrokenPipe, ConnectionReset, UnexpectedEof};
    matches!(error.kind(), BrokenPipe | ConnectionReset | UnexpectedEof)
}

/// One that ends well has been hung up on: why says more then.
pub(crate) fn how_it_ended(why: String, status: io::Result<ExitStatus>) -> String {
    match &status {
        Ok(status) if status.success() => why,
        _ => status_words(status),
    }
}

fn status_words(status: io::Result<ExitStatus>) -> String {
    status.map_or_else(|e| words(&e), |s| s.to_string())
}

/// The words of an error as the 1.x versions had them, more or less.
fn words(error: &io::Error) -> String {
    let text = error.to_string();
    text.split(" (os error")
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

fn private_folder(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    // One that is there may be open to others
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    options.open(path)?.write_all(content)
}
