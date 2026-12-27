//! What has been drawn, kept within a budget: the least recently used goes first.

use std::collections::HashMap;
use std::hash::Hash;

pub struct Cache<K, V> {
    budget: usize,
    used: usize,
    clock: u64,
    map: HashMap<K, (V, usize, u64)>,
}

impl<K: Eq + Hash + Clone, V: Clone> Cache<K, V> {
    pub fn new(budget: usize) -> Self {
        Cache {
            budget,
            used: 0,
            clock: 0,
            map: HashMap::new(),
        }
    }

    /// Drops the entries whose key `gone` says so, and gives back their values.
    pub fn remove_if(&mut self, gone: impl Fn(&K) -> bool) -> Vec<V> {
        let keys: Vec<K> = self.map.keys().filter(|k| gone(k)).cloned().collect();
        keys.iter()
            .filter_map(|k| self.map.remove(k))
            .map(|(v, cost, _)| {
                self.used -= cost;
                v
            })
            .collect()
    }

    pub fn get(&mut self, key: &K) -> Option<V> {
        self.clock += 1;
        let (value, _, at) = self.map.get_mut(key)?;
        *at = self.clock;
        Some(value.clone())
    }

    /// Keeps `value`, and gives back what had to go to make room: the caller frees it. Room is
    /// made down to three quarters, so a full cache does not sort itself at every insert.
    pub fn insert(&mut self, key: K, value: V, cost: usize) -> Vec<V> {
        self.clock += 1;
        let mut gone = vec![];
        if let Some((old, c, _)) = self.map.insert(key.clone(), (value, cost, self.clock)) {
            self.used -= c;
            gone.push(old);
        }
        self.used += cost;
        if self.used <= self.budget {
            return gone;
        }
        let mut oldest: Vec<(u64, K)> = self
            .map
            .iter()
            .filter(|(k, _)| **k != key)
            .map(|(k, (_, _, at))| (*at, k.clone()))
            .collect();
        oldest.sort_by_key(|(at, _)| *at);
        for (_, k) in oldest {
            if self.used <= self.budget / 4 * 3 {
                break;
            }
            if let Some((v, c, _)) = self.map.remove(&k) {
                self.used -= c;
                gone.push(v);
            }
        }
        gone
    }
}

#[cfg(test)]
mod tests {
    use super::Cache;

    #[test]
    fn the_least_recently_used_goes_first() {
        let mut c = Cache::new(100);
        for (k, v) in [(1, "a"), (2, "b"), (3, "c")] {
            assert!(c.insert(k, v, 30).is_empty());
        }
        assert_eq!(c.get(&1), Some("a"));
        // 120 of 100: the two that waited longest go, down to three quarters.
        assert_eq!(c.insert(4, "d", 30), ["b", "c"]);
        assert_eq!(c.get(&2), None);
        assert_eq!(c.get(&1), Some("a"));
        let mut gone = c.remove_if(|k| *k != 4);
        gone.sort();
        assert_eq!(gone, ["a"]);
        // One bigger than the whole budget stays alone.
        assert_eq!(c.insert(5, "e", 500), ["d"]);
        assert_eq!(c.get(&5), Some("e"));
    }
}
