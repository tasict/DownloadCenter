//! Every system call of this crate. Nothing here decides anything; the rules
//! are in the other modules.
//!
//! In tests each call first gives the test a turn (`before`), and can answer as
//! an older kernel or a simpler file system would.

use std::ffi::{OsStr, OsString};
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
use std::os::raw::c_long;
use std::os::unix::ffi::OsStringExt;
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::fs::{self, AtFlags, CWD, Gid, Mode, OFlags, RenameFlags, Timestamps, Uid};
use rustix::io::{Errno, retry_on_intr};
use rustix::ioctl;

use crate::stat::Stat;

#[cfg(test)]
use crate::tests::world::{before, pretend};

macro_rules! step {
    ($call:literal) => {
        #[cfg(test)]
        before($call);
    };
    // The answer of the kernel a test pretends to be on
    ($call:literal, $field:ident) => {
        #[cfg(test)]
        {
            before($call);
            if let Some(e) = pretend(|p| p.$field) {
                return Err(e);
            }
        }
    };
}

/// The entry a call names inside the folder.
pub fn open(dir: BorrowedFd<'_>, name: &OsStr, flags: OFlags, mode: u32) -> Result<OwnedFd, Errno> {
    step!("openat");
    let mode = Mode::from_raw_mode(mode as _);
    retry_on_intr(|| fs::openat(dir, name, flags | OFlags::CLOEXEC, mode))
}

pub fn open_root() -> Result<OwnedFd, Errno> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    retry_on_intr(|| fs::openat(CWD, "/", flags, Mode::empty()))
}

pub fn fstat(fd: BorrowedFd<'_>) -> Result<Stat, Errno> {
    step!("fstat");
    #[cfg(test)]
    if pretend(|p| p.no_path_fstat).is_some() && fs::fcntl_getfl(fd)?.contains(OFlags::PATH) {
        return Err(Errno::BADF);
    }
    Ok(seen(fs::fstat(fd)?.into()))
}

/// What a descriptor opened with O_PATH is, asked in the way older kernels
/// (before 3.6) know.
pub fn fstat_path(fd: BorrowedFd<'_>) -> Result<Stat, Errno> {
    match fstat(fd) {
        Err(Errno::BADF) => {
            step!("fstatat, empty path", no_empty_path);
            Ok(seen(fs::statat(fd, "", AtFlags::EMPTY_PATH)?.into()))
        }
        other => other,
    }
}

/// Whether a folder can be written to.
pub fn can_write(dir: BorrowedFd<'_>) -> Result<(), Errno> {
    fs::accessat(dir, ".", fs::Access::WRITE_OK, AtFlags::empty())
}

pub fn free_space(fd: BorrowedFd<'_>) -> Result<u64, Errno> {
    let st = fs::fstatfs(fd)?;
    Ok((st.f_bavail as u64).saturating_mul(st.f_bsize as u64))
}

/// The entry itself, also when it is a link.
pub fn lstat(dir: BorrowedFd<'_>, name: &OsStr) -> Result<Stat, Errno> {
    step!("fstatat");
    Ok(seen(
        fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?.into(),
    ))
}

#[cfg(test)]
fn seen(s: Stat) -> Stat {
    match pretend(|p| p.all_belongs_to) {
        Some(uid) => Stat {
            uid,
            gid: uid,
            mode: 0o777,
            ..s
        },
        None => s,
    }
}

#[cfg(not(test))]
fn seen(s: Stat) -> Stat {
    s
}

pub fn mkdir(dir: BorrowedFd<'_>, name: &OsStr, mode: u32) -> Result<(), Errno> {
    step!("mkdirat");
    fs::mkdirat(dir, name, Mode::from_raw_mode(mode as _))
}

/// Removes a file or a link.
pub fn unlink(dir: BorrowedFd<'_>, name: &OsStr) -> Result<(), Errno> {
    step!("unlinkat");
    fs::unlinkat(dir, name, AtFlags::empty())
}

