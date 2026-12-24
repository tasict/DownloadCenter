//! A scratch tree, the hook in front of every system call, and the kernels and
//! file systems to pretend.

use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, lchown};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rustix::io::Errno;

/// The account a scratch tree belongs to: no NAS account has it.
pub const USER: u32 = 60123;
/// Somebody else.
pub const VICTIM: u32 = 60124;

/// What the kernel or the file system a test pretends to be on cannot do.
#[derive(Clone, Copy, Default)]
pub struct Pretend {
    /// fstat of an O_PATH descriptor (kernels before 3.6).
    pub no_path_fstat: Option<Errno>,
    /// Calls with AT_EMPTY_PATH (before 2.6.39).
    pub no_empty_path: Option<Errno>,
    /// renameat2 (before 3.15, or a file system that does not know the flag).
    pub no_rename_flags: Option<Errno>,
    /// Hard links (FAT).
    pub no_hard_links: Option<Errno>,
    /// Owners and permission bits (FAT): all belongs to this account.
    pub all_belongs_to: Option<u32>,
}

pub const MODERN: Pretend = Pretend {
    no_path_fstat: None,
    no_empty_path: None,
    no_rename_flags: None,
    no_hard_links: None,
    all_belongs_to: None,
};

/// Every combination the ways around a missing call are tested with.
pub const KERNELS: [(&str, Pretend); 6] = [
    ("modern", MODERN),
    (
        "before 3.15",
        Pretend {
            no_rename_flags: Some(Errno::NOSYS),
            ..MODERN
        },
    ),
    (
        "before 3.6",
        Pretend {
            no_rename_flags: Some(Errno::NOSYS),
            no_path_fstat: Some(Errno::BADF),
            ..MODERN
        },
    ),
    (
        "before 2.6.39",
        Pretend {
            no_rename_flags: Some(Errno::NOSYS),
            no_path_fstat: Some(Errno::BADF),
            no_empty_path: Some(Errno::INVAL),
            ..MODERN
        },
    ),
    (
        "no hard links",
        Pretend {
            no_hard_links: Some(Errno::PERM),
            ..MODERN
        },
    ),
    (
        "no hard links, before 3.15",
        Pretend {
            no_hard_links: Some(Errno::PERM),
            no_rename_flags: Some(Errno::NOSYS),
            ..MODERN
        },
    ),
];

