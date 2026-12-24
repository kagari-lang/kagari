//! Raw keys are registered while young and removed before address reuse.
//! Claim can remove a value early. Its log entry still names the original
//! slot until the next commit.

use std::{
    any::Any,
    collections::HashMap,
    hash::{BuildHasher, RandomState},
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::Arc,
    thread,
};

#[cfg(any(test, feature = "gc-stress"))]
use super::verify::Occupied;
#[cfg(any(test, feature = "gc-stress"))]
use std::collections::HashSet;
#[cfg(test)]
use std::mem;

use super::{GcError, GcHeap, GcSlot, collection::Collection, futures::Awaitable};
use crate::{code::CodeLease, task::discard_panic};

pub(super) struct WeakTable<T, S = RandomState> {
    pub(super) entries: HashMap<GcSlot, T, S>,
    young: Vec<GcSlot>,
}

impl<T, S: Default> Default for WeakTable<T, S> {
    fn default() -> Self {
        Self {
            entries: HashMap::default(),
            young: Vec::new(),
        }
    }
}

impl<T, S: BuildHasher> WeakTable<T, S> {
    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn check_keys(&self, occupied: &Occupied) {
        let young: HashSet<_> = self.young.iter().copied().collect();
        assert_eq!(young.len(), self.young.len());
        for slot in &young {
            assert_eq!(occupied.get(&slot.ptr().unwrap()), Some(&false));
        }
        for key in self.entries.keys() {
            assert_eq!(
                occupied.get(&key.ptr().unwrap()),
                Some(&!young.contains(key))
            );
        }
    }

    pub(super) fn has_space(&self) -> bool {
        self.young.len() < self.young.capacity() && self.entries.len() < self.entries.capacity()
    }

    pub(super) fn reserve(&mut self) -> Result<(), GcError> {
        self.young
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)?;
        self.entries
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)
    }

    pub(super) fn insert_new(&mut self, slot: GcSlot, value: T) {
        debug_assert!(self.has_space());
        self.young.push(slot);
        let prior = self.entries.insert(slot, value);
        debug_assert!(prior.is_none(), "previous occupant retained a weak key");
    }

    pub(super) fn bound(&self, collection: Collection) -> usize {
        match collection {
            Collection::Minor => self.young.len().min(self.entries.len()),
            Collection::Full => self.entries.len(),
        }
    }

    /// # Safety
    /// All keys refer to initialized objects. Applicable marks are final,
    /// and the caller preallocated space for every potentially detached value.
    pub(super) unsafe fn prune(&mut self, collection: Collection, mut detach: impl FnMut(T)) {
        // SAFETY: keys survive until this commit, even for a claimed Future.
        let dead = |slot: GcSlot| !unsafe { slot.ptr().expect("weak object").is_marked() };
        match collection {
            Collection::Minor => {
                for slot in self.young.drain(..) {
                    if dead(slot)
                        && let Some(value) = self.entries.remove(&slot)
                    {
                        detach(value);
                    }
                }
            }
            Collection::Full => {
                for (_, value) in self.entries.extract_if(|&slot, _| dead(slot)) {
                    detach(value);
                }
                self.young.clear();
            }
        }
    }
}

/// All growth precedes weak callbacks. No provider can observe moved rows
/// or reclaimed slots until every table and allocator has committed.
#[derive(Default)]
pub(super) struct Retirement {
    pub(super) leases: Vec<Arc<CodeLease>>,
    pub(super) futures: Vec<Awaitable>,
}

impl Retirement {
    pub(super) fn prepare(heap: &mut GcHeap, collection: Collection) -> Result<Self, GcError> {
        let mut retired = Self::default();
        let leases = heap.callables.retire_bound(collection)?;
        let futures = heap.futures.bound(collection);
        #[cfg(test)]
        if (leases != 0 || futures != 0) && mem::take(&mut heap.fail_retirement) {
            return Err(GcError::AllocationFailure);
        }
        retired
            .leases
            .try_reserve(leases)
            .map_err(|_| GcError::AllocationFailure)?;
        retired
            .futures
            .try_reserve(futures)
            .map_err(|_| GcError::AllocationFailure)?;
        Ok(retired)
    }

    pub(super) fn release(self, drops: &mut Releases) {
        for lease in self.leases {
            drops.release(lease);
        }
        for future in self.futures {
            drops.release(future);
        }
    }
}

#[derive(Default)]
pub(super) struct Releases(Option<Box<dyn Any + Send>>);

impl Releases {
    pub(super) fn release<T>(&mut self, value: T) {
        self.capture(|| drop(value));
    }

    pub(super) fn capture(&mut self, operation: impl FnOnce()) {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(operation)) {
            if self.0.is_some() || thread::panicking() {
                discard_panic(payload);
            } else {
                self.0 = Some(payload);
            }
        }
    }

    pub(super) fn finish(self) {
        if let Some(payload) = self.0 {
            resume_unwind(payload);
        }
    }
}
