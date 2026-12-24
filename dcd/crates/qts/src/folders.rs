use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use dcd_compat::text::{lossy, lower};

use crate::Qts;
use crate::place::kept;

/// So long what was found last is good enough for [`Qts::known_folders`].
const KNOWN: Duration = Duration::from_secs(30);

/// A shared folder of QTS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Share {
    pub name: String,
    /// The real path on its volume, not the link in `/share`.
    pub path: PathBuf,
}

/// The shared folders, as they were a moment ago.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folders {
    /// Without those of the system and hidden ones, by name.
    pub shares: Vec<Share>,
    /// Where the home folders are; `None` when QTS has them turned off.
    pub homes: Option<PathBuf>,
    /// The share everybody may use.
    pub public: PathBuf,
}

impl Folders {
    /// The share a real path is in. The home folders count as the share
    /// "homes".
    pub fn share_of(&self, path: &Path) -> Option<Share> {
        let path = clean(path);
        let shares = self.shares.iter().map(|share| (&*share.name, &*share.path));
        let homes = self.homes.iter().map(|homes| ("homes", &**homes));
        let mut best: Option<(&str, &Path)> = None;
        for (name, share) in shares.chain(homes) {
            let longer = |best: &Path| share.as_os_str().len() > best.as_os_str().len();
            if best.is_none_or(|(_, best)| longer(best)) && is_below(&path, share) {
                best = Some((name, share));
            }
        }
        best.map(|(name, path)| Share {
            name: name.to_owned(),
            path: path.to_owned(),
        })
    }
}

/// The same as `path.starts_with(folder)` for paths that are clean, which is
/// what a list of tasks asks thousands of times.
fn is_below(path: &Path, folder: &Path) -> bool {
    let below = path.as_os_str().as_bytes();
    let below = below.strip_prefix(folder.as_os_str().as_bytes());
    below.is_some_and(|below| matches!(below, [] | [b'/', ..]))
}

/// Without `.`, `..` and repeated slashes, by the letters alone.
fn clean(path: &Path) -> PathBuf {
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
    clean
}

/// Name and path of every section of smb.conf that has one, in its order.
fn sections(smb_conf: &str) -> Vec<Share> {
    let mut found = Vec::new();
    let mut name = "";
    for line in smb_conf.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            name = section;
        } else if let Some((key, value)) = line.split_once('=')
            && !name.is_empty()
            && lower(key).trim() == "path"
        {
            found.push(Share {
                name: name.to_owned(),
                path: clean(Path::new(value.trim())),
            });
        }
    }
    found
}

/// Whether a section is a folder of the users.
fn shown(share: &Share) -> bool {
    let path = share.path.to_string_lossy();
    let system = ["global", "homes", "home", "printers"];
    !system.contains(&&*lower(&share.name))
        && !share.name.starts_with(['.', '@'])
        && !path.contains('%')
        && !path.contains(".@msdfs_root")
        && path.starts_with("/share/")
}

impl Qts {
    /// The shared folders. Read again when QTS's list changed, and every half
    /// minute, because a disk can go.
    pub fn folders(&self) -> Arc<Folders> {
        let folders = self.look_for_folders();
        let again = self.clock().elapsed() + KNOWN;
        *crate::lock(&self.0.known_folders) = (Some(folders.clone()), again);
        folders
    }

    /// The shared folders as they were found last, for whoever must not wait for
    /// a disk. When that was a while ago, a thread looks again.
    pub fn known_folders(&self) -> Arc<Folders> {
        let now = self.clock().elapsed();
        let (known, looks) = {
            let mut known = crate::lock(&self.0.known_folders);
            let looks = known.1 <= now;
            if looks {
                // While that thread waits for a disk, no other one is started
                known.1 = Duration::MAX;
            }
            (known.0.clone(), looks)
        };
        if looks {
            let qts = self.clone();
            let look = move || drop(qts.folders());
            if thread::Builder::new().spawn(look).is_err() {
                crate::lock(&self.0.known_folders).1 = now;
            }
        }
        known.unwrap_or_default()
    }

    fn look_for_folders(&self) -> Arc<Folders> {
        let list = self.path("/etc/config/smb.conf");
        kept(&self.0.folders, &[&list], &**self.clock(), || {
            let text = std::fs::read(&list).unwrap_or_default();
            let mut shares = sections(&lossy(&text));
            shares.retain(|share| shown(share) && self.real(&share.path).is_dir());
            shares.sort_by_cached_key(|share| lower(&share.name));
            let public = shares.iter().find(|share| lower(&share.name) == "public");
            Folders {
                public: public
                    .map(|share| share.path.clone())
                    .or_else(|| self.resolve("/share/Public"))
                    .unwrap_or_else(|| "/share/Public".into()),
                homes: self
                    .resolve("/share/homes")
                    .filter(|homes| self.real(homes).is_dir()),
                shares,
            }
        })
    }

    fn real(&self, path: &Path) -> PathBuf {
        let path = path.strip_prefix("/").unwrap_or(path);
        self.0.place.root.join(path)
    }

    /// Where a path leads, seen from the NAS.
    fn resolve(&self, path: &str) -> Option<PathBuf> {
        let root = self.0.place.root.canonicalize().ok()?;
        let path = self.path(path).canonicalize().ok()?;
        Some(Path::new("/").join(path.strip_prefix(root).ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_without_detours() {
        for (path, want) in [
            ("/share//a/./b/", "/share/a/b"),
            ("/share/a/../b", "/share/b"),
            ("/../..", "/"),
        ] {
            assert_eq!(clean(Path::new(path)), Path::new(want), "{path}");
        }
    }

    #[test]
    fn the_longest_share_counts() {
        let share = |name: &str, path: &str| Share {
            name: name.into(),
            path: path.into(),
        };
        let folders = Folders {
            shares: vec![
                share("Data", "/share/V/Data"),
                share("Deep", "/share/V/Data/Deep"),
            ],
            homes: Some("/share/V/homes".into()),
            public: "/share/V/Public".into(),
        };
        let name = |path: &str| folders.share_of(Path::new(path)).map(|share| share.name);
        assert_eq!(name("/share/V/Data").as_deref(), Some("Data"));
        assert_eq!(name("/share/V/Data/Deep/x").as_deref(), Some("Deep"));
        assert_eq!(name("/share/V/Data/Deeper").as_deref(), Some("Data"));
        assert_eq!(name("/share/V/homes/alice").as_deref(), Some("homes"));
        assert_eq!(name("/share/V/Data/../homes").as_deref(), Some("homes"));
        assert_eq!(name("/share/V/Database"), None);
        assert_eq!(name("/share/V"), None);
    }
}