/// Removes an empty folder.
pub fn rmdir(dir: BorrowedFd<'_>, name: &OsStr) -> Result<(), Errno> {
    step!("unlinkat, folder");
    fs::unlinkat(dir, name, AtFlags::REMOVEDIR)
}

pub fn readlink(dir: BorrowedFd<'_>, name: &OsStr) -> Result<OsString, Errno> {
    step!("readlinkat");
    Ok(OsString::from_vec(
        fs::readlinkat(dir, name, Vec::new())?.into_bytes(),
    ))
}

/// Renames, replacing a file or an empty folder.
pub fn rename(
    from: BorrowedFd<'_>,
    name: &OsStr,
    to: BorrowedFd<'_>,
    new: &OsStr,
) -> Result<(), Errno> {
    step!("renameat");
    fs::renameat(from, name, to, new)
}

/// Renames without replacing. `None` when the kernel (before 3.15) or the file
/// system cannot promise that; nothing has happened then.
pub fn rename_new(
    from: BorrowedFd<'_>,
    name: &OsStr,
    to: BorrowedFd<'_>,
    new: &OsStr,
) -> Option<Result<(), Errno>> {
    /// The kernel does not have the call. Unlike the file system's answer this
    /// is the same everywhere.
    static MISSING: AtomicBool = AtomicBool::new(false);
    #[cfg(test)]
    {
        before("renameat2");
        if pretend(|p| p.no_rename_flags).is_some() {
            return None;
        }
    }
    if MISSING.load(Ordering::Relaxed) {
        return None;
    }
    match fs::renameat_with(from, name, to, new, RenameFlags::NOREPLACE) {
        Err(Errno::NOSYS) => {
            MISSING.store(true, Ordering::Relaxed);
            None
        }
        // Also the answer for a folder moved into itself, which the way
        // without the flag gives again
        Err(Errno::INVAL) => None,
        other => Some(other),
    }
}

/// Gives the entry another name. A link gets the name itself.
pub fn link(
    from: BorrowedFd<'_>,
    name: &OsStr,
    to: BorrowedFd<'_>,
    new: &OsStr,
) -> Result<(), Errno> {
    step!("linkat", no_hard_links);
    fs::linkat(from, name, to, new, AtFlags::empty())
}

/// Gives an open file another name.
pub fn link_open(file: BorrowedFd<'_>, to: BorrowedFd<'_>, new: &OsStr) -> Result<(), Errno> {
    step!("linkat, descriptor", no_hard_links);
    #[cfg(test)]
    let direct = match pretend(|p| p.no_empty_path) {
        Some(e) => Err(e),
        None => fs::linkat(file, "", to, new, AtFlags::EMPTY_PATH),
    };
    #[cfg(not(test))]
    let direct = fs::linkat(file, "", to, new, AtFlags::EMPTY_PATH);
    match direct {
        // Before 2.6.39, or without the right to look files up by number: the
        // name /proc has for the descriptor leads to the same open file
        Err(Errno::NOENT | Errno::INVAL | Errno::PERM) => {
            let name = format!("/proc/self/fd/{}", file.as_raw_fd());
            fs::linkat(CWD, name, to, new, AtFlags::SYMLINK_FOLLOW)
        }
        other => other,
    }
}

pub fn chmod(fd: BorrowedFd<'_>, mode: u32) -> Result<(), Errno> {
    step!("fchmod");
    fs::fchmod(fd, Mode::from_raw_mode(mode as _))
}

