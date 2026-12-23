//! Recency order for session-owned caches.

use kagari_hir::collections::HashMap;
use std::{collections::BTreeMap, hash::Hash};

#[derive(Debug, Clone)]
pub(super) struct Recency<K, V> {
    entries: HashMap<K, (u64, V)>,
    order: BTreeMap<u64, K>,
    next_visit: u64,
}

impl<K, V> Default for Recency<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::default(),
            order: BTreeMap::new(),
            next_visit: 0,
        }
    }
}

impl<K: Clone + Eq + Hash, V> Recency<K, V> {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn peek(&self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|(_, value)| value)
    }

    pub(super) fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        let (visit, value) = self.entries.get_mut(key)?;
        self.order.remove(visit);
        *visit = self.next_visit;
        self.next_visit += 1;
        self.order.insert(*visit, key.clone());
        Some(value)
    }

    pub(super) fn get(&mut self, key: &K) -> Option<&V> {
        self.get_mut(key).map(|value| &*value)
    }

    pub(super) fn insert(&mut self, key: K, value: V) -> Option<V> {
        let visit = self.next_visit;
        self.next_visit += 1;
        self.order.insert(visit, key.clone());
        self.entries
            .insert(key, (visit, value))
            .map(|(old, value)| {
                self.order.remove(&old);
                value
            })
    }

    pub(super) fn pop_oldest(&mut self) -> Option<V> {
        let (_, key) = self.order.pop_first()?;
        let (_, value) = self.entries.remove(&key).expect("indexed cache entry");
        Some(value)
    }
}
