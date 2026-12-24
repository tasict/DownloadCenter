//! Reading what comes with a request, without letting anybody tie up the
//! daemon with it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body, Incoming};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout};

use crate::answer::Error;

/// How long nothing at all may come.
const SILENCE: Duration = Duration::from_secs(60);
/// After the first minute, bytes a second on average. A telephone with a bad
/// connection still gets a torrent through.
const SLOWEST: u64 = 4 << 10;
/// What is read of a body nobody wanted, so that the connection can go on.
const LEFTOVER: u64 = 256 << 10;
const LEFTOVER_TIME: Duration = Duration::from_secs(5);

pub(crate) struct Reader {
    body: Incoming,
    received: u64,
    began: Instant,
}

impl Reader {
    pub fn new(body: Incoming) -> Reader {
        Reader {
            body,
            received: 0,
            began: Instant::now(),
        }
    }

    /// The time that was spent waiting for something else does not count.
    pub fn begin(&mut self) {
        self.began = Instant::now();
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    /// What came next; `None` at the end.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, Error> {
        let late = || Error::new(400, "bad_request", "The request did not arrive in time");
        let time = self.began.elapsed();
        if time > SILENCE && self.received < time.as_secs() * SLOWEST {
            return Err(late());
        }
        loop {
            let frame = match timeout(SILENCE, self.body.frame()).await {
                Err(_) => return Err(late()),
                Ok(None) => return Ok(None),
                Ok(Some(Err(_))) => {
                    return Err(Error::new(400, "bad_request", "unexpected EOF"));
                }
                Ok(Some(Ok(frame))) => frame,
            };
            // Trailers say nothing here
            if let Ok(data) = frame.into_data() {
                self.received += data.len() as u64;
                return Ok(Some(data));
            }
        }
    }

    /// Whether nothing is left to read.
    pub fn is_over(&self) -> bool {
        self.body.is_end_stream()
    }

    /// Reads what is left when it is little. `false` when the connection has
    /// to end with this answer.
    pub async fn finish(mut self) -> bool {
        if self.body.is_end_stream() {
            return true;
        }
        if self.body.size_hint().lower() > LEFTOVER {
            return false;
        }
        let rest = async {
            let mut left = LEFTOVER;
            while let Some(frame) = self.body.frame().await {
                let Ok(frame) = frame else { return false };
                let read = frame.data_ref().map_or(0, |data| data.len() as u64);
                match left.checked_sub(read) {
                    Some(rest) => left = rest,
                    None => return false,
                }
            }
            true
        };
        timeout(LEFTOVER_TIME, rest).await.unwrap_or(false)
    }
}

/// How many large bodies are taken at once: the others wait in the order they
/// came. One account cannot take all the places.
pub(crate) struct Places {
    all: Arc<Semaphore>,
    of: Mutex<HashMap<String, Arc<Semaphore>>>,
}

const AT_ONCE: usize = 4;
const AT_ONCE_OF_ONE: usize = 2;

/// A place. It is free again when this is dropped.
pub(crate) struct Place {
    _of_all: OwnedSemaphorePermit,
    _of_one: OwnedSemaphorePermit,
}

impl Places {
    pub fn new() -> Places {
        Places {
            all: Arc::new(Semaphore::new(AT_ONCE)),
            of: Mutex::default(),
        }
    }

    /// `None` never comes while the daemon runs.
    pub async fn take(&self, account: &str) -> Option<Place> {
        let of_one = {
            let mut of = self.of.lock().unwrap_or_else(PoisonError::into_inner);
            // Nobody else has one of these: not waited for, no place taken
            of.retain(|_, places| Arc::strong_count(places) > 1);
            of.entry(account.to_owned())
                .or_insert_with(|| Arc::new(Semaphore::new(AT_ONCE_OF_ONE)))
                .clone()
        };
        Some(Place {
            _of_one: of_one.acquire_owned().await.ok()?,
            _of_all: self.all.clone().acquire_owned().await.ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn soon<T>(what: impl Future<Output = T>) -> Option<T> {
        timeout(Duration::from_millis(20), what).await.ok()
    }

    #[tokio::test]
    async fn places_are_shared_out() {
        let places = Places::new();
        let first = places.take("alice").await;
        let second = places.take("alice").await;
        assert!(soon(places.take("alice")).await.is_none());
        let _bob = (places.take("bob").await, places.take("bob").await);
        // All four are taken
        assert!(soon(places.take("carol")).await.is_none());
        drop(first);
        let carol = soon(places.take("carol")).await;
        assert!(carol.is_some());
        drop((second, carol));
        assert!(soon(places.take("dave")).await.is_some());
        assert_eq!(places.of.lock().unwrap().len(), 2, "bob, dave");
    }
}