/// Whether there is an access control list besides the permission bits. On a
/// NAS these say nothing about accounts that are not in the list: the kernel of
/// QTS lets those in nowhere, whatever the bits for others are. `file` can be
/// opened with O_PATH.
pub fn has_acl(file: BorrowedFd<'_>) -> Result<bool, Errno> {
    step!("getxattr");
    let name = format!("/proc/self/fd/{}", file.as_raw_fd());
    match fs::getxattr_query(name, "system.posix_acl_access") {
        Ok(_) => Ok(true),
        Err(Errno::NODATA | Errno::OPNOTSUPP | Errno::NOSYS) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Takes away the access control list, so that the permission bits say all there
/// is to say. What a folder passes on to new files stays.
pub fn remove_acl(fd: BorrowedFd<'_>) -> Result<(), Errno> {
    step!("fremovexattr");
    match fs::fremovexattr(fd, "system.posix_acl_access") {
        // There is none, or the volume has no such lists
        Err(Errno::NODATA | Errno::OPNOTSUPP | Errno::NOSYS) => Ok(()),
        other => other,
    }
}

pub fn chown(fd: BorrowedFd<'_>, uid: u32, gid: u32) -> Result<(), Errno> {
    step!("fchown");
    #[cfg(test)]
    if pretend(|p| p.all_belongs_to).is_some() {
        return Err(Errno::PERM);
    }
    fs::fchown(fd, Some(Uid::from_raw(uid)), Some(Gid::from_raw(gid)))
}

/// Changes the owner of what a descriptor opened with O_PATH stands for.
pub fn chown_path(fd: BorrowedFd<'_>, uid: u32, gid: u32) -> Result<(), Errno> {
    step!("fchownat, empty path", no_empty_path);
    let (uid, gid) = (Some(Uid::from_raw(uid)), Some(Gid::from_raw(gid)));
    fs::chownat(fd, "", uid, gid, AtFlags::EMPTY_PATH)
}

pub fn set_modified(fd: BorrowedFd<'_>, (secs, nanos): (i64, u32)) -> Result<(), Errno> {
    let t = fs::Timespec {
        tv_sec: secs as _,
        tv_nsec: nanos as _,
    };
    fs::futimens(
        fd,
        &Timestamps {
            last_access: t,
            last_modification: t,
        },
    )
}

/// Turns waiting on again for a descriptor that was opened without.
pub fn set_blocking(fd: BorrowedFd<'_>) -> Result<(), Errno> {
    fs::fcntl_setfl(fd, fs::fcntl_getfl(fd)? - OFlags::NONBLOCK)
}

/// A second, independent look at an open folder, from its beginning.
pub fn read_dir(dir: BorrowedFd<'_>) -> Result<fs::Dir, Errno> {
    step!("getdents");
    fs::Dir::read_from(dir)
}

/// The generation of an inode, where the file system has one.
pub fn generation(fd: BorrowedFd<'_>) -> Option<u32> {
    // The number of the call says long, the kernel writes an int
    const GET: ioctl::Opcode = ioctl::opcode::read::<c_long>(b'v', 1);
    let mut value = [0u32; 2];
    // SAFETY: FS_IOC_GETVERSION writes an int, and never more than a long,
    // into the memory it is given: `value` has room for either on every
    // processor, and was initialized. The kernel copies it byte by byte, so its
    // alignment does not matter. It changes nothing else, and a descriptor it
    // does not apply to is an error.
    unsafe { ioctl::ioctl(fd, ioctl::Updater::<GET, _>::new(&mut value)) }.ok()?;
    Some(value[0])
}

/// Makes sure that an open file or folder survives a loss of power.
pub fn sync(fd: BorrowedFd<'_>) -> Result<(), Errno> {
    step!("fsync");
    match fs::fsync(fd) {
        // A file system that has no such thing (for folders, mostly)
        Err(Errno::INVAL | Errno::NOTSUP) => Ok(()),
        other => other,
    }
}

/// Makes sure of the same for everything on the volume of an open folder.
pub fn sync_volume(dir: BorrowedFd<'_>) -> Result<(), Errno> {
    step!("syncfs");
    match fs::syncfs(dir) {
        // Before 2.6.39
        Err(Errno::NOSYS) => {
            fs::sync();
            Ok(())
        }
        other => other,
    }
}
