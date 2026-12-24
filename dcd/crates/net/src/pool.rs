use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Full;
use hyper::client::conn::http1::SendRequest;
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep_until, timeout};

use crate::policy::Reach;
use crate::proxy::Proxy;

const IDLE: Duration = Duration::from_secs(60);
const MOST: usize = 10;
const MOST_PER_KEY: usize = 2;

/// What a connection was made for. It is only used again for the same: a
/// request under stricter rules never gets one that was made without them, nor
/// one that took another way.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Key {
    pub reach: Reach,
    pub proxy: Option<Proxy>,
    pub https: bool,
    pub host: String,
    pub port: u16,
}

/// An open connection. Dropping it closes it at once, whatever is still on its
/// way.
pub(crate) struct Connection {
    /// Which address the server has, unless a proxy found it.
    pub at: Option<IpAddr>,
    pub sender: SendRequest<Full<Bytes>>,
    pub driver: AbortHandle,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

/// Connections that wait for the next request.
#[derive(Default)]
pub(crate) struct Pool(Mutex<Idle>);

#[derive(Default)]
struct Idle {
    /// The oldest first.
    list: Vec<(Instant, Key, Connection)>,
    /// A task is waiting to close them.
    watched: bool,
}

impl Idle {
    fn close_old(&mut self) {
        self.list
            .retain(|(since, _, c)| since.elapsed() < IDLE && !c.sender.is_closed());
    }
}

impl Pool {
    fn idle(&self) -> MutexGuard<'_, Idle> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A connection that was made for the same and can take a request.
    pub(crate) async fn take(&self, key: &Key) -> Option<Connection> {
        loop {
            let mut connection = {
                let mut idle = self.idle();
                idle.close_old();
                let at = idle.list.iter().rposition(|(_, k, _)| k == key)?;
                idle.list.remove(at).2
            };
            // It has read its last answer to the end, so this does not wait for
            // the server
            let ready = timeout(Duration::from_secs(1), connection.sender.ready()).await;
            if matches!(ready, Ok(Ok(()))) {
                return Some(connection);
            }
        }
    }

    pub(crate) fn put(self: &Arc<Self>, key: Key, connection: Connection) {
        let mut idle = self.idle();
        idle.close_old();
        let same = |entry: &(Instant, Key, Connection)| entry.1 == key;
        if idle.list.iter().filter(|e| same(e)).count() >= MOST_PER_KEY {
            if let Some(oldest) = idle.list.iter().position(same) {
                idle.list.remove(oldest);
            }
        } else if idle.list.len() >= MOST {
            idle.list.remove(0);
        }
        idle.list.push((Instant::now(), key, connection));
        if !std::mem::replace(&mut idle.watched, true) {
            tokio::spawn(watch(Arc::downgrade(self)));
        }
    }

    pub(crate) fn clear(&self) {
        self.idle().list.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.idle().list.len()
    }
}

/// Closes connections nobody used for a minute, and ends with the last one: a
/// dcd that sends nothing does not wake up.
async fn watch(pool: Weak<Pool>) {
    loop {
        let oldest = {
            let Some(pool) = pool.upgrade() else { return };
            let mut idle = pool.idle();
            idle.close_old();
            match idle.list.first() {
                Some((since, ..)) => *since,
                None => {
                    idle.watched = false;
                    return;
                }
            }
        };
        sleep_until(oldest + IDLE).await;
    }
}
