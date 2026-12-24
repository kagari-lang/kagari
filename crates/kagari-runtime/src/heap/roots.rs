//! External root leases. Last-drop release can happen off the heap thread.

use std::sync::{Arc, Mutex, MutexGuard};

use super::{GcError, GcSlot};

#[derive(Clone, Debug)]
pub(crate) struct Root(Arc<Lease>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RootId {
    index: usize,
    generation: usize,
}

#[derive(Debug)]
struct Lease {
    id: RootId,
    release: Arc<ReleaseQueue>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut pending = self.release.lock();
        debug_assert!(pending.len() < pending.capacity());
        pending.push(self.id);
    }
}

#[derive(Debug, Default)]
struct ReleaseQueue(Mutex<Vec<RootId>>);

impl ReleaseQueue {
    fn lock(&self) -> MutexGuard<'_, Vec<RootId>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct Entry {
    generation: usize,
    state: State,
}

#[derive(Clone, Copy)]
enum State {
    Live(GcSlot),
    Free(Option<usize>),
    Retired,
}

/// Actor-local slab. The release queue identifies the owning slab across heap
/// drops; each registration also has a nonwrapping, per-entry generation.
#[derive(Default)]
pub(super) struct RootSlab {
    entries: Vec<Entry>,
    free: Option<usize>,
    release: Option<Arc<ReleaseQueue>>,
    leases: usize,
}

impl RootSlab {
    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn live_handles(&self) -> impl Iterator<Item = (usize, usize, GcSlot)> + '_ {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match entry.state {
                State::Live(slot) => Some((index, entry.generation, slot)),
                State::Free(_) | State::Retired => None,
            })
    }

    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn check_handles(&self) {
        assert_eq!(self.leases, self.live_handles().count());
        if let Some(release) = &self.release {
            for id in release.lock().iter() {
                let entry = &self.entries[id.index];
                assert_eq!(entry.generation, id.generation);
                assert!(matches!(entry.state, State::Live(_)));
            }
        }
        let mut free = self.free;
        let mut remaining = self.entries.len() - self.leases;
        while let Some(index) = free {
            let State::Free(next) = self.entries[index].state else {
                panic!("GC stress: invalid free root entry");
            };
            assert!(remaining > 0, "GC stress: cyclic free root list");
            remaining -= 1;
            free = next;
        }
        assert_eq!(
            remaining,
            self.entries
                .iter()
                .filter(|entry| matches!(entry.state, State::Retired))
                .count()
        );
    }

    pub(super) fn insert(&mut self, slot: GcSlot) -> Result<Root, GcError> {
        self.drain_releases();
        let leases = self
            .leases
            .checked_add(1)
            .ok_or(GcError::AllocationFailure)?;
        if self.free.is_none() {
            self.entries
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
        }
        let release = self.release.get_or_insert_with(Arc::default);
        {
            // Reserve for every outstanding lease; simultaneous last drops
            // cannot allocate on releasing threads.
            let mut pending = release.lock();
            let extra = leases - pending.len();
            pending
                .try_reserve(extra)
                .map_err(|_| GcError::AllocationFailure)?;
        }
        let id = if let Some(index) = self.free {
            let entry = &mut self.entries[index];
            let State::Free(next) = entry.state else {
                unreachable!("free root entry")
            };
            self.free = next;
            entry.state = State::Live(slot);
            RootId {
                index,
                generation: entry.generation,
            }
        } else {
            let index = self.entries.len();
            self.entries.push(Entry {
                generation: 0,
                state: State::Live(slot),
            });
            RootId {
                index,
                generation: 0,
            }
        };
        self.leases = leases;
        Ok(Root(Arc::new(Lease {
            id,
            release: Arc::clone(release),
        })))
    }

    pub(super) fn drain_releases(&mut self) {
        let Some(release) = &self.release else { return };
        for id in release.lock().drain(..) {
            let Some(entry) = self.entries.get_mut(id.index) else {
                continue;
            };
            if entry.generation != id.generation || !matches!(entry.state, State::Live(_)) {
                continue;
            }
            self.leases -= 1;
            if let Some(next_generation) = entry.generation.checked_add(1) {
                entry.generation = next_generation;
                entry.state = State::Free(self.free);
                self.free = Some(id.index);
            } else {
                entry.state = State::Retired;
            }
        }
    }

    pub(super) fn resolve(&self, root: &Root) -> Result<GcSlot, GcError> {
        if !self
            .release
            .as_ref()
            .is_some_and(|release| Arc::ptr_eq(release, &root.0.release))
        {
            return Err(GcError::InvalidSlot);
        }
        let id = root.0.id;
        match self.entries.get(id.index) {
            Some(Entry {
                generation,
                state: State::Live(slot),
            }) if *generation == id.generation => Ok(*slot),
            _ => Err(GcError::InvalidSlot),
        }
    }

    pub(super) fn slots(&self) -> impl Iterator<Item = GcSlot> + '_ {
        // Released entries may form a long vacant suffix. The slab owns
        // the live count until the next registration or release drain.
        self.entries
            .iter()
            .filter_map(|entry| match entry.state {
                State::Live(slot) => Some(slot),
                State::Free(_) | State::Retired => None,
            })
            .take(self.leases)
    }
}
