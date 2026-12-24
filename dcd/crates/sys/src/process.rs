use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::{fs, io};

use rustix::fs::Mode;
use rustix::process::{self, Pid, Rlimit};

/// Sets the bits new files of this process never get. For the whole process,
/// so only at start, before other threads create files. Returns the old mask.
pub fn set_umask(mask: u32) -> u32 {
    process::umask(Mode::from_raw_mode(mask)).as_raw_mode()
}

/// What `set_limit` can limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    AddressSpace,
    CoreFile,
    CpuSeconds,
    FileSize,
    OpenFiles,
    Processes,
}

/// A soft and a hard limit; `None` is no limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limit {
    pub soft: Option<u64>,
    pub hard: Option<u64>,
}

impl Limit {
    /// The same value for both.
    pub fn both(value: u64) -> Limit {
        Limit {
            soft: Some(value),
            hard: Some(value),
        }
    }
}

impl From<Resource> for process::Resource {
    fn from(what: Resource) -> process::Resource {
        match what {
            Resource::AddressSpace => process::Resource::As,
            Resource::CoreFile => process::Resource::Core,
            Resource::CpuSeconds => process::Resource::Cpu,
            Resource::FileSize => process::Resource::Fsize,
            Resource::OpenFiles => process::Resource::Nofile,
            Resource::Processes => process::Resource::Nproc,
        }
    }
}

/// Limits this process, to the most it can have when it may not have as much: in
/// a container that can be so for root too.
pub(crate) fn set_own_limit(what: Resource, limit: Limit) -> io::Result<()> {
    match set_limit(None, what, limit) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
        result => return result.map(drop),
    }
    let most = process::getrlimit(what.into()).maximum;
    let lower = |wanted: Option<u64>| match (wanted, most) {
        (Some(wanted), Some(most)) => Some(wanted.min(most)),
        (wanted, most) => wanted.or(most),
    };
    let limit = Limit {
        soft: lower(limit.soft),
        hard: lower(limit.hard),
    };
    set_limit(None, what, limit).map(drop)
}

/// Limits a process that already runs, `None` for this one, and returns the
/// limit it had. The caller has to make sure that the process is still the one
/// it means: a child that was not waited for keeps its number.
pub fn set_limit(pid: Option<u32>, what: Resource, limit: Limit) -> io::Result<Limit> {
    let pid = match pid {
        None => None,
        // 0 would be this process, a negative number a group
        Some(p) => Some(
            i32::try_from(p)
                .ok()
                .and_then(Pid::from_raw)
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?,
        ),
    };
    let old = process::prlimit(
        pid,
        what.into(),
        Rlimit {
            current: limit.soft,
            maximum: limit.hard,
        },
    )?;
    Ok(Limit {
        soft: old.current,
        hard: old.maximum,
    })
}

/// Has this thread come after all others from now on, when it wants the
/// processor and when it wants a disk: for work that takes hours. What the
/// system refuses is left as it is.
pub fn yield_to_others() {
    let thread = rustix::thread::gettid();
    // Of one thread, in spite of the name
    let _ = process::setpriority_process(Some(thread), 10);
    // The last level of the ordinary class: in the idle class it would never
    // get to a disk that is always busy
    const THIS_THREAD: (libc::c_long, libc::c_long) = (1, 0);
    const LAST: libc::c_long = 2 << 13 | 7;
    // SAFETY: takes three numbers
    unsafe { libc::syscall(libc::SYS_ioprio_set, THIS_THREAD.0, THIS_THREAD.1, LAST) };
}

/// Whether a process has this number. One that ended counts until its parent
/// has waited for it.
pub fn alive(pid: u32) -> bool {
    pid != 0 && Path::new(&format!("/proc/{pid}")).exists()
}

/// The command line of a process: the program and its arguments. Empty for a
/// kernel thread, for a process that has ended, and for a moment while a
/// program is being started.
pub fn command_line(pid: u32) -> Vec<OsString> {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let raw = raw.strip_suffix(b"\0").unwrap_or(&raw);
    if raw.is_empty() {
        return Vec::new();
    }
    raw.split(|b| *b == 0)
        .map(|a| OsString::from_vec(a.to_vec()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn a_thread_that_comes_last() {
        let now = || {
            // SAFETY: takes two numbers
            let disk = unsafe { libc::syscall(libc::SYS_ioprio_get, 1, 0) };
            let stat = fs::read_to_string("/proc/thread-self/stat").unwrap();
            let after_name = stat.rsplit(") ").next().unwrap().to_owned();
            (after_name.split(' ').nth(16).unwrap().to_owned(), disk)
        };
        let before = now();
        let last = std::thread::spawn(move || {
            yield_to_others();
            now()
        });
        assert_eq!(last.join().unwrap(), ("10".to_owned(), 0x4007));
        // Only that one
        assert_eq!(now(), before);
    }

    #[test]
    fn limits_of_a_child() {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let limit = Limit {
            soft: Some(20),
            hard: Some(30),
        };
        set_limit(Some(pid), Resource::OpenFiles, limit).unwrap();
        // What comes back is the limit before, so asking again shows the new one
        assert_eq!(
            set_limit(Some(pid), Resource::OpenFiles, limit).unwrap(),
            limit
        );
        let own = set_limit(
            None,
            Resource::CoreFile,
            Limit {
                soft: Some(0),
                hard: None,
            },
        );
        // Without the right to raise it the hard limit may refuse
        assert!(own.is_ok() || own.is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied));

        assert!(alive(pid));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while command_line(pid).is_empty() && std::time::Instant::now() < end {
            std::thread::yield_now();
        }
        assert_eq!(command_line(pid).last().unwrap(), "30");
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!alive(pid));
        assert!(command_line(pid).is_empty());
        assert!(set_limit(Some(pid), Resource::AddressSpace, limit).is_err());
        assert!(set_limit(Some(0), Resource::AddressSpace, limit).is_err());
        assert!(set_limit(Some(u32::MAX), Resource::AddressSpace, limit).is_err());
        assert!(!alive(0));
    }

    /// By itself, because qemu's user mode does not pass this limit on.
    #[test]
    fn address_space_of_a_child() {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let limit = Limit::both(768 << 20);
        set_limit(Some(child.id()), Resource::AddressSpace, limit).unwrap();
        let before = set_limit(Some(child.id()), Resource::AddressSpace, limit);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(before.unwrap(), limit);
    }

    #[test]
    fn umask_comes_back() {
        let old = set_umask(0o027);
        assert_eq!(set_umask(old), 0o027);
    }
}
