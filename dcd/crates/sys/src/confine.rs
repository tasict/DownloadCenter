use std::io;
use std::os::fd::{BorrowedFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use rustix::io::FdFlags;
use rustix::mount::{
    MountFlags, MountPropagationFlags, UnmountFlags, mount, mount_bind, mount_change,
    mount_remount, unmount,
};
use rustix::path::Arg;
use rustix::process::{Signal, chdir, getppid, pivot_root, set_parent_process_death_signal};
use rustix::thread::{
    CapabilitySet, CapabilitySets, Gid, Uid, capability_is_in_ambient_set,
    configure_capability_in_ambient_set, set_capabilities, set_keep_capabilities, set_no_new_privs,
    set_thread_groups, set_thread_res_gid, set_thread_res_uid,
};

use crate::process::set_own_limit;
use crate::{Limit, Resource, View};

/// Makes every descriptor from this number on close when a program is started,
/// also what a library has opened without saying so.
pub fn close_on_exec_from(first: RawFd) -> io::Result<()> {
    for entry in std::fs::read_dir("/proc/self/fd")? {
        let name = entry?.file_name();
        let number = name.to_str().and_then(|name| name.parse::<RawFd>().ok());
        if let Some(number) = number.filter(|number| *number >= first) {
            close_on_exec(number)?;
        }
    }
    Ok(())
}

/// A copy of a descriptor that this process was started with. Neither it nor
/// the original stays open when a program is started.
pub fn inherited(number: u16) -> io::Result<OwnedFd> {
    let number = RawFd::from(number);
    close_on_exec(number)?;
    // SAFETY: not negative, and only used for a call that fails when nothing is
    // open there
    let given = unsafe { BorrowedFd::borrow_raw(number) };
    Ok(rustix::io::fcntl_dupfd_cloexec(given, 0)?)
}

fn close_on_exec(number: RawFd) -> io::Result<()> {
    // SAFETY: no caller has a negative one, and it is only used for a call that
    // fails when nothing is open there and changes nothing for its owner
    let fd = unsafe { BorrowedFd::borrow_raw(number) };
    Ok(rustix::io::fcntl_setfd(fd, FdFlags::CLOEXEC)?)
}

/// What a mount allows besides reading. None has devices that work or programs
/// that change their user, unless it says so.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Allow {
    pub write: bool,
    pub execute: bool,
    pub devices: bool,
}

impl Allow {
    pub(crate) fn flags(self) -> MountFlags {
        let mut flags = MountFlags::NOSUID;
        flags.set(MountFlags::RDONLY, !self.write);
        flags.set(MountFlags::NOEXEC, !self.execute);
        flags.set(MountFlags::NODEV, !self.devices);
        flags
    }
}

/// From here on no mount of this process gets to where it came from. What is
/// unmounted there goes here too, so nothing stays busy.
pub fn keep_mounts_here() -> io::Result<()> {
    let slaves = MountPropagationFlags::DOWNSTREAM | MountPropagationFlags::REC;
    Ok(mount_change("/", slaves)?)
}

/// Mounts an empty file system in memory, `options` as in `size=16m`.
pub fn mount_memory(at: &Path, options: &str, allow: Allow) -> io::Result<()> {
    let options = std::ffi::CString::new(options)?;
    Ok(mount(
        "tmpfs",
        at,
        "tmpfs",
        allow.flags(),
        options.as_c_str(),
    )?)
}

/// Changes what a mount from [`mount_memory`] allows.
pub fn change_memory(at: &Path, allow: Allow) -> io::Result<()> {
    Ok(mount_remount(at, allow.flags(), c"")?)
}

/// Shows a file or folder at a second place, there only with what `allow` says
/// and without what is mounted below it.
pub fn show(from: &Path, at: &Path, allow: Allow) -> io::Result<()> {
    mount_bind(from, at)?;
    Ok(mount_remount(at, MountFlags::BIND | allow.flags(), c"")?)
}

/// Makes a mounted folder the root of this process and drops every other
/// mount.
pub fn enter_root(new: impl Arg) -> io::Result<()> {
    chdir(new)?;
    // The old root ends up on top of the new one, at the same place
    pivot_root(".", ".")?;
    unmount(".", UnmountFlags::DETACH)?;
    Ok(chdir("/")?)
}

