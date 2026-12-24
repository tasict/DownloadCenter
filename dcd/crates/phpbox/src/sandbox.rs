//! Runs plugins: when it is allowed, one after the other where there are too
//! many, and never without having looked at the sandbox first.

use std::fs::DirBuilder;
use std::io;
use std::net::IpAddr;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dcd_net::Net;
use dcd_sys::Exit;
use tokio::select;
use tokio::time::{Instant, sleep, timeout_at};

use crate::archive::clean_name;
use crate::authorities::Authorities;
use crate::config::{Config, Failed, Step};
use crate::inspect::{Flaw, inspect};
use crate::layout::{AUTHORITIES, Layout};
use crate::package::is_class;
use crate::php::{self, Purpose};
use crate::probe;
use crate::process::Process;
use crate::relay::{Counts, Relay};
use crate::request::{Answer, Mode, Request};
use crate::run::{
    Account, Found, Plugin, Query, Report, Run, RunError, RunFuture, Runner, Unavailable,
};
use crate::slots::Slots;

/// The only PHP there is for plugins: it is in `bin` of this folder.
const QTS: &str = "/usr/local/apache";

/// The user of the first run at a time; the next one has the number below.
const USER: u32 = 59999;
/// Of an instance for development, so that it does not take the place of the
/// installed one: every user has one process.
const DEVELOPMENT_USER: u32 = 59995;

/// Of a whole run. What is not done by then is killed.
const TIME: Duration = Duration::from_secs(30);
/// The address space of a plugin: a quarter of the memory, but at least what
/// PHP itself and the 128 MB it lets a plugin have take, and never more than the
/// highest.
const LEAST_MEMORY: u64 = 256 << 20;
const MOST_MEMORY: u64 = 768 << 20;
/// How long a sandbox that was found to be right is believed to stay so.
const CHECKED_FOR: Duration = Duration::from_secs(600);
/// Between two attempts when the system has no place for a process.
const BUSY: Duration = Duration::from_millis(500);
const MAX_RESULTS: usize = 100;

/// What the daemon decides about the sandbox.
pub struct Settings {
    /// A folder of its own in dcd's data.
    pub folder: PathBuf,
    /// Of Download Center, for the servers a plugin asks.
    pub version: String,
    pub net: Net,
    /// One plugin at a time, on a NAS with little memory.
    pub low_memory: bool,
    /// Whether this is not the installed Download Center.
    pub development: bool,
}

/// The sandbox of this NAS. Nothing runs in it before [`Runner::check`] was
/// content.
pub struct Sandbox {
    php: PathBuf,
    settings: Settings,
    slots: Slots,
    memory: u64,
    authorities: Authorities,
    state: Mutex<State>,
    /// One check at a time.
    checking: tokio::sync::Mutex<()>,
}

struct State {
    verdict: Result<(), Unavailable>,
    /// What was checked last, and when.
    checked: Option<(Layout, Instant)>,
}

/// Why there was no answer.
#[derive(Debug)]
pub(crate) enum Fault {
    /// There was no sandbox.
    Failed(Failed),
    /// There was one, but not the right one.
    Flaw(Flaw),
    TimedOut,
}

/// What came of a sandbox.
pub(crate) struct Ended {
    /// `None` when it was too long.
    pub answer: Option<Vec<u8>>,
    pub exit: Exit,
    pub counts: Counts,
}

/// What to run.
struct Job<'a> {
    purpose: Purpose,
    folder: Option<&'a Path>,
    request: Request,
}

impl Sandbox {
    pub fn new(settings: Settings) -> Sandbox {
        Sandbox::with(QTS.into(), settings)
    }

