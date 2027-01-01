//! Opt-in sources for readonly snapshot fields. Nominal wrappers select a
//! collection projection even when the source has its own record projection.

use std::sync::Arc;

use crate::native::shared::{Shared, Snapshot};

use super::{List, Map, Set, SharedKey, SharedList, SharedMap, SharedSet};

/// A list whose elements can be retained independently of the view.
///
/// # Safety
/// Uphold [`Snapshot`] for the entire graph. Lookups must be pure and
/// non-reentrant. Every returned element must belong to this exact owner
/// and remain at its address until the owner drops. The slice, if present,
/// must describe the same elements in the same order and at the same
/// addresses as indexed lookup. No operation may mutate or replace storage.
pub unsafe trait SharedListSource: Snapshot {
    type Item: Snapshot;

    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Return the stored element, or `None` outside `0..self.len()`.
    fn get(&self, index: usize) -> Option<&Self::Item>;

    /// Optionally lend the entire list for the duration of a lookup.
    fn as_slice(&self) -> Option<&[Self::Item]> {
        None
    }
}

/// A map with built-in snapshot keys and retainable values.
///
/// # Safety
/// Uphold [`Snapshot`] for all storage. Lookups must be pure and
/// non-reentrant. Every result must be part of this immutable map and
/// stay at a stable address until the original owner drops. A result
/// must never point into the lookup key or temporary storage.
pub unsafe trait SharedMapSource: Snapshot {
    type Key: SharedKey;
    type Value: Snapshot;

    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn get(&self, key: &Self::Key) -> Option<&Self::Value>;

    fn contains_key(&self, key: &Self::Key) -> bool {
        self.get(key).is_some()
    }
}

/// A set with built-in snapshot keys.
///
/// # Safety
/// Uphold [`Snapshot`] for the entire set. Membership and length queries
/// must be pure, non-reentrant and independent of mutable external state.
pub unsafe trait SharedSetSource: Snapshot {
    type Item: SharedKey;

    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn contains(&self, item: &Self::Item) -> bool;
}

/// Expose a custom source as a readonly list in a `SharedType` field.
pub struct ListView<C: SharedListSource>(pub C);

/// Expose a custom source as a readonly map in a `SharedType` field.
pub struct MapView<C: SharedMapSource>(pub C);

/// Expose a custom source as a readonly set in a `SharedType` field.
pub struct SetView<C: SharedSetSource>(pub C);

// SAFETY: each wrapper owns just its immutable source. Snapshot excludes
// interior mutation, managed edges and reentrant destruction on any thread.
unsafe impl<C: SharedListSource> Snapshot for ListView<C> {}

// SAFETY: the map source owns the complete immutable graph.
unsafe impl<C: SharedMapSource> Snapshot for MapView<C> {}

// SAFETY: the set source owns the complete immutable graph.
unsafe impl<C: SharedSetSource> Snapshot for SetView<C> {}

impl<C: SharedListSource> From<Shared<ListView<C>>> for SharedList<C::Item> {
    fn from(source: Shared<ListView<C>>) -> Self {
        Self(Arc::new(source))
    }
}

impl<C: SharedListSource> List<C::Item> for Shared<ListView<C>> {
    fn len(&self) -> usize {
        self.as_ref().0.len()
    }

    fn get(&self, index: usize) -> Option<Shared<C::Item>> {
        let source = &self.as_ref().0;
        let item = match source.as_slice() {
            Some(slice) => slice.get(index)?,
            None if index < source.len() => source.get(index)?,
            None => return None,
        };
        // SAFETY: both routes select stable members of this exact source.
        Some(unsafe { self.retain(item) })
    }
}

impl<C: SharedMapSource> From<Shared<MapView<C>>> for SharedMap<C::Key, C::Value> {
    fn from(source: Shared<MapView<C>>) -> Self {
        Self(Arc::new(source))
    }
}

impl<C: SharedMapSource> Map<C::Key, C::Value> for Shared<MapView<C>> {
    fn len(&self) -> usize {
        self.as_ref().0.len()
    }

    fn get(&self, key: &C::Key) -> Option<Shared<C::Value>> {
        let value = self.as_ref().0.get(key)?;
        // SAFETY: the map source contract ties the value to this owner.
        Some(unsafe { self.retain(value) })
    }

    fn contains_key(&self, key: &C::Key) -> bool {
        self.as_ref().0.contains_key(key)
    }
}

impl<C: SharedSetSource> From<Shared<SetView<C>>> for SharedSet<C::Item> {
    fn from(source: Shared<SetView<C>>) -> Self {
        Self(Arc::new(source))
    }
}

impl<C: SharedSetSource> Set<C::Item> for Shared<SetView<C>> {
    fn len(&self) -> usize {
        self.as_ref().0.len()
    }

    fn contains(&self, value: &C::Item) -> bool {
        self.as_ref().0.contains(value)
    }
}
