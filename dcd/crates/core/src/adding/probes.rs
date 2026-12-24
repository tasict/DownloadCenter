//! Looking up the files of magnet links before they are added.
//!
//! A probe goes on by itself; whoever wants to know asks again now and then. It
//! waits for the engine when that is not there. What was found is kept for the
//! add that follows, on the disk: it can be 16 MiB large.

use std::collections::HashMap;
use std::fs::{self, DirBuilder, File};
use std::io::{self, Read};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dcd_engine::{Answer, State, Status};
use dcd_torrent::{MAX_SIZE, Magnet, Torrent};
use tokio::task::{AbortHandle, spawn_blocking};
use tokio::time::{Instant, sleep, timeout};

use super::{Adder, Who, in_list, torrent_engine};
use crate::error::{Error, Way};

/// An account has that many lookups at the same time. The message of
/// [`Error::TooManyProbes`] says how many.
const AT_ONCE: usize = 3;
/// How long one may take.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// How long what it found is kept for the add that follows, and why it failed
/// for whoever asks next.
const KEPT: Duration = Duration::from_secs(30 * 60);
const KEPT_FAILURE: Duration = Duration::from_secs(60);
/// What is kept of all accounts together; the oldest go first.
const MOST_KEPT: usize = 50;
const MOST_BYTES: u64 = 64 << 20;
const PAUSE: Duration = Duration::from_secs(1);

const NO_FILES: &str = "Cannot get the file list of this magnet link";
const TIMED_OUT: &str = "Timed out getting the file list";

/// The part of the engine for torrents that gets the files of magnet links. No
/// function waits; without the engine the answers are
/// [`Unreachable`](dcd_engine::Error::Unreachable).
pub trait Prober: Send + Sync + 'static {
    /// Gets the torrent of this link and writes it to
    /// `<dir>/<info hash>.torrent`. `false` when it is there for a task: then
    /// nothing is written. With `guard` it never connects to the NAS itself.
    fn probe(&self, magnet: &str, dir: &Path, guard: bool) -> Answer<bool>;

    fn status(&self, info_hash: &str) -> Answer<Arc<Status>>;

    /// Ends a probe. A torrent that was added since stays.
    fn end(&self, info_hash: &str) -> Answer<()>;
}

/// What is known of a magnet link.
#[derive(Debug)]
pub struct Looked {
    pub info_hash: String,
    /// `None` until it is found.
    pub torrent: Option<Torrent>,
}

#[derive(Clone)]
pub(super) struct Probes(Arc<Inner>);

struct Inner {
    prober: Arc<dyn Prober>,
    dir: PathBuf,
    all: Mutex<All>,
}

#[derive(Default)]
struct All {
    /// By the info hash in the link.
    probes: HashMap<String, Probe>,
    count: u64,
}

struct Probe {
    number: u64,
    /// Who started it. Only they end it, or somebody who may do so with all
    /// tasks.
    owner: String,
    stage: Stage,
    /// Its own folder: one that ended may still be deleting its.
    dir: PathBuf,
    work: Option<AbortHandle>,
}

enum Stage {
    Looking,
    /// The bytes of the file.
    Found(u64, Instant),
    Failed(Error),
}

impl Adder {
    /// Gets the files of a magnet link, or says that they are still being looked
    /// for. The first question starts that.
    pub async fn look_up(&self, link: &str, who: &Who) -> Result<Looked, Error> {
        if !who.ways.magnets {
            return Err(Error::NotForToken(Way::Magnet));
        }
        let magnet = Magnet::parse(link).map_err(|_| Error::BadMagnet)?;
        let hash = magnet.info_hash();
        let looked = |torrent| Looked {
            info_hash: hash.to_owned(),
            torrent,
        };
        let snapshot = self.0.handle.snapshot();
        if let Some(task) = snapshot.task(hash) {
            // Adding it would be refused the same way
            if task.owner != who.owner && !who.all_tasks {
                return Err(Error::OtherOwner);
            }
            // The task may still be looking for the files itself. A probe would
            // be the same torrent in the engine
            let (torrents, hash) = (self.0.handle.torrents().clone(), hash.to_owned());
            let reading = spawn_blocking(move || {
                let data = torrents.read(&hash).ok()??;
                Torrent::parse(data).ok()
            });
            return Ok(looked(reading.await.unwrap_or_default()));
        }
        if let Some(task) = self.0.handle.whose(hash).await? {
            return Err(in_list(&task, who).error);
        }
        let probes = &self.0.probes;
        if let Some(torrent) = probes.torrent(&magnet).await {
            return Ok(looked(Some(torrent)));
        }
        if torrent_engine(&snapshot).is_none() {
            return Err(Error::NoTorrentEngine);
        }
        let guard = !who.admin || who.by_program;
        probes.look(&magnet, &who.owner, guard)?;
        Ok(looked(None))
    }

