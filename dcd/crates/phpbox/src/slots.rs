//! How many plugins run at a time, and as whom.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Every run at the same time has a user id of its own, so that two have no
/// limit and no key in common.
pub(crate) struct Slots {
    free: Arc<Mutex<Vec<u32>>>,
    waiting: Arc<Semaphore>,
}

/// A place to run in, free again when this is dropped.
pub(crate) struct Slot {
    pub user: u32,
    free: Arc<Mutex<Vec<u32>>>,
    /// Given back after the user id: the fields are dropped after `drop`.
    _permit: OwnedSemaphorePermit,
}

impl Slots {
    pub fn new(users: Vec<u32>) -> Slots {
        Slots {
            waiting: Arc::new(Semaphore::new(users.len())),
            free: Arc::new(Mutex::new(users)),
        }
    }

    /// Waits for a free one, in order.
    pub async fn take(&self) -> Slot {
        let permit = self.waiting.clone().acquire_owned().await;
        let permit = permit.expect("nobody closes it");
        let user = self
            .free
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        Slot {
            user: user.expect("one for each permit"),
            free: self.free.clone(),
            _permit: permit,
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        free.push(self.user);
    }
}