    /// With a PHP from somewhere else: for tests.
    pub fn with(php: PathBuf, settings: Settings) -> Sandbox {
        let users = users(settings.development, settings.low_memory);
        Sandbox {
            php,
            slots: Slots::new(users),
            memory: memory(dcd_sys::total_memory()),
            authorities: Authorities::new(Path::new(AUTHORITIES), &settings.folder),
            state: Mutex::new(State {
                verdict: Err(Unavailable::Unchecked),
                checked: None,
            }),
            checking: tokio::sync::Mutex::default(),
            settings,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The layout to run with, checked not long ago.
    async fn ready(&self) -> Result<Layout, Unavailable> {
        let _one = self.checking.lock().await;
        let layout = match self.layout().await {
            Ok(layout) => layout,
            Err(why) => {
                self.decide(Err(why), None);
                return Err(why);
            }
        };
        let known = self
            .state()
            .checked
            .as_ref()
            .is_some_and(|(checked, at)| *checked == layout && at.elapsed() < CHECKED_FOR);
        if known {
            return Ok(layout);
        }
        match self.probe(&layout).await {
            Ok(()) => {
                self.decide(Ok(()), Some((layout.clone(), Instant::now())));
                Ok(layout)
            }
            // Says nothing about the sandbox, so what was known stays
            Err(Fault::Failed(failed)) if is_busy(&failed) => Err(Unavailable::CheckFailed),
            Err(fault) => {
                let why = judge(&fault);
                self.decide(Err(why), None);
                Err(why)
            }
        }
    }

    fn decide(&self, verdict: Result<(), Unavailable>, checked: Option<(Layout, Instant)>) {
        *self.state() = State { verdict, checked };
    }

    /// Found anew each time: an update of QTS can move all of it.
    async fn layout(&self) -> Result<Layout, Unavailable> {
        let php = self.php.clone();
        let find = tokio::task::spawn_blocking(move || Layout::find(&php));
        find.await.unwrap_or(Err(Unavailable::PhpDoesNotStart))
    }

    /// Runs the self-check and looks at what it says.
    async fn probe(&self, layout: &Layout) -> Result<(), Fault> {
        let mut request = Request::new(Mode::Probe);
        request.direct = nas_address();
        let job = Job {
            purpose: Purpose::Check,
            folder: None,
            request,
        };
        let ended = self.run(layout, &job).await?;
        probe::judge(&ended).map_err(Fault::Flaw)
    }

    async fn plugin(&self, plugin: &Plugin, mut request: Request) -> Run<Answer> {
        let nothing = |why| Run {
            outcome: Err(why),
            report: None,
        };
        if clean_name(&plugin.entry).is_none() || !is_class(&plugin.class) {
            return nothing(RunError::Failed);
        }
        let layout = match self.ready().await {
            Ok(layout) => layout,
            Err(why) => return nothing(RunError::Unavailable(why)),
        };
        request.entry.clone_from(&plugin.entry);
        request.class.clone_from(&plugin.class);
        request.account = plugin.account;
        let job = Job {
            purpose: Purpose::Plugin(plugin.format),
            folder: Some(&plugin.folder),
            request,
        };
        let start = Instant::now();
        let ended = self.run(&layout, &job).await;
        let counts = ended.as_ref().map(|ended| ended.counts).unwrap_or_default();
        let report = Report {
            duration: start.elapsed(),
            connections: counts.connections,
            refused: counts.refused,
            bytes: counts.bytes,
        };
        let outcome = match ended {
            Ok(Ended { answer, .. }) => answer
                .and_then(|answer| Answer::read(&answer))
                .filter(|answer| answer.ok)
                .ok_or(RunError::Failed),
            Err(Fault::TimedOut) => Err(RunError::TimedOut),
            Err(Fault::Failed(failed)) if failed.step == Step::Plugin => Err(RunError::Failed),
            Err(Fault::Failed(failed)) if is_busy(&failed) => Err(RunError::TimedOut),
            Err(_) => {
                // The next run checks again
                let why = Unavailable::CheckFailed;
                self.decide(Err(why), None);
                Err(RunError::Unavailable(why))
            }
        };
        Run {
            outcome,
            report: Some(report),
        }
    }

    /// Runs PHP once, as soon as there is a place for it.
    async fn run(&self, layout: &Layout, job: &Job<'_>) -> Result<Ended, Fault> {
        let mut until = None;
        loop {
            let slot = self.slots.take().await;
            let until = *until.get_or_insert_with(|| Instant::now() + TIME);
            let failed = |error| {
                Fault::Failed(Failed {
                    step: Step::Start,
                    error,
                })
            };
            let config = self.config(layout, job, slot.user).map_err(failed)?;
            let once = async {
                let process = Process::start(slot).await.map_err(failed)?;
                self.talk(process, &config, job).await
            };
            match timeout_at(until, once).await {
                Err(_) => return Err(Fault::TimedOut),
                Ok(Err(Fault::Failed(failed)))
                    if is_busy(&failed) && Instant::now() + BUSY < until =>
                {
                    sleep(BUSY).await;
                }
                Ok(ended) => return ended,
            }
        }
    }

    fn config(&self, layout: &Layout, job: &Job<'_>, user: u32) -> io::Result<Config> {
        let root = self.settings.folder.join("root");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
        let authorities = self.authorities.file(self.settings.net.roots().list());
        let seconds = TIME.as_secs();
        Ok(Config {
            root,
            shown: layout.shown.clone(),
            plugin: job.folder.map(Path::to_owned),
            arguments: php::arguments(
                job.purpose,
                &layout.extensions,
                authorities.is_some(),
                seconds,
            ),
            authorities,
            user,
            memory: self.memory,
            seconds,
        })
    }

    async fn talk(
        &self,
        mut process: Process,
        config: &Config,
        job: &Job<'_>,
    ) -> Result<Ended, Fault> {
        let door = process.become_php(config).await.map_err(Fault::Failed)?;
        // PHP waits for the request before it loads anything of the plugin
        if let Err(flaw) = inspect(process.id(), config).await {
            return match process.end().await {
                // It was not there any more to be looked at
                Ok(exit @ Exit::Code(_)) => Ok(Ended {
                    answer: Some(Vec::new()),
                    exit,
                    counts: Counts::default(),
                }),
                _ => Err(Fault::Flaw(flaw)),
            };
        }
        let mut request = job.request.clone();
        request.trust(config.shows_authorities(), config.authorities.is_some());
        request.user_agent = format!(
            "DownloadCenter/{} (+https://github.com/tasict/DownloadCenter)",
            self.settings.version
        );
        let request = serde_json::to_vec(&request).unwrap_or_default();

        let relay = Relay::new(self.settings.net.clone(), job.purpose == Purpose::Check);
        let answer = select! {
            never = relay.clone().serve(door) => match never {},
            answer = process.ask(&request) => answer,
        };
        let gone = |error| {
            Fault::Failed(Failed {
                step: Step::Start,
                error,
            })
        };
        Ok(Ended {
            answer: answer.map_err(gone)?,
            exit: process.end().await.map_err(gone)?,
            counts: relay.counts(),
        })
    }
}

impl Runner for Sandbox {
    fn available(&self) -> Result<(), Unavailable> {
        self.state().verdict
    }

    fn check(&self) -> RunFuture<'_, Result<(), Unavailable>> {
        Box::pin(async { self.ready().await.map(drop) })
    }

    fn search(&self, plugin: Plugin, query: Query) -> RunFuture<'_, Run<Vec<Found>>> {
        Box::pin(async move {
            let mut request = Request::new(Mode::Search);
            request.keyword = query.keyword;
            request.category = query.category;
            request.limit = query.limit.clamp(1, MAX_RESULTS);
            if let Some(account) = query.account {
                (request.username, request.password) = (account.username, account.password);
            }
            let Run { outcome, report } = self.plugin(&plugin, request).await;
            Run {
                outcome: outcome.map(Answer::found),
                report,
            }
        })
    }

