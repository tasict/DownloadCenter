//! Paths as people see them and as they are, and whose folder is whose.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use dcd_compat::text::{lossy, lower, trim};
use dcd_qts::{Accounts, Folders};
use dcd_safefs::{Dir, Kind};

use super::Files;
use super::private::{TEMP, is_task_name};

/// The shared folders and accounts as one piece of work sees them.
#[derive(Clone)]
pub(super) struct Nas {
    pub folders: Arc<Folders>,
    pub accounts: Arc<Accounts>,
    pub tops: Arc<Tops>,
}

/// Which folders are the top of a volume, as they were a moment ago. Only for
/// showing paths, which happens for every task of a list.
#[derive(Default)]
pub(super) struct Tops(Mutex<HashMap<PathBuf, (bool, Instant)>>);

impl Tops {
    fn has(&self, folder: &Path) -> bool {
        const KEPT: Duration = Duration::from_secs(30);
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((top, at)) = known.get(folder)
            && at.elapsed() < KEPT
        {
            return *top;
        }
        known.retain(|_, (_, at)| at.elapsed() < KEPT);
        let top = is_top(folder);
        known.insert(folder.to_owned(), (top, Instant::now()));
        top
    }
}

impl Files {
    /// A folder as this account sees it: `Share/sub`, `home/sub` for its own
    /// home, `homes/<account>/sub` for another.
    pub fn shown_folder(&self, account: &str, folder: &Path) -> String {
        self.nas().shown(account, folder)
    }

    /// The folder an account means by what it sees, or by a real path below
    /// `/share`, without links. `None` when there is none, or it is not in a
    /// shared folder: dcd writes as root, so a link must not lead it out.
    pub fn find_folder(&self, account: &str, shown: &str) -> Option<PathBuf> {
        self.nas().find(account, shown)
    }

    /// Where the downloads of an account go that does not choose: `Download` in
    /// its home, which is made when it is missing, or else Public. A `Download`
    /// that is a link within the home gives the folder it leads to.
    pub fn download_folder(&self, account: &str) -> PathBuf {
        let nas = self.nas();
        match nas.home(account) {
            Some(home) => nas.downloads_in(account, home),
            None => nas.folders.public.clone(),
        }
    }
}

impl Nas {
    pub fn shown(&self, viewer: &str, path: &Path) -> String {
        if path.as_os_str().is_empty() {
            return String::new();
        }
        let path = clean(path);
        if let Some(homes) = &self.folders.homes
            && let Ok(below) = path.strip_prefix(homes)
        {
            let mut parts = below.components();
            let account = parts
                .next()
                .map_or_else(String::new, |c| text(c.as_os_str()));
            return if account == viewer {
                joined("home", parts.as_path())
            } else {
                joined("homes", below)
            };
        }
        if let Some(share) = self.folders.share_of(&path) {
            let below = path.strip_prefix(&share.path).unwrap_or(&path);
            return joined(&share.name, below);
        }
        // Without the volume it is on
        match below_private(&path, |folder| self.tops.has(folder)) {
            Some(below) => joined(TEMP, below),
            None => text(&path),
        }
    }

    pub fn find(&self, viewer: &str, shown: &str) -> Option<PathBuf> {
        let shown = lossy(trim(shown.as_bytes()));
        let shown = &*shown;
        if shown.is_empty() || shown.split('/').any(|part| part == "..") {
            return None;
        }
        let path = if shown.starts_with("/share/") {
            PathBuf::from(shown)
        } else {
            let shown = shown.trim_matches('/');
            let (first, below) = shown.split_once('/').unwrap_or((shown, ""));
            let folder = match first {
                "home" => self.home(viewer)?,
                "homes" => self.folders.homes.clone()?,
                name => {
                    let same = |other: &str| lower(other) == lower(name);
                    let mut shares = self.folders.shares.iter().rev();
                    shares.find(|share| same(&share.name))?.path.clone()
                }
            };
            folder.join(below.trim_start_matches('/'))
        };
        // Tasks keep their paths as text: one that is none could not be found
        // again
        let path = fs::canonicalize(path)
            .ok()
            .filter(|path| path.is_dir() && path.to_str().is_some())?;
        self.folders.share_of(&path).map(|_| path)
    }