    /// Ends looking for the files of this link, if whoever asks may do that.
    pub fn end_look_up(&self, link: &str, who: &Who) {
        if let Ok(magnet) = Magnet::parse(link) {
            let may = |owner: &str| who.all_tasks || owner == who.owner;
            self.0.probes.end_if(magnet.info_hash(), may);
        }
    }
}

impl Probes {
    pub fn new(prober: Arc<dyn Prober>, dir: PathBuf) -> Probes {
        // Whatever was looked for before the last stop
        if let Err(error) = fs::remove_dir_all(&dir)
            && error.kind() != io::ErrorKind::NotFound
        {
            dcd_logs::log!("magnet links: \"{}\": {error}", dir.display());
        }
        Probes(Arc::new(Inner {
            prober,
            dir,
            all: Mutex::default(),
        }))
    }

    /// The torrent of this link, when it was found.
    pub async fn torrent(&self, magnet: &Magnet) -> Option<Torrent> {
        let dir = match self.lock().probes.get(magnet.info_hash())? {
            probe if matches!(probe.stage, Stage::Found(..)) => probe.dir.clone(),
            _ => return None,
        };
        read(dir, magnet)
            .await
            .ok()
            .flatten()
            .map(|(torrent, _)| torrent)
    }

    /// Begins to look for the files of this link, if nobody does yet. The error
    /// is also what came of it.
    pub fn look(&self, magnet: &Magnet, owner: &str, guard: bool) -> Result<(), Error> {
        let hash = magnet.info_hash();
        let mut all = self.lock();
        match all.probes.get(hash).map(|probe| &probe.stage) {
            Some(Stage::Failed(error)) => {
                let error = error.clone();
                all.probes.remove(hash);
                return Err(error);
            }
            Some(_) => return Ok(()),
            None => {}
        }
        let is_theirs = |probe: &&Probe| probe.owner == owner;
        let looking = all.probes.values().filter(is_theirs);
        let looking = looking.filter(|probe| matches!(probe.stage, Stage::Looking));
        if looking.count() >= AT_ONCE {
            return Err(Error::TooManyProbes);
        }
        all.count += 1;
        let number = all.count;
        let dir = self.0.dir.join(format!("{hash}-{number}"));
        let (probes, magnet, place) = (self.clone(), magnet.clone(), dir.clone());
        let work = tokio::spawn(async move { probes.run(number, magnet, place, guard).await });
        let probe = Probe {
            number,
            owner: owner.to_owned(),
            stage: Stage::Looking,
            dir,
            work: Some(work.abort_handle()),
        };
        all.probes.insert(hash.to_owned(), probe);
        Ok(())
    }

    /// Ends the probe of this torrent, whoever started it.
    pub fn end(&self, hash: &str) {
        self.end_if(hash, |_| true);
    }

    pub fn end_if(&self, hash: &str, may: impl Fn(&str) -> bool) {
        let mut all = self.lock();
        if all.probes.get(hash).is_some_and(|probe| may(&probe.owner))
            && let Some(probe) = all.probes.remove(hash)
        {
            self.clean_up(hash, probe);
        }
    }

    /// Called while the list is locked, so that the engine hears of the end
    /// before anybody starts to look for the same torrent again.
    fn clean_up(&self, hash: &str, probe: Probe) {
        if let Some(work) = probe.work {
            work.abort();
        }
        let end = matches!(probe.stage, Stage::Looking).then(|| self.0.prober.end(hash));
        tokio::spawn(async move {
            // The engine writes there until then
            if let Some(end) = end {
                let _ = end.await;
            }
            delete(probe.dir).await;
        });
    }