type Hook = Box<dyn FnMut(&'static str)>;

thread_local! {
    static PRETEND: Cell<Pretend> = const { Cell::new(MODERN) };
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    /// Where new trees are made, when not in the usual place.
    pub static PLACE: Cell<Option<&'static str>> = const { Cell::new(None) };
}

pub fn pretend<T>(ask: impl Fn(&Pretend) -> Option<T>) -> Option<T> {
    ask(&PRETEND.get())
}

/// Called before every system call with its name.
pub fn before(call: &'static str) {
    // Out of its place while it runs: what it does itself is not reported
    let Some(mut hook) = HOOK.take() else { return };
    hook(call);
    HOOK.replace(Some(hook));
}

pub fn on<R>(kernel: Pretend, f: impl FnOnce() -> R) -> R {
    struct Restore(Pretend);
    impl Drop for Restore {
        fn drop(&mut self) {
            PRETEND.set(self.0);
        }
    }
    let _restore = Restore(PRETEND.replace(kernel));
    f()
}

/// Runs `f` with a hook in front of every system call.
pub fn hooked<R>(hook: impl FnMut(&'static str) + 'static, f: impl FnOnce() -> R) -> R {
    HOOK.replace(Some(Box::new(hook)));
    let out = f();
    HOOK.take();
    out
}

pub fn root() -> bool {
    let yes = rustix::process::geteuid().is_root();
    if !yes {
        println!("skipped: needs root");
    }
    yes
}

/// A tree that is removed again:
///
/// ```text
/// vol/                     root 0777, like the top folder of a volume
/// vol/homes/user/Download  USER
/// vol/homes/victim/secret  VICTIM, 0700 and 0600, "ORIGINAL"
/// vol/admin/conf           root, 0700 and 0600, "ORIGINAL"
/// ```
pub struct World {
    pub top: PathBuf,
    pub vol: PathBuf,
    pub download: PathBuf,
    pub victim: PathBuf,
    pub admin: PathBuf,
}

impl World {
    pub fn new() -> World {
        World::at(&PLACE.get().map_or_else(std::env::temp_dir, PathBuf::from))
    }

    pub fn at(place: &Path) -> World {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let top = place.join(format!("dcd-safefs-{}-{n}", std::process::id()));
        fs::create_dir_all(&top).unwrap();
        let top = top.canonicalize().unwrap();
        let vol = top.join("vol");
        let w = World {
            download: vol.join("homes/user/Download"),
            victim: vol.join("homes/victim"),
            admin: vol.join("admin"),
            top,
            vol,
        };
        fs::create_dir_all(&w.download).unwrap();
        fs::set_permissions(&w.vol, fs::Permissions::from_mode(0o777)).unwrap();
        own(w.download.parent().unwrap(), USER);
        own(&w.download, USER);
        for (dir, name, uid) in [(&w.victim, "secret", VICTIM), (&w.admin, "conf", 0)] {
            fs::create_dir_all(dir).unwrap();
            put(&dir.join(name), "ORIGINAL", uid, 0o600);
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
            own(dir, uid);
        }
        w
    }

    /// Nothing happened to what belongs to others, wherever an attack put it.
    pub fn intact(&self, context: &str) {
        for (name, uid) in [("secret", VICTIM), ("conf", 0)] {
            let found = self.find(name, uid);
            assert_eq!(found.len(), 1, "{context}: {name} is at {found:?}");
        }
        for (dir, uid) in [(&self.victim, VICTIM), (&self.admin, 0)] {
            if let Ok(st) = fs::symlink_metadata(dir) {
                assert_eq!(
                    (st.uid(), st.mode() & 0o777),
                    (uid, 0o700),
                    "{context}: {dir:?}"
                );
                assert_eq!(fs::read_dir(dir).unwrap().count(), 1, "{context}: {dir:?}");
            }
        }
    }

    /// Files called `name` with the original contents, owner and bits.
    fn find(&self, name: &str, uid: u32) -> Vec<PathBuf> {
        let mut out = Vec::new();
        walk(&self.top, &mut |p, st| {
            if p.file_name().unwrap() == name
                && st.is_file()
                && st.uid() == uid
                && st.mode() & 0o777 == 0o600
                && fs::read(p).unwrap() == b"ORIGINAL"
            {
                out.push(p.to_owned());
            }
        });
        out
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.top);
    }
}

pub fn walk(dir: &Path, f: &mut dyn FnMut(&Path, &fs::Metadata)) {
    let Ok(list) = fs::read_dir(dir) else { return };
    for entry in list {
        let p = entry.unwrap().path();
        let Ok(st) = fs::symlink_metadata(&p) else {
            continue;
        };
        f(&p, &st);
        if st.is_dir() {
            walk(&p, f);
        }
    }
}

pub fn own(p: &Path, uid: u32) {
    lchown(p, Some(uid), Some(uid)).unwrap();
}

pub fn put(p: &Path, text: &str, uid: u32, mode: u32) {
    fs::write(p, text).unwrap();
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    chown(p, Some(uid), Some(uid)).unwrap();
}

/// Gives a file an access control list with an account in it, if the volume knows
/// such lists. The permission bits go on saying that others can read it.
pub fn put_list(p: &Path) {
    let entries: [(u16, u16, u32); 5] = [
        (0x01, 6, u32::MAX),
        (0x02, 6, 4242),
        (0x04, 4, u32::MAX),
        (0x10, 6, u32::MAX),
        (0x20, 4, u32::MAX),
    ];
    let mut list = 2u32.to_le_bytes().to_vec();
    for (tag, may, id) in entries {
        list.extend(tag.to_le_bytes().into_iter().chain(may.to_le_bytes()));
        list.extend(id.to_le_bytes());
    }
    let name = "system.posix_acl_access";
    match rustix::fs::setxattr(p, name, &list, rustix::fs::XattrFlags::empty()) {
        Ok(()) | Err(Errno::OPNOTSUPP) => {}
        Err(e) => panic!("{e}"),
    }
}

pub fn has_list(p: &Path) -> bool {
    rustix::fs::getxattr_query(p, "system.posix_acl_access").is_ok()
}

pub fn uid(p: &Path) -> u32 {
    fs::symlink_metadata(p).unwrap().uid()
}

pub fn mode(p: &Path) -> u32 {
    fs::symlink_metadata(p).unwrap().mode() & 0o7777
}

pub fn there(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// Sets the time of a file or folder to `days` ago.
pub fn age(p: &Path, days: u64) {
    let t = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86400);
    fs::File::open(p).unwrap().set_modified(t).unwrap();
}

/// A folder on another file system, when there is one.
pub fn other_volume(w: &World) -> Option<World> {
    let other = World::at(Path::new("/dev/shm"));
    let dev = |p: &Path| fs::metadata(p).unwrap().dev();
    if dev(&other.vol) == dev(&w.vol) {
        println!("skipped: /dev/shm is not another file system");
        return None;
    }
    Some(other)
}
