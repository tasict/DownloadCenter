//! `dcd serve`: the daemon from its start to its end.

use std::fmt::Display;
use std::fs;
use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use dcd_api::{Api, Setup};
use dcd_auth::{Auth, ProxySecret};
use dcd_core::{MemoryProfile, total_mib};
use dcd_logs::{Log, Output, log};
use dcd_net::{Net, Roots};
use dcd_qts::Qts;
use dcd_store::Store;
use dcd_sys::{Limit, LockError, LockFile, Resource};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::oneshot;
use tokio::task::spawn_blocking;

use crate::flags::Serve;
use crate::parts::{self, Started};
use crate::run_files::Data;
use crate::start::stamp;
use crate::{VERSION, legacy};

/// Another dcd runs: the service script knows this number.
const HELD: u8 = 3;
/// The lock can outlive the last dcd for a moment.
const PATIENCE: Duration = Duration::from_secs(5);
/// What requests that are under way get when the daemon ends.
const LAST_REQUESTS: Duration = Duration::from_secs(5);

pub fn serve(flags: Serve, relro: Option<io::Error>) -> ExitCode {
    // Downloads can be written by their group, as in shared folders; what is
    // private says so itself
    dcd_sys::set_umask(0o002);
    let data = match Data::open(&flags.root) {
        Ok(data) => data,
        Err(error) => return cannot_start("data", error),
    };
    // One dcd for an installation: a second one leaves before it touches
    // anything
    let lock = match LockFile::acquire(&data.run("dcd.lock"), PATIENCE) {
        Ok(lock) => lock,
        Err(LockError::Held) => {
            let message = format!("another dcd is running (pid {}); exiting", data.pid());
            eprintln!("{} {message}", stamp(SystemTime::now()));
            return ExitCode::from(HELD);
        }
        Err(error) => return cannot_start("lock", error),
    };
    data.write_pid();
    let log = match begin_log(&data) {
        Ok(log) => log,
        Err(error) => return cannot_start("log", error),
    };
    if let Some(error) = relro {
        log!("read-only relocations are missing: {error}");
    }
    let ended = Prepared::new(flags, &data).and_then(|prepared| prepared.run(&data));
    let code = match ended {
        Ok(()) => {
            log!("dcd stopped");
            ExitCode::SUCCESS
        }
        Err(why) => {
            log!("{why}");
            ExitCode::FAILURE
        }
    };
    log.close(Duration::from_secs(5));
    drop(lock);
    code
}

/// Before there is a log.
fn cannot_start(what: &str, error: impl Display) -> ExitCode {
    eprintln!("{} {what}: {error}", stamp(SystemTime::now()));
    ExitCode::FAILURE
}

/// Starts a new log and keeps the last one, for good when its dcd did not end
/// by itself.
fn begin_log(data: &Data) -> io::Result<Log> {
    let path = data.logs().join("dcd.log");
    let log = Log::new(Output::Stderr(path.clone()), stamp)?;
    dcd_logs::set_global(log.clone());
    std::panic::set_hook(Box::new(|panic| {
        // Not what it says: that can be anything a request had in it
        match panic.location() {
            Some(place) => log!("panic at {}:{}", place.file(), place.line()),
            None => log!("panic"),
        }
    }));
    if log.is_file() {
        let crashed = data.crashed();
        if crashed.is_some() {
            let kept = data.logs().join("dcd.log.crash");
            let _ = fs::remove_file(&kept);
            let _ = fs::hard_link(&path, &kept);
        }
        log.rotate();
        if let Some(pid) = crashed {
            log!(
                "the previous dcd (pid {pid}) did not stop cleanly; \
                 its log is kept as dcd.log.crash"
            );
        }
    }
    Ok(log)
}

/// What there is before anything runs.
struct Prepared {
    flags: Serve,
    listener: std::net::TcpListener,
    proxy: ProxySecret,
    uploads: std::path::PathBuf,
    memory: MemoryProfile,
    net: Net,
    store: Store,
}

impl Prepared {
    fn new(flags: Serve, data: &Data) -> Result<Prepared, String> {
        if let Err(error) = raise_open_files() {
            log!("the limit of open files stays as it is: {error}");
        }
        let uploads = data
            .new_temporary()
            .map_err(|error| format!("temporary files: {error}"))?;
        let proxy =
            ProxySecret::load(data.folder()).map_err(|error| format!("proxy key: {error}"))?;
        let port = match flags.port {
            0 => data.port(),
            port => port,
        };
        let root = flags.root.display();
        log!("dcd {VERSION} starting (root {root}, port {port})");
        // The port first: when it is taken, nothing else was touched yet.
        // Requests wait until they can be answered
        let listener = dcd_api::listen(port).map_err(|error| format!("listen: {error}"))?;
        let memory = memory_profile(data);
        let roots = Roots::load(&flags.root.join("certs/cacert.pem"));
        log!("tls: {roots}");
        legacy::remove_aria2(&flags.root, data.folder());
        // Before the database is opened: what is there can be an old backup
        dcd_update::recover(data.folder(), VERSION)
            .map_err(|error| format!("database: {error}"))?;
        let store =
            Store::open(&data.path("dc.db")).map_err(|error| format!("database: {error}"))?;
        Ok(Prepared {
            flags,
            listener,
            proxy,
            uploads,
            memory,
            net: Net::new(roots),
            store,
        })
    }