    fn verify(&self, plugin: Plugin, account: Account) -> RunFuture<'_, Run<bool>> {
        Box::pin(async move {
            let mut request = Request::new(Mode::Verify);
            (request.username, request.password) = (account.username, account.password);
            let Run { outcome, report } = self.plugin(&plugin, request).await;
            Run {
                outcome: outcome.and_then(|answer| answer.verified.ok_or(RunError::Failed)),
                report,
            }
        })
    }
}

/// `total` is the memory of the NAS, if it is known.
pub(crate) fn memory(total: Option<u64>) -> u64 {
    total.map_or(MOST_MEMORY, |total| {
        (total / 4).clamp(LEAST_MEMORY, MOST_MEMORY)
    })
}

/// Who runs plugins, one at a time each.
pub(crate) fn users(development: bool, low_memory: bool) -> Vec<u32> {
    let first = if development { DEVELOPMENT_USER } else { USER };
    if low_memory {
        vec![first]
    } else {
        vec![first - 1, first]
    }
}

/// The system had no process left, or the user of this place still has one: a
/// plugin of another instance, or of one that was just ended.
fn is_busy(failed: &Failed) -> bool {
    failed.error.kind() == io::ErrorKind::WouldBlock
}

fn judge(fault: &Fault) -> Unavailable {
    match fault {
        Fault::Failed(Failed {
            step: Step::Php, ..
        }) => Unavailable::PhpDoesNotStart,
        Fault::Failed(_) => Unavailable::NoIsolation,
        Fault::Flaw(probe::NOT_STARTED) => Unavailable::PhpDoesNotStart,
        Fault::Flaw(probe::NO_CURL) => Unavailable::PhpLacksCurl,
        Fault::Flaw(_) | Fault::TimedOut => Unavailable::CheckFailed,
    }
}

/// An address of this NAS where something listens, for PHP to try in vain.
fn nas_address() -> String {
    let addresses = dcd_sys::interface_addresses().unwrap_or_default();
    let own = addresses.into_iter().find(|address| match address {
        IpAddr::V4(v4) => !v4.is_loopback(),
        IpAddr::V6(_) => false,
    });
    own.map_or("192.0.2.1:80".to_owned(), |address| {
        format!("{address}:8080")
    })
}

/// What the tests want to know.
#[doc(hidden)]
impl Sandbox {
    /// What exactly the check has found.
    pub async fn flaw(&self) -> Option<String> {
        let layout = match self.layout().await {
            Ok(layout) => layout,
            Err(why) => return Some(why.to_string()),
        };
        let fault = self.probe(&layout).await.err()?;
        Some(format!("{fault:?}"))
    }
}
