use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock, PoisonError, mpsc};
use std::thread;

use dcd_sys::{CapabilitySet, Limit, Resource, Rights, Signal, View, can_filter, can_keep_rights};
use rustix::io::Errno;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::sync::oneshot;

use crate::etc::Etc;
use crate::filter::{Allowed, Call, Family, filter};

/// A program to start.
#[derive(Clone, Debug)]
pub struct Program {
    /// What it is called in the list of processes.
    pub name: &'static str,
    pub path: PathBuf,
    pub arguments: Vec<OsString>,
    /// Where what it prints goes.
    pub log: PathBuf,
    /// The user it runs as.
    pub user: Account,
    pub keep: CapabilitySet,
    pub limits: Vec<(Resource, Limit)>,
    /// What tells it that dcd has ended, should it not notice by itself.
    pub at_the_end: Signal,
    pub families: Vec<Family>,
    /// The system calls it has no use for, besides those that are refused to
    /// every program: [`FOR_OWNERS`](crate::FOR_OWNERS) or none.
    pub refused: &'static [Call],
    /// Whether it may open files for more than reading, and change their
    /// attributes. One that may not can still write to those it is given.
    pub writes_files: bool,
    /// A folder for the root it gets instead of that of the NAS. `None`: it can
    /// look for any file that is open to its user.
    pub view: Option<PathBuf>,
}

/// The user a program runs as: found out once, with [`account`], and then the
/// same for as long as dcd runs, since the files it is given belong to it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Account {
    /// `None`: that of dcd. When that is root, the program has no capability but
    /// those it keeps.
    pub user: Option<u32>,
    /// Why it has to be root, for the log.
    pub why_root: Option<String>,
}

/// The user that a program can run as: this one, when nobody else [has] that
/// number.
///
/// [has]: is_free
pub fn account(program: &Path, user: u32) -> Account {
    // Somebody who develops, and cannot be anybody else
    if !dcd_sys::is_root() {
        return Account::default();
    }
    let why = if !is_free(user) {
        format!("the user id {user} is taken")
    } else if fs::metadata(program).is_ok_and(|file| file.mode() & 0o001 == 0) {
        "only its owner can run it".to_owned()
    } else {
        return Account {
            user: Some(user),
            why_root: None,
        };
    };
    Account {
        user: None,
        why_root: Some(why),
    }
}

/// A program that waits for something to do. It is killed when this is dropped.
#[derive(Debug)]
pub struct Running {
    pub child: Child,
    /// The connection it is born with; nothing was said on it yet.
    pub link: UnixStream,
    /// What it could not be kept from, for the log.
    pub warnings: Vec<String>,
    /// What it has of `/etc`, to be kept as it is on the NAS.
    pub(crate) etc: Option<Etc>,
}