    /// The home folder of an account, if it has one.
    pub fn home(&self, account: &str) -> Option<PathBuf> {
        let homes = self.folders.homes.as_ref()?;
        let home = homes.join(plain_name(account)?);
        home.symlink_metadata().ok()?.is_dir().then_some(home)
    }

    fn downloads_in(&self, account: &str, home: PathBuf) -> PathBuf {
        const NAME: &str = "Download";
        let path = home.join(NAME);
        let Ok(dir) = Dir::open(&home) else {
            return home;
        };
        match dir.lstat(NAME) {
            Ok(st) if st.kind == Kind::Dir => path,
            Ok(st) if st.kind == Kind::Link => {
                let real = fs::canonicalize(&path).ok();
                let within = |real: &PathBuf| {
                    real.starts_with(&home)
                        && *real != home
                        && real.is_dir()
                        && real.to_str().is_some()
                };
                real.filter(within).unwrap_or(home)
            }
            Err(error) if error.is_not_found() => match dir.mkdir(NAME, 0o755) {
                Ok((made, new)) => {
                    if new
                        && made.is_new()
                        && let Some((uid, gid)) = self.ids(account)
                    {
                        let _ = made.chown(uid, gid);
                    }
                    path
                }
                Err(_) => home,
            },
            _ => home,
        }
    }

    /// User and group of an account.
    pub fn ids(&self, account: &str) -> Option<(u32, u32)> {
        let account = self.accounts.find(account)?;
        Some((account.uid, account.gid))
    }

    /// The account in whose home folder a path is.
    fn home_owner(&self, path: &Path) -> Option<(u32, u32)> {
        let below = clean(path);
        let below = below.strip_prefix(self.folders.homes.as_ref()?).ok()?;
        self.ids(below.components().next()?.as_os_str().to_str()?)
    }

    /// The account that gets the data of a task in this folder: the task's
    /// owner, or for an administrator whoever's home it is in. `None`: it stays
    /// as it is.
    pub fn owner_of(&self, account: &str, admin: bool, folder: &Path) -> Option<(u32, u32)> {
        if admin {
            self.home_owner(folder)
        } else {
            self.ids(account)
        }
    }

    /// Whether regular users can write there: the homes and Public.
    pub fn is_user_tree(&self, folder: &Path) -> bool {
        if folder.as_os_str().is_empty() {
            return false;
        }
        let folder = clean(folder);
        let homes = self.folders.homes.iter();
        homes
            .chain([&self.folders.public])
            .any(|tree| folder.starts_with(tree))
    }

    /// Whether a task may delete what has this path: strictly inside one of its
    /// folders, and never a share, a home or somebody's Download folder. The
    /// path is compared as it is; what is deleted is opened without following
    /// links, so one that leads elsewhere deletes nothing.
    pub fn may_delete(&self, folders: &[&str], path: &Path) -> bool {
        let path = clean(path);
        if !path.starts_with("/share") || path.components().count() < 5 {
            return false;
        }
        if self.folders.shares.iter().any(|share| share.path == path) {
            return false;
        }
        if let Some(homes) = &self.folders.homes
            && let Ok(below) = path.strip_prefix(homes)
        {
            let depth = below.components().count();
            if depth < 2 || (depth == 2 && below.ends_with("Download")) {
                return false;
            }
        }
        folders
            .iter()
            .filter(|folder| !folder.is_empty())
            .map(|folder| clean(Path::new(folder)))
            .any(|folder| path != folder && path.starts_with(folder))
    }

    /// The folder a task downloads into, on the volume of its destination and
    /// out of reach of every shared folder. An external drive that is shared as
    /// a whole has no such place: there an administrator's task that ends up
    /// outside the users' trees uses the root of the share, private all the
    /// same. `None` when there is none.
    pub fn private_folder(&self, admin: bool, temp: &str, to: &str, id: &str) -> Option<PathBuf> {
        let (temp, to) = (Path::new(temp), Path::new(to));
        let to_users = !admin || self.is_user_tree(temp) || self.is_user_tree(to);
        let end = if to.as_os_str().is_empty() { temp } else { to };
        self.private_folder_for(end, to_users, id)
    }

