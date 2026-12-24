//! The catalogues of the sources that have no search. Such a source is asked for
//! everything it has; that is kept, so that not every search fetches it again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::{Mutex as Turns, OwnedMutexGuard};
use tokio::time::{Instant, sleep_until};

use crate::fetch::Stamp;
use crate::hit::Hit;
use crate::limits::Limits;
use crate::plugin::Plugin;

/// How long a catalogue is used without asking whether it has changed.
const FRESH: Duration = Duration::from_secs(60 * 60);

pub(crate) struct Catalogues {
    limits: Limits,
    /// By the ids of the sources.
    shelves: Mutex<HashMap<String, Shelf>>,
}

struct Shelf {
    turns: Arc<Turns<()>>,
    kept: Option<Kept>,
    used: Instant,
}

struct Kept {
    /// Another version of the plugin reads other results out of the same answer.
    plugin: Arc<Plugin>,
    /// With other settings a source has another catalogue.
    url: String,
    copy: Copy,
    /// When it came, or when the server said that it has not changed.
    checked: Instant,
    bytes: usize,
}

/// A catalogue as it is kept.
#[derive(Clone)]
pub(crate) struct Copy {
    pub hits: Arc<[Hit]>,
    pub stamp: Stamp,
    /// The server need not be asked.
    pub fresh: bool,
}

/// The only one who may ask a source at the moment.
pub(crate) struct Turn {
    all: Arc<Catalogues>,
    id: String,
    turns: Arc<Turns<()>>,
    _guard: OwnedMutexGuard<()>,
}

impl Catalogues {
    pub(crate) fn new(limits: Limits) -> Arc<Catalogues> {
        Arc::new(Catalogues {
            limits,
            shelves: Mutex::default(),
        })
    }

    /// Waits until nobody else asks this source. They may have brought what is
    /// wanted.
    pub(crate) async fn turn(self: &Arc<Self>, id: &str) -> Turn {
        let now = Instant::now();
        let turns = {
            let mut shelves = self.shelves();
            let shelf = shelves.entry(id.to_owned()).or_insert_with(|| {
                let turns = Arc::new(Turns::default());
                tokio::spawn(end(Arc::downgrade(self), id.to_owned(), turns.clone()));
                Shelf {
                    turns,
                    kept: None,
                    used: now,
                }
            });
            shelf.used = now;
            shelf.turns.clone()
        };
        Turn {
            all: self.clone(),
            id: id.to_owned(),
            _guard: turns.clone().lock_owned().await,
            turns,
        }
    }

    /// The source has changed. Who is asking it now does not leave anything here.
    pub(crate) fn forget(&self, id: &str) {
        self.shelves().remove(id);
    }

    fn shelves(&self) -> MutexGuard<'_, HashMap<String, Shelf>> {
        self.shelves.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Removes a catalogue that nobody has used for a while, or says when to look
    /// again.
    fn sweep(&self, id: &str, turns: &Arc<Turns<()>>) -> Option<Instant> {
        let mut shelves = self.shelves();
        let shelf = shelves
            .get(id)
            .filter(|shelf| Arc::ptr_eq(&shelf.turns, turns))?;
        let until = shelf.used + self.limits.catalogue_unused;
        if until > Instant::now() {
            return Some(until);
        }
        shelves.remove(id);
        None
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        self.shelves().len()
    }
}

async fn end(all: Weak<Catalogues>, id: String, turns: Arc<Turns<()>>) {
    while let Some(until) = all.upgrade().and_then(|all| all.sweep(&id, &turns)) {
        sleep_until(until).await;
    }
}

impl Turn {
    /// The catalogue that this plugin has read from this address, when there is one.
    pub(crate) fn copy(&self, plugin: &Arc<Plugin>, url: &str) -> Option<Copy> {
        self.with(|shelf| {
            let kept = shelf.kept.as_ref()?;
            let kept = Some(kept).filter(|k| Arc::ptr_eq(&k.plugin, plugin) && k.url == url)?;
            Some(Copy {
                fresh: kept.checked.elapsed() < FRESH,
                ..kept.copy.clone()
            })
        })?
    }

    /// The server says that the copy is still what it has.
    pub(crate) fn confirm(&self) {
        self.with(|shelf| {
            if let Some(kept) = &mut shelf.kept {
                kept.checked = Instant::now();
            }
        });
    }

    /// Keeps a catalogue. The ones that were not used for the longest time make
    /// room for it.
    pub(crate) fn keep(&self, plugin: &Arc<Plugin>, url: &str, copy: Copy) {
        let kept = Kept {
            plugin: plugin.clone(),
            url: url.to_owned(),
            bytes: copy.hits.iter().map(Hit::bytes).sum(),
            copy,
            checked: Instant::now(),
        };
        if self.with(|shelf| shelf.kept = Some(kept)).is_none() {
            return;
        }
        let mut shelves = self.all.shelves();
        let bytes = |shelf: &Shelf| shelf.kept.as_ref().map_or(0, |kept| kept.bytes);
        while shelves.values().map(bytes).sum::<usize>() > self.all.limits.catalogue_bytes {
            let with_one = shelves.iter().filter(|(_, shelf)| shelf.kept.is_some());
            let oldest = with_one.min_by_key(|(_, shelf)| shelf.used);
            let Some(oldest) = oldest.map(|(id, _)| id.clone()) else {
                return;
            };
            shelves.remove(&oldest);
        }
    }

    /// `None` when the source has changed in the meantime.
    fn with<T>(&self, look: impl FnOnce(&mut Shelf) -> T) -> Option<T> {
        let mut shelves = self.all.shelves();
        let shelf = shelves.get_mut(&self.id);
        shelf
            .filter(|shelf| Arc::ptr_eq(&shelf.turns, &self.turns))
            .map(look)
    }
}