impl Program {
    /// Starts it and returns when it is certain that it has no more rights than
    /// it should. How long that may take is up to the caller, who can drop this.
    pub async fn start(&self) -> io::Result<Running> {
        let mut warnings = Vec::new();
        let user = self.user.user;
        if user.is_some() && !self.keep.is_empty() && !can_keep_rights() {
            // Without it something does not work, and with it nothing would
            let less = Program {
                keep: CapabilitySet::empty(),
                ..self.clone()
            };
            let mut running = Box::pin(less.start()).await?;
            let why = "this kernel cannot leave it the right to use ports below 1024";
            running.warnings.push(why.to_owned());
            return Ok(running);
        }
        if let Some(why) = &self.user.why_root {
            warnings.push(format!("it runs as root without its rights: {why}"));
        }
        let mut seen = match self.view.as_deref().map(view) {
            Some(Ok(view)) => Some(view),
            Some(Err(why)) if passes(&why) => return Err(why),
            Some(Err(why)) => {
                warnings.push(sees_all(&why));
                None
            }
            None => None,
        };
        let mut launched = self.launch(user, seen.as_ref().map(|(view, _)| view)).await;
        if let (Err(why), Some(_)) = (&launched, &seen)
            && !passes(why)
        {
            // Of this kernel, or of what the NAS has as its root
            let why = sees_all(why);
            launched = self.launch(user, None).await;
            if launched.is_ok() {
                warnings.push(why);
                seen = None;
            }
        }
        let (child, mut link) = launched?;
        let is_shut_in = seen.is_some();
        let filter = child.id().filter(|_| can_filter()).and_then(|itself| {
            filter(Allowed {
                families: &self.families,
                refused: self.refused,
                writes_files: self.writes_files,
                itself,
            })
        });
        if filter.is_none() {
            warnings.push("this kernel has no filter for system calls".to_owned());
        }
        let running = |link| Running {
            child,
            link,
            warnings,
            etc: seen.map(|(_, etc)| etc),
        };

        let program: Vec<u8> = filter
            .iter()
            .flatten()
            .flat_map(|instruction| instruction.to_bytes())
            .collect();
        let length = u32::try_from(program.len()).map_err(io::Error::other)?;
        link.write_all(&length.to_le_bytes()).await?;
        link.write_all(&program).await?;
        let mut answer = [0; 4];
        link.read_exact(&mut answer).await?;
        let error = i32::from_le_bytes(answer);
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        let running = running(link);
        if let Some(pid) = running.child.id() {
            let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
            self.check(&status, user, filter.is_some())?;
            if is_shut_in && !View::has(pid)? {
                return Err(io::Error::other("it has another root than it should"));
            }
        }
        Ok(running)
    }

    async fn launch(
        &self,
        user: Option<u32>,
        view: Option<&View>,
    ) -> io::Result<(Child, UnixStream)> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let link = UnixStream::from_std(ours)?;
        // The folders on the way there may be closed to others
        let program = File::open(&self.path)?;
        let command = self.command(&program, user, theirs, view.cloned());
        Ok((spawn(command, program).await?, link))
    }

    fn command(
        &self,
        program: &File,
        user: Option<u32>,
        link: std::os::unix::net::UnixStream,
        view: Option<View>,
    ) -> Command {
        let mut command = Command::new(format!("/proc/self/fd/{}", program.as_raw_fd()));
        command
            .arg0(self.name)
            .args(&self.arguments)
            // Libraries take orders from there: which proxy, which certificates
            .env_clear()
            .envs(env::var_os("TZ").map(|zone| ("TZ", zone)))
            .current_dir("/")
            .stdin(Stdio::from(OwnedFd::from(link)))
            .stdout(self.log())
            .stderr(self.log())
            // What is sent to the group of dcd is not meant for it
            .process_group(0);
        let rights = Rights {
            user,
            keep: self.keep,
            limits: self.limits.clone(),
            at_the_end: self.at_the_end,
            view,
        };
        dcd_sys::restrict(&mut command, rights);
        command
    }

    fn log(&self) -> Stdio {
        let mut options = File::options();
        options.create(true).append(true).mode(0o600);
        options
            .open(&self.log)
            .map_or_else(|_| Stdio::null(), Stdio::from)
    }

    /// Reads what the kernel says about the program. Lines that an old kernel
    /// does not have are not missed.
    pub(crate) fn check(&self, status: &str, user: Option<u32>, filtered: bool) -> io::Result<()> {
        let line = |name: &str| {
            let mut lines = status.lines();
            let value = lines.find_map(|line| line.strip_prefix(name)?.strip_prefix(':'));
            value.map(|value| value.split_whitespace().collect::<Vec<_>>())
        };
        let wrong = |name: &str| {
            let is = line(name).unwrap_or_default().join(" ");
            Err(io::Error::other(format!("it has {name} {is}")))
        };
        if !dcd_sys::is_root() {
            return Ok(());
        }
        let id = user.unwrap_or(0).to_string();
        for name in ["Uid", "Gid"] {
            if line(name) != Some(vec![id.as_str(); 4]) {
                return wrong(name);
            }
        }
        if line("Groups").is_some_and(|groups| !groups.is_empty()) {
            return wrong("Groups");
        }
        let keep = format!("{:016x}", self.keep.bits());
        for name in ["CapPrm", "CapEff", "CapBnd"] {
            if line(name) != Some(vec![keep.as_str()]) {
                return wrong(name);
            }
        }
        for name in ["CapInh", "CapAmb"] {
            let is = line(name);
            let is = is.as_deref().and_then(<[_]>::first);
            let more = |set: &&str| !matches!(u64::from_str_radix(set, 16), Ok(set) if set & !self.keep.bits() == 0);
            if is.is_some_and(more) {
                return wrong(name);
            }
        }
        if line("NoNewPrivs").is_some_and(|value| value != ["1"]) {
            return wrong("NoNewPrivs");
        }
        if filtered && line("Seccomp") != Some(vec!["2"]) {
            return wrong("Seccomp");
        }
        Ok(())
    }
}

