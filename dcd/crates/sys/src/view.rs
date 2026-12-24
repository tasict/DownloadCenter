//! A program that sees next to nothing of the files of this NAS: what it was
//! given a descriptor of, and the few files it opens by their names.
//!
//! Being another user does not keep a program from much here: the volumes of a
//! QNAP NAS, and the folder with all packages, are open to everybody.

use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use rustix::fs::{AtFlags, CWD, Mode, OFlags, fstat, mkdirat, openat, statat};
use rustix::io::Errno;
use rustix::mount::{
    MountFlags, OpenTreeFlags, UnmountFlags, mount, mount_bind, mount_remount, open_tree, unmount,
};
use rustix::process::chdir;
use rustix::thread::{CapabilitySet, UnshareFlags, capabilities, unshare_unsafe};

use crate::confine::{Allow, enter_root, keep_mounts_here};

/// What is shown of the NAS besides `/etc`: itself as the kernel sees it, with
/// its descriptors, and what a program asks for memory and chance.
const SHOWN: [(&CStr, &CStr, bool); 4] = [
    (c"/proc/self", c"proc/self", false),
    (c"/proc/meminfo", c"proc/meminfo", false),
    (c"/dev/null", c"dev/null", true),
    (c"/dev/urandom", c"dev/urandom", true),
];
const FOLDERS: [&CStr; 4] = [c"proc", c"proc/self", c"dev", c"etc"];
const FILES: [&CStr; 3] = [c"proc/meminfo", c"dev/null", c"dev/urandom"];
const PLACES: [&str; 6] = [
    "/",
    "/dev/null",
    "/dev/urandom",
    "/etc",
    "/proc/meminfo",
    "/proc/self",
];

/// The root of such a program. Nothing in it can be written to.
#[derive(Clone, Debug)]
pub struct View {
    root: CString,
    etc: CString,
}

impl View {
    /// `root` is any folder: the view is made on top of it, where only the
    /// program sees that. `etc` is what it has as `/etc`, and what is changed in
    /// it is seen at once.
    pub fn new(root: &Path, etc: &Path) -> io::Result<View> {
        let text = |path: &Path| CString::new(path.as_os_str().as_bytes());
        Ok(View {
            root: text(root)?,
            etc: text(etc)?,
        })
    }

    /// Whether this process may make one.
    pub fn is_possible() -> bool {
        capabilities(None).is_ok_and(|sets| sets.effective.contains(CapabilitySet::SYS_ADMIN))
    }

    /// Whether the process with this number is in one, as the kernel says.
    pub fn has(pid: u32) -> io::Result<bool> {
        let mounts = std::fs::read_to_string(format!("/proc/{pid}/mountinfo"))?;
        let places = mounts.lines().map(|line| line.split(' ').nth(4));
        let mut places = Vec::from_iter(places);
        places.sort_unstable();
        Ok(places == PLACES.map(Some))
    }

    /// Goes there for good. For a process with one thread, between fork and exec:
    /// nothing is allocated.
    pub(crate) fn enter(&self) -> io::Result<()> {
        // SAFETY: nobody else has the mounts or the working directory of a
        // process with one thread, and descriptors stay as they are
        unsafe { unshare_unsafe(UnshareFlags::NEWNS)? };
        keep_mounts_here()?;
        let mut flags = MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
        let options = c"size=64k,nr_inodes=16,mode=0755";
        let root = self.root.as_c_str();
        mount(c"tmpfs", root, c"tmpfs", flags, options)?;
        chdir(root)?;
        for folder in FOLDERS {
            mkdirat(CWD, folder, Mode::from_raw_mode(0o755))?;
        }
        for file in FILES {
            let new = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
            openat(CWD, file, new, Mode::from_raw_mode(0o644))?;
        }
        for (from, at, devices) in SHOWN {
            let allow = Allow {
                devices,
                ..Allow::default()
            };
            show(from, at, allow)?;
        }
        show(&self.etc, c"etc", Allow::default())?;
        flags |= MountFlags::RDONLY;
        mount_remount(c".", flags, c"")?;
        enter_root(c".")
    }
}

