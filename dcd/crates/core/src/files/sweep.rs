//! Private folders that belong to no task any more.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};

use dcd_safefs::{Dir, Sweep};

use super::Files;
use super::nas::{Nas, is_top};
use super::private::TEMP;

/// What is newer can belong to a task that was added since.
const KEPT: Duration = Duration::from_secs(7 * 24 * 3600);

impl Files {
    pub(super) fn sweep_folders(&self, known: &BTreeSet<String>) {
        if !self.sweeps {
            return;
        }
        let stopping = || self.stopping.load(Ordering::Relaxed);
        let Some(older_than) = SystemTime::now().checked_sub(KEPT) else {
            return;
        };
        let what = Sweep {
            older_than,
            keep: &|name| stopping() || known.contains(name.strip_suffix(".seed").unwrap_or(name)),
        };
        for base in bases(&self.nas()) {
            if stopping() {
                return;
            }
            let Ok(above) = Dir::open(&base) else {
                continue;
            };
            if let Ok(temp) = above.sub(TEMP) {
                // An error: it is not only root's, and nothing in it is ours
                let _ = dcd_safefs::sweep(&temp, &what);
                if !is_top(&base) {
                    let _ = above.remove_empty(TEMP);
                }
            }
        }
    }
}

/// The folders that can hold one with private folders: the volumes, and where
/// versions up to 1.3 had them, the shares and the users' Download folders.
fn bases(nas: &Nas) -> BTreeSet<PathBuf> {
    let folders = &nas.folders;
    let shares = folders.shares.iter().map(|share| &share.path);
    let mut bases = BTreeSet::new();
    for share in shares.chain(&folders.homes) {
        bases.insert(share.clone());
        bases.extend(nas.volume_of(share));
    }
    if let Some(homes) = &folders.homes
        && let Ok(homes) = Dir::open(homes)
        && let Ok(names) = homes.entries()
    {
        let names = names.filter_map(Result::ok);
        bases.extend(names.map(|name| homes.path().join(name).join("Download")));
    }
    bases
}