/// Prepares the root of a program: what it has as `/etc`, and where the rest is
/// made.
fn view(folder: &Path) -> io::Result<(View, Etc)> {
    if !View::is_possible() {
        return Err(io::Error::other("dcd may not mount anything"));
    }
    let (root, etc) = (folder.join("root"), folder.join("etc"));
    fs::create_dir_all(&root)?;
    let files = Etc::new(Path::new("/etc"), &etc)?;
    Ok((View::new(&root, &etc)?, files))
}

/// A folder as a program gets it that has a [view](Program::view): it leads to
/// nothing but what is in it. `path` is where it is. `None` when there are no
/// views, which is a warning of [`Program::start`].
pub fn alone(folder: impl AsFd, path: &Path) -> io::Result<Option<OwnedFd>> {
    if !View::is_possible() {
        return Ok(None);
    }
    dcd_sys::alone(folder.as_fd(), path).map(Some)
}

/// Whether it can go well the next time, so that nothing has to be given up for
/// it.
fn passes(why: &io::Error) -> bool {
    let errno = why.raw_os_error().map(Errno::from_raw_os_error);
    matches!(
        errno,
        Some(Errno::NOMEM | Errno::MFILE | Errno::NFILE | Errno::AGAIN | Errno::INTR)
    )
}

fn sees_all(why: &io::Error) -> String {
    format!("it is not kept from the files of this NAS: {why}")
}

/// Whether no account and no group of this NAS has this number.
pub fn is_free(id: u32) -> bool {
    let id = id.to_string();
    let has = |file: &str, field: usize| {
        let list = fs::read(file).unwrap_or_default();
        let list = String::from_utf8_lossy(&list);
        list.lines()
            .any(|line| line.split(':').nth(field) == Some(&id))
    };
    !has("/etc/passwd", 2) && !has("/etc/passwd", 3) && !has("/etc/group", 2)
}

/// Starts a program from the one thread that is there as long as dcd is: with
/// any other, the end of the thread would be that of the program.
///
/// `program` is what the command opens, by its number.
async fn spawn(command: Command, program: File) -> io::Result<Child> {
    type Job = Box<dyn FnOnce() + Send>;
    static STARTER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();

    let starter = STARTER.get_or_init(|| {
        let (give, jobs) = mpsc::channel::<Job>();
        let work = move || jobs.iter().for_each(|job| job());
        thread::Builder::new()
            .name("starter".to_owned())
            .spawn(work)
            .expect("a thread can be started");
        Mutex::new(give)
    });
    let runtime = tokio::runtime::Handle::current();
    let (tell, told) = oneshot::channel();
    let job = move || {
        let _entered = runtime.enter();
        let mut command = tokio::process::Command::from(command);
        // Nobody may be waiting any more
        let _ = tell.send(command.kill_on_drop(true).spawn());
        drop(program);
    };
    let gone = || io::Error::other("the thread that starts programs has ended");
    let give = starter
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    give.send(Box::new(job)).map_err(|_| gone())?;
    told.await.map_err(|_| gone())?
}