fn show(from: &CStr, at: &CStr, allow: Allow) -> io::Result<()> {
    mount_bind(from, at)?;
    Ok(mount_remount(at, MountFlags::BIND | allow.flags(), c"")?)
}

/// The same folder for a program that has a [`View`]: with this descriptor `..`
/// leads nowhere, and nothing can be renamed between it and any other folder.
///
/// It does not keep the volume from being unmounted, as `folder` does. `path` is
/// where it is.
pub fn alone(folder: BorrowedFd<'_>, path: &Path) -> io::Result<OwnedFd> {
    let clone = OpenTreeFlags::OPEN_TREE_CLONE | OpenTreeFlags::OPEN_TREE_CLOEXEC;
    let empty = OpenTreeFlags::AT_EMPTY_PATH;
    let alone = match open_tree(folder, c"", clone | empty) {
        Ok(tree) => open(tree.as_fd(), c".")?,
        // Before Linux 5.2
        Err(Errno::NOSYS) => alone_by_mount(path)?,
        Err(error) => return Err(error.into()),
    };
    let id = |fd: BorrowedFd<'_>| fstat(fd).map(|st| (st.st_dev, st.st_ino));
    let above = statat(&alone, c"..", AtFlags::empty())?;
    let itself = id(alone.as_fd())?;
    if itself != id(folder)? || itself != (above.st_dev, above.st_ino) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(alone)
}

fn open(at: BorrowedFd<'_>, name: &CStr) -> io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(openat(at, name, flags, Mode::empty())?)
}

