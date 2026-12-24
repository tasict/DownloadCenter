use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Makes writes fail on purpose, for tests of what happens then. Copies
/// control the same store.
#[derive(Clone, Debug, Default)]
pub struct Faults {
    batches: Arc<AtomicUsize>,
    commits: Arc<AtomicUsize>,
}

impl Faults {
    /// The next `count` batches fail as if the disk were full, the others of
    /// the same transaction do not.
    pub fn fail_batches(&self, count: usize) {
        self.batches.store(count, Ordering::SeqCst);
    }

    /// The next `count` transactions fail when they are committed, with all the
    /// batches in them.
    pub fn fail_commits(&self, count: usize) {
        self.commits.store(count, Ordering::SeqCst);
    }

    pub(crate) fn batch(&self) -> bool {
        take(&self.batches)
    }

    pub(crate) fn commit(&self) -> bool {
        take(&self.commits)
    }
}

fn take(count: &AtomicUsize) -> bool {
    count
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}
