use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::time::Duration;

/// A table with a limit: an entry goes when its time is over, and the oldest
/// one when there is no room. Emptying the table instead would let whoever
/// fills it get rid of what is held against him.
pub(crate) struct Recent<K, V> {
    life: Duration,
    most: usize,
    entries: HashMap<K, (Duration, V)>,
    /// When entries were made, the oldest first. One that was removed or
    /// replaced since stays until it is reached.
    order: VecDeque<(Duration, K)>,
}

impl<K: Clone + Eq + Hash, V> Recent<K, V> {
    pub fn new(life: Duration, most: usize) -> Recent<K, V> {
        Recent {
            life,
            most,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// An entry that is not over yet.
    pub fn get(&mut self, now: Duration, key: &K) -> Option<&mut V> {
        let life = self.life;
        let entry = self.entries.get_mut(key);
        entry.and_then(|(made, value)| (now.saturating_sub(*made) <= life).then_some(value))
    }

    /// Makes an entry whose time begins now.
    pub fn put(&mut self, now: Duration, key: K, value: V) {
        self.entries.remove(&key);
        self.tidy(now);
        self.entries.insert(key.clone(), (now, value));
        self.order.push_back((now, key));
    }

    pub fn remove(&mut self, key: &K) {
        self.entries.remove(key);
    }

    /// Makes room for one more.
    fn tidy(&mut self, now: Duration) {
        while let Some((made, key)) = self.order.front() {
            let current = self.entries.get(key).is_some_and(|(at, _)| at == made);
            let over = now.saturating_sub(*made) > self.life;
            if current && !over && self.entries.len() < self.most {
                // Entries that are gone in the middle: their places add up when
                // the same few keys come and go
                if self.order.len() >= 2 * self.most {
                    let entries = &self.entries;
                    self.order
                        .retain(|(made, key)| entries.get(key).is_some_and(|(at, _)| at == made));
                }
                return;
            }
            if current {
                self.entries.remove(key);
            }
            self.order.pop_front();
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> (usize, usize) {
        (self.entries.len(), self.order.len())
    }
}

/// How often something happened since the first time in the current window.
pub(crate) struct Counters<K>(Recent<K, i64>);

impl<K: Clone + Eq + Hash> Counters<K> {
    pub fn new(window: Duration, most: usize) -> Counters<K> {
        Counters(Recent::new(window, most))
    }

    /// Counts one more and returns how many it is now.
    pub fn add(&mut self, now: Duration, key: &K) -> i64 {
        if let Some(count) = self.0.get(now, key) {
            *count += 1;
            return *count;
        }
        self.0.put(now, key.clone(), 1);
        1
    }

    pub fn count(&mut self, now: Duration, key: &K) -> i64 {
        self.0.get(now, key).map_or(0, |count| *count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    #[test]
    fn a_window_begins_with_the_first_and_ends_a_minute_later() {
        let mut counters = Counters::new(at(60), 10);
        assert_eq!(
            (counters.add(at(5), &"a"), counters.add(at(65), &"a")),
            (1, 2)
        );
        assert_eq!(counters.count(at(65), &"b"), 0);
        assert_eq!(counters.count(at(66), &"a"), 0);
        assert_eq!(counters.add(at(66), &"a"), 1);
    }

    #[test]
    fn a_full_table_loses_its_oldest_entry_only() {
        let mut table = Recent::new(at(60), 100);
        for key in 0..100 {
            table.put(at(1), key, ());
        }
        table.remove(&5);
        table.put(at(2), 5, ());
        table.put(at(2), 1000, ());
        assert!(table.get(at(2), &0).is_none());
        assert!((1..100).all(|key| table.get(at(2), &key).is_some()));
        // What is over goes first, whether there is room or not
        table.put(at(62), 1001, ());
        assert_eq!(table.len(), (3, 3));
    }

    #[test]
    fn a_few_keys_that_come_and_go_take_no_room() {
        let mut table = Recent::new(at(60), 100);
        table.put(at(1), 1, 0);
        for i in 0..10_000 {
            table.put(at(1), 2, i);
        }
        assert_eq!(table.len().0, 2);
        assert!(table.len().1 <= 200, "{}", table.len().1);
        assert_eq!(table.get(at(1), &1), Some(&mut 0));
        assert_eq!(table.get(at(1), &2), Some(&mut 9_999));
    }
}