    /// `to_users`: the task is a regular user's, or its data goes where those can
    /// write.
    pub fn private_folder_for(&self, end: &Path, to_users: bool, id: &str) -> Option<PathBuf> {
        let id = plain_name(id).filter(|id| !id.contains('\\'))?;
        let base = self.volume_of(end).or_else(|| {
            let share = self.folders.share_of(end)?;
            (!to_users && is_top(&share.path)).then_some(share.path)
        });
        Some(base?.join(TEMP).join(id))
    }

    /// The top folder of the volume a shared folder is on, `None` when it can be
    /// reached through a share: what is there would not be private.
    pub fn volume_of(&self, folder: &Path) -> Option<PathBuf> {
        let folder = clean(folder);
        let homes = self.folders.homes.as_ref();
        let share = match homes.filter(|homes| folder.starts_with(homes)) {
            Some(homes) => homes.clone(),
            None => self.folders.share_of(&folder)?.path,
        };
        let top = dcd_safefs::mount_root(&share).ok()??;
        let shares = self.folders.shares.iter().map(|share| &share.path);
        let shared = shares.chain(homes).any(|share| top.starts_with(share));
        (!shared).then_some(top)
    }

    /// Whether a folder is the top of a volume that no share is or holds: only
    /// root and the system's own programs put anything there.
    pub fn is_volume(&self, folder: &Path) -> bool {
        let folder = clean(folder);
        let shares = self.folders.shares.iter().map(|share| &share.path);
        let mut shares = shares.chain(&self.folders.homes);
        is_top(&folder) && !shares.any(|share| folder.starts_with(share))
    }

    /// The shared folder a path is in, opened. `None` also when its volume is
    /// gone.
    pub fn share(&self, path: &Path) -> Option<Dir> {
        let share = self.folders.share_of(path)?;
        Dir::open(&share.path).ok()
    }

    /// Opens a folder where data is to go, making what is missing of it below
    /// its share. The share has to be there: with its volume gone, its data
    /// would end up on the system's.
    pub fn open_destination(&self, path: &Path, mode: u32) -> dcd_safefs::Result<Dir> {
        if let Some(share) = self.folders.share_of(path) {
            Dir::open(&share.path)?;
        }
        Dir::create(path, mode)
    }
}

/// What of a path is below the folder that holds the private folders of a
/// volume.
fn below_private(path: &Path, is_top: impl Fn(&Path) -> bool) -> Option<&Path> {
    let base = path
        .ancestors()
        .filter(|folder| folder.ends_with(TEMP))
        .last()?;
    let below = path.strip_prefix(base).ok()?;
    let inside = !below.as_os_str().is_empty() && is_top(base.parent()?);
    inside.then_some(below)
}

/// Whether that is a private folder at the root of a volume, or in one.
pub(super) fn is_private(path: &Path) -> bool {
    below_private(&clean(path), is_top).is_some()
}

/// Whether a folder is the top of a file system.
pub(super) fn is_top(folder: &Path) -> bool {
    matches!(dcd_safefs::mount_root(folder), Ok(Some(top)) if top == folder)
}

/// Whether that is the private folder of one task: its name, in a folder of the
/// name all of them are in.
pub(super) fn is_task_folder(path: &Path) -> bool {
    let named = |name: &OsStr| name.to_str().is_some_and(is_task_name);
    path.file_name().is_some_and(named) && path.parent().is_some_and(|above| above.ends_with(TEMP))
}

/// Without `.`, `..` and repeated slashes, by the letters alone.
pub(super) fn clean(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part),
        }
    }
    if clean.as_os_str().is_empty() {
        clean.push(".");
    }
    clean
}

/// A name of one component.
pub(super) fn plain_name(name: &str) -> Option<&str> {
    let plain = !matches!(name, "" | "." | "..") && !name.contains(['/', '\0']);
    plain.then_some(name)
}

pub(super) fn text(path: impl AsRef<OsStr>) -> String {
    lossy(path.as_ref().as_bytes()).into_owned()
}

fn joined(name: &str, below: &Path) -> String {
    if below.as_os_str().is_empty() {
        name.to_owned()
    } else {
        format!("{name}/{}", text(below))
    }
}
