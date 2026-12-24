//! dcd as the first process of the sandbox: it builds the sandbox around
//! itself, gives up everything it could still do outside, and becomes PHP. No
//! process with more rights than the plugin stays behind.
//!
//! The order is what makes it safe. Nothing is mounted before it is certain that
//! the NAS will not see it, and every limit is there before PHP is.

use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

use dcd_sys::{Limit, Resource};

use crate::config::{At, CONTROL, Config, DOOR, Failed, Step, USERS};
use crate::php::ENVIRONMENT;
use crate::{filter, layout, root};

/// The longest configuration, in bytes.
const MAX_CONFIG: u64 = 1 << 20;

/// The files PHP can have open, and the largest one it can write.
pub(crate) const OPEN_FILES: u64 = 64;
pub(crate) const FILE_SIZE: u64 = 16 << 20;

/// Runs instead of the daemon when dcd was started with `__phpbox`, before
/// anything else: this process must have one thread and no secrets.
///
/// It only returns when it could not become PHP.
pub fn launcher() -> ExitCode {
    let control = dcd_sys::close_on_exec_from(CONTROL.into())
        .and_then(|()| dcd_sys::inherited(CONTROL))
        .map(UnixStream::from);
    // Nobody to tell: somebody has started this by hand
    let Ok(mut control) = control else {
        return ExitCode::from(126);
    };
    let Err(failed) = become_php(&mut control);
    // dcd is gone, or knows by the closed socket that something is wrong
    let _ = control.write_all(&failed.message());
    ExitCode::from(126)
}

fn become_php(control: &mut UnixStream) -> Result<std::convert::Infallible, Failed> {
    let config = read(control).at(Step::Start)?;
    apart().at(Step::Namespaces)?;
    dcd_sys::set_umask(0o022);
    root::build(&config).at(Step::Root)?;
    root::add_plugin(&config).at(Step::Plugin)?;
    root::enter(&config).at(Step::Root)?;
    let door = open_door().at(Step::Network)?;
    limit(&config).at(Step::Limits)?;
    change_user(config.user).at(Step::User)?;
    // The last sign of life. When dcd ended before this process was told to end
    // with it, there is nobody who takes it, and that is the end here too
    dcd_sys::send_fds(&*control, &[DOOR], &[door.as_fd()]).at(Step::User)?;
    drop(door);
    filter::install().at(Step::Filter)?;
    let error = Command::new(layout::PHP)
        .args(&config.arguments)
        .env_clear()
        .envs(ENVIRONMENT)
        .exec();
    Err(Failed {
        step: Step::Php,
        error,
    })
}

fn read(control: &mut UnixStream) -> io::Result<Config> {
    let mut text = Vec::new();
    Read::take(&mut *control, MAX_CONFIG).read_to_end(&mut text)?;
    control.shutdown(Shutdown::Read)?;
    let config: Config = serde_json::from_slice(&text)?;
    if !USERS.contains(&config.user) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(config)
}

/// Fails unless this is the first process of namespaces of its own. `/proc` is
/// still that of the NAS here, where process 1 has the namespaces of the NAS.
fn apart() -> io::Result<()> {
    let shared = || io::Error::from_raw_os_error(1);
    if std::process::id() != 1 {
        return Err(shared());
    }
    for name in NAMESPACES {
        let own = fs::read_link(format!("/proc/self/ns/{name}"))?;
        if own == fs::read_link(format!("/proc/1/ns/{name}"))? {
            return Err(shared());
        }
    }
    if dcd_sys::interface_names()? != ["lo"] {
        return Err(shared());
    }
    Ok(())
}

pub(crate) const NAMESPACES: [&str; 5] = ["mnt", "net", "pid", "ipc", "uts"];

/// The only place in the sandbox's network. dcd takes the connections: a socket
/// stays in the network it was made in.
fn open_door() -> io::Result<TcpListener> {
    dcd_sys::enable_loopback()?;
    TcpListener::bind(("127.0.0.1", crate::relay::PORT))
}

fn limit(config: &Config) -> io::Result<()> {
    let seconds = Limit {
        soft: Some(config.seconds),
        hard: Some(config.seconds.saturating_add(2)),
    };
    for (what, limit) in [
        (Resource::CpuSeconds, seconds),
        (Resource::FileSize, Limit::both(FILE_SIZE)),
        (Resource::OpenFiles, Limit::both(OPEN_FILES)),
        (Resource::CoreFile, Limit::both(0)),
        // PHP alone, no thread and no other process: the limit of the memory is
        // one of each process. It counts for the user this one becomes
        (Resource::Processes, Limit::both(1)),
        (Resource::AddressSpace, Limit::both(config.memory)),
    ] {
        dcd_sys::set_limit(None, what, limit)?;
    }
    Ok(())
}

fn change_user(user: u32) -> io::Result<()> {
    dcd_sys::become_user(user)?;
    if dcd_sys::user_ids()? != [user; 6] {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}