    fn run(self, data: &Data) -> Result<(), String> {
        let store = self.store.clone();
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let (workers, waiting) = match self.memory {
            MemoryProfile::Low => (1, 16),
            MemoryProfile::Normal => (cores.min(2), 32),
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers)
            // They wait for disks and take next to no memory. With too few of
            // them, some readers of a disk that wakes up would keep everybody
            // from signing in
            .max_blocking_threads(waiting)
            .enable_all()
            .build()
            .map_err(|error| format!("threads: {error}"))?;
        let ended = runtime.block_on(self.live(data));
        // Somebody may wait for a disk or a program that does not come back
        runtime.shutdown_timeout(Duration::from_secs(2));
        store.close();
        ended
    }

    async fn live(self, data: &Data) -> Result<(), String> {
        // A signal that comes from now on waits until it is asked for
        let mut signals = Signals::new().map_err(|error| format!("signals: {error}"))?;
        let Serve {
            root, developer, ..
        } = self.flags;
        let development = developer.is_some();
        // Before the settings: storing them drops what 1.4.5 had there
        let took_over = legacy::takeover_was_on(&self.store).await;
        let gave_back = !development && legacy::give_back(&root, Path::new(legacy::QDOWNLOAD));
        let v4_removed = legacy::note_removal(&self.store, took_over || gave_back).await;

        if let Some(name) = &developer {
            log!("WARNING: development mode, loopback requests act as {name}");
        }
        let qts = Qts::default();
        let auth = Auth::new(self.store.clone(), qts.clone(), self.proxy, developer);
        let started = Started {
            root: &root,
            data,
            store: &self.store,
            qts: &qts,
            auth: &auth,
            net: &self.net,
            memory: self.memory,
            development,
            v4_removed,
        };
        let parts = parts::start(&started).await?;
        let setup = Setup {
            auth: auth.clone(),
            qts: qts.clone(),
            daemon: parts.daemon(),
            version: VERSION,
            web: root.join("web"),
            uploads: self.uploads,
            count: Some(parts.counter()),
        };
        let api = Api::with(setup, |api| parts.attach(api));

        let keeper = tokio::spawn({
            let auth = auth.clone();
            async move { auth.run().await }
        });
        let logs = tokio::spawn(maintain_logs(data.clone()));
        let (stop, stopped) = oneshot::channel::<()>();
        let stopped = async { drop(stopped.await) };
        let mut server = tokio::spawn(dcd_api::run(self.listener, api, stopped, LAST_REQUESTS));
        data.write_ready();
        log!("dcd ready");

        let ended = tokio::select! {
            () = signals.any() => Ok(()),
            ended = &mut server => match ended {
                Ok(Err(error)) => Err(format!("http: {error}")),
                _ => Err("http: the server ended".to_owned()),
            },
        };
        log!("dcd stopping");
        data.remove_ready();
        if ended.is_ok() {
            // The server may be the one that ended
            let _ = stop.send(());
            let _ = server.await;
        }
        parts.stop().await;
        keeper.abort();
        logs.abort();
        if let Err(error) = auth.flush().await {
            log!("the last requests with tokens are not written down: {error}");
        }
        ended
    }
}

/// What ends the daemon.
struct Signals {
    terminate: Signal,
    interrupt: Signal,
}

impl Signals {
    fn new() -> io::Result<Signals> {
        Ok(Signals {
            terminate: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    async fn any(&mut self) {
        tokio::select! {
            _ = self.terminate.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

/// The logs of others in `data/logs` stay within their limits.
async fn maintain_logs(data: Data) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let logs = data.logs();
        let _ = spawn_blocking(move || dcd_logs::maintain(&logs)).await;
    }
}

fn memory_profile(data: &Data) -> MemoryProfile {
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let forced = fs::read_to_string(data.path("memory_profile")).ok();
    let profile = MemoryProfile::detect(&meminfo, forced.as_deref());
    let chosen = forced.unwrap_or_default();
    let chosen = chosen.lines().next().unwrap_or_default().trim();
    if chosen.eq_ignore_ascii_case(profile.name()) {
        log!(
            "memory profile: {} (set in data/memory_profile)",
            profile.name()
        );
    } else {
        let mib = total_mib(&meminfo);
        log!("memory profile: {} (memory {mib} MiB)", profile.name());
    }
    profile
}

/// A process starts with a small number of open files and may ask for more.
fn raise_open_files() -> io::Result<()> {
    let limits = fs::read_to_string("/proc/self/limits")?;
    let line = limits
        .lines()
        .find_map(|line| line.strip_prefix("Max open files"));
    let mut numbers = line.unwrap_or_default().split_whitespace();
    let (soft, hard) = (numbers.next(), numbers.next());
    let hard = hard.and_then(|hard| hard.parse().ok());
    if let (Some(hard), Some(soft)) = (hard, soft)
        && soft.parse::<u64>().is_ok_and(|soft| soft < hard)
    {
        dcd_sys::set_limit(None, Resource::OpenFiles, Limit::both(hard))?;
    }
    Ok(())
}