/// The host name, of this process's namespace.
pub fn set_host_name(name: &str) -> io::Result<()> {
    // SAFETY: a pointer to that many bytes, which are only read
    let failed = unsafe { libc::sethostname(name.as_ptr().cast(), name.len()) } != 0;
    if failed {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Gives up being root for good: no capability, no groups, and `id` as every
/// user and group id. For a process with one thread.
pub fn become_user(id: u32) -> io::Result<()> {
    drop_bounding_set(CapabilitySet::empty())?;
    set_user(id)?;
    set_only(CapabilitySet::empty())?;
    // The kernel forgets this when the user changes
    Ok(set_parent_process_death_signal(Some(Signal::KILL))?)
}

fn set_user(id: u32) -> io::Result<()> {
    let (uid, gid) = (Uid::from_raw(id), Gid::from_raw(id));
    set_thread_groups(&[])?;
    set_thread_res_gid(gid, gid, gid)?;
    Ok(set_thread_res_uid(uid, uid, uid)?)
}

/// Another user has lost the others already, but not those to be inherited.
fn set_only(keep: CapabilitySet) -> io::Result<()> {
    let sets = CapabilitySets {
        effective: keep,
        permitted: keep,
        inheritable: keep,
    };
    Ok(set_capabilities(None, sets)?)
}

/// What a program that is started from here has.
#[derive(Clone, Debug)]
pub struct Rights {
    /// Its user and group, without other groups. `None`: those of this process.
    pub user: Option<u32>,
    /// All the capabilities it can have, also as root. Somebody else gets them
    /// from Linux 4.3 on; before that it cannot be started with any.
    pub keep: CapabilitySet,
    /// What is more than this process may have becomes the most it may have.
    pub limits: Vec<(Resource, Limit)>,
    /// What it is told when this process ends.
    pub at_the_end: Signal,
    /// What it has instead of the files of the NAS. `None`: all of them.
    pub view: Option<View>,
}

/// Starts a program with no more than these rights, and without a way to more.
/// Only root can give up capabilities and be somebody else.
///
/// The end of the *thread* that starts the program counts as that of the
/// process: it has to be one that stays.
pub fn restrict(command: &mut Command, rights: Rights) {
    let parent = i32::try_from(std::process::id()).ok();
    let prepare = move || {
        for (what, limit) in &rights.limits {
            set_own_limit(*what, *limit)?;
        }
        if let Some(view) = &rights.view {
            view.enter()?;
        }
        if is_root() {
            drop_bounding_set(rights.keep)?;
            if let Some(user) = rights.user {
                set_keep_capabilities(!rights.keep.is_empty())?;
                set_user(user)?;
                set_only(rights.keep)?;
                for capability in rights.keep.iter() {
                    configure_capability_in_ambient_set(capability, true)?;
                }
            } else {
                set_thread_groups(&[])?;
            }
        }
        set_no_new_privs(true)?;
        set_parent_process_death_signal(Some(rights.at_the_end))?;
        // It may have ended before that
        if getppid().map(|pid| pid.as_raw_nonzero().get()) != parent {
            return Err(io::ErrorKind::NotConnected.into());
        }
        Ok(())
    };
    // SAFETY: runs in the child between fork and exec, where no other thread is
    // left that could hold a lock: it makes system calls with what was prepared
    // before and allocates nothing
    unsafe { command.pre_exec(prepare) };
}

/// Whether this process may do what only root can.
pub fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// Whether this kernel has filters for system calls.
pub fn can_filter() -> bool {
    // SAFETY: there is no filter at that address, so nothing is set. A kernel
    // that knows filters says that it cannot read it
    let failed =
        unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, 0, 0, 0) } != 0;
    failed && io::Error::last_os_error().raw_os_error() == Some(libc::EFAULT)
}

/// Whether this kernel lets a program that is somebody else keep a right.
pub fn can_keep_rights() -> bool {
    capability_is_in_ambient_set(CapabilitySet::NET_BIND_SERVICE).is_ok()
}

/// Capabilities that no program started from here can get back: all but these.
fn drop_bounding_set(keep: CapabilitySet) -> io::Result<()> {
    for capability in 0..64 {
        if keep.bits() & 1 << capability != 0 {
            continue;
        }
        // SAFETY: takes a number
        if unsafe { libc::prctl(libc::PR_CAPBSET_DROP, capability, 0, 0, 0) } == 0 {
            continue;
        }
        let error = io::Error::last_os_error();
        // The one after the last that this kernel knows
        if capability > 0 && error.raw_os_error() == Some(libc::EINVAL) {
            break;
        }
        return Err(error);
    }
    Ok(())
}

/// The user and group ids of this process: real, effective and saved.
pub fn user_ids() -> io::Result<[u32; 6]> {
    let mut ids = [0; 6];
    let [ruid, euid, suid, rgid, egid, sgid] = &mut ids;
    // SAFETY: each call writes three numbers that live until its return
    let failed =
        unsafe { libc::getresuid(ruid, euid, suid) != 0 || libc::getresgid(rgid, egid, sgid) != 0 };
    if failed {
        return Err(io::Error::last_os_error());
    }
    Ok(ids)
}

/// An instruction of a filter for system calls: `struct sock_filter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instruction {
    pub code: u16,
    pub jump_true: u8,
    pub jump_false: u8,
    pub value: u32,
}

impl Instruction {
    /// As the kernel takes it.
    pub fn to_bytes(self) -> [u8; 8] {
        let [a, b] = self.code.to_ne_bytes();
        let [c, d, e, f] = self.value.to_ne_bytes();
        [a, b, self.jump_true, self.jump_false, c, d, e, f]
    }
}

