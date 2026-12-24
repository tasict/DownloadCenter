//! Threads for work that may take minutes, or never end when a disk hangs. They
//! are their own, so that the runtime's stay free for everything else.

use std::collections::{BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use dcd_logs::log;

type Job = Box<dyn FnOnce() + Send>;

/// Work of the same group is done one after the other.
struct Waiting {
    group: Option<String>,
    job: Job,
}

/// A fixed number of threads. Each is started when there is work and no other
/// is free, and stays.
pub(super) struct Jobs {
    shared: Arc<Shared>,
    name: &'static str,
    most: usize,
    /// What a thread does first.
    begins: fn(),
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    waiting: VecDeque<Waiting>,
    /// The groups something is done for now.
    groups: BTreeSet<String>,
    threads: usize,
    idle: usize,
    is_closed: bool,
}

impl Jobs {
    pub fn new(name: &'static str, most: usize, begins: fn()) -> Jobs {
        Jobs {
            shared: Arc::default(),
            name,
            most,
            begins,
        }
    }

    pub fn start(&self, job: impl FnOnce() + Send + 'static) {
        self.add(None, Box::new(job));
    }

    /// For work that takes long: nobody gets more than one thread.
    pub fn start_for(&self, group: &str, job: impl FnOnce() + Send + 'static) {
        self.add(Some(group.to_owned()), Box::new(job));
    }

    fn add(&self, group: Option<String>, job: Job) {
        let mut state = self.shared.lock();
        state.waiting.push_back(Waiting { group, job });
        if state.idle < state.waiting.len() && state.threads < self.most {
            let shared = self.shared.clone();
            let begins = self.begins;
            let name = format!("{}-{}", self.name, state.threads);
            match thread::Builder::new().name(name).spawn(move || {
                begins();
                shared.work();
            }) {
                Ok(_) => state.threads += 1,
                // The others do it, or the next thread that can be started
                Err(error) => log!("no thread for {}: {error}", self.name),
            }
        }
        self.shared.changed.notify_one();
    }
}

/// What waits is left out; what is under way comes to its end.
impl Drop for Jobs {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.is_closed = true;
        state.waiting.clear();
        self.shared.changed.notify_all();
    }
}

impl State {
    /// The first that does not have to wait for another of its group.
    fn next(&mut self) -> Option<Waiting> {
        let is_free = |work: &Waiting| {
            work.group
                .as_ref()
                .is_none_or(|group| !self.groups.contains(group))
        };
        let at = self.waiting.iter().position(is_free)?;
        let work = self.waiting.remove(at)?;
        self.groups.extend(work.group.clone());
        Some(work)
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn work(&self) {
        let mut state = self.lock();
        while !state.is_closed {
            if let Some(Waiting { group, job }) = state.next() {
                drop(state);
                // Whoever gave the work hears of a panic by itself
                let _ = catch_unwind(AssertUnwindSafe(job));
                state = self.lock();
                if let Some(group) = group {
                    state.groups.remove(&group);
                }
                continue;
            }
            state.idle += 1;
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
            state.idle -= 1;
        }
    }
}