    async fn run(&self, number: u64, magnet: Magnet, dir: PathBuf, guard: bool) {
        let hash = magnet.info_hash();
        let found = match timeout(PATIENCE, self.find(&magnet, &dir, guard)).await {
            Ok(found) => found,
            Err(_) => Err(Error::Other(TIMED_OUT.to_owned())),
        };
        let kept = match found {
            Ok(_) => KEPT,
            Err(_) => KEPT_FAILURE,
        };
        {
            let mut all = self.lock();
            let probe = all.probes.get_mut(hash);
            let Some(probe) = probe.filter(|probe| probe.number == number) else {
                return;
            };
            // From here on there is nothing in the engine any more
            drop(self.0.prober.end(hash));
            probe.stage = match found {
                Ok(bytes) => Stage::Found(bytes, Instant::now()),
                Err(error) => Stage::Failed(error),
            };
            self.make_room(&mut all);
        }
        sleep(kept).await;
        let mut all = self.lock();
        if all.probes.get(hash).is_some_and(|p| p.number == number)
            && let Some(mut probe) = all.probes.remove(hash)
        {
            // That is this very task, which ends by itself
            probe.work = None;
            self.clean_up(hash, probe);
        }
    }

    /// The size of the torrent, once it is there.
    async fn find(&self, magnet: &Magnet, dir: &Path, guard: bool) -> Result<u64, Error> {
        let (hash, link) = (magnet.info_hash(), magnet.link());
        let place = dir.to_owned();
        let making =
            spawn_blocking(move || DirBuilder::new().recursive(true).mode(0o700).create(place));
        let made = making.await.map_err(io::Error::other).flatten();
        made.map_err(|error| Error::Other(error.to_string()))?;
        let mut is_asked = false;
        loop {
            if !is_asked {
                match self.0.prober.probe(&link, dir, guard).await {
                    Ok(started) => is_asked = started,
                    Err(dcd_engine::Error::Unreachable) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            sleep(PAUSE).await;
            if !is_asked {
                continue;
            }
            // Asked first: once it is not in the engine any more, the file is
            // there or will never be
            let status = self.0.prober.status(hash).await;
            if let Some((_, bytes)) = read(dir.to_owned(), magnet).await? {
                return Ok(bytes);
            }
            match status {
                Ok(status) if status.state == State::Error => {
                    return Err(Error::Other(NO_FILES.to_owned()));
                }
                // The engine was started again
                Err(dcd_engine::Error::NotFound | dcd_engine::Error::Unreachable) => {
                    is_asked = false;
                }
                _ => {}
            }
        }
    }

    /// Lets the oldest go when too much is kept.
    fn make_room(&self, all: &mut All) {
        loop {
            let kept = all
                .probes
                .iter()
                .filter_map(|(hash, probe)| match probe.stage {
                    Stage::Found(bytes, since) => Some((since, bytes, hash)),
                    _ => None,
                });
            let kept = Vec::from_iter(kept);
            let bytes: u64 = kept.iter().map(|(_, bytes, _)| bytes).sum();
            if kept.len() <= 1 || (kept.len() <= MOST_KEPT && bytes <= MOST_BYTES) {
                return;
            }
            let Some((_, _, oldest)) = kept.into_iter().min() else {
                return;
            };
            let oldest = oldest.clone();
            if let Some(probe) = all.probes.remove(&oldest) {
                self.clean_up(&oldest, probe);
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, All> {
        self.0.all.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the engine wrote for this link, with its size. `None` when there is
/// nothing yet; an error when it is not what the link means.
async fn read(dir: PathBuf, magnet: &Magnet) -> Result<Option<(Torrent, u64)>, Error> {
    let magnet = magnet.clone();
    let reading = spawn_blocking(move || {
        let file = dir.join(format!("{}.torrent", magnet.info_hash()));
        let mut data = Vec::new();
        File::open(file)
            .ok()?
            .take(MAX_SIZE as u64 + 1)
            .read_to_end(&mut data)
            .ok()?;
        let bytes = data.len() as u64;
        let torrent = Torrent::parse(data).ok();
        Some(
            torrent
                .filter(|torrent| is_of(torrent, &magnet))
                .map(|torrent| (torrent, bytes)),
        )
    });
    match reading.await.ok().flatten() {
        None => Ok(None),
        Some(Some(found)) => Ok(Some(found)),
        Some(None) => Err(Error::Other(NO_FILES.to_owned())),
    }
}

/// A link can name a torrent by either of its hashes.
fn is_of(torrent: &Torrent, magnet: &Magnet) -> bool {
    let is_v1 = magnet.v1() == Some(torrent.info_hash());
    is_v1 || (magnet.v2().is_some() && magnet.v2() == torrent.info_hash_v2())
}

async fn delete(dir: PathBuf) {
    let _ = spawn_blocking(move || fs::remove_dir_all(dir)).await;
}