/// Puts a filter on the system calls of this thread and of everything it
/// starts, which cannot be taken off again. A program started from here never
/// has more rights than its caller, without which there is no filter for
/// somebody who is not root.
pub fn filter_calls(program: &[Instruction]) -> io::Result<()> {
    set_no_new_privs(true)?;
    let mut filter: Vec<libc::sock_filter> = program
        .iter()
        .map(|instruction| libc::sock_filter {
            code: instruction.code,
            jt: instruction.jump_true,
            jf: instruction.jump_false,
            k: instruction.value,
        })
        .collect();
    let program = libc::sock_fprog {
        len: u16::try_from(filter.len()).map_err(|_| io::ErrorKind::InvalidInput)?,
        filter: filter.as_mut_ptr(),
    };
    // SAFETY: the kernel copies the instructions, which live until the return
    let failed = unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER,
            &raw const program,
        )
    } != 0;
    if failed {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Users and filters are those of a thread, and every test has its own.
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{AsRawFd, IntoRawFd};

    fn status() -> String {
        std::fs::read_to_string("/proc/thread-self/status").unwrap()
    }

    fn closes(fd: RawFd) -> bool {
        // SAFETY: open, and the call only asks
        let fd = unsafe { BorrowedFd::borrow_raw(fd) };
        let flags = rustix::io::fcntl_getfd(fd).unwrap();
        flags.contains(FdFlags::CLOEXEC)
    }

    #[test]
    fn descriptors_that_close() {
        let open = || {
            let file = std::fs::File::open("/dev/null").unwrap();
            let copy = rustix::io::dup(&file).unwrap();
            assert!(!closes(copy.as_raw_fd()));
            copy
        };
        // Far above those of other tests
        let above = |fd: &OwnedFd, number| {
            // SAFETY: nothing in this process has such numbers
            let copy = unsafe { libc::dup2(fd.as_raw_fd(), number) };
            assert_eq!(copy, number);
        };
        let null = open();
        for number in [700, 701, 702] {
            above(&null, number);
        }
        close_on_exec_from(701).unwrap();
        assert_eq!([700, 701, 702].map(closes), [false, true, true]);

        let copy = inherited(700).unwrap();
        assert_ne!(copy.as_raw_fd(), 700);
        assert!(closes(700) && closes(copy.as_raw_fd()));
        assert!(inherited(799).is_err());
        for number in [700, 701, 702] {
            // SAFETY: opened above, and not used after this
            unsafe { libc::close(number) };
        }
        let _ = null.into_raw_fd();
    }

    #[test]
    fn no_more_than_there_is() {
        let ask = |files| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "ulimit -Sn; ulimit -Hn"]);
            let rights = Rights {
                user: None,
                keep: CapabilitySet::empty(),
                limits: vec![(Resource::OpenFiles, Limit::both(files))],
                at_the_end: Signal::KILL,
                view: None,
            };
            restrict(&mut command, rights);
            let output = command.output().unwrap();
            String::from_utf8(output.stdout).unwrap()
        };
        assert_eq!(ask(50), "50\n50\n");
        // More than the kernel gives to anybody
        let most = rustix::process::getrlimit(rustix::process::Resource::Nofile).maximum;
        let most = most.unwrap();
        assert_eq!(ask(1 << 40), format!("{most}\n{most}\n"));
    }

    #[test]
    fn nobody() {
        // SAFETY: takes nothing
        if unsafe { libc::geteuid() } != 0 {
            return;
        }
        // Somebody who is in groups and may keep capabilities
        set_thread_groups(&[Gid::from_raw(0), Gid::from_raw(100)]).unwrap();
        become_user(59995).unwrap();
        assert_eq!(user_ids().unwrap(), [59995; 6]);
        let status = status();
        assert!(
            status.contains("\nGroups:\t \n") || status.contains("\nGroups:\t\n"),
            "{status}"
        );
        for set in ["CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"] {
            assert!(
                status.contains(&format!("{set}:\t0000000000000000\n")),
                "{status}"
            );
        }
        assert!(std::fs::File::open("/etc/shadow").is_err());
        assert!(become_user(0).is_err());
    }

    #[test]
    fn a_filter() {
        // Refuses getppid with an error nothing else has, and nothing more
        let number = u32::try_from(libc::SYS_getppid).unwrap();
        let instruction = |code, jump_false, value| Instruction {
            code,
            jump_true: 0,
            jump_false,
            value,
        };
        let program = [
            instruction(0x20, 0, 0),
            instruction(0x15, 1, number),
            instruction(0x06, 0, 0x0005_0000 | 77),
            instruction(0x06, 0, 0x7fff_0000),
        ];
        // SAFETY: takes nothing
        let parent = || match unsafe { libc::syscall(libc::SYS_getppid) } {
            -1 => io::Error::last_os_error().raw_os_error(),
            _ => None,
        };
        assert_eq!(parent(), None);
        assert!(filter_calls(&program[..2]).is_err());
        assert!(filter_calls(&[]).is_err());
        assert_eq!(parent(), None);
        filter_calls(&program).unwrap();
        assert_eq!(parent(), Some(77));
        let status = status();
        assert!(
            status.contains("NoNewPrivs:\t1\n") && status.contains("Seccomp:\t2\n"),
            "{status}"
        );
        // What it starts has it too, others do not
        assert_eq!(std::thread::spawn(parent).join().unwrap(), Some(77));
    }
}
