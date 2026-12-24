use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, Weak};

use tokio::sync::watch;
use tokio::task::AbortHandle;

/// Questions that are being asked. Whoever has the same question meanwhile
/// waits for the same answer.
///
/// The question belongs to none of those who wait: it goes on when the first
/// one leaves, and is given up when the last one does.
pub struct Flights<K: Eq + Hash, V>(Arc<Asked<K, V>>);

type Asked<K, V> = Mutex<HashMap<K, Weak<Flight<K, V>>>>;

struct Flight<K: Eq + Hash, V> {
    key: K,
    asked: Arc<Asked<K, V>>,
    answer: watch::Receiver<Option<V>>,
    question: AbortHandle,
}

impl<K: Eq + Hash, V> Default for Flights<K, V> {
    fn default() -> Flights<K, V> {
        Flights(Arc::default())
    }
}

impl<K, V> Flights<K, V>
where
    K: Clone + Eq + Hash + Send + 'static,
    V: Clone + Send + Sync + 'static,
{
    /// The answer to a question; `ask` is only called when nobody is asking
    /// it. `None` when the question panicked.
    pub async fn ask<F>(&self, key: K, ask: impl FnOnce() -> F) -> Option<V>
    where
        F: Future<Output = V> + Send + 'static,
    {
        let flight = self.join(key, ask);
        let mut answer = flight.answer.clone();
        let answer = answer.wait_for(Option::is_some).await.ok()?;
        answer.clone()
    }

    fn join<F>(&self, key: K, ask: impl FnOnce() -> F) -> Arc<Flight<K, V>>
    where
        F: Future<Output = V> + Send + 'static,
    {
        let mut asked = crate::lock(&self.0);
        if let Some(flight) = asked.get(&key).and_then(Weak::upgrade) {
            return flight;
        }
        let (tell, answer) = watch::channel(None);
        let question = ask();
        let question = tokio::spawn(async move {
            let answer = question.await;
            tell.send_replace(Some(answer));
        });
        let flight = Arc::new(Flight {
            key: key.clone(),
            asked: self.0.clone(),
            answer,
            question: question.abort_handle(),
        });
        asked.insert(key, Arc::downgrade(&flight));
        flight
    }
}

impl<K: Eq + Hash, V> Drop for Flight<K, V> {
    fn drop(&mut self) {
        self.question.abort();
        let mut asked = crate::lock(&self.asked);
        // The place may be taken by a newer question already
        if asked
            .get(&self.key)
            .is_some_and(|flight| flight.strong_count() == 0)
        {
            asked.remove(&self.key);
        }
    }
}