/// Mounts it once more where only a thread sees that, and unmounts it there
/// while it is open.
fn alone_by_mount(path: &Path) -> io::Result<OwnedFd> {
    // There on every Linux, and nothing is looked up in it meanwhile
    const PLACE: &CStr = c"/dev";
    let work = || {
        // SAFETY: the mounts, the root and the working directory become this
        // thread's own, and it ends after this; descriptors stay shared
        unsafe { unshare_unsafe(UnshareFlags::NEWNS)? };
        keep_mounts_here()?;
        let path = CString::new(path.as_os_str().as_bytes())?;
        // Not through a link that was put there. The caller compares what it is
        let folder = open(CWD, &path)?;
        mount_bind(format!("/proc/self/fd/{}", folder.as_raw_fd()), PLACE)?;
        let alone = open(CWD, PLACE);
        unmount(PLACE, UnmountFlags::DETACH)?;
        alone
    };
    std::thread::scope(|scope| {
        let ended = scope.spawn(work).join();
        ended.unwrap_or_else(|_| Err(io::ErrorKind::Other.into()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use std::process::Command;

    use crate::confine::{Rights, restrict};
    use rustix::process::Signal;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Option<Folder> {
            if !View::is_possible() {
                return None;
            }
            let path = std::env::temp_dir().join(format!("dcd-view-{}-{name}", std::process::id()));
            fs::create_dir_all(path.join("root")).unwrap();
            fs::create_dir_all(path.join("etc")).unwrap();
            Some(Folder(path))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mounts() -> String {
        fs::read_to_string("/proc/self/mountinfo").unwrap()
    }

    /// Not a test by itself: the program that is started.
    #[test]
    #[ignore = "started by the others"]
    fn the_program() {
        let Some(given) = std::env::var_os("VIEW_GIVEN") else {
            return;
        };
        let given = given.to_str().unwrap().split(',');
        let given = Vec::from_iter(given.map(|fd| fd.parse::<i32>().unwrap()));
        let names = |path: &str| {
            let names = fs::read_dir(path).unwrap();
            let mut names = Vec::from_iter(names.map(|name| name.unwrap().file_name()));
            names.sort_unstable();
            names
        };
        assert_eq!(names("/"), ["dev", "etc", "proc"]);
        assert_eq!(names("/proc"), ["meminfo", "self"]);
        assert_eq!(names("/dev"), ["null", "urandom"]);
        assert_eq!(names("/etc"), ["hosts"]);
        assert_eq!(std::env::current_dir().unwrap(), Path::new("/"));
        assert!(fs::read_to_string("/proc/meminfo").unwrap().len() > 20);
        assert!(fs::read_link("/proc/self/exe").is_ok());
        let mut chance = [0; 8];
        std::io::Read::read_exact(&mut fs::File::open("/dev/urandom").unwrap(), &mut chance)
            .unwrap();
        for path in ["/x", "/etc/x", "/dev/x", "/proc/self/x", "/etc/hosts"] {
            assert!(fs::write(path, "x").is_err(), "{path}");
        }
        for fd in given {
            // As the engines use it
            let folder = format!("/proc/self/fd/{fd}");
            fs::write(format!("{folder}/new"), "written").unwrap();
            fs::create_dir_all(format!("{folder}/sub")).unwrap();
            fs::rename(format!("{folder}/new"), format!("{folder}/sub/new")).unwrap();
            let id = |path: String| {
                let st = fs::metadata(path).unwrap();
                (st.dev(), st.ino())
            };
            for up in ["..", "../..", "../../../../../.."] {
                assert_eq!(id(format!("{folder}/{up}")), id(folder.clone()), "{up}");
            }
            assert_eq!(id(format!("{folder}/sub/../..")), id(folder.clone()));
        }
        println!("SEEN");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
    }

    #[test]
    fn next_to_nothing() {
        let Some(folder) = Folder::new("nothing") else {
            return;
        };
        let place = |name: &str| folder.0.join(name);
        fs::write(place("etc/hosts"), "127.0.0.1 localhost\n").unwrap();
        for user in [None, Some(59991)] {
            let mut given = Vec::new();
            for (n, by_mount) in [false, true].into_iter().enumerate() {
                let given_to = place(&format!("given{n}"));
                let _ = fs::remove_dir_all(&given_to);
                fs::create_dir(&given_to).unwrap();
                fs::set_permissions(&given_to, fs::Permissions::from_mode(0o777)).unwrap();
                let dir = fs::File::open(&given_to).unwrap();
                let alone = match by_mount {
                    true => alone_by_mount(&given_to),
                    false => alone(dir.as_fd(), &given_to),
                };
                given.push(alone.unwrap());
            }
            let before = mounts();
            let mut command = Command::new("/proc/self/exe");
            command.args(["--exact", "view::tests::the_program", "--ignored"]);
            command.arg("--nocapture");
            // Copies that stay open in the program
            let copies = Vec::from_iter(given.iter().map(|fd| rustix::io::dup(fd).unwrap()));
            let numbers = copies.iter().map(|fd| fd.as_raw_fd().to_string());
            command.env("VIEW_GIVEN", Vec::from_iter(numbers).join(","));
            command.stdin(std::process::Stdio::piped());
            command.stdout(std::process::Stdio::piped());
            let rights = Rights {
                user,
                keep: CapabilitySet::empty(),
                limits: Vec::new(),
                at_the_end: Signal::KILL,
                view: Some(View::new(&place("root"), &place("etc")).unwrap()),
            };
            restrict(&mut command, rights);
            let mut child = command.spawn().unwrap();
            let mut lines =
                std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take().unwrap()));
            let seen = lines.any(|line| line.unwrap().contains("SEEN"));
            assert!(seen, "{user:?}");
            assert!(View::has(child.id()).unwrap());
            assert!(!View::has(std::process::id()).unwrap());
            drop(child.stdin.take());
            assert!(child.wait().unwrap().success());
            assert_eq!(mounts(), before, "a mount got out");
            assert_eq!(fs::read_dir(place("root")).unwrap().count(), 0);
            for n in 0..2 {
                let new = fs::read_to_string(place(&format!("given{n}/sub/new")));
                assert_eq!(new.unwrap(), "written");
            }
        }
    }

    #[test]
    fn another_folder_is_noticed() {
        let Some(folder) = Folder::new("other") else {
            return;
        };
        let root = fs::File::open(folder.0.join("root")).unwrap();
        assert!(alone(root.as_fd(), &folder.0.join("root")).is_ok());
        std::os::unix::fs::symlink("root", folder.0.join("link")).unwrap();
        assert!(alone_by_mount(&folder.0.join("link")).is_err());
        assert!(alone_by_mount(&folder.0.join("missing")).is_err());
    }
}
