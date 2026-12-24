use std::ffi::CStr;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::ptr;
use std::sync::{Mutex, PoisonError};

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, waitid};

/// Everything a process shares with others by default and that can be taken
/// from it without a user namespace.
const NAMESPACES: libc::c_int = libc::CLONE_NEWNET
    | libc::CLONE_NEWNS
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUTS;

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    Signal(i32),
}

/// A program that is the first process of namespaces of its own: network,
/// mounts, processes, IPC and host name. When it ends, everything in them does.
/// It has a session of its own too, so that it shares no process group.
pub struct Apart {
    pid: Pid,
    /// Its number means it until somebody has waited for it.
    waited: Mutex<bool>,
}

impl Apart {
    /// Starts a program with an empty environment, `fds` as its descriptors 0,
    /// 1, 2 and so on. No other descriptor is closed.
    ///
    /// It is killed when the calling thread ends, which is not the same as the
    /// calling process: call this from a thread that stays until
    /// [`Apart::wait`] has returned.
    pub fn start(program: &CStr, argument: &CStr, fds: &[BorrowedFd<'_>]) -> io::Result<Apart> {
        // Above the numbers they will have, so that none is overwritten before
        // it was copied
        let above = RawFd::try_from(fds.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        let fds: Vec<OwnedFd> = fds
            .iter()
            .map(|fd| rustix::io::fcntl_dupfd_cloexec(fd, above))
            .collect::<Result<_, _>>()?;
        let numbers: Vec<RawFd> = fds.iter().map(AsRawFd::as_raw_fd).collect();
        let arguments = [program.as_ptr(), argument.as_ptr(), ptr::null()];

        // A handler of this process must not run in the new one
        let signals = BlockedSignals::block()?;
        // SAFETY: without CLONE_VM the new process has a copy of the memory, and
        // without a stack of its own it goes on where this one is, as after a
        // fork. The other pointers are for flags that are not set.
        let pid = unsafe {
            libc::syscall(
                libc::SYS_clone,
                libc::c_long::from(NAMESPACES | libc::SIGCHLD),
                ptr::null::<libc::c_void>(),
                ptr::null::<libc::c_void>(),
                ptr::null::<libc::c_void>(),
                ptr::null::<libc::c_void>(),
            )
        };
        if pid == 0 {
            // SAFETY: this is the new process, and `arguments` ends with a null
            // pointer after strings that are still there
            unsafe { become_program(&numbers, &arguments) }
        }
        let error = io::Error::last_os_error();
        drop(signals);
        // `kill` with -1 for a number would be the end of everything on the NAS
        #[allow(clippy::useless_conversion, reason = "not on 64 bits")]
        let pid = i32::try_from(pid).ok().filter(|pid| *pid > 0);
        Ok(Apart {
            pid: pid.and_then(Pid::from_raw).ok_or(error)?,
            waited: Mutex::new(false),
        })
    }

    /// Its number, as this process sees it.
    pub fn id(&self) -> u32 {
        self.pid.as_raw_nonzero().get().unsigned_abs()
    }

    /// Ends it with everything that runs in its namespaces, if it still runs.
    pub fn kill(&self) {
        let waited = self.waited.lock().unwrap_or_else(PoisonError::into_inner);
        if !*waited {
            // It cannot refuse; it may have ended by itself
            let _ = kill_process(self.pid, Signal::KILL);
        }
    }

    /// Waits for its end; for one caller.
    pub fn wait(&self) -> io::Result<Exit> {
        // Its number stays taken until the second call, which nobody can come
        // between
        let ended = self.ended(WaitIdOptions::EXITED | WaitIdOptions::NOWAIT);
        let mut waited = self.waited.lock().unwrap_or_else(PoisonError::into_inner);
        *waited = true;
        ended?;
        self.ended(WaitIdOptions::EXITED)
    }

    fn ended(&self, options: WaitIdOptions) -> io::Result<Exit> {
        let status = rustix::io::retry_on_intr(|| waitid(WaitId::Pid(self.pid), options))?;
        let status = status.ok_or(io::ErrorKind::NotFound)?;
        let signal = || status.terminating_signal().unwrap_or_default();
        Ok(status
            .exit_status()
            .map_or_else(|| Exit::Signal(signal()), Exit::Code))
    }
}

/// Turns the new process into the program.
///
/// # Safety
///
/// Only for a process that was just made from a thread of another one: locks,
/// the allocator among them, may be held by threads that do not exist here. So
/// there are only system calls, nothing panics, and nothing is dropped.
/// `arguments` has to end with a null pointer.
unsafe fn become_program(fds: &[RawFd], arguments: &[*const libc::c_char; 3]) -> ! {
    let environment = [ptr::null::<libc::c_char>()];
    for (number, fd) in (0..).zip(fds) {
        // SAFETY: plain numbers; nothing in this process owns the new one
        if unsafe { libc::dup3(*fd, number, 0) } < 0 {
            // SAFETY: ends the process without running anything of its parent
            unsafe { libc::_exit(126) }
        }
    }
    // SAFETY: the set is initialised by sigemptyset, the rest takes numbers and
    // pointers to what lives until the end of this function. The runtime ignores
    // SIGPIPE, and a program would inherit that.
    unsafe {
        let mut none = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        libc::sigemptyset(none.as_mut_ptr());
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
        libc::setsid();
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        libc::sigprocmask(libc::SIG_SETMASK, none.as_ptr(), ptr::null_mut());
        libc::execve(arguments[0], arguments.as_ptr(), environment.as_ptr());
        libc::_exit(127)
    }
}

/// Keeps signals from this thread until dropped.
struct BlockedSignals(libc::sigset_t);

impl BlockedSignals {
    fn block() -> io::Result<BlockedSignals> {
        let mut all = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        let mut before = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        // SAFETY: both sets are written before they are read
        unsafe {
            libc::sigfillset(all.as_mut_ptr());
            let failed =
                libc::pthread_sigmask(libc::SIG_SETMASK, all.as_ptr(), before.as_mut_ptr());
            if failed != 0 {
                return Err(io::Error::from_raw_os_error(failed));
            }
            Ok(BlockedSignals(before.assume_init()))
        }
    }
}

impl Drop for BlockedSignals {
    fn drop(&mut self) {
        // SAFETY: the set was filled in when the signals were blocked
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, ptr::null_mut()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    /// Only root may, and not in every container. `phpbox` has the tests of what
    /// is started.
    #[test]
    fn an_end_or_an_error() {
        let null = std::fs::File::open("/dev/null").unwrap();
        let fds = [null.as_fd()];
        for (program, expected) in [(c"/bin/true", 0), (c"/nonexistent", 127)] {
            match Apart::start(program, c"x", &fds) {
                Ok(process) => {
                    assert_eq!(process.wait().unwrap(), Exit::Code(expected));
                    // Not somebody else who has its number now
                    process.kill();
                    assert!(process.wait().is_err());
                }
                // Without a number that could be taken for a process
                Err(error) => assert_eq!(error.kind(), io::ErrorKind::PermissionDenied),
            }
        }
    }
}
